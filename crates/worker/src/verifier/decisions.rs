use super::{policy, verify};
use crate::{field, Repository};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

const MAX_REPAIRS: u64 = 2;

/// Caller owns the lease check before and after the operation under the journal transaction.
pub fn inspect_proposal(repo: &Repository, job: &Value, proposal: &Value) -> Result<Value> {
    ensure!(job["operation"] == "build", "Expected builder");
    let stamp = job["stamp"].as_i64().context("Missing proposal stamp")?;
    let (sha, diff) = repo.import_proposal(proposal, field(job, "base")?, stamp)?;
    let proof = verify(repo, job, &sha, None)?;
    verdict(repo, job, &sha, &diff, proof)
}

pub fn inspect_evidence(repo: &Repository, job: &Value, evidence: &Value) -> Result<Value> {
    ensure!(
        job["operation"] == "verify"
            && field(job, "worker")? != field(job, "builder")?
            && field(job, "runtime_id")? == field(job, "profile")?
            && evidence.is_object(),
        "Expected independent verifier"
    );
    let sha = field(job, "candidate")?;
    if verify(repo, job, sha, None)? != job["proof"] {
        return Ok(json!({"stage":"stale","reason":"Inputs changed"}));
    }
    let proof = verify(repo, job, sha, Some(evidence))?;
    verdict(repo, job, sha, field(job, "diff")?, proof)
}

fn verdict(repo: &Repository, job: &Value, sha: &str, diff: &str, proof: Value) -> Result<Value> {
    let mut repairs = job["repairs"].as_u64().context("Missing repair count")?;
    let detail = field(&proof, "detail")?;
    let (stage, reason) = if repo.head()? != field(job, "base")? {
        ("stale", "Base moved during verification".to_owned())
    } else if proof["passed"] == true {
        ("review", String::new())
    } else if proof["results"].get("ZipCI") == Some(&Value::Null) {
        ("checking", detail.to_owned())
    } else if repairs >= MAX_REPAIRS {
        ("failed", format!("Repair budget exhausted. {detail}"))
    } else {
        repairs += 1;
        ("repair", detail.to_owned())
    };
    Ok(
        json!({"candidate":sha,"diff":diff,"proof":proof,"stage":stage,"reason":reason,
        "repairs":repairs,"infra":0}),
    )
}

/// Apply at most one event. The caller adds newly landed commits to the set before the next job.
pub fn reconcile(
    repo: &Repository,
    job: &Value,
    landed: &HashSet<String>,
    policies: &Value,
    current: &mut Option<String>,
) -> Result<Option<(String, Value)>> {
    let approved = job["stage"] == "landing";
    if job["stage"] == "checking" && job["proof"]["inputs"]["policy"] != policy() {
        return Ok(Some((
            "invalidated".into(),
            json!({"stage":"stale","reason":"Verification policy changed"}),
        )));
    }
    if !approved && job["stage"] != "review" {
        return Ok(None);
    }
    let sha = field(job, "candidate")?;
    let base = field(job, "base")?;
    // The writer owns this cache for one pass. Publishing still uses Git's compare-and-swap.
    if current.is_none() {
        *current = Some(repo.head()?);
    }
    let head = current.as_deref().unwrap();
    let proof = &job["proof"];
    let stale = |kind: &str, reason: &str| {
        Ok(Some((
            kind.to_owned(),
            json!({"stage":"stale","reason":reason}),
        )))
    };
    if landed.contains(sha) {
        return stale("moved", "Commit already landed");
    }
    // A previous attempt moved the protected ref but crashed before committing its event.
    if approved && head == sha {
        ensure!(
            proof["passed"] == true
                && field(proof, "id")? == field(job, "approved")?
                && proof["inputs"]["candidate"] == head,
            "Inconsistent approval journal"
        );
        let reason = if proof["inputs"]["policy"] != policy() {
            "Landed under previous verifier"
        } else {
            ""
        };
        return Ok(Some((
            "recovered".into(),
            json!({"stage":"landed","landed":sha,"reason":reason}),
        )));
    }
    if head != base {
        return stale("moved", "Review base moved");
    }
    let project = field(job, "project")?;
    let Some(profile) = policies[project]["profile"].as_str() else {
        return stale("invalidated", "Verification policy missing");
    };
    if job["profile"] != profile || proof["inputs"]["policy"] != policy() {
        return stale("invalidated", "Verification policy changed");
    }
    if !approved {
        return Ok(None);
    }
    if job["operation"] != "verify"
        || field(job, "worker")? == field(job, "builder")?
        || job["runtime_id"] != profile
        || proof["passed"] != true
        || field(proof, "id")? != field(job, "approved")?
        || !verify(repo, job, sha, proof.get("evidence")).is_ok_and(|fresh| fresh == *proof)
    {
        return stale("invalidated", "Verdict changed");
    }
    repo.publish(sha, base)?;
    *current = Some(sha.to_owned());
    Ok(Some((
        "landed".into(),
        json!({"stage":"landed","landed":sha}),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{verifier::check_payload, zipci};
    fn start(repo: &Repository) -> Result<Value> {
        repo.initialize()?;
        Ok(
            json!({"id":"goal","project":"parcel","base":repo.head()?,"stamp":1770000000,
            "goal":{"unit":5,"fee":2},"run":1,"attempts":1,"repairs":0,"profile":"a".repeat(64),
            "provider":"codex","builder":"one","worker":"one","build_image":"abc","operation":"build"}),
        )
    }
    fn propose(repo: &Repository, job: &Value, expr: &str) -> Result<Value> {
        let sha = repo.commit(
            expr,
            Some(field(job, "base")?),
            job["stamp"].as_i64().unwrap(),
        )?;
        inspect_proposal(repo, job, &json!({"expression":expr,"sha":sha}))
    }
    fn extend(job: &mut Value, patch: Value) {
        job.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone())
    }
    #[test]
    fn bounded_repair_rejects_bad_grammar_and_wrong_prices() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = Repository {
            path: dir.path().join("repo"),
        };
        let mut job = start(&repo)?;
        for (expr, stage) in [
            ("open('file')", "repair"),
            ("n*n", "repair"),
            ("n*5", "failed"),
        ] {
            let patch = propose(&repo, &job, expr)?;
            assert_eq!(patch["stage"], stage);
            extend(&mut job, patch)
        }
        assert_eq!(job["repairs"], 2);
        assert_eq!(job["base"], repo.head()?);
        Ok(())
    }

    fn verified(repo: &Repository, expr: &str) -> Result<Value> {
        let mut job = start(repo)?;
        let patch = propose(repo, &job, expr)?;
        assert_eq!(patch["stage"], "checking");
        extend(&mut job, patch);
        let mut previous = job.clone();
        previous["proof"]["inputs"]["policy"] = json!("legacy");
        assert_eq!(
            reconcile(repo, &previous, &HashSet::new(), &Value::Null, &mut None)?
                .unwrap()
                .1["stage"],
            "stale"
        );
        let payload = check_payload(repo, &job)?;
        assert!(!field(&payload, "snapshot")?.is_empty());
        let evidence = zipci::fixture(&payload, field(&job, "profile")?, expr)?;
        job["runtime_id"] = job["profile"].clone();
        job["operation"] = json!("verify");
        assert!(inspect_evidence(repo, &job, &evidence).is_err());
        job["worker"] = json!("two");
        let patch = inspect_evidence(repo, &job, &evidence)?;
        extend(&mut job, patch);
        Ok(job)
    }
    #[test]
    fn unsupported_guest_formula_is_a_verified_red() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = Repository {
            path: dir.path().join("repo"),
        };
        let job = verified(&repo, "(n+n+n+n+n)+2")?;
        assert_eq!(job["stage"], "repair");
        assert_eq!(job["proof"]["results"]["ZipCI"], false);
        Ok(())
    }
    #[test]
    fn revalidates_before_publish_and_recovers_exactly_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = Repository {
            path: dir.path().join("repo"),
        };
        let mut job = verified(&repo, "5*n+2")?;
        let policies = json!({"parcel":{"profile":job["profile"]}});
        let mut landed = HashSet::new();
        let mut current = None;
        assert_eq!(job["stage"], "review");
        for _ in 0..1000 {
            assert!(reconcile(&repo, &job, &landed, &policies, &mut current)?.is_none());
        }
        assert_eq!(current.as_deref(), job["base"].as_str());
        job["stage"] = json!("landing");
        job["approved"] = job["proof"]["id"].clone();
        for path in ["/answer", "/approved", "/proof/evidence/status", "/profile"] {
            let mut changed = job.clone();
            changed["answer"] = json!("");
            *changed.pointer_mut(path).unwrap() = json!("changed");
            assert_eq!(
                reconcile(&repo, &changed, &landed, &policies, &mut current)?
                    .unwrap()
                    .0,
                "invalidated"
            );
        }
        assert_eq!(job["base"], repo.head()?);
        assert_eq!(
            reconcile(&repo, &job, &landed, &policies, &mut current)?
                .unwrap()
                .0,
            "landed"
        );
        assert_eq!(job["candidate"], repo.head()?);
        assert_eq!(current.as_deref(), job["candidate"].as_str());
        job["proof"]["inputs"]["policy"] = json!("previous");
        let (kind, patch) = reconcile(&repo, &job, &landed, &policies, &mut None)?.unwrap();
        assert_eq!(kind, "recovered");
        assert_eq!(patch["reason"], "Landed under previous verifier");
        landed.insert(repo.head()?);
        assert_eq!(
            reconcile(&repo, &job, &landed, &policies, &mut current)?
                .unwrap()
                .1["stage"],
            "stale"
        );
        Ok(())
    }
}
