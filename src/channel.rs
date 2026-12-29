//! The trusted broker opens an outbound TLS channel. No CLI profiles are mounted in workers.
use crate::{
    fleet, http, journal,
    signin::{self, read, send},
    string,
};
use anyhow::{ensure, Context, Result};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ClientConnection, ServerConfig, StreamOwned,
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, SystemTime},
};
use subtle::ConstantTimeEq;

pub fn server(edge: &Path) -> Result<Arc<ServerConfig>> {
    let certs =
        CertificateDer::pem_file_iter(edge.join("listener.pem"))?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(edge.join("listener.key"))?;
    #[allow(deprecated, reason = "Use ring on both supported architectures")]
    let provider = rustls::crypto::ring::default_provider();
    Ok(Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(certs, key)?,
    ))
}

pub fn client(address: SocketAddr, ca: &Path) -> Result<StreamOwned<ClientConnection, TcpStream>> {
    let limit = Duration::from_secs(9);
    let tcp = TcpStream::connect_timeout(&address, limit)?;
    tcp.set_read_timeout(Some(limit))?;
    tcp.set_write_timeout(Some(limit))?;
    Ok(StreamOwned::new(
        ClientConnection::new(garden_worker::tls_config(ca)?, address.ip().into())?,
        tcp,
    ))
}

pub fn address(config: &Value) -> Result<SocketAddr> {
    let addr = SocketAddr::new(
        string(config, "address")?.parse()?,
        config["port"]
            .as_u64()
            .context("Missing port")?
            .try_into()?,
    );
    let overlay = match addr.ip() {
        std::net::IpAddr::V4(ip) => u32::from(ip) >> 22 == 0x64400000 >> 22,
        _ => false,
    };
    ensure!(
        overlay || addr.ip().is_loopback(),
        "Private overlay address required"
    );
    Ok(addr)
}

fn connect(root: &Path) -> Result<()> {
    let config = serde_json::from_slice(&fs::read(root.join("worker.json"))?)?;
    let addr = address(&config)?;
    let path = root.join("signin.key");
    ensure!(
        path.symlink_metadata()?.mode() & 0o077 == 0,
        "Broker key must be private"
    );
    let worker = fs::read_to_string(root.join("signin.worker"))?;
    let body =
        json!({"worker":worker.trim(),"credential":fs::read_to_string(path)?.trim()}).to_string();
    let mut tls = client(addr, &root.join("ca.pem"))?;
    write!(tls,"POST /broker HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: garden-signin\r\nContent-Length: {}\r\n\r\n{body}",body.len())?;
    tls.flush()?;
    let mut stream = BufReader::new(tls);
    let mut status = String::new();
    stream.by_ref().take(256).read_line(&mut status)?;
    ensure!(
        status.split_ascii_whitespace().nth(1) == Some("101"),
        "Broker refused"
    );
    let mut upgrade = false;
    for _ in 0..32 {
        let mut line = String::new();
        stream.by_ref().take(512).read_line(&mut line)?;
        if line == "\r\n" {
            break;
        }
        if line.trim() == "Upgrade: garden-signin" {
            upgrade = true
        }
    }
    ensure!(upgrade, "No broker upgrade");
    loop {
        let cmd = read(&mut stream)?;
        let reply = if cmd == json!({}) {
            json!({})
        } else {
            ensure!(cmd["worker"] == worker.trim(), "Incorrect broker");
            let mut socket = http::local(&root.join("signin.sock"), 2)?;
            send(&mut socket, &cmd)?;
            read(&mut BufReader::new(socket))?
        };
        send(stream.get_mut(), &reply)?;
    }
}
pub fn maintain(root: PathBuf) {
    loop {
        let _ = connect(&root);
        thread::sleep(Duration::from_secs(3));
    }
}

fn readable(fd: &impl std::os::fd::AsFd, seconds: i64) -> Result<bool> {
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    Ok(poll(
        &mut fds,
        Some(&Timespec {
            tv_sec: seconds,
            tv_nsec: 0,
        }),
    )? > 0)
}
struct Bound(PathBuf);
impl Drop for Bound {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn authorized(root: &Path, id: &str, key: &str) -> Result<String> {
    let pin = signin::pin(root, id).context("No broker binding")?;
    ensure!(
        bool::from(pin.as_bytes().ct_eq(fleet::digest(key)?.as_bytes())),
        "Invalid broker key"
    );
    let db = journal::connect(root, false)?;
    ensure!(
        fleet::load(&db)?
            .get(id)
            .is_some_and(|w| w["role"] == "build" && w["status"] != "revoked"),
        "Unregistered broker"
    );
    Ok(pin)
}
pub fn accept(root: &Path, stream: &mut (impl Read + Write), body: &Value) -> Result<()> {
    let id = string(body, "worker")?;
    let Ok(pin) = authorized(root, id, string(body, "credential")?) else {
        return http::error(stream, 403, "Unpaired broker");
    };
    let path = signin::address(root, id, &pin);
    fs::create_dir_all(root.join("s"))?;
    let lock = File::options()
        .create(true)
        .append(true)
        .open(path.with_extension("lock"))?;
    if lock.try_lock().is_err() {
        return http::error(stream, 409, "Broker already connected");
    }
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    let _bound = Bound(path.clone());
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    stream.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: garden-signin\r\n\r\n")?;
    stream.flush()?;
    let mut channel = BufReader::new(stream);
    while signin::pin(root, id).as_deref() == Some(&pin) {
        lock.set_modified(SystemTime::now())?;
        if !readable(&listener, 3)? {
            send(channel.get_mut(), &json!({}))?;
            ensure!(read(&mut channel)? == json!({}), "Heartbeat failed");
            continue;
        }
        let (mut client, _) = listener.accept()?;
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        client.set_write_timeout(Some(Duration::from_secs(2)))?;
        let cmd = read(&mut BufReader::new(&client))?;
        ensure!(
            cmd["worker"] == id && signin::pin(root, id).as_deref() == Some(&pin),
            "Stale binding"
        );
        if readable(&client, 0)? {
            continue;
        }
        send(channel.get_mut(), &cmd)?;
        let reply = signin::checked(string(&cmd, "provider")?, &read(&mut channel)?)?;
        send(&mut client, &reply)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn broker_secrets_are_independent_from_daemon_and_other_workers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = &dir.path().join("state");
        let pins = dir.path().join("edge/brokers");
        fs::create_dir(root)?;
        fs::create_dir_all(&pins)?;
        let db = journal::connect(root, true)?;
        fleet::init(&db)?;
        let (id, cred) = fleet::fixture(&db, 1, "codex")?;
        let (other, _) = fleet::fixture(&db, 2, "zipci")?;
        let key = crate::token(32);
        for worker in [&id, &other] {
            fs::write(pins.join(worker), fleet::digest(&key)?)?;
        }
        assert!(authorized(root, &id, &cred).is_err());
        assert!(authorized(root, &other, &key).is_err());
        assert!(authorized(root, &id, &key).is_ok());
        fleet::record(&db, &id, "revoke", json!({"status":"revoked"}))?;
        assert!(authorized(root, &id, &key).is_err());
        for ip in ["0.0.0.0", "1.2.3.4", "100.128.1.1"] {
            assert!(address(&json!({"address":ip,"port":443})).is_err());
        }
        assert!(address(&json!({"address":"100.64.0.2","port":9447})).is_ok());
        Ok(())
    }
}
