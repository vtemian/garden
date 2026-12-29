//! One leased worker turn. Transport callbacks never share a credential with a build socket.
use crate::{client::Refused, field, zipci};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub(crate) const INTERVAL: Duration = Duration::from_secs(5);

fn build(
    path: &str,
    payload: &Value,
    mut renew: impl FnMut() -> Result<()>,
    report: impl Fn(&str, Value) -> Result<()>,
) -> Result<Value> {
    let mut socket = UnixStream::connect(path)?;
    socket.set_write_timeout(Some(Duration::from_secs(8)))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut message = serde_json::to_vec(payload)?;
    message.push(b'\n');
    socket.write_all(&message)?;
    let mut pending = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        renew()?;
        let n = match socket.read(&mut chunk) {
            Ok(0) => bail!("Broker interrupted"),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(e) => return Err(e.into()),
        };
        pending.extend_from_slice(&chunk[..n]);
        while let Some(end) = pending.iter().position(|&b| b == b'\n') {
            ensure!(end <= 16384, "Oversized broker event");
            let event: Value = serde_json::from_slice(&pending[..end])?;
            pending.drain(..=end);
            if let Some(checkout) = event.get("checkout") {
                report("workspace", json!({"checkout":checkout}))?;
            } else if let Some(log) = event.get("log") {
                report("log", json!({"message":log}))?;
            } else {
                ensure!(
                    event["usage"].is_object() && event.get("result").is_some(),
                    "Invalid build result"
                );
                return Ok(json!({"usage":event["usage"],"result":event["result"]}));
            }
        }
        ensure!(pending.len() <= 16384, "Oversized broker event");
    }
}

pub fn execute(
    config: &Value,
    slot: usize,
    job: &Value,
    rpc: impl Fn(&str, Value) -> Result<Value>,
) -> Result<()> {
    let task = field(job, "task")?;
    let lease = field(job, "lease")?;
    let report = |action: &str, mut fields: Value| -> Result<()> {
        fields["task"] = json!(task);
        fields["lease"] = json!(lease);
        rpc(action, fields)?;
        Ok(())
    };
    let run = || -> Result<()> {
        let mut due = Instant::now();
        let mut renew = || -> Result<()> {
            if Instant::now() >= due {
                report("renew", json!({}))?;
                due = Instant::now() + INTERVAL;
            }
            Ok(())
        };
        renew()?;
        let payload = &job["payload"];
        let output = match field(job, "operation")? {
            "verify" => {
                report("log", json!({"message":"Starting independent ZipCI check"}))?;
                let evidence = zipci::run(&config["zipci"], payload, &mut renew)?;
                json!({"evidence":evidence})
            }
            "build" => {
                let path = config["brokers"][slot]
                    .as_str()
                    .context("Missing assigned broker")?;
                build(path, payload, &mut renew, report)?
            }
            _ => bail!("Unexpected worker operation"),
        };
        renew()?;
        report("submit", output)
    };
    if let Err(error) = run() {
        if error.is::<Refused>() {
            eprintln!("Assignment withdrawn {task}");
        } else {
            eprintln!("Turn interrupted {task}");
            report("interrupt", json!({}))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader},
        os::unix::net::UnixListener,
        thread,
    };

    fn task(operation: &str) -> Value {
        json!({"task":"task","lease":"lease","operation":operation,"payload":{"goal":{}}})
    }

    #[test]
    fn lost_lease_and_failed_guest_cannot_submit() -> Result<()> {
        for lost in [true, false] {
            let calls = RefCell::new(Vec::new());
            execute(&json!({}), 0, &task("verify"), |action, body| {
                assert_eq!(body["lease"], "lease");
                calls.borrow_mut().push(action.to_owned());
                if lost {
                    bail!(Refused::Conflict)
                }
                Ok(Value::Null)
            })?;
            let expected = if lost {
                vec!["renew"]
            } else {
                vec!["renew", "log", "interrupt"]
            };
            assert_eq!(calls.into_inner(), expected);
        }
        Ok(())
    }

    #[test]
    fn isolated_payload_and_scoped_event_order() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("b.sock");
        let listener = UnixListener::bind(&path)?;
        let broker = thread::spawn(move || -> Result<()> {
            let (mut client, _) = listener.accept()?;
            let mut line = String::new();
            BufReader::new(&client).read_line(&mut line)?;
            assert_eq!(serde_json::from_str::<Value>(&line)?, json!({"goal":{}}));
            client.write_all(b"{\"checkout\":{\"branch\":\"proposal\"}}\n{\"log\":\"bu")?;
            client.write_all(b"ilding\"}\n{\"usage\":{},\"result\":null}\n")?;
            Ok(())
        });
        let config = json!({"brokers":["missing",path]});
        let calls = RefCell::new(Vec::new());
        execute(&config, 1, &task("build"), |action, body| {
            assert_eq!(body["task"], "task");
            assert_eq!(body["lease"], "lease");
            calls.borrow_mut().push(action.to_owned());
            match action {
                "workspace" => assert_eq!(body["checkout"]["branch"], "proposal"),
                "log" => assert_eq!(body["message"], "building"),
                "submit" => assert!(body["result"].is_null()),
                _ => {}
            }
            Ok(Value::Null)
        })?;
        broker.join().unwrap()?;
        assert_eq!(calls.into_inner(), ["renew", "workspace", "log", "submit"]);
        Ok(())
    }
}
