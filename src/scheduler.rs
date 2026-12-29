//! Pull scheduling under the same writer lock as revocation and approval.
use crate::{fleet::Fleet, journal::Journal, now, string, token};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub const TURN_SECONDS: u64 = 180;
pub const MAX_TURNS: u64 = 8;

pub fn owns<'a>(tx: &'a Journal, w: &Value, id: &str, lease: &str) -> Result<&'a Value> {
    let j = tx.require(id, lease)?;
    ensure!(
        w["status"] != "revoked"
            && w["id"] == j["worker"]
            && w["role"] == j["operation"]
            && w["project"] == j["project"],
        "Assignment belongs to another identity"
    );
    Ok(j)
}
pub fn renew(tx: &mut Journal, id: &str, lease: &str) -> Result<Value> {
    let j = tx.require(id, lease)?;
    let expiry = (now() + 30.).min(j["deadline"].as_f64().context("Missing deadline")?);
    if expiry - j["expires"].as_f64().unwrap_or_default() >= 5. {
        tx.record(id, "renew", "scheduler", json!({"expires":expiry}))?;
    }
    Ok(tx.job(id)?["expires"].clone())
}

pub fn release(tx: &mut Journal, id: &str, reason: &str) -> Result<()> {
    let job = tx.job(id)?;
    let count = job["infra"].as_u64().unwrap_or_default() + 1;
    let stage = if count > 3 {
        "failed"
    } else if job["operation"] == "verify" {
        "checking"
    } else {
        "queued"
    };
    tx.record(
        id,
        "interrupted",
        "scheduler",
        json!({"stage":stage,"infra":count,"reason":reason}),
    )
}
pub fn reap(tx: &mut Journal, fleet: &Fleet) -> Result<()> {
    let unavailable = |v: &Value| {
        v.as_str()
            .and_then(|id| fleet.get(id))
            .is_none_or(|w| w["status"] == "revoked")
    };
    for id in tx.tasks.keys().cloned().collect::<Vec<_>>() {
        let j = tx.job(&id)?;
        if j["stage"] == "working" {
            if unavailable(&j["worker"]) {
                release(tx, &id, "Worker revoked")?;
            } else if j["expires"].as_f64().unwrap_or_default() <= now() {
                release(tx, &id, "Worker disconnected")?;
            }
        }
        let j = tx.job(&id)?;
        if (j["stage"] == "queued" || j["stage"] == "repair")
            && !j["requested_builder"].is_null()
            && unavailable(&j["requested_builder"])
        {
            tx.record(
                &id,
                "unavailable",
                "scheduler",
                json!({"stage":"failed","reason":"Selected worker revoked"}),
            )?;
        }
    }
    Ok(())
}

pub fn claim(tx: &mut Journal, w: &Value, head: &str, policies: &Value) -> Result<Option<Value>> {
    let policy = &policies[string(w, "project")?];
    if policy.is_null()
        || w["status"] != "active"
        || w["pool"] != policy["pool"]
        || w["online"] != true
    {
        return Ok(None);
    }
    let mut running = 0;
    let mut allocated = 0;
    for job in tx.tasks.values().filter(|j| j["stage"] == "working") {
        if job["worker"] == w["id"] {
            running += 1;
        }
        if job["project"] == w["project"] {
            allocated += 1;
        }
    }
    if running >= w["slots"].as_u64().unwrap_or_default()
        || allocated >= policy["quota"].as_u64().unwrap_or_default()
    {
        return Ok(None);
    }
    for id in tx.tasks.keys().cloned().collect::<Vec<_>>() {
        let j = tx.job(&id)?;
        if j["project"] != w["project"]
            || !matches!(j["stage"].as_str(), Some("queued" | "repair" | "checking"))
            || j["resume_after"].as_f64().unwrap_or_default() > now()
        {
            continue;
        }
        if let Some(after) = j["after"].as_str() {
            if tx.job(after)?["stage"] != "landed" {
                continue;
            }
        }
        let verify = j["stage"] == "checking";
        if !verify && !j["requested_builder"].is_null() && j["requested_builder"] != w["id"] {
            continue;
        }
        let tool = if verify {
            "zipci"
        } else {
            string(j, "provider")?
        };
        if !w["ready"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|t| t == tool))
        {
            continue;
        }
        if verify && j["profile"] != policy["profile"] {
            tx.record(
                &id,
                "moved",
                "scheduler",
                json!({"stage":"stale","reason":"Verifier profile changed"}),
            )?;
            continue;
        }
        if verify
            && (w["role"] != "verify"
                || w["arch"] != "amd64"
                || w["runtime"] != policy["profile"]
                || j["builder"] == w["id"])
        {
            continue;
        }
        if !j["candidate"].is_null() && j["base"] != head {
            tx.record(
                &id,
                "moved",
                "scheduler",
                json!({"stage":"stale","reason":"Base changed"}),
            )?;
            continue;
        }
        let attempts = j["attempts"].as_u64().context("Missing turn counter")?;
        if !verify && attempts >= MAX_TURNS {
            tx.record(
                &id,
                "budget",
                "scheduler",
                json!({"stage":"failed","reason":"Turn budget exhausted"}),
            )?;
            continue;
        }
        let time = now();
        let mut patch = json!({"worker":w["id"],"worker_name":w["name"],"operation":w["role"],
            "lease":token(16),"expires":time+30.,"deadline":time+(TURN_SECONDS+15) as f64,
            "stage":"working","started":time,"reason":"","runtime_id":w["runtime"]});
        if !verify {
            ensure!(w["role"] == "build", "Wrong role");
            patch.as_object_mut().unwrap().extend(
                json!({"base":head,"builder":w["id"],"attempts":attempts+1,
                "stamp":time as u64,"profile":policy["profile"],"build_image":w["runtime"],
                "workspace":token(16),"ready":null})
                .as_object()
                .unwrap()
                .clone(),
            );
        }
        tx.record(&id, "claimed", "scheduler", patch)?;
        return Ok(Some(tx.job(&id)?.clone()));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::command,
        fleet,
        journal::{connect, transaction},
        presence,
    };
    #[test]
    fn lost_lease_reassignment_and_independent_gate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fleet::init(&connect(root, true)?)?;
        let policy = json!({"parcel":{"pool":"compute","quota":1,"profile":"f".repeat(64)}});
        transaction(root, true, |tx| {
            for (i, p) in [(1, "codex"), (2, "codex"), (3, "zipci")] {
                let (id, _) = fleet::fixture(&tx.db, i, p)?;
                presence::heartbeat(&tx.db, &fleet::load(&tx.db)?[&id], None, &json!([p]))?;
            }
            let fleet = presence::public(&tx.db)?;
            let result = command(
                tx,
                &json!({"action":"start","request":"start-task","fee":1,"unit":2}),
            )?;
            let id = string(&result, "task")?;
            let first = claim(tx, &fleet[0], "head", &policy)?.unwrap();
            let lease = string(&first, "lease")?;
            assert!(claim(tx, &fleet[1], "head", &policy)?.is_none());
            assert!(owns(tx, &fleet[1], id, lease).is_err());
            tx.record(id, "expire", "test", json!({"expires":0}))?;
            reap(tx, &fleet)?;
            let second = claim(tx, &fleet[1], "head", &policy)?.unwrap();
            assert_ne!(second["lease"], lease);
            assert!(renew(tx, id, lease).is_err());
            tx.record(
                id,
                "submitted",
                "test",
                json!({"stage":"checking","candidate":"abc"}),
            )?;
            assert!(claim(tx, &fleet[0], "head", &policy)?.is_none());
            let check = claim(tx, &fleet[2], "head", &policy)?.unwrap();
            assert_eq!(check["attempts"], 2);
            let stop = json!({"action":"cancel","task":id,"version":check["version"],"request":"stop-work"});
            command(tx, &stop)?;
            assert!(renew(tx, id, string(&check, "lease")?).is_err());
            Ok(())
        })
    }
}
