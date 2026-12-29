//! Only the trusted host writes events, reconstructs proposed commits and authorizes landing.
use crate::{
    definition, fleet, is_hex,
    journal::{self, Journal},
    now, presence, queries, scheduler, string,
};
use anyhow::{bail, ensure, Context, Result};
use garden_execution::{redact, result, usage};
use garden_worker::{metrics, verifier, Repository};
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub struct Control {
    pub root: PathBuf,
    pub repo: Repository,
    pub policies: Value,
}
pub fn config(root: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        root.parent()
            .context("Missing instance")?
            .join("edge/config.json"),
    )?)?)
}
impl Control {
    pub fn open(root: &Path, policies: Value) -> Result<Self> {
        let rules = policies.as_object().context("Missing project policies")?;
        ensure!(
            rules.contains_key("parcel")
                && rules
                    .values()
                    .all(|p| p["profile"].as_str().is_some_and(|s| is_hex(s, 64))
                        && p["quota"].as_u64().is_some_and(|q| q > 0)
                        && p["pool"].is_string()),
            "Expected a ZipCI profile and quota per project"
        );
        let repo = Repository {
            path: root.join("parcel.git"),
        };
        ensure!(
            !repo.path.exists() || root.join("events.sqlite").exists(),
            "Restore the matching journal before starting"
        );
        fleet::init(&journal::connect(root, true)?)?;
        journal::transaction(root, true, |tx| {
            if tx.tasks.is_empty() && !repo.path.exists() {
                repo.initialize()?;
            } else {
                repo.head()?;
            }
            Ok(())
        })?;
        Ok(Self {
            root: root.into(),
            repo,
            policies,
        })
    }
    pub fn tick(&self) -> Result<()> {
        let tools = journal::transaction(&self.root, true, |tx| {
            scheduler::reap(tx, &fleet::load(&tx.db)?)?;
            let mut landed: HashSet<_> = tx
                .tasks
                .values()
                .filter(|j| j["stage"] == "landed")
                .filter_map(|j| j["landed"].as_str().map(String::from))
                .collect();
            let mut current = None;
            for id in tx.tasks.keys().cloned().collect::<Vec<_>>() {
                if let Some((kind, patch)) = verifier::reconcile(
                    &self.repo,
                    tx.job(&id)?,
                    &landed,
                    &self.policies,
                    &mut current,
                )? {
                    if let Some(sha) = patch["landed"].as_str() {
                        landed.insert(sha.into());
                    }
                    tx.record(&id, &kind, "lander", patch)?;
                }
            }
            let mut ready = BTreeSet::new();
            for w in presence::public(&tx.db)?.into_values() {
                if w["status"] == "active" && w["role"] == "build" {
                    ready.extend(serde_json::from_value::<Vec<String>>(w["ready"].clone())?);
                }
            }
            Ok(ready)
        })?;
        let temp = self.root.join("pulse.tmp");
        fs::write(
            &temp,
            json!({"providers":tools,"at":now(),"revision":queries::revision()}).to_string(),
        )?;
        fs::rename(temp, self.root.join("pulse.json"))?;
        Ok(())
    }

    fn claim(&self, tx: &mut Journal, id: &str) -> Result<Value> {
        let workers = presence::public(&tx.db)?;
        let w = workers.get(id).context("Unknown worker")?;
        if w["ready"] == json!([]) {
            return Ok(Value::Null);
        }
        let Some(job) = scheduler::claim(tx, w, &self.repo.head()?, &self.policies)? else {
            return Ok(Value::Null);
        };
        let task = string(&job, "id")?;
        let payload = if job["operation"] == "verify" {
            verifier::check_payload(&self.repo, &job)?
        } else {
            let mut data = json!({"provider":job["provider"],"goal":job["goal"],"base":job["base"],"stamp":job["stamp"],
                "answer":job["answer"].as_str().unwrap_or(""),"snapshot":self.repo.snapshot(string(&job,"base")?)?});
            if let Some(sha) = job["candidate"].as_str() {
                data["feedback"] = json!(format!(
                    "{}. {}",
                    self.repo.expression(sha)?,
                    string(&job["proof"], "detail")?
                ));
            }
            data
        };
        tx.require(task, string(&job, "lease")?)?;
        tx.record(task,"dispatch","host",json!({"image":w["runtime"],"runtime":w["name"],"revision":queries::revision(),"lines":0}))?;
        Ok(json!({"task":task,"lease":job["lease"],"operation":job["operation"],"payload":payload}))
    }

    pub fn rpc(&self, cmd: &Value) -> Result<Value> {
        let action = string(cmd, "action")?;
        journal::transaction(&self.root, true, |tx| {
            if action == "announce" {
                return fleet::announce(&tx.db, cmd);
            }
            let workers = fleet::load(&tx.db)?;
            let w = fleet::authenticate(&workers, string(cmd, "credential")?).context("Denied")?;
            if matches!(action, "claim" | "heartbeat") {
                let scope = json!({"arch":w["arch"],"tools":w["tools"],"runtime":w["runtime"],"slots":w["slots"]});
                ensure!(
                    scope == cmd["scope"],
                    "Changed capabilities require new enrollment"
                );
                if action == "claim" {
                    return self.claim(tx, string(w, "id")?);
                }
                presence::heartbeat(&tx.db, w, metrics::encode(&cmd["metrics"])?, &cmd["ready"])?;
                return Ok(w["status"].clone());
            }
            let (id, lease) = (string(cmd, "task")?, string(cmd, "lease")?);
            let j = scheduler::owns(tx, w, id, lease)?;
            match action {
                "renew" => return scheduler::renew(tx, id, lease),
                "interrupt" => scheduler::release(tx, id, "Worker could not finish this attempt")?,
                "workspace" => {
                    ensure!(
                        w["role"] == "build"
                            && j["ready"].is_null()
                            && cmd["checkout"] == json!({"base":j["base"],"branch":"proposal"}),
                        "Unexpected checkout"
                    );
                    tx.record(id, "workspace", "worker", json!({"ready":now()}))?;
                }
                "log" => {
                    let lines = j["lines"].as_u64().context("Missing log budget")?;
                    ensure!(lines < 32, "Log budget exhausted");
                    let text = redact(string(cmd, "message")?)
                        .chars()
                        .take(500)
                        .collect::<String>();
                    tx.record(id, "log", "worker", json!({"log":text,"lines":lines+1}))?;
                }
                "submit" if w["role"] == "verify" => {
                    let proof = verifier::inspect_evidence(&self.repo, j, &cmd["evidence"])?;
                    tx.require(id, lease)?;
                    tx.record(id, "verified", "verifier", proof)?;
                }
                "submit" => self.accept(tx, id, lease, cmd)?,
                _ => bail!("Denied"),
            }
            Ok(json!(true))
        })
    }

    fn accept(&self, tx: &mut Journal, id: &str, lease: &str, cmd: &Value) -> Result<()> {
        let cost = &cmd["usage"];
        usage(cost)?;
        let outcome = string(cost, "outcome")?;
        ensure!(
            (outcome == "ok") != cmd["result"].is_null(),
            "Inconsistent model result"
        );
        tx.record(id, "turn", "worker", json!({"usage":cost}))?;
        if outcome == "limited" {
            scheduler::release(tx, id, "Provider rate limit")?;
            return tx.record(id, "backoff", "host", json!({"resume_after":now()+60.}));
        }
        if outcome != "ok" {
            return tx.record(
                id,
                "stopped",
                "host",
                json!({"stage":"failed","reason":format!("Provider outcome · {outcome}")}),
            );
        }
        let job = tx.require(id, lease)?;
        let answer = result(&cmd["result"])?;
        if job["goal"]["draft"] == true {
            let raw = string(&answer, "brainstorm")?;
            let patch=definition::propose(&job["goal"],raw).unwrap_or_else(|_|json!({
                "stage":"clarify","definition":null,"choices":[],"question":"Could you restate the intended change and how to verify it?"}));
            tx.record(id, "suggested", "host", patch)
        } else if answer["question"].is_string() {
            tx.record(
                id,
                "question",
                "worker",
                json!({"stage":"waiting","question":answer["question"]}),
            )
        } else {
            let proof = verifier::inspect_proposal(&self.repo, job, &answer["proposal"])?;
            tx.require(id, lease)?;
            tx.record(id, "verified", "verifier", proof)
        }
    }
}

#[test]
fn scoped_turn_holds_through_restart_and_cannot_self_verify() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let policy = json!({"parcel":{"profile":"f".repeat(64),"pool":"compute","quota":2}});
    let control = Control::open(root, policy.clone())?;
    let (worker, key) = journal::transaction(root, true, |tx| fleet::fixture(&tx.db, 1, "codex"))?;
    let mut cmd = json!({"action":"heartbeat","credential":key,"scope":{"arch":"amd64","slots":1,"tools":["codex"],"runtime":"f".repeat(64)},"ready":["codex"]});
    control.rpc(&cmd)?;
    control.tick()?;
    let task = journal::transaction(root, true, |tx| {
        crate::commands::command(
            tx,
            &json!({"action":"define","intent":"2 plus 3","request":"start-task","requested_builder":worker}),
        )
    })?;
    cmd["action"] = json!("claim");
    let job = control.rpc(&cmd)?;
    assert_eq!(job["task"], task["task"]);
    let control = Control::open(root, policy)?;
    assert!(control.rpc(&cmd)?.is_null());
    let mut submit = json!({"credential":key,"action":"submit","task":job["task"],"lease":job["lease"],"usage":{"outcome":"ok","cost":null,"session":"fixture"},"result":{"proposal":{}}});
    assert!(control.rpc(&submit).is_err());
    submit["result"] = json!({"brainstorm":r#"{"unit":2,"fee":3}"#});
    control.rpc(&submit)?;
    assert!(control.rpc(&submit).is_err());
    journal::transaction(root, true, |tx| {
        let id = string(&job, "task")?;
        assert_eq!(tx.job(id)?["stage"], "definition");
        assert_eq!(
            journal::events(&tx.db, 0, None, -1)?
                .iter()
                .filter(|e| e["kind"] == "turn")
                .count(),
            1
        );
        Ok(())
    })
}
