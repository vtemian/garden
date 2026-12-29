//! Outbound Linux worker. No database or infrastructure credentials in the daemon.
use crate::{
    assignment::{execute, INTERVAL},
    client::{credentials, Client, Refused},
    field, hex_id,
    metrics::Sampler,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

fn strings<'a>(cfg: &'a Value, key: &str) -> Result<BTreeSet<&'a str>> {
    cfg[key]
        .as_array()
        .context("Missing worker scope")?
        .iter()
        .map(|s| s.as_str().context("Invalid capability"))
        .collect()
}

fn scope(cfg: &Value) -> Result<Value> {
    ensure!(cfg!(target_os = "linux"), "Linux workers only");
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => bail!("Unsupported architecture"),
    };
    let tools = strings(cfg, "tools")?;
    let runtime = hex_id(field(cfg, "runtime")?, 64)?;
    let slots = if let Some(check) = cfg.get("zipci") {
        ensure!(
            tools == BTreeSet::from(["zipci"])
                && check["profile_id"] == runtime
                && cfg.get("brokers").is_none(),
            "Expected dedicated verification worker"
        );
        1
    } else {
        ensure!(
            !tools.is_empty() && tools.iter().all(|tool| matches!(*tool, "codex" | "claude")),
            "Expected builder capabilities"
        );
        let brokers = strings(cfg, "brokers")?;
        ensure!(
            brokers.len() == cfg["brokers"].as_array().unwrap().len(),
            "Duplicate broker socket"
        );
        brokers.len()
    };
    ensure!((1..=4).contains(&slots), "Invalid worker capacity");
    Ok(json!({"arch":arch,"slots":slots,"runtime":runtime,"tools":tools}))
}

fn ready_tools(cfg: &Value) -> Result<Vec<&str>> {
    if cfg.get("zipci").is_some() {
        return Ok(vec!["zipci"]);
    }
    let mut ready = strings(cfg, "tools")?;
    let image = format!("sha256:{}", field(cfg, "runtime")?);
    for broker in strings(cfg, "brokers")? {
        let path = Path::new(broker).with_extension("ready");
        let report = fs::File::open(path)?;
        if report.metadata()?.modified()?.elapsed()? >= Duration::from_secs(30) {
            return Ok(vec![]);
        }
        let status: Value = serde_json::from_reader(report)?;
        ready.retain(|tool| status[*tool] == image);
    }
    Ok(ready.into_iter().collect())
}

fn beat(
    scope: &Value,
    enrollment: &str,
    metrics: Value,
    ready: &[&str],
    code: &mut Option<String>,
    rpc: impl Fn(&str, Value) -> Result<Value>,
) -> Result<bool> {
    let heartbeat = json!({"scope":scope,"metrics":metrics,"ready":ready});
    match rpc("heartbeat", heartbeat) {
        Ok(status) => Ok(status == "active"),
        Err(err) if err.downcast_ref::<Refused>() == Some(&Refused::Denied) => {
            let mut request = scope.clone();
            request["enrollment"] = json!(enrollment);
            let reply = rpc("announce", request)?;
            let pending = reply.as_str().context("Missing pairing code")?;
            ensure!(
                pending.len() == 8 && pending.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid pairing code"
            );
            if code.as_deref() != Some(pending) {
                println!("Garden pairing code {pending}");
                *code = Some(pending.to_owned());
            }
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

pub fn worker() -> Result<()> {
    let cfg: Arc<Value> = Arc::new(serde_json::from_slice(&fs::read(
        std::env::var_os("GARDEN_WORKER").context("Missing GARDEN_WORKER")?,
    )?)?);
    let root = Path::new(field(&cfg, "data")?);
    let lock = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(root.join("worker.lock"))?;
    lock.try_lock().context("Worker already running")?;
    let scope = scope(&cfg)?;
    let keys = credentials(&root.join("identity.json"))?;
    let enrollment = field(&keys, "enrollment")?;
    let client = Arc::new(Client::new(&cfg, field(&keys, "credential")?)?);
    let mut sampler = Sampler::new(root)?;
    let mut code = None;
    let mut active: Vec<Option<JoinHandle<Result<()>>>> = (0..scope["slots"].as_u64().unwrap())
        .map(|_| None)
        .collect();

    let mut poll = || -> Result<()> {
        for active_job in active.iter_mut() {
            if active_job.as_ref().is_some_and(JoinHandle::is_finished) {
                active_job
                    .take()
                    .unwrap()
                    .join()
                    .map_err(|_| anyhow::anyhow!("Assignment thread interrupted"))??;
            }
        }
        let ready = ready_tools(&cfg).unwrap_or_default();
        let metrics = sampler.sample().unwrap_or(Value::Null);
        let accepting = beat(&scope, enrollment, metrics, &ready, &mut code, |a, b| {
            client.call(a, b)
        })?;
        if !accepting || ready.is_empty() {
            return Ok(());
        }
        for (slot, active_job) in active.iter_mut().enumerate() {
            if active_job.is_some() {
                continue;
            }
            let job = client.call("claim", json!({"scope":scope}))?;
            if job.is_null() {
                break;
            }
            let client = client.clone();
            let cfg = cfg.clone();
            *active_job = Some(
                thread::Builder::new()
                    .spawn(move || execute(&cfg, slot, &job, |a, b| client.call(a, b)))?,
            );
        }
        Ok(())
    };
    loop {
        if poll().is_err() {
            eprintln!("Worker polling interrupted");
        }
        thread::sleep(INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_approved_capacities_and_distinct_slots() -> Result<()> {
        let id = "a".repeat(64);
        let mut cfg = json!({"tools":["codex","claude"],"runtime":id,"brokers":["a","b"]});
        let caps = scope(&cfg)?;
        assert_eq!(caps["tools"], json!(["claude", "codex"]));
        assert_eq!(caps["slots"], 2);
        for bad in [
            json!([]),
            json!(["a", "a"]),
            json!(["a", "b", "c", "d", "e"]),
        ] {
            cfg["brokers"] = bad;
            assert!(scope(&cfg).is_err());
        }
        let mut zipci = json!({"tools":["zipci"],"runtime":id,"zipci":{"profile_id":id}});
        assert_eq!(scope(&zipci)?["slots"], 1);
        zipci["tools"] = json!(["codex", "zipci"]);
        assert!(scope(&zipci).is_err());
        Ok(())
    }

    #[test]
    fn fresh_authenticated_tools_across_every_slot() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("build.sock");
        let other = dir.path().join("second.sock");
        let cfg = json!({"tools":["codex","claude"],"runtime":"abc","brokers":[path,other]});
        let status = path.with_extension("ready");
        fs::write(
            &status,
            r#"{"codex":"sha256:abc","claude":"sha256:def","other":"sha256:abc"}"#,
        )?;
        assert!(ready_tools(&cfg).is_err());
        fs::write(
            other.with_extension("ready"),
            r#"{"codex":"sha256:abc","claude":"sha256:abc"}"#,
        )?;
        assert_eq!(ready_tools(&cfg)?, ["codex"]);
        fs::File::open(&status)?.set_modified(std::time::UNIX_EPOCH)?;
        assert!(ready_tools(&cfg)?.is_empty());
        fs::write(status, "bad")?;
        assert!(ready_tools(&cfg).is_err());
        Ok(())
    }

    #[test]
    fn enroll_only_when_denied_and_wait_while_draining() -> Result<()> {
        let mut code = None;
        let scope = json!({"tools":["codex"]});
        let accepted = beat(
            &scope,
            "private",
            Value::Null,
            &[],
            &mut code,
            |action, body| {
                if action == "heartbeat" {
                    assert!(body.get("enrollment").is_none());
                    bail!(Refused::Denied)
                }
                assert_eq!(action, "announce");
                assert_eq!(body["enrollment"], "private");
                Ok(json!("ABCD1234"))
            },
        )?;
        assert!(!accepted);
        assert!(code.is_some());
        for status in ["active", "draining"] {
            let accepted = beat(&scope, "private", Value::Null, &[], &mut code, |_, _| {
                Ok(json!(status))
            })?;
            assert_eq!(accepted, status == "active");
        }
        Ok(())
    }
}
