use crate::{
    definition::{self, bounded},
    journal::{self, Journal},
    presence, string, token,
};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};

fn start(tx: &Journal, action: &str, cmd: &Value) -> Result<Value> {
    let provider = cmd
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("codex");
    ensure!(
        matches!(provider, "codex" | "claude")
            && (cmd.get("provider").is_none() || cmd["provider"] == provider),
        "Invalid agent"
    );
    let mut changes = json!({"project":"parcel","after":null,"stage":"queued","attempts":0,
        "repairs":0,"infra":0,"provider":provider,"run":1});
    if action == "define" {
        let intent = bounded(cmd, "intent", 400)?;
        ensure!(!intent.is_empty(), "Describe a goal");
        changes["goal"] = json!({"intent":intent,"dialogue":[],"draft":true});
    } else {
        ensure!(
            matches!(cmd["unit"].as_u64(), Some(0..=999))
                && matches!(cmd["fee"].as_u64(), Some(0..=999)),
            "Invalid price"
        );
        if !cmd["after"].is_null() {
            tx.job(string(cmd, "after")?)?;
            changes["after"] = cmd["after"].clone();
        }
        changes["goal"] =
            json!({"unit":cmd["unit"],"fee":cmd["fee"],"note":bounded(cmd,"note",400)?});
    }
    if !cmd["requested_builder"].is_null() {
        let id = string(cmd, "requested_builder")?;
        ensure!(
            presence::public(&tx.db)?
                .get(id)
                .is_some_and(|w| w["role"] == "build"
                    && w["status"] == "active"
                    && w["project"] == changes["project"]
                    && w["pool"] == "compute"
                    && w["ready"]
                        .as_array()
                        .is_some_and(|r| r.contains(&json!(provider)))),
            "The selected agent is unavailable on this worker."
        );
        changes["requested_builder"] = json!(id);
    }
    Ok(changes)
}

fn decide(job: &Value, action: &str, cmd: &Value) -> Result<Value> {
    ensure!(
        job["version"] == cmd["version"],
        "Task changed. Review the latest evidence."
    );
    let text = bounded(cmd, "text", 400)?;
    match (action, string(job, "stage")?) {
        (
            "cancel",
            "definition" | "clarify" | "queued" | "working" | "repair" | "review" | "waiting"
            | "checking",
        ) => Ok(
            json!({"stage":"cancelled","reason":if text.is_empty(){"Cancelled by operator"}else{text}}),
        ),
        ("retry", "failed" | "rejected" | "cancelled" | "stale") => Ok(
            json!({"stage":"queued","attempts":0,"repairs":0,"infra":0,"run":job["run"].as_u64().unwrap_or_default()+1,
                "candidate":null,"proof":null,"reason":"","question":"","answer":"","diff":""}),
        ),
        ("refine" | "confirm", "definition" | "clarify") => definition::decide(job, action, text),
        ("answer", "waiting") if !text.is_empty() => {
            Ok(json!({"stage":"queued","answer":text,"question":""}))
        }
        ("approve" | "reject", "review")
            if cmd["proof"].is_string()
                && cmd["proof"] == job["proof"]["id"]
                && job["proof"]["passed"] == true =>
        {
            if action == "approve" {
                Ok(json!({"stage":"landing","approved":cmd["proof"]}))
            } else {
                Ok(
                    json!({"stage":"rejected","reason":if text.is_empty(){"Rejected by operator"}else{text}}),
                )
            }
        }
        _ => bail!("Decision does not match the current stage or verdict"),
    }
}

pub fn command(tx: &mut Journal, cmd: &Value) -> Result<Value> {
    let (request, action, body) = journal::request(cmd)?;
    if let Some(task) = journal::prior(&tx.db, request, &body, false)? {
        return Ok(json!({"task":task}));
    }
    let allowed: &[&str] = match action {
        "define" => &["provider", "intent", "requested_builder"],
        "start" => &[
            "unit",
            "fee",
            "note",
            "after",
            "provider",
            "requested_builder",
        ],
        _ => &["task", "version", "text", "proof"],
    };
    ensure!(
        body[1]
            .as_object()
            .unwrap()
            .keys()
            .all(|k| allowed.contains(&k.as_str())),
        "Unexpected command fields"
    );
    let (id, changes) = if matches!(action, "start" | "define") {
        (token(16), start(tx, action, cmd)?)
    } else {
        let task = string(cmd, "task")?;
        (task.to_owned(), decide(tx.job(task)?, action, cmd)?)
    };
    tx.append(&id, action, "operator", changes, Some((request, &body)))?;
    Ok(json!({"task":id}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fleet,
        journal::{connect, transaction},
    };
    #[test]
    fn versioned_decisions_bind_proof_and_reject_duplicates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        connect(root, true)?;
        transaction(root, true, |tx| {
            let mut cmd =
                json!({"action":"start","request":"start-task","fee":1,"unit":2,"actor":"host"});
            assert!(command(tx, &cmd).is_err());
            cmd.as_object_mut().unwrap().remove("actor");
            let result = command(tx, &cmd)?;
            assert_eq!(command(tx, &cmd)?, result);
            let id = string(&result, "task")?;
            tx.record(
                id,
                "verified",
                "verifier",
                json!({"stage":"review","proof":{"passed":true,"id":"verdict"}}),
            )?;
            let mut approve = json!({"action":"approve","task":id,"version":2,"request":"decision-one","proof":"wrong"});
            assert!(command(tx, &approve).is_err());
            approve["proof"] = json!("verdict");
            command(tx, &approve)?;
            approve["request"] = json!("decision-two");
            assert!(command(tx, &approve).is_err());
            Ok(())
        })
    }

    #[test]
    fn bound_draft_checks_readiness_and_persists_through_confirmation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fleet::init(&connect(root, true)?)?;
        transaction(root, true, |tx| {
            let (id, _) = fleet::fixture(&tx.db, 1, "codex")?;
            let cmd = json!({"action":"define","intent":"2 plus 3","request":"create-goal","requested_builder":id});
            assert!(command(tx, &cmd).is_err());
            presence::heartbeat(&tx.db, &fleet::load(&tx.db)?[&id], None, &json!(["codex"]))?;
            let draft = command(tx, &cmd)?;
            let task = string(&draft, "task")?;
            let spec = definition::propose(&tx.job(task)?["goal"], r#"{"unit":2,"fee":3}"#)?;
            tx.record(task, "suggested", "host", spec)?;
            command(
                tx,
                &json!({"action":"confirm","task":task,"request":"confirm-it","version":2}),
            )?;
            assert_eq!(tx.job(task)?["requested_builder"], id);
            assert!(tx.job(task)?["goal"]["draft"].is_null());
            Ok(())
        })
    }
}
