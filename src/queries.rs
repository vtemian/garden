//! Public projections exclude leases, identities and session material.
use crate::{
    is_hex,
    journal::{self, Journal},
    now, presence, scheduler, signin, string,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, fs, path::Path};

pub fn revision() -> String {
    std::env::var("GARDEN_REVISION").unwrap_or_else(|_| "development".into())
}
pub fn status(root: &Path) -> Result<Value> {
    let worker: Value = match fs::read(root.join("pulse.json")) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"at":0,"providers":[]}),
        Err(e) => return Err(e.into()),
    };
    Ok(
        json!({"now":now(),"revision":revision(),"online":now()-worker["at"].as_f64().unwrap_or_default()<10.,
    "worker":worker,"budget":{"turns":scheduler::MAX_TURNS,"seconds":scheduler::TURN_SECONDS,"repairs":2}}),
    )
}
fn select(v: &Value, keys: &[&str]) -> Value {
    let mut result = json!({});
    for &k in keys {
        if let Some(value) = v.get(k) {
            result[k] = value.clone();
        }
    }
    result
}
pub fn visible(mut data: Value) -> Value {
    if let Some(obj) = data.as_object_mut() {
        obj.remove("lease");
    }
    data
}
fn transition(v: &Value) -> Value {
    let mut patch = select(
        v,
        &[
            "stage",
            "after",
            "project",
            "provider",
            "worker",
            "worker_name",
            "operation",
            "run",
            "repairs",
            "attempts",
            "started",
            "expires",
            "question",
        ],
    );
    if let Some(goal) = v.get("goal") {
        patch["goal"] = select(goal, &["unit", "fee", "intent", "draft"]);
    }
    patch
}
pub type Query = HashMap<String, String>;
pub fn query(raw: &str) -> Result<Query> {
    let mut params = Query::new();
    for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
        ensure!(
            params.len() < 8
                && params
                    .insert(key.into_owned(), value.into_owned())
                    .is_none(),
            "Invalid query"
        );
    }
    Ok(params)
}
pub fn changes(root: &Path, params: &Query) -> Result<Value> {
    let goal = params.get("goal").map(String::as_str);
    let since = params
        .get("since")
        .map(|v| v.parse::<i64>())
        .transpose()?
        .unwrap_or(0);
    ensure!(
        since >= 0
            && goal.is_none_or(|id| is_hex(id, 32))
            && params
                .keys()
                .all(|k| matches!(k.as_str(), "since" | "goal")),
        "Invalid cursor or goal"
    );
    let db = journal::connect(root, false)?;
    db.execute_batch("BEGIN")?;
    let latest: i64 = db.query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |row| {
        row.get(0)
    })?;
    let mut cursor = if since > latest { 0 } else { since };
    let rows = journal::events(&db, cursor, goal, 512)?;
    let count = rows.len();
    let mut events = vec![];
    for mut row in rows {
        cursor = row["seq"].as_i64().unwrap();
        let data = row["data"].take();
        row["data"] = if goal.is_some() {
            visible(data)
        } else {
            transition(&data)
        };
        if row["data"] != json!({}) {
            events.push(row);
        }
    }
    if count < 512 {
        cursor = latest;
    }
    let mut view = status(root)?;
    view["events"] = json!(events);
    view["cursor"] = json!(cursor);
    view["more"] = json!(cursor < latest);
    view["reset"] = json!(since > latest);
    Ok(view)
}

pub fn compute(root: &Path, tx: &Journal) -> Result<Value> {
    let mut workers = presence::public(&tx.db)?;
    for (id, w) in &mut workers {
        w["signins"] = json!(w["role"] == "build" && signin::route(root, id).is_some());
        w["running"] = json!(0);
    }
    let mut environments = vec![];
    let time = now();
    for job in tx.tasks.values() {
        if job["stage"] != "working" || job["expires"].as_f64().unwrap_or_default() <= time {
            continue;
        }
        let Some(w) = workers.get_mut(string(job, "worker")?) else {
            continue;
        };
        w["running"] = json!(w["running"].as_u64().unwrap() + 1);
        if job["operation"] == "build" && !job["ready"].is_null() {
            environments.push(json!({"id":job["workspace"],"worker":w["id"],"name":w["name"],
            "project":job["project"],"branch":"proposal","base":job["base"],"agent":job["provider"],"services":[],"started":job["ready"]}));
        }
    }
    let pairs = workers
        .iter()
        .filter_map(|(id, w)| Some((id.clone(), w["verifier"].as_str()?.to_owned())))
        .collect::<Vec<_>>();
    for (id, peer) in pairs {
        if let Some(check) = workers.shift_remove(&peer) {
            let w = &mut workers[&id];
            for key in ["running", "slots"] {
                w[key] = json!(w[key].as_u64().unwrap() + check[key].as_u64().unwrap());
            }
            w["verification"] = check;
        }
    }
    Ok(
        json!({"workers":workers.into_values().collect::<Vec<_>>(),"environments":environments,"now":time}),
    )
}

pub fn goals(tx: &Journal, params: &Query) -> Result<Value> {
    let number = |field: &str, default: usize| {
        params
            .get(field)
            .map(|s| s.parse::<usize>())
            .transpose()
            .map(|n| n.unwrap_or(default))
    };
    let limit = number("limit", 25)?.clamp(1, 100);
    let fleet = presence::public(&tx.db)?;
    let term = params
        .get("q")
        .map(|v| v.trim().to_lowercase())
        .unwrap_or_default();
    let mut found = Vec::new();
    for j in tx.tasks.values().rev() {
        let mut item = select(j, &["id", "provider", "created", "updated"]);
        item["state"] = j["stage"].clone();
        let placed = !matches!(j["stage"].as_str(), Some("queued" | "repair" | "checking"));
        for (k, v) in [
            ("zone", "worker"),
            ("name", "worker_name"),
            ("operation", "operation"),
            ("started", "started"),
        ] {
            item[k] = if placed { j[v].clone() } else { Value::Null };
        }
        if item["zone"].is_string() {
            if let Some(w) = fleet.values().find(|w| w["verifier"] == item["zone"]) {
                item["zone"] = w["id"].clone();
            }
        }
        let tool = if item["operation"] == "verify" || j["stage"] == "checking" {
            "zipci"
        } else {
            string(j, "provider")?
        };
        let goal = &j["goal"];
        let title = goal["intent"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("{} per item + {} fee", goal["unit"], goal["fee"]));
        if ["zone", "state"].iter().any(|k| {
            params
                .get(*k)
                .is_some_and(|s| !s.is_empty() && item[*k] != s.as_str())
        }) {
            continue;
        }
        let id = j["id"].as_str().context("Missing goal")?;
        if format!("{title} {tool} {id}")
            .to_lowercase()
            .contains(&term)
        {
            item["title"] = json!(title);
            item["tool"] = json!(tool);
            found.push(item);
        }
    }
    let count = found.len();
    let page = number("page", 1)?.clamp(1, count.div_ceil(limit).max(1));
    let items = found
        .into_iter()
        .skip((page - 1) * limit)
        .take(limit)
        .collect::<Vec<_>>();
    Ok(
        json!({"goals":items,"page":page,"limit":limit,"count":count,"total":tx.tasks.len(),"now":now()}),
    )
}

#[test]
fn bounded_replay_redacts_overview_and_scopes_goal_detail() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    crate::fleet::init(&journal::connect(root, true)?)?;
    journal::transaction(root, true, |tx| {
        for i in 0..1000 {
            tx.record(&format!("{i:032x}"),"start","operator",json!({"goal":{"unit":i,"fee":1,"note":"private"},"provider":"codex","stage":"queued"}))?;
        }
        tx.record(
            &"0".repeat(32),
            "log",
            "worker",
            json!({"log":"diagnostic","lease":"secret"}),
        )?;
        let page = goals(tx, &query("limit=999&page=2")?)?;
        assert_eq!(page["goals"][0]["title"], "899 per item + 1 fee");
        assert!(!page.to_string().contains("private"));
        Ok(())
    })?;
    let first = changes(root, &query("")?)?;
    assert_eq!(first["cursor"], 512);
    assert!(!first.to_string().contains("private"));
    let next = changes(root, &query("since=512")?)?;
    assert_eq!(next["cursor"], 1001);
    assert!(!next.to_string().contains("diagnostic"));
    let detail = changes(root, &query(&format!("goal={}", "0".repeat(32)))?)?;
    assert!(detail.to_string().contains("diagnostic"));
    assert!(!detail.to_string().contains("secret"));
    assert!(changes(root, &query("since=-1")?).is_err());
    assert!(query("since=1&since=2").is_err());
    Ok(())
}
