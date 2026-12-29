//! Worker availability and operator commands, independent of the task lease lifecycle.
use crate::{
    fleet::{self, Fleet},
    journal, now, string,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub fn signing_out(db: &Connection, worker: &str, provider: &str) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO signing_out VALUES(?,?,?)",
        params![worker, provider, now() + 300.],
    )?;
    Ok(())
}
pub fn heartbeat(
    db: &Connection,
    worker: &Value,
    sample: Option<String>,
    ready: &Value,
) -> Result<()> {
    let id = string(worker, "id")?;
    let tools = worker["tools"].as_array().context("Unknown tools")?;
    let mut available = if ready.is_null() {
        if worker["role"] == "verify" {
            vec!["zipci".to_owned()]
        } else {
            vec![]
        }
    } else {
        serde_json::from_value(ready.clone())?
    };
    available.sort();
    available.dedup();
    ensure!(
        available.iter().all(|t| tools.contains(&json!(t))),
        "Unregistered capability"
    );
    for tool in tools {
        if !available.iter().any(|t| tool == t) {
            db.execute(
                "DELETE FROM signing_out WHERE worker=? AND tool=?",
                params![id, tool.as_str()],
            )?;
        }
    }
    db.execute(
        "INSERT OR REPLACE INTO pulses(worker,at,metrics,ready) VALUES(?,?,?,?)",
        params![id, now(), sample, json!(available).to_string()],
    )?;
    Ok(())
}

pub fn public(db: &Connection) -> Result<Fleet> {
    let mut workers = fleet::load(db)?;
    let at = now();
    workers.retain(|_, w| w["status"] != "revoked");
    for (id, w) in &mut workers {
        let obj = w.as_object_mut().unwrap();
        obj.remove("identity");
        obj.remove("enrollment");
        let row = db
            .query_row(
                "SELECT at,metrics,ready FROM pulses WHERE worker=?",
                [id],
                |r| {
                    Ok((
                        r.get::<_, f64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        w["online"] = json!(false);
        w["ready"] = json!([]);
        w["last"] = Value::Null;
        w["metrics"] = Value::Null;
        if let Some((last, sample, ready)) = row {
            w["last"] = json!(last);
            w["metrics"] = serde_json::from_str(sample.as_deref().unwrap_or("null"))?;
            if at - last < 30.0 {
                w["online"] = json!(true);
                let mut tools = Vec::new();
                for tool in serde_json::from_str::<Vec<String>>(ready.as_deref().unwrap_or("[]"))? {
                    let blocked:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM signing_out WHERE worker=? AND tool=? AND until>?)",params![id,tool,at],|r|r.get(0))?;
                    if !blocked {
                        tools.push(tool);
                    }
                }
                w["ready"] = json!(tools);
            }
        }
    }
    Ok(workers)
}

pub fn manage(db: &Connection, cmd: &Value, profile: &Value) -> Result<Value> {
    if cmd["action"] == "lookup" {
        return fleet::lookup(db, string(cmd, "code")?);
    }
    let (id, action, body) = journal::request(cmd)?;
    if let Some(worker) = journal::prior(db, id, &body, true)? {
        return Ok(json!({"worker":worker}));
    }
    let worker = if action == "register" {
        fleet::register(db, cmd, profile)?
    } else {
        let target = match action {
            "drain" => "draining",
            "resume" => "active",
            "revoke" => "revoked",
            _ => bail!("Unknown fleet command"),
        };
        let key = string(cmd, "worker")?;
        let fleet = public(db)?;
        let w = fleet.get(key).context("Unknown worker")?;
        ensure!(
            !fleet.values().any(|p| p["verifier"] == key),
            "Manage the linked zone through its builder"
        );
        if let Some(peer) = w["verifier"].as_str() {
            fleet::record(db, peer, action, json!({"status":target}))?;
        }
        fleet::record(db, key, action, json!({"status":target}))?;
        key.to_string()
    };
    db.execute(
        "INSERT INTO fleet_commands VALUES(?,?,?)",
        params![id, body.to_string(), worker],
    )?;
    Ok(json!({"worker":worker}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signing_out_is_a_fence_until_a_fresh_negative_probe() -> Result<()> {
        let db = Connection::open_in_memory()?;
        fleet::init(&db)?;
        let (id, _) = fleet::fixture(&db, 1, "codex")?;
        let w = &fleet::load(&db)?[&id];
        let agents = json!(["codex"]);
        assert!(heartbeat(&db, w, None, &json!(["zipci"])).is_err());
        signing_out(&db, &id, "codex")?;
        for (report, expected) in [
            (&agents, json!([])),
            (&json!([]), json!([])),
            (&agents, agents.clone()),
        ] {
            heartbeat(&db, w, None, report)?;
            let view = &public(&db)?[&id];
            assert_eq!(view["ready"], expected);
            assert!(view.get("identity").is_none() && view.get("enrollment").is_none());
        }
        db.execute("UPDATE pulses SET at=0", [])?;
        assert_eq!(public(&db)?[&id]["ready"], json!([]));
        Ok(())
    }
    #[test]
    fn one_zone_separate_grants_and_idempotent_commands() -> Result<()> {
        let db = Connection::open_in_memory()?;
        fleet::init(&db)?;
        let (id, _) = fleet::fixture(&db, 1, "zipci")?;
        let code = fleet::announce(
            &db,
            &json!({"credential":crate::token(32),"enrollment":crate::token(32),"tools":["claude"],"arch":"amd64","slots":1,"runtime":crate::token(32)}),
        )?;
        let mut cmd = json!({"action":"register","request":"register-1","name":"w1","code":code,"spec":fleet::lookup(&db,code.as_str().unwrap())?});
        assert!(manage(&db, &cmd, &Value::Null).is_err());
        cmd["cohost"] = json!(id);
        let result = manage(&db, &cmd, &Value::Null)?;
        assert_eq!(result, manage(&db, &cmd, &Value::Null)?);
        let mut drain = json!({"action":"drain","request":"drain-one","worker":id});
        assert!(manage(&db, &drain, &Value::Null).is_err());
        drain["worker"] = result["worker"].clone();
        manage(&db, &drain, &Value::Null)?;
        assert!(public(&db)?.values().all(|w| w["status"] == "draining"));
        drain["action"] = json!("resume");
        assert!(manage(&db, &drain, &Value::Null).is_err());
        Ok(())
    }
}
