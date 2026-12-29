//! Pairing grants exactly one reviewed role and runtime.
use crate::{is_hex, now, string, token};
use anyhow::{ensure, Context, Result};
use indexmap::IndexMap;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub type Fleet = IndexMap<String, Value>;
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS pairing (
        code TEXT PRIMARY KEY, enrollment TEXT UNIQUE, identity TEXT UNIQUE, expires REAL, spec TEXT);
        CREATE TABLE IF NOT EXISTS fleet_events (
        seq INTEGER PRIMARY KEY, worker TEXT NOT NULL, action TEXT, at REAL, data TEXT);
        CREATE TABLE IF NOT EXISTS pulses (
        worker TEXT PRIMARY KEY, at REAL NOT NULL, metrics TEXT, ready TEXT);
        CREATE TABLE IF NOT EXISTS signing_out (
        worker TEXT, tool TEXT, until REAL, PRIMARY KEY(worker, tool));
        CREATE TABLE IF NOT EXISTS fleet_commands (
        request TEXT PRIMARY KEY, body TEXT NOT NULL, worker TEXT NOT NULL);")?;
    for field in ["metrics", "ready"] {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('pulses') WHERE name=?)",
            [field],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute(&format!("ALTER TABLE pulses ADD COLUMN {field} TEXT"), [])?;
        }
    }
    Ok(())
}

pub fn load(db: &Connection) -> Result<Fleet> {
    let mut fleet = Fleet::new();
    let mut statement = db.prepare("SELECT worker,data FROM fleet_events ORDER BY seq")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let changes =
            serde_json::from_str::<serde_json::Map<String, Value>>(&row.get::<_, String>(1)?)?;
        fleet
            .entry(id.clone())
            .or_insert_with(|| json!({"id":id}))
            .as_object_mut()
            .unwrap()
            .extend(changes);
    }
    Ok(fleet)
}
pub fn digest(secret: &str) -> Result<String> {
    ensure!(is_hex(secret, 64), "Invalid credential");
    Ok(hex::encode(Sha256::digest(secret.as_bytes())))
}
pub fn authenticate<'a>(fleet: &'a Fleet, secret: &str) -> Result<&'a Value> {
    let key = digest(secret)?;
    fleet
        .values()
        .find(|w| {
            w["status"] != "revoked"
                && w["identity"]
                    .as_str()
                    .is_some_and(|id| bool::from(key.as_bytes().ct_eq(id.as_bytes())))
        })
        .context("Worker is not registered")
}

pub fn announce(db: &Connection, cmd: &Value) -> Result<Value> {
    let enrollment = digest(string(cmd, "enrollment")?)?;
    let identity = digest(string(cmd, "credential")?)?;
    ensure!(enrollment != identity, "Credentials must differ");
    let mut tools: Vec<String> = serde_json::from_value(cmd["tools"].clone())?;
    tools.sort();
    tools.dedup();
    let role = if tools == ["zipci"] {
        "verify"
    } else {
        ensure!(
            !tools.is_empty()
                && tools
                    .iter()
                    .all(|t| matches!(t.as_str(), "codex" | "claude")),
            "Invalid scope"
        );
        "build"
    };
    ensure!(
        matches!(string(cmd, "arch")?, "amd64" | "arm64")
            && matches!(cmd["slots"].as_u64(), Some(1..=4))
            && is_hex(string(cmd, "runtime")?, 64),
        "Invalid Linux capabilities"
    );
    let spec = json!({"arch":cmd["arch"],"tools":tools,"role":role,"slots":cmd["slots"],"runtime":cmd["runtime"]});
    ensure!(
        !load(db)?
            .values()
            .any(|w| w["identity"] == identity || w["enrollment"] == enrollment),
        "Enrollment already used"
    );
    db.execute("DELETE FROM pairing WHERE expires<=?", [now()])?;
    if let Some((code, id, s)) = db
        .query_row(
            "SELECT code,identity,spec FROM pairing WHERE enrollment=?",
            [&enrollment],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    {
        ensure!(
            id == identity && serde_json::from_str::<Value>(&s)? == spec,
            "Enrollment changed"
        );
        return Ok(json!(code));
    }
    ensure!(
        db.query_row("SELECT COUNT(*) FROM pairing", [], |r| r.get::<_, i64>(0))? < 64,
        "Pairing queue full"
    );
    let code = token(4).to_uppercase();
    db.execute(
        "INSERT INTO pairing(code,enrollment,identity,expires,spec) VALUES(?,?,?,?,?)",
        params![code, enrollment, identity, now() + 600., spec.to_string()],
    )?;
    Ok(json!(code))
}

pub fn lookup(db: &Connection, code: &str) -> Result<Value> {
    let s: String = db
        .query_row(
            "SELECT spec FROM pairing WHERE code=? AND expires>?",
            params![code, now()],
            |r| r.get(0),
        )
        .optional()?
        .context("Unknown or expired pairing code")?;
    Ok(serde_json::from_str(&s)?)
}

pub fn record(db: &Connection, id: &str, action: &str, patch: Value) -> Result<()> {
    db.execute(
        "INSERT INTO fleet_events(worker,action,at,data) VALUES(?,?,?,?)",
        params![id, action, now(), patch.to_string()],
    )?;
    Ok(())
}

pub fn register(db: &Connection, cmd: &Value, profile: &Value) -> Result<String> {
    let name = string(cmd, "name")?;
    let code = string(cmd, "code")?;
    ensure!(
        (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "Invalid worker name"
    );
    let mut spec = lookup(db, code)?;
    ensure!(
        spec == cmd["spec"],
        "Review advertised capabilities before pairing"
    );
    if spec["role"] == "verify" {
        ensure!(
            spec["runtime"] == *profile && spec["arch"] == "amd64",
            "Unrecognized verification profile"
        );
    }
    let fleet = load(db)?;
    let names: Vec<_> = fleet
        .values()
        .filter(|w| {
            w["status"] != "revoked"
                && w["name"]
                    .as_str()
                    .is_some_and(|n| name.eq_ignore_ascii_case(n))
        })
        .collect();
    let mut status = json!("active");
    let cohost = cmd["cohost"].as_str();
    if let Some(peer) = cohost {
        ensure!(names.len() == 1, "Expected one approved zone");
        let p = names[0];
        ensure!(
            p["id"] == peer
                && p["name"] == name
                && p["role"] != spec["role"]
                && p["arch"] == spec["arch"]
                && p["pool"] == "compute"
                && p["project"] == "parcel",
            "Mismatched zone"
        );
        status = p["status"].clone();
    } else {
        ensure!(names.is_empty(), "Worker name already in use");
    }
    let (enrollment, identity): (String, String) = db.query_row(
        "SELECT enrollment,identity FROM pairing WHERE code=?",
        [code],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let id = token(12);
    let build = spec["role"] == "build";
    spec["project"] = json!("parcel");
    spec["pool"] = json!("compute");
    spec["status"] = status;
    spec["name"] = json!(name);
    spec["identity"] = json!(identity);
    spec["enrollment"] = json!(enrollment);
    record(db, &id, "register", spec)?;
    if let Some(peer) = cohost {
        let (builder, verifier) = if build {
            (id.as_str(), peer)
        } else {
            (peer, id.as_str())
        };
        record(db, builder, "cohost", json!({"verifier":verifier}))?;
    }
    db.execute("DELETE FROM pairing WHERE code=?", [code])?;
    Ok(id)
}

#[cfg(test)]
pub fn fixture(db: &Connection, i: u8, agent: &str) -> Result<(String, String)> {
    let key = format!("{:064x}", i);
    let cmd = json!({"enrollment":format!("{:064x}",i+100),"credential":key,"tools":[agent],"slots":1,"arch":"amd64","runtime":"f".repeat(64)});
    let code = announce(db, &cmd)?;
    assert_eq!(announce(db, &cmd)?, code);
    let spec = lookup(db, code.as_str().unwrap())?;
    let register_cmd = json!({"name":format!("w{i}"),"code":code,"spec":spec});
    let id = register(db, &register_cmd, &json!("f".repeat(64)))?;
    assert!(announce(db, &cmd).is_err());
    Ok((id, key))
}
#[test]
fn pairing_binds_exact_capabilities() -> Result<()> {
    let db = Connection::open_in_memory()?;
    init(&db)?;
    let (id, secret) = fixture(&db, 1, "codex")?;
    assert_eq!(authenticate(&load(&db)?, &secret)?["id"], id);
    assert!(fixture(&db, 2, "bad").is_err());
    assert!(announce(&db,&json!({"enrollment":token(32),"credential":token(32),"tools":["zipci","codex"],"slots":1,"arch":"amd64","runtime":token(32)})).is_err());
    record(&db, &id, "revoke", json!({"status":"revoked"}))?;
    assert!(authenticate(&load(&db)?, &secret).is_err());
    Ok(())
}
