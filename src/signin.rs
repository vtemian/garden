//! Sign-in requests never become journal events. Only the logout scheduling fence persists.
use crate::{http, is_hex, journal::Journal, presence, string};
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
};

pub fn pin(root: &Path, id: &str) -> Option<String> {
    if !is_hex(id, 24) {
        return None;
    }
    let s = fs::read_to_string(root.parent()?.join("edge/brokers").join(id)).ok()?;
    is_hex(s.trim(), 64).then(|| s.trim().to_owned())
}
pub fn address(root: &Path, id: &str, key: &str) -> PathBuf {
    let hash = hex::encode(Sha256::digest(format!("{id}{key}")));
    root.join("s").join(&hash[..32])
}
pub fn route(root: &Path, id: &str) -> Option<PathBuf> {
    let path = if let Some(key) = pin(root, id) {
        let path = address(root, id, &key);
        let age = fs::metadata(path.with_extension("lock"))
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        if age.as_secs() >= 10 {
            return None;
        }
        path
    } else {
        let runner = root.parent()?.join("runner");
        if runner.join("signin.key").exists()
            || fs::read_to_string(runner.join("signin.worker"))
                .ok()?
                .trim()
                != id
        {
            return None;
        }
        runner.join("signin.sock")
    };
    fs::metadata(&path)
        .ok()?
        .file_type()
        .is_socket()
        .then_some(path)
}

pub fn send(stream: &mut impl Write, body: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(body)?;
    ensure!(bytes.len() < 4096, "Frame too long");
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    stream.flush()?;
    Ok(())
}
pub fn read(stream: &mut impl BufRead) -> Result<Value> {
    let mut line = Vec::new();
    stream.take(4096).read_until(b'\n', &mut line)?;
    ensure!(line.last() == Some(&b'\n'), "Expected frame");
    Ok(serde_json::from_slice(&line)?)
}
pub fn checked(provider: &str, reply: &Value) -> Result<Value> {
    let state = string(reply, "state")?;
    if matches!(
        state,
        "starting" | "busy" | "checking" | "cancelled" | "failed" | "success"
    ) {
        return Ok(json!({"state":state}));
    }
    ensure!(state == "waiting", "Invalid challenge");
    let url = string(reply, "url")?;
    if provider == "codex" {
        let code = string(reply, "code")?;
        ensure!(
            url == "https://auth.openai.com/codex/device"
                && Regex::new("^[A-Z0-9]{4,6}-[A-Z0-9]{4,6}$")?.is_match(code),
            "Invalid device challenge"
        );
        return Ok(json!({"state":state,"url":url,"code":code}));
    }
    ensure!(
        provider == "claude"
            && Regex::new(r"^https://claude\.ai/oauth/authorize\?[a-zA-Z0-9._~%&=+/-]{10,3072}$")?
                .is_match(url),
        "Invalid sign-in URL"
    );
    Ok(json!({"state":state,"url":url}))
}

pub fn dispatch(root: &Path, tx: &Journal, cmd: &Value) -> Result<Value> {
    let action = string(cmd, "action")?;
    let id = string(cmd, "worker")?;
    let agent = string(cmd, "provider")?;
    let token = string(cmd, "token")?;
    let code = if cmd.get("code").is_some() {
        string(cmd, "code")?
    } else {
        ""
    };
    ensure!(
        matches!(action, "login" | "logout" | "poll" | "cancel" | "respond")
            && is_hex(token, 32)
            && (code.is_empty()
                || action == "respond"
                    && agent == "claude"
                    && Regex::new("^[a-zA-Z0-9._~%#+/=-]{8,1024}$")?.is_match(code)),
        "Invalid sign-in request"
    );
    let fleet = presence::public(&tx.db)?;
    let w = fleet.get(id).context("Unknown worker")?;
    ensure!(
        w["role"] == "build"
            && w["online"] == true
            && w["tools"]
                .as_array()
                .is_some_and(|tools| tools.contains(&json!(agent))),
        "Sign-in unavailable for this worker"
    );
    if action == "logout" {
        ensure!(
            !tx.tasks
                .values()
                .any(|j| j["stage"] == "working" && j["worker"] == id && j["provider"] == agent),
            "Wait for this agent to finish before signing out."
        );
    }
    let path = route(root, id).context("Sign-in unavailable for this worker")?;
    let mut socket = http::local(&path, 2).context("Sign-in service unavailable")?;
    let message = json!({"worker":id,"provider":agent,"action":action,"runtime":w["runtime"],"token":token,"code":code});
    let result = send(&mut socket, &message)
        .and_then(|_| read(&mut BufReader::new(socket)))
        .and_then(|r| checked(agent, &r));
    if action == "logout" && !result.as_ref().is_ok_and(|r| r["state"] != "starting") {
        presence::signing_out(&tx.db, id, agent)?;
    }
    Ok(result.unwrap_or_else(|_| json!({"state":"failed"})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fleet, journal, token};
    use std::os::unix::net::UnixListener;
    #[test]
    fn restrict_challenges_and_reject_truncated_frames() -> Result<()> {
        for url in [
            "https://example.org",
            "https://claude.ai.evil/oauth/authorize?code=secret",
        ] {
            assert!(checked("claude", &json!({"state":"waiting","url":url})).is_err());
        }
        let code = json!({"state":"waiting","url":"https://auth.openai.com/codex/device","code":"ABCD-ABCDE"});
        let mut extra = code.clone();
        extra["secret"] = json!("private");
        assert_eq!(checked("codex", &extra)?, code);
        assert!(read(&mut b"{}".as_slice()).is_err());
        Ok(())
    }

    #[test]
    fn lost_logout_is_fenced_and_never_logged() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = &dir.path().join("state");
        fs::create_dir(root)?;
        fs::create_dir(root.join("s"))?;
        let bindings = dir.path().join("edge/brokers");
        fs::create_dir_all(&bindings)?;
        let db = journal::connect(root, true)?;
        fleet::init(&db)?;
        let (id, _) = fleet::fixture(&db, 1, "codex")?;
        presence::heartbeat(&db, &fleet::load(&db)?[&id], None, &json!(["codex"]))?;
        let key = token(32);
        fs::write(bindings.join(&id), &key)?;
        let path = address(root, &id, &key);
        fs::write(path.with_extension("lock"), "")?;
        let sock = UnixListener::bind(path)?;
        let thread = std::thread::spawn(move || {
            let (client, _) = sock.accept().unwrap();
            read(&mut BufReader::new(client)).unwrap()
        });
        let cmd = json!({"action":"logout","provider":"codex","worker":id,"token":token(16)});
        journal::transaction(root, true, |tx| {
            assert_eq!(dispatch(root, tx, &cmd)?["state"], "failed");
            assert!(tx.tasks.is_empty());
            Ok(())
        })?;
        assert_eq!(thread.join().unwrap()["worker"], id);
        assert_eq!(presence::public(&db)?[&id]["ready"], json!([]));
        fs::write(bindings.join(&id), token(32))?;
        assert!(route(root, &id).is_none());
        Ok(())
    }
}
