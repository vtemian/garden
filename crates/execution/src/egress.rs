//! Fixed provider TLS routes. No caller-supplied host, DNS, HTTP proxy or TLS termination.
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::TempDir;

fn hosts(provider: &str) -> Result<&'static [&'static str]> {
    match provider {
        "codex" => Ok(&["chatgpt.com", "auth.openai.com", "api.openai.com"]),
        "claude" => Ok(&[
            "api.anthropic.com",
            "claude.ai",
            "platform.claude.com",
            "console.anthropic.com",
        ]),
        _ => bail!("unsupported provider"),
    }
}

fn relay(unix: UnixStream, tcp: TcpStream) -> io::Result<()> {
    unix.set_read_timeout(Some(Duration::from_secs(155)))?;
    tcp.set_read_timeout(Some(Duration::from_secs(155)))?;
    unix.set_write_timeout(Some(Duration::from_secs(15)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(15)))?;
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = io::copy(&mut &tcp, &mut &unix);
            let _ = unix.shutdown(Shutdown::Both);
            let _ = tcp.shutdown(Shutdown::Both);
        });
        let _ = io::copy(&mut &unix, &mut &tcp);
        let _ = unix.shutdown(Shutdown::Both);
        let _ = tcp.shutdown(Shutdown::Both);
    });
    Ok(())
}

#[derive(Default)]
pub struct Routes {
    directory: Option<TempDir>,
    stopped: Arc<AtomicBool>,
    listeners: Vec<JoinHandle<()>>,
    pub flags: Vec<String>,
}

impl Drop for Routes {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        for listener in self.listeners.drain(..) {
            let _ = listener.join();
        }
    }
}

impl Routes {
    fn listen<S: Send + 'static>(
        &mut self,
        accept: impl Fn() -> io::Result<S> + Send + 'static,
        handle: impl Fn(S) -> io::Result<()> + Copy + Send + 'static,
    ) -> Result<()> {
        let stopped = self.stopped.clone();
        let listener = thread::Builder::new().spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                match accept() {
                    Ok(stream) => {
                        let _ = thread::Builder::new().spawn(move || {
                            let _ = handle(stream);
                        });
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => return,
                }
            }
        })?;
        self.listeners.push(listener);
        Ok(())
    }

    pub fn outbound(provider: &str) -> Result<Self> {
        let directory = tempfile::Builder::new().prefix("garden-").tempdir()?;
        let path = directory.path();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        let mut routes = Self::default();
        routes.flags.push("--mount".into());
        routes.flags.push(format!(
            "type=bind,src={},dst=/routes,readonly",
            path.display()
        ));
        for (index, &name) in hosts(provider)?.iter().enumerate() {
            let id = index + 2;
            let listener = UnixListener::bind(path.join(format!("route-{id}")))?;
            listener.set_nonblocking(true)?;
            routes.listen(
                move || listener.accept().map(|(s, _)| s),
                move |client| {
                    for destination in (name, 443).to_socket_addrs()? {
                        if let Ok(stream) =
                            TcpStream::connect_timeout(&destination, Duration::from_secs(15))
                        {
                            return relay(client, stream);
                        }
                    }
                    Err(ErrorKind::NotConnected.into())
                },
            )?;
            routes.flags.push(format!("--add-host={name}:127.0.0.{id}"));
        }
        routes.directory = Some(directory);
        Ok(routes)
    }

    pub fn loopback(provider: &str) -> Result<Self> {
        let mut routes = Self::default();
        for index in 0..hosts(provider)?.len() {
            let id = index + 2;
            let listener =
                TcpListener::bind(format!("127.0.0.{id}:443")).context("local TLS listener")?;
            listener.set_nonblocking(true)?;
            routes.listen(
                move || listener.accept().map(|(s, _)| s),
                move |client| {
                    let server =
                        UnixStream::connect(Path::new("/routes").join(format!("route-{id}")))?;
                    relay(server, client)
                },
            )?;
        }
        Ok(routes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn rejects_arbitrary_hosts_and_removes_private_sockets() -> Result<()> {
        assert!(Routes::outbound("other").is_err());
        let routes = Routes::outbound("codex")?;
        assert!(routes
            .flags
            .iter()
            .any(|f| f == "--add-host=chatgpt.com:127.0.0.2"));
        assert!(!routes.flags.join(" ").contains("anthropic"));
        let path = routes.directory.as_ref().unwrap().path().to_owned();
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o700);
        assert!(path.join("route-2").exists());
        drop(routes);
        assert!(!path.exists());
        let claude = Routes::outbound("claude")?.flags.join(" ");
        assert!(claude.contains("api.anthropic.com:127.0.0.2"));
        assert!(!claude.contains("openai") && !claude.contains("chatgpt"));
        Ok(())
    }

    #[test]
    fn transfers_opaque_bytes_bidirectionally() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut upstream = TcpStream::connect(listener.local_addr()?)?;
        let (input, _) = listener.accept()?;
        let (mut client, server) = UnixStream::pair()?;
        let thread = thread::spawn(move || relay(server, input));
        let timeout = Some(Duration::from_secs(2));
        client.set_read_timeout(timeout)?;
        upstream.set_read_timeout(timeout)?;
        client.write_all(b"target")?;
        let mut buffer = [0; 6];
        upstream.read_exact(&mut buffer)?;
        assert_eq!(buffer, *b"target");
        upstream.write_all(b"return")?;
        client.read_exact(&mut buffer)?;
        assert_eq!(buffer, *b"return");
        drop(client);
        thread.join().unwrap()?;
        Ok(())
    }
}
