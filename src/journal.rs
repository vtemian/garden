//! Use the same SQLite transaction for decisions, conditional leases and durable events.
use crate::{now, string};
use anyhow::{ensure, Context, Result};
use indexmap::IndexMap;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

pub struct Journal {
    pub db: Connection,
    pub tasks: IndexMap<String, Value>,
}

pub fn connect(root: &Path, create: bool) -> Result<Connection> {
    let file = root.join("events.sqlite");
    let db = if create {
        Connection::open(file)?
    } else {
        Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE)?
    };
    db.busy_timeout(Duration::from_secs(10))?;
    if create {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
            seq INTEGER PRIMARY KEY, task TEXT NOT NULL, kind TEXT NOT NULL,
            actor TEXT NOT NULL, at REAL NOT NULL, data TEXT NOT NULL,
            request TEXT UNIQUE, body TEXT);
            CREATE INDEX IF NOT EXISTS task_events ON events(task,seq);",
        )?;
    }
    db.pragma_update(None, "synchronous", "FULL")?;
    Ok(db)
}

pub fn transaction<T>(
    root: &Path,
    write: bool,
    f: impl FnOnce(&mut Journal) -> Result<T>,
) -> Result<T> {
    let db = connect(root, false)?;
    db.execute_batch(if write { "BEGIN IMMEDIATE" } else { "BEGIN" })?;
    let mut tx = Journal {
        db,
        tasks: IndexMap::new(),
    };
    for event in events(&tx.db, 0, None, -1)? {
        tx.apply(&event)?;
    }
    let output = f(&mut tx)?;
    tx.db.execute_batch("COMMIT")?;
    Ok(output)
}

pub fn events(db: &Connection, since: i64, goal: Option<&str>, limit: i64) -> Result<Vec<Value>> {
    let mut query=db.prepare("SELECT seq,task,kind,actor,at,data FROM events WHERE seq>? AND (? IS NULL OR task=?) ORDER BY seq LIMIT ?")?;
    let mut rows = query.query(params![since, goal, goal, limit])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let patch: Value = serde_json::from_str(&row.get::<_, String>(5)?)?;
        result.push(
            json!({"seq":row.get::<_,i64>(0)?,"task":row.get::<_,String>(1)?,
            "kind":row.get::<_,String>(2)?,"actor":row.get::<_,String>(3)?,
            "at":row.get::<_,f64>(4)?,"data":patch}),
        );
    }
    Ok(result)
}

impl Journal {
    fn apply(&mut self, event: &Value) -> Result<()> {
        let task = string(event, "task")?;
        let state = self
            .tasks
            .entry(task.to_owned())
            .or_insert_with(|| json!({"id":task,"created":event["at"]}));
        let changes = event["data"].as_object().context("Malformed event")?;
        state.as_object_mut().unwrap().extend(changes.clone());
        state["version"] = event["seq"].clone();
        state["updated"] = event["at"].clone();
        Ok(())
    }

    pub fn record(&mut self, task: &str, kind: &str, actor: &str, data: Value) -> Result<()> {
        self.append(task, kind, actor, data, None)
    }

    pub fn append(
        &mut self,
        task: &str,
        kind: &str,
        actor: &str,
        data: Value,
        command: Option<(&str, &Value)>,
    ) -> Result<()> {
        let at = now();
        self.db.execute(
            "INSERT INTO events(task,kind,actor,at,data,request,body) VALUES(?,?,?,?,?,?,?)",
            params![
                task,
                kind,
                actor,
                at,
                data.to_string(),
                command.map(|c| c.0),
                command.map(|c| c.1.to_string())
            ],
        )?;
        self.apply(&json!({"task":task,"seq":self.db.last_insert_rowid(),"at":at,"data":data}))
    }
    pub fn job(&self, id: &str) -> Result<&Value> {
        self.tasks.get(id).context("Unknown goal")
    }
    pub fn require(&self, id: &str, lease: &str) -> Result<&Value> {
        let job = self.job(id)?;
        ensure!(
            job["stage"] == "working"
                && job["lease"] == lease
                && job["expires"].as_f64().unwrap_or_default() > now(),
            "Lease expired or revoked"
        );
        Ok(job)
    }
}

pub fn request(cmd: &Value) -> Result<(&str, &str, Value)> {
    let mut args = cmd.as_object().context("Expected command")?.clone();
    let id = string(cmd, "request")?;
    ensure!(
        (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Invalid request ID"
    );
    let action = string(cmd, "action")?;
    args.remove("action");
    args.remove("request");
    Ok((id, action, json!([action, args])))
}

pub fn prior(db: &Connection, id: &str, body: &Value, fleet: bool) -> Result<Option<String>> {
    let sql = if fleet {
        "SELECT body,worker FROM fleet_commands WHERE request=?"
    } else {
        "SELECT body,task FROM events WHERE request=?"
    };
    let prior: Option<(String, String)> = db
        .query_row(sql, [id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((old, reference)) = prior {
        // Compare parsed bodies, including commands written before the migration.
        ensure!(
            serde_json::from_str::<Value>(&old)? == *body,
            "Request ID reused with different input"
        );
        return Ok(Some(reference));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_legacy_idempotency_and_rollback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(connect(root, false).is_err());
        let db = connect(root, true)?;
        db.execute(
            "INSERT INTO events VALUES(1,'id','start','operator',0,'{}','test-start',?)",
            [r#"["start", {"unit": 1, "fee": 4}]"#],
        )?;
        let result: Result<()> = transaction(root, true, |tx| {
            let cmd = json!({"action":"start","request":"test-start","unit":1,"fee":4});
            let (id, _, body) = request(&cmd)?;
            assert_eq!(prior(&tx.db, id, &body, false)?.as_deref(), Some("id"));
            assert!(prior(&tx.db, id, &json!([]), false).is_err());
            tx.record(
                "id",
                "claimed",
                "worker",
                json!({"stage":"working","lease":"one","expires":now()+60.0}),
            )?;
            assert_eq!(tx.require("id", "one")?["version"], 2);
            assert!(tx.require("id", "other").is_err());
            anyhow::bail!("abort")
        });
        assert!(result.is_err());
        transaction(root, false, |tx| {
            assert_eq!(tx.job("id")?["version"], 1);
            Ok(())
        })
    }
}
