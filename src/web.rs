//! Single-operator HTTP served exclusively on a private Unix socket.
use crate::{commands, control, fleet, http, journal, presence, queries, scheduler, signin};
use anyhow::Result;
use garden_worker::Repository;
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

fn snapshot(root: &Path) -> Result<Value> {
    journal::transaction(root, false, |tx| {
        let mut data = queries::status(root)?;
        data["tasks"] = Value::Array(tx.tasks.values().cloned().map(queries::visible).collect());
        let mut events = journal::events(&tx.db, 0, None, -1)?;
        for event in &mut events {
            event["data"] = queries::visible(event["data"].take());
        }
        data["events"] = Value::Array(events);
        let repo = Repository {
            path: root.join("parcel.git"),
        };
        data["project"] = json!({"name":"Parcel","branch":"main","head":repo.head()?});
        Ok(data)
    })
}
fn events(root: &Path, s: &mut impl Write) -> Result<()> {
    http::headers(s, 200, "text/event-stream", None)?;
    let mut previous = Value::Null;
    loop {
        let data = snapshot(root)?;
        let marker = json!([
            data["events"].as_array().unwrap().len(),
            data["online"],
            data["worker"]["at"],
            data["project"]["head"]
        ]);
        if marker != previous {
            writeln!(s, "data: {data}\n")?;
            previous = marker;
        } else {
            s.write_all(b": keepalive\n\n")?;
        }
        s.flush()?;
        thread::sleep(Duration::from_secs(1));
    }
}
fn asset(path: &str) -> Option<(PathBuf, &'static str)> {
    let base = Path::new("garden/static");
    Some(match path {
        "/" => (base.join("index.html"), "text/html"),
        "/style.css" | "/agents.css" | "/compute.css" | "/definition.css" | "/goal.css"
        | "/timeline.css" => (base.join(&path[1..]), "text/css"),
        "/app.js" | "/agents.js" | "/compute.js" | "/definition.js" | "/goal.js"
        | "/history.js" | "/navigation.js" | "/signin.js" | "/timeline.js" | "/ui.js" => {
            let dist = std::env::var_os("GARDEN_DIST").unwrap_or_else(|| "dist".into());
            (Path::new(&dist).join(&path[1..]), "text/javascript")
        }
        _ => return None,
    })
}
fn route(root: &Path, req: &http::Request, s: &mut impl Write) -> Result<()> {
    if !req.operator() {
        return http::error(s, 403, "Use the private SSH forward");
    }
    let path = req.path.as_str();
    let result = if req.method == "POST" {
        if !matches!(path, "/api/command" | "/api/signin" | "/api/fleet") {
            return http::error(s, 404, "Unknown route");
        }
        let Ok(cmd @ Value::Object(_)) = serde_json::from_slice(&req.body) else {
            return http::error(s, 400, "Invalid command");
        };
        let valid = match path {
            "/api/signin" => ["worker", "provider", "token", "action"]
                .iter()
                .all(|key| cmd[*key].is_string()),
            "/api/command" => {
                matches!(
                    cmd["action"].as_str(),
                    Some(
                        "define"
                            | "start"
                            | "approve"
                            | "answer"
                            | "reject"
                            | "cancel"
                            | "retry"
                            | "refine"
                            | "confirm"
                    )
                ) && !cmd.as_object().unwrap().contains_key("actor")
            }
            _ => cmd["action"].is_string(),
        };
        if !valid {
            return http::error(s, 400, "Invalid command");
        }
        journal::transaction(root, true, |tx| match path {
            "/api/command" => commands::command(tx, &cmd),
            "/api/signin" => signin::dispatch(root, tx, &cmd),
            _ => {
                let profile = if cmd["action"] == "register" && cmd["spec"]["role"] == "verify" {
                    control::config(root)?["projects"]["parcel"]["profile"].clone()
                } else {
                    Value::Null
                };
                let response = presence::manage(&tx.db, &cmd, &profile)?;
                scheduler::reap(tx, &fleet::load(&tx.db)?)?;
                Ok(response)
            }
        })
    } else {
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        let Ok(params) = queries::query(query) else {
            return http::error(s, 400, "Invalid filters");
        };
        match route {
            "/api/status" => queries::status(root),
            "/api/state" => snapshot(root),
            "/api/events" => return events(root, s),
            "/api/compute" => journal::transaction(root, false, |tx| queries::compute(root, tx)),
            "/api/goals" => journal::transaction(root, false, |tx| queries::goals(tx, &params)),
            "/api/changes" => queries::changes(root, &params),
            _ => {
                let Some((file, mime)) = asset(route) else {
                    return http::error(s, 404, "Unknown route");
                };
                let Ok(data) = fs::read(file) else {
                    return http::error(s, 404, "Missing asset");
                };
                http::headers(s, 200, mime, Some(data.len()))?;
                s.write_all(&data)?;
                return Ok(());
            }
        }
    };
    match result {
        Ok(data) => http::reply(s, 200, &data),
        Err(e) if e.is::<rusqlite::Error>() || e.is::<std::io::Error>() => http::error(
            s,
            503,
            "Service unavailable. Retry with the same request ID.",
        ),
        Err(_) if req.method == "GET" => http::error(s, 400, "Invalid filters"),
        Err(e) => {
            // Only return literal validation messages, never submitted values or internal errors.
            let message = e
                .downcast_ref::<&'static str>()
                .copied()
                .unwrap_or("Command rejected. Refresh and retry.");
            http::error(s, 409, message)
        }
    }
}
fn serve(root: &Path, mut socket: UnixStream) -> Result<()> {
    let timeout = Some(Duration::from_secs(10));
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    match http::read(&mut socket, 4096) {
        Ok(request) => route(root, &request, &mut socket),
        Err(_) => http::error(&mut socket, 400, "Invalid request"),
    }
}
pub fn run(root: &Path) -> Result<()> {
    let lock = File::options()
        .create(true)
        .append(true)
        .open(root.join("web.lock"))?;
    lock.try_lock()?;
    let path = root.join("garden.sock");
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    for socket in listener.incoming() {
        let socket = socket?;
        let root = root.to_owned();
        thread::Builder::new().spawn(move || {
            let _ = serve(&root, socket);
        })?;
    }
    Ok(())
}

#[test]
fn operator_reads_state_but_never_leases_or_arbitrary_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let get = |url: &str| -> Result<String> {
        let req = format!("GET {url} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let mut out = vec![];
        route(root, &http::read(&mut req.as_bytes(), 0)?, &mut out)?;
        Ok(String::from_utf8(out)?)
    };
    assert!(get("/api/state")?.starts_with("HTTP/1.1 503"));
    let c = control::Control::open(
        root,
        json!({"parcel":{"quota":1,"profile":"f".repeat(64),"pool":"compute"}}),
    )?;
    c.tick()?;
    journal::transaction(root, true, |tx| {
        tx.record(
            "test",
            "claim",
            "host",
            json!({"lease":"hidden","stage":"working"}),
        )
    })?;
    let state = get("/api/state")?;
    assert!(state.contains("working") && !state.contains("hidden"));
    assert!(get("/api/changes?since=-1")?.starts_with("HTTP/1.1 400"));
    assert!(get("/../Cargo.toml")?.starts_with("HTTP/1.1 404"));
    assert!(get("/")?.contains("app.js"));
    let status = get("/api/status")?;
    assert!(status.contains("revision") && !status.contains("working"));
    for (path, body) in [
        ("signin", r#"{"action":"arbitrary"}"#),
        ("command", r#"{"action":"landed"}"#),
        ("command", r#"{"action":"start","actor":"operator"}"#),
    ] {
        let req=format!("POST /api/{path} HTTP/1.1\r\nHost: localhost\r\nX-Garden: operator\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len());
        let mut out = vec![];
        route(root, &http::read(&mut req.as_bytes(), 4096)?, &mut out)?;
        assert!(out.starts_with(b"HTTP/1.1 400"));
    }
    Ok(())
}
