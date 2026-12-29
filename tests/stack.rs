//! Exercise the real network and persistence boundaries. No accounts, containers or model requests.
use anyhow::{ensure, Context, Result};
use garden::{journal, token};
use garden_worker::client::{Client, Refused};
use serde_json::{json, Value};
use std::{
    fs,
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(root: &Path, role: &str) -> Result<Service> {
    Ok(Service(
        Command::new(env!("CARGO_BIN_EXE_garden"))
            .env("GARDEN_HOME", root)
            .env(
                "GARDEN_REVISION",
                option_env!("GARDEN_BUILD_REVISION").unwrap_or("development"),
            )
            .arg(role)
            .spawn()?,
    ))
}
fn operator(root: &Path, path: &str, data: &Value) -> Result<Value> {
    let mut curl = Command::new("curl");
    curl.args(["-q", "-fsS", "--max-time", "3", "--unix-socket"])
        .arg(root.join("garden.sock"));
    if !data.is_null() {
        curl.args([
            "-H",
            "X-Garden: operator",
            "-H",
            "Content-Type: application/json",
            "--data",
            &data.to_string(),
        ]);
    }
    let output = curl.arg(format!("http://localhost/api/{path}")).output()?;
    ensure!(output.status.success(), "Operator call failed");
    Ok(serde_json::from_slice(&output.stdout)?)
}
fn wait_for(mut ready: impl FnMut() -> bool) -> Result<()> {
    for _ in 0..100 {
        if ready() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("Timed out")
}

fn enroll(root: &Path, cfg: &Value, arch: &str) -> Result<(Client, Value)> {
    let worker = Client::new(cfg, &token(32))?;
    let scope = json!({"arch":arch,"slots":1,"tools":["codex"],"runtime":"c".repeat(64)});
    let pulse = json!({"scope":scope,"ready":["codex"]});
    assert_eq!(
        worker
            .call("heartbeat", pulse.clone())
            .unwrap_err()
            .downcast_ref::<Refused>(),
        Some(&Refused::Denied)
    );
    let mut request = scope.clone();
    request["enrollment"] = json!(token(32));
    let code = worker.call("announce", request)?;
    let spec = operator(root, "fleet", &json!({"action":"lookup","code":code}))?;
    assert_eq!(spec["arch"], arch);
    operator(
        root,
        "fleet",
        &json!({"action":"register","name":arch,"code":code,"spec":spec,"request":token(16)}),
    )?;
    assert_eq!(worker.call("heartbeat", pulse)?, "active");
    Ok((worker, json!({"scope":scope})))
}

#[test]
fn installer_reads_the_compiled_revision_independent_of_service_settings() -> Result<()> {
    let result = Command::new(env!("CARGO_BIN_EXE_garden"))
        .env("GARDEN_REVISION", "b".repeat(40))
        .arg("revision")
        .output()?;
    assert!(result.status.success());
    assert_eq!(
        std::str::from_utf8(&result.stdout)?.trim(),
        option_env!("GARDEN_BUILD_REVISION").unwrap_or("development")
    );
    Ok(())
}

#[test]
fn private_tls_reassignment_and_fenced_completion() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = &dir.path().join("state");
    let edge = &dir.path().join("edge");
    fs::create_dir(root)?;
    fs::create_dir(edge)?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let cfg = json!({"address":"127.0.0.1","port":port,"ca":edge.join("listener.pem"),
        "projects":{"parcel":{"quota":1,"pool":"compute","profile":"a".repeat(64)}}});
    fs::write(edge.join("config.json"), cfg.to_string())?;
    ensure!(Command::new("openssl")
        .current_dir(edge)
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=test",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-keyout",
            "listener.key",
            "-out",
            "listener.pem"
        ])
        .stderr(Stdio::null())
        .status()?
        .success());
    let control = start(root, "control")?;
    let _web = start(root, "web")?;
    wait_for(|| root.join("pulse.json").exists() && root.join("garden.sock").exists())?;
    let (a, sa) = enroll(root, &cfg, "arm64")?;
    let (b, sb) = enroll(root, &cfg, "amd64")?;
    let create = json!({"action":"define","intent":"7 per item plus 3.","request":token(16)});
    let result = operator(root, "command", &create)?;
    let task = result["task"].as_str().context("Missing task")?;
    let first = a.call("claim", sa)?;
    assert_eq!(first["task"], task);
    assert!(b.call("claim", sb.clone())?.is_null());
    drop(control);
    // Advance only this disposable lease's deadline while the scheduler is stopped.
    journal::transaction(root, true, |tx| {
        tx.record(task, "expired", "fixture", json!({"expires":0}))
    })?;
    fs::remove_file(root.join("pulse.json"))?;
    let _restarted = start(root, "control")?;
    wait_for(|| root.join("pulse.json").exists())?;
    let second = b.call("claim", sb)?;
    assert_eq!(second["task"], task);
    assert_ne!(first["lease"], second["lease"]);
    let submit = |job: &Value| {
        json!({"task":task,"lease":job["lease"],"result":{"brainstorm":r#"{"unit":7,"fee":3}"#},
        "usage":{"outcome":"ok","cost":null,"session":"fixture"}})
    };
    for job in [&first, &second] {
        assert_eq!(
            a.call("submit", submit(job))
                .unwrap_err()
                .downcast_ref::<Refused>(),
            Some(&Refused::Conflict)
        );
    }
    b.call("submit", submit(&second))?;
    assert!(b.call("submit", submit(&second)).is_err());
    assert_eq!(operator(root, "command", &create)?, result);
    let state = operator(root, "state", &Value::Null)?;
    assert_eq!(state["tasks"][0]["stage"], "definition");
    assert_eq!(
        state["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "turn")
            .count(),
        1
    );
    assert!(!state.to_string().contains(&second["lease"].to_string()));
    Ok(())
}
