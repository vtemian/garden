//! Bound child output and poll cancellation even when the CLI is silent.
use crate::{
    agent,
    docker::{self, Profile},
    egress::Routes,
    native,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::io::{self, PipeReader, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Container {
    child: Child,
    name: String,
    reader: PipeReader,
    deadline: Instant,
    capacity: usize,
}

impl Drop for Container {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = docker::remove(&self.name);
        }
    }
}

pub enum Readiness {
    Data(Vec<u8>),
    Silence,
    Exit(bool),
}

pub(crate) fn readable(source: &impl AsRawFd, timeout: i32) -> io::Result<bool> {
    let mut entry = libc::pollfd {
        fd: source.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: entry is one live pollfd for the duration of this synchronous call.
    let ready = unsafe { libc::poll(&mut entry, 1, timeout) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(ready > 0)
}

impl Container {
    pub fn spawn(
        mut cmd: Command,
        name: String,
        seconds: u64,
        capacity: usize,
        combine: bool,
    ) -> Result<Self> {
        let (reader, writer) = io::pipe()?;
        cmd.stdin(Stdio::piped()).stderr(if combine {
            writer.try_clone()?.into()
        } else {
            Stdio::null()
        });
        let child = cmd.stdout(writer).spawn()?;
        Ok(Self {
            child,
            name,
            reader,
            deadline: Instant::now() + Duration::from_secs(seconds),
            capacity,
        })
    }
    pub fn send(&mut self, message: &[u8], close: bool) -> Result<()> {
        let input = self.child.stdin.as_mut().context("missing stdin")?;
        input.write_all(message)?;
        input.write_all(b"\n")?;
        if close {
            drop(self.child.stdin.take());
        }
        Ok(())
    }
    pub fn next_chunk(&mut self) -> Result<Readiness> {
        ensure!(
            Instant::now() < self.deadline,
            "container deadline exceeded"
        );
        if !readable(&self.reader, 250)? {
            return Ok(Readiness::Silence);
        }
        let mut bytes = vec![0; 4096];
        let count = self.reader.read(&mut bytes)?;
        if count == 0 {
            self.deadline = self.deadline.min(Instant::now() + Duration::from_secs(3));
            if let Some(status) = self.child.try_wait()? {
                return Ok(Readiness::Exit(status.success()));
            }
            std::thread::sleep(Duration::from_millis(20));
            return Ok(Readiness::Silence);
        }
        self.capacity = self
            .capacity
            .checked_sub(count)
            .context("container exceeded output budget")?;
        bytes.truncate(count);
        Ok(Readiness::Data(bytes))
    }
}

pub fn model(
    profile: &Profile,
    lease: &str,
    job: &Value,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Value> {
    let _lock = profile.lock()?;
    check()?;
    if !profile.probe()? {
        return Ok(native::failure("error"));
    }
    check()?;
    let request = agent::request(job)?;
    let routes = Routes::outbound(&profile.provider)?;
    let name = format!("garden-model-{lease}");
    let cmd = profile.invoke(&name, &routes, None)?;
    let mut process = Container::spawn(cmd, name, 155, 20000, false)?;
    process.send(&serde_json::to_vec(&request)?, true)?;
    let mut bytes = Vec::new();
    loop {
        check()?;
        match process.next_chunk()? {
            Readiness::Data(chunk) => bytes.extend(chunk),
            Readiness::Silence => continue,
            Readiness::Exit(false) => return Ok(native::failure("error")),
            Readiness::Exit(true) => break,
        }
    }
    let reply: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        reply.as_array().is_some_and(|a| a.len() == 2)
            && reply[0].as_str().is_some_and(|s| s.chars().count() <= 1400)
    );
    crate::usage(&reply[1])?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_exit_and_combines_login_pipes_only_when_requested() -> Result<()> {
        for combined in [true, false] {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "read line; echo \"$line\"; echo stderr >&2; exit 1"]);
            let mut proc = Container::spawn(cmd, "fixture".into(), 2, 100, combined)?;
            proc.send(b"challenge", true)?;
            let mut output = Vec::new();
            loop {
                match proc.next_chunk()? {
                    Readiness::Data(chunk) => output.extend(chunk),
                    Readiness::Silence => continue,
                    Readiness::Exit(success) => {
                        assert!(!success);
                        break;
                    }
                }
            }
            assert_eq!(
                String::from_utf8(output)?,
                if combined {
                    "challenge\nstderr\n"
                } else {
                    "challenge\n"
                }
            );
        }
        Ok(())
    }
    #[test]
    fn excess_output_is_rejected() -> Result<()> {
        let mut cmd = Command::new("echo");
        cmd.arg("oversized");
        let mut proc = Container::spawn(cmd, "fixture".into(), 2, 4, false)?;
        proc.child.wait()?;
        assert!(proc.next_chunk().is_err());
        Ok(())
    }
}
