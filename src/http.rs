//! Single-request HTTP/1 transport. No request-body logging or connection reuse.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

pub struct Request {
    pub method: String,
    pub path: String,
    headers: HashMap<String, String>,
    pub body: Vec<u8>,
}
impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
    pub fn operator(&self) -> bool {
        let Some(host) = self.header("host") else {
            return false;
        };
        let (name, port) = host
            .split_once(':')
            .map_or((host, None), |(n, p)| (n, Some(p)));
        matches!(name, "127.0.0.1" | "localhost")
            && port.is_none_or(|p| p.parse::<u16>().is_ok())
            && self
                .header("origin")
                .is_none_or(|origin| origin == format!("http://{host}"))
            && (self.method == "GET"
                || (self.method == "POST"
                    && self.header("x-garden") == Some("operator")
                    && self.header("content-type") == Some("application/json")))
    }
}

pub fn read(stream: &mut impl Read, limit: usize) -> Result<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "Incomplete headers");
        buffer.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        let httparse::Status::Complete(size) = request.parse(&buffer)? else {
            ensure!(buffer.len() < 16384, "Large headers");
            continue;
        };
        let mut fields = HashMap::new();
        for field in request.headers.iter() {
            let name = field.name.to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "host"
                    | "origin"
                    | "content-length"
                    | "content-type"
                    | "x-garden"
                    | "upgrade"
                    | "transfer-encoding"
            ) {
                ensure!(
                    name != "transfer-encoding"
                        && fields
                            .insert(name, std::str::from_utf8(field.value)?.to_owned())
                            .is_none(),
                    "Ambiguous header"
                );
            }
        }
        let length = fields
            .get("content-length")
            .map(|v| v.parse::<usize>())
            .transpose()?
            .unwrap_or(0);
        ensure!(
            length <= limit && buffer.len() - size <= length,
            "Invalid message size"
        );
        let mut body = buffer[size..].to_vec();
        let start = body.len();
        body.resize(length, 0);
        stream.read_exact(&mut body[start..])?;
        return Ok(Request {
            method: request.method.context("Missing method")?.into(),
            path: request.path.context("Missing path")?.into(),
            headers: fields,
            body,
        });
    }
}
pub fn headers(stream: &mut impl Write, status: u16, mime: &str, len: Option<usize>) -> Result<()> {
    let text = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        503 => "Service Unavailable",
        _ => "Bad Request",
    };
    write!(stream,"HTTP/1.1 {status} {text}\r\nConnection: close\r\nContent-Type: {mime}; charset=utf-8\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'\r\n")?;
    if let Some(size) = len {
        write!(stream, "Content-Length: {size}\r\n")?;
    }
    stream.write_all(b"\r\n")?;
    Ok(())
}
pub fn reply(stream: &mut impl Write, status: u16, v: &Value) -> Result<()> {
    let data = serde_json::to_vec(v)?;
    headers(stream, status, "application/json", Some(data.len()))?;
    stream.write_all(&data)?;
    stream.flush()?;
    Ok(())
}
pub fn error(stream: &mut impl Write, status: u16, msg: &str) -> Result<()> {
    reply(stream, status, &json!({"error":msg}))
}

pub fn local(path: &Path, timeout: u64) -> Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    let limit = Some(Duration::from_secs(timeout));
    stream.set_read_timeout(limit)?;
    stream.set_write_timeout(limit)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn post(headers: &str) -> Result<Request> {
        let body=format!("POST /api/signin HTTP/1.1\r\nHost: localhost:8123\r\nX-Garden: operator\r\nContent-Type: application/json\r\nContent-Length: 2\r\n{headers}\r\n{{}}");
        read(&mut body.as_bytes(), 4096)
    }
    #[test]
    fn rejects_smuggling_and_cross_origin_writes() -> Result<()> {
        assert!(post("Origin: http://localhost:8123\r\n")?.operator());
        assert!(!post("Origin: http://evil.example\r\n")?.operator());
        for extra in [
            "Host: evil\r\n",
            "Content-Length: 2\r\n",
            "Transfer-Encoding: chunked\r\n",
            "X-Garden: operator\r\n",
        ] {
            assert!(post(extra).is_err());
        }
        assert!(!read(
            &mut b"GET / HTTP/1.1\r\nHost: localhost.example\r\n\r\n".as_slice(),
            0
        )?
        .operator());
        assert!(read(
            &mut b"POST / HTTP/1.1\r\nContent-Length: 9999\r\n\r\n".as_slice(),
            4096
        )
        .is_err());
        let mut output = vec![];
        error(&mut output, 403, "Forbidden")?;
        assert!(String::from_utf8(output)?.contains("Cache-Control: no-store"));
        Ok(())
    }
}
