//! Worker RPC over pinned TLS. The untrusted daemon reaches only a single relay or private IP.
use crate::{field, hex_id};
use anyhow::{bail, ensure, Context, Result};
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::{fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(7);

fn random_secret() -> Result<String> {
    use std::fmt::Write;
    let mut secret = String::with_capacity(64);
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    for byte in bytes {
        write!(secret, "{byte:02x}")?
    }
    Ok(secret)
}

pub fn credentials(path: &Path) -> Result<Value> {
    if !path.try_exists()? {
        let keys = json!({"credential":random_secret()?,"enrollment":random_secret()?});
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("Missing data dir")?)?;
        serde_json::to_writer(&mut tmp, &keys)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path)?;
    }
    let metadata = path.symlink_metadata()?;
    ensure!(
        metadata.is_file() && metadata.mode() & 0o077 == 0,
        "Worker key must be private"
    );
    let keys: Value = serde_json::from_slice(&fs::read(path)?)?;
    for k in ["credential", "enrollment"] {
        hex_id(field(&keys, k)?, 64)?;
    }
    ensure!(
        keys["enrollment"] != keys["credential"],
        "Distinct keys required"
    );
    Ok(keys)
}

pub fn tls_config(ca: &Path) -> Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_file_iter(ca)? {
        roots.add(cert?)?
    }
    ensure!(!roots.is_empty(), "Missing worker trust anchor");
    #[allow(
        deprecated,
        reason = "Both native worker architectures currently use the ring provider"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    Denied,
    Conflict,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Worker request refused ({self:?})")
    }
}
impl std::error::Error for Refused {}

pub struct Client {
    address: SocketAddr,
    relay: Option<PathBuf>,
    tls: Arc<ClientConfig>,
    credential: String,
}

impl Client {
    pub fn new(config: &Value, credential: &str) -> Result<Self> {
        let address = SocketAddr::new(
            field(config, "address")?.parse()?,
            config["port"]
                .as_u64()
                .context("Missing port")?
                .try_into()?,
        );
        Ok(Self {
            address,
            relay: config["relay"].as_str().map(PathBuf::from),
            tls: tls_config(Path::new(field(config, "ca")?))?,
            credential: hex_id(credential, 64)?.to_owned(),
        })
    }
    pub fn call(&self, action: &str, mut body: Value) -> Result<Value> {
        ensure!(body.is_object(), "Expected request object");
        body["action"] = json!(action);
        body["credential"] = json!(self.credential);
        let raw = serde_json::to_vec(&body)?;
        if let Some(path) = &self.relay {
            let sock = UnixStream::connect(path)?;
            sock.set_read_timeout(Some(TIMEOUT))?;
            sock.set_write_timeout(Some(TIMEOUT))?;
            self.send(sock, &raw)
        } else {
            let sock = TcpStream::connect_timeout(&self.address, TIMEOUT)?;
            sock.set_read_timeout(Some(TIMEOUT))?;
            sock.set_write_timeout(Some(TIMEOUT))?;
            self.send(sock, &raw)
        }
    }

    fn send(&self, sock: impl Read + Write, body: &[u8]) -> Result<Value> {
        let name = ServerName::from(self.address.ip());
        let client = ClientConnection::new(self.tls.clone(), name)?;
        let mut stream = StreamOwned::new(client, sock);
        write!(stream,"POST /worker HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",self.address,body.len())?;
        stream.write_all(body)?;
        stream.flush()?;
        response(BufReader::new(stream))
    }
}

fn response(mut reader: impl BufRead) -> Result<Value> {
    let mut length = None;
    let mut line = String::new();
    let mut header = reader.by_ref().take(8192);
    header.read_line(&mut line)?;
    match line.split_whitespace().nth(1) {
        Some("403") => bail!(Refused::Denied),
        Some("409") => bail!(Refused::Conflict),
        Some("200") => {}
        _ => bail!("Worker request failed"),
    }
    loop {
        line.clear();
        header.read_line(&mut line)?;
        if line == "\r\n" {
            break;
        }
        let (key, value) = line
            .split_once(':')
            .context("Invalid worker response header")?;
        ensure!(
            !key.eq_ignore_ascii_case("Transfer-Encoding"),
            "Unsupported framing"
        );
        if key.eq_ignore_ascii_case("Content-Length") {
            ensure!(length.is_none(), "Conflicting content lengths");
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let len = length.context("Missing response length")?;
    ensure!(len <= 2 * 1024 * 1024, "Oversized response");
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn persisted_keys_are_distinct_and_private() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("identity.json");
        let keys = credentials(&path)?;
        assert_eq!(keys, credentials(&path)?);
        assert_ne!(keys["credential"], keys["enrollment"]);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(credentials(&path).is_err());
        Ok(())
    }

    #[test]
    fn status_and_framing_are_bounded() -> Result<()> {
        for (code, kind) in [(403, Refused::Denied), (409, Refused::Conflict)] {
            let raw = format!("HTTP/1.1 {code}\r\n\r\n");
            assert_eq!(
                response(raw.as_bytes())
                    .unwrap_err()
                    .downcast::<Refused>()?,
                kind
            )
        }
        let parse = |s: &str| response(format!("HTTP/1.1 200 OK\r\n{s}").as_bytes());
        assert_eq!(parse("Content-Length: 4\r\n\r\nnull")?, Value::Null);
        for bad in [
            "Content-Length: 6\r\n\r\nnull",
            "Content-Length: 4194304\r\n\r\n",
            "Content-Length: 4\r\ncontent-length: 4\r\n\r\nnull",
            "Transfer-Encoding: chunked\r\n\r\n",
        ] {
            assert!(parse(bad).is_err());
        }
        Ok(())
    }
}
