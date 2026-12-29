//! Host-owned Parcel policy. Parse a small expression grammar without executing source.
mod decisions;
pub use decisions::{inspect_evidence, inspect_proposal, reconcile};

use crate::{field, hex_id, zipci, Repository};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

type Linear = (i128, i128);

struct Formula<'a>(&'a str);
impl Formula<'_> {
    fn take(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start_matches(' ');
        if let Some(rest) = self.0.strip_prefix(c) {
            self.0 = rest;
            true
        } else {
            false
        }
    }
    fn atom(&mut self) -> Option<Linear> {
        if self.take('(') {
            let result = self.sum()?;
            return self.take(')').then_some(result);
        }
        if self.take('n') {
            return Some((1, 0));
        }
        let count = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let (digits, rest) = self.0.split_at(count);
        self.0 = rest;
        let number = digits.parse().ok()?;
        (number == 0 || !digits.starts_with('0')).then_some((0, number))
    }
    fn product(&mut self) -> Option<Linear> {
        let (mut a, mut b) = self.atom()?;
        while self.take('*') {
            let (c, d) = self.atom()?;
            if a != 0 && c != 0 {
                return None;
            }
            a = a.checked_mul(d)?.checked_add(b.checked_mul(c)?)?;
            b = b.checked_mul(d)?;
        }
        Some((a, b))
    }
    fn sum(&mut self) -> Option<Linear> {
        let (mut a, mut b) = self.product()?;
        loop {
            if self.take('+') {
                let (c, d) = self.product()?;
                a = a.checked_add(c)?;
                b = b.checked_add(d)?;
            } else if self.take('-') {
                let (c, d) = self.product()?;
                a = a.checked_sub(c)?;
                b = b.checked_sub(d)?;
            } else {
                return Some((a, b));
            }
        }
    }
}

fn coefficients(expression: &str) -> Option<Linear> {
    if expression.len() > 120 {
        return None;
    }
    let mut formula = Formula(expression);
    let result = formula.sum()?;
    formula.0.is_empty().then_some(result)
}

pub(crate) fn policy() -> &'static str {
    static POLICY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    POLICY.get_or_init(|| {
        zipci::hash(concat!(
            include_str!("verifier.rs"),
            include_str!("verifier/decisions.rs"),
            include_str!("repository.rs"),
            include_str!("zipci.rs"),
            include_str!("zipci/runner.rs")
        ))
    })
}

fn binding(repo: &Repository, job: &Value, sha: &str, fp: &str) -> Result<Value> {
    hex_id(sha, 40)?;
    let source = repo.git(&["show", &format!("{sha}:price.py")], "", None)?;
    Ok(
        json!({"candidate":sha, "fingerprint":fp,"source_sha256":zipci::hash(source),
         "unit":job["goal"]["unit"], "fee":job["goal"]["fee"]}),
    )
}

pub fn check_payload(repo: &Repository, job: &Value) -> Result<Value> {
    let sha = field(job, "candidate")?;
    let mut payload = binding(repo, job, sha, field(&job["proof"], "fingerprint")?)?;
    let bundle = repo.git(
        &["bundle", "create", "-", &format!("refs/candidates/{sha}")],
        "",
        None,
    )?;
    payload["snapshot"] = json!(STANDARD.encode(bundle));
    Ok(payload)
}

fn digest(item: &Value) -> String {
    let mut canonical = item.clone();
    canonical.sort_all_objects();
    zipci::hash(canonical.to_string())
}

pub fn verify(
    repo: &Repository,
    job: &Value,
    sha: &str,
    evidence: Option<&Value>,
) -> Result<Value> {
    let expr = repo.expression(sha)?;
    let goal = &job["goal"];
    let unit = goal["unit"].as_u64().context("Missing unit")?;
    let fee = goal["fee"].as_u64().context("Missing fee")?;
    ensure!(unit <= 999 && fee <= 999, "Invalid price");
    let expected = (i128::from(unit), i128::from(fee));
    let actual = coefficients(&expr);
    let changed = expr != repo.expression(field(job, "base")?)?;
    let linear = actual == Some(expected);
    let passed = changed && linear;
    let mut detail = format!("Expected (unit, fee) {expected:?}, found {actual:?}");
    if !changed {
        detail.push_str(". No change to price.py")
    }
    if actual.is_none() {
        detail.push_str(". Use only integers, n, +, -, * and parentheses")
    }
    let mut inputs = json!({
        "project":job["project"],"task":job["id"],"run":job["run"],"goal":goal,
        "answer":job.get("answer").and_then(Value::as_str).unwrap_or_default(),
        "base":job["base"],"candidate":sha,"policy":policy(),
        "required":["source","linear pricing","changed tree"]
    });
    let independent = !job["profile"].is_null();
    if independent {
        inputs["profile"] = job["profile"].clone();
        inputs["builder"] = job["builder"].clone();
        inputs["image"] = job["build_image"].clone();
        inputs["provider"] = job["provider"].clone();
        inputs["attempt"] = job["attempts"].clone();
        inputs["required"]
            .as_array_mut()
            .unwrap()
            .push(json!("ZipCI"));
    }
    let fp = digest(&inputs);
    let mut proof = json!({
        "adapter":"deterministic parcel","inputs":inputs,"fingerprint":fp,
        "results":{"source":actual.is_some(),"linear pricing":linear,"changed tree":changed},
        "passed":passed && !independent,"detail":detail
    });
    if independent && passed {
        if let Some(evidence) = evidence {
            let payload = binding(repo, job, sha, &fp)?;
            let green = zipci::validate(&payload, evidence, field(job, "profile")?)?;
            proof["results"]["ZipCI"] = json!(green);
            proof["passed"] = json!(green);
            proof["evidence"] = evidence.clone();
            proof["verifier"] = job["worker"].clone();
            proof["adapter"] = json!("deterministic parcel + ZipCI");
            if !green {
                proof["detail"] = json!("ZipCI refused formula. Use unit * n + fee")
            }
        } else {
            proof["results"]["ZipCI"] = Value::Null;
            proof["detail"] = json!("Awaiting independent ZipCI verification");
        }
    }
    proof["id"] = json!(digest(&proof));
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic_is_linear_checked_and_total() {
        for expr in ["(5*n)+2", " 5 *( n + 2 ) - 8 ", "n*(3+2)+2", "(n-n+5)*n+2"] {
            assert_eq!(coefficients(expr), Some((5, 2)));
        }
        for expr in [
            "1 1",
            "01",
            "n*n",
            "",
            "n +",
            "(n",
            "0x99",
            "-5",
            "1 / 2",
            "n**2",
            "eval('5*n+2')",
            "n\n",
            "99999999999999999999999999999999999999*9",
        ] {
            assert_eq!(coefficients(expr), None);
        }
    }

    #[test]
    fn verdict_binds_context_and_requires_independent_evidence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let repo = Repository {
            path: dir.path().join("repo"),
        };
        repo.initialize()?;
        let base = repo.head()?;
        let sha = repo.commit("5*n+2", Some(&base), 1770000000)?;
        let mut job = json!({"project":"parcel","id":"goal","run":1,"goal":{"unit":5,"fee":2},
                           "base":base,"builder":"one","worker":"two","build_image":"abc","provider":"codex","attempts":1});
        let green = verify(&repo, &job, &sha, None)?;
        assert_eq!(green["passed"], true);
        job["answer"] = json!("different");
        assert_ne!(green["id"], verify(&repo, &job, &sha, None)?["id"]);
        job["profile"] = json!("a".repeat(64));
        let waiting = verify(&repo, &job, &sha, None)?;
        assert_eq!(waiting["passed"], false);
        assert!(waiting["results"]["ZipCI"].is_null());
        let payload = binding(&repo, &job, &sha, field(&waiting, "fingerprint")?)?;
        let evidence = zipci::fixture(&payload, field(&job, "profile")?, "5*n+2")?;
        assert_eq!(verify(&repo, &job, &sha, Some(&evidence))?["passed"], true);
        job["builder"] = json!("other");
        assert!(verify(&repo, &job, &sha, Some(&evidence)).is_err());
        Ok(())
    }
}
