//! Worker RPCs use a separate TLS listener on the private overlay.
use crate::{
    channel,
    control::{self, Control},
    http,
};
use anyhow::Result;
use rustls::{ServerConnection, StreamOwned};
use serde_json::Value;
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};

fn request(control: &Control, stream: &mut (impl Read + Write)) -> Result<()> {
    let Ok(req) = http::read(stream, 65536) else {
        return http::error(stream, 400, "Invalid request");
    };
    let Ok(body @ Value::Object(_)) = serde_json::from_slice(&req.body) else {
        return http::error(stream, 400, "Invalid command");
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/broker") if req.header("upgrade") == Some("garden-signin") => {
            channel::accept(&control.root, stream, &body)
        }
        ("POST", "/worker") => match control.rpc(&body) {
            Ok(data) => http::reply(stream, 200, &data),
            Err(e) if e.to_string() == "Denied" => {
                http::error(stream, 403, "Worker not authorized")
            }
            Err(e) if e.is::<rusqlite::Error>() || e.is::<std::io::Error>() => {
                http::error(stream, 503, "Service unavailable")
            }
            Err(_) => http::error(stream, 409, "Request rejected"),
        },
        _ => http::error(stream, 404, "Unknown route"),
    }
}

pub fn run(root: &Path) -> Result<()> {
    let _lock = garden_execution::docker::lock(&root.join("supervisor.lock"))?;
    let config = control::config(root)?;
    let address = channel::address(&config)?;
    let tls = channel::server(&root.join("../edge"))?;
    let listener = TcpListener::bind(address)?;
    let app = Arc::new(Control::open(root, config["projects"].clone())?);
    app.tick()?;
    let supervisor = app.clone();
    let tick = thread::Builder::new().spawn(move || -> Result<()> {
        loop {
            thread::sleep(Duration::from_secs(1));
            supervisor.tick()?;
        }
    })?;
    listener.set_nonblocking(true)?;
    while !tick.is_finished() {
        match listener.accept() {
            Ok((socket, _)) => {
                let timeout = Some(Duration::from_secs(8));
                socket.set_read_timeout(timeout)?;
                socket.set_write_timeout(timeout)?;
                let conn = ServerConnection::new(tls.clone())?;
                let control = app.clone();
                // Reserve tasks for the scheduler and Git even if connections stall.
                if Arc::strong_count(&app) > 66 {
                    continue;
                }
                let _ = thread::Builder::new().spawn(move || {
                    let mut stream = StreamOwned::new(conn, socket);
                    let _ = request(&control, &mut stream);
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    tick.join().expect("Supervisor terminated")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Cursor};
    #[test]
    fn new_worker_receives_enrollment_signal_and_no_echo() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = &dir.path().join("state");
        fs::create_dir(root)?;
        let app = Control::open(
            root,
            json!({"parcel":{"quota":1,"profile":"f".repeat(64),"pool":"compute"}}),
        )?;
        let body = json!({"action":"heartbeat","credential":"d".repeat(64)}).to_string();
        let data = format!(
            "POST /worker HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut io = Cursor::new(data.clone().into_bytes());
        request(&app, &mut io)?;
        let reply = std::str::from_utf8(&io.get_ref()[data.len()..])?;
        assert!(reply.starts_with("HTTP/1.1 403"));
        assert!(!reply.contains(&"d".repeat(64)));
        Ok(())
    }
}
