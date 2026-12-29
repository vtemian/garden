//! Bound, uncached ZipCI verification. The fixed guest has only Bash and BusyBox.
mod runner;
pub use runner::run;

use crate::{field, hex_id};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

// Decimal captures alone enter arithmetic. Candidate text is never a shell program.
const CHECK: &str = r#"
digest=$(sha256sum price.rs)
exec > "$ZIPCI_OUT/proof"
echo "$binding ${digest%% *}"
unsupported() { echo unsupported; exit 0; }
mapfile -t lines < price.rs
[[ ${#lines[@]} == 4 && ${lines[0]} == 'pub fn total(n: u32) -> u64 {' &&
   ${lines[1]} == '    let n = u64::from(n);' && ${lines[2]} == '    '* && ${lines[3]} == '}' ]] || unsupported
x=${lines[2]#'    '}
[[ ! $x =~ [0-9]' '+[0-9] ]] || unsupported
x=${x// /}
group='^\(([^()]*)\)$'
num='(0|[1-9][0-9]{0,2})'
if [[ $x =~ $group ]]; then x=${BASH_REMATCH[1]}; fi
fee=0
if [[ $x =~ ^$num\+(.+)$ ]]; then
    fee=${BASH_REMATCH[1]}; x=${BASH_REMATCH[2]}
elif [[ $x =~ ^(.+)\+$num$ ]]; then
    fee=${BASH_REMATCH[2]}; x=${BASH_REMATCH[1]}
elif [[ $x =~ ^$num$ ]]; then
    fee=$x; x='0*n'
fi
if [[ $x =~ $group ]]; then x=${BASH_REMATCH[1]}; fi
if [[ $x == n ]]; then unit=1
elif [[ $x =~ ^n\*$num$ || $x =~ ^$num\*n$ ]]; then unit=${BASH_REMATCH[1]}
else unsupported
fi
status=passed
for n in 0 1 11 101; do
    actual=$((n * unit + fee))
    echo "$n $actual"
    [[ $actual == $((n * expected_unit + expected_fee)) ]] || status=mismatch
done
echo "$status"
"#;

pub(crate) fn hash(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn binding(payload: &Value, profile: &str) -> Result<String> {
    let sha = hex_id(field(payload, "candidate")?, 40)?;
    let fp = hex_id(field(payload, "fingerprint")?, 64)?;
    hex_id(field(payload, "source_sha256")?, 64)?;
    hex_id(profile, 64)?;
    let unit = payload["unit"].as_u64().context("Missing unit")?;
    let fee = payload["fee"].as_u64().context("Missing fee")?;
    ensure!(unit <= 999 && fee <= 999, "Invalid price");
    Ok(format!("{sha} {fp} {unit} {fee} {profile}"))
}

pub fn pipeline(payload: &Value, profile: &str) -> Result<String> {
    let header = binding(payload, profile)?;
    let script=format!("/bin/bash -eu -o pipefail <<'CHECK'\nbinding='{header}'\nexpected_unit={}\nexpected_fee={}\n{CHECK}\nCHECK\n",payload["unit"],payload["fee"]);
    Ok(format!(
        "[jobs.pricing]\ninputs=[\"price.rs\"]\ncache=false\ntimeout_secs=10\ncommand={}\n",
        Value::String(script)
    ))
}

// ZipCI wire::tree_digest for the single, non-executable output named proof.
pub fn artifact_digest(body: &[u8]) -> String {
    let mut sha = Sha256::new();
    sha.update(5u64.to_le_bytes());
    sha.update(b"proof");
    sha.update((body.len() as u64).to_le_bytes());
    sha.update([0]);
    sha.update(body);
    format!("{:x}", sha.finalize())
}

/// Only a validated red check returns false. Malformed or stale evidence is an error.
pub fn validate(payload: &Value, evidence: &Value, profile: &str) -> Result<bool> {
    ensure!(
        evidence["profile_id"] == profile
            && evidence["pipeline_sha256"] == hash(pipeline(payload, profile)?),
        "Unbound ZipCI profile or pipeline"
    );
    let report = &evidence["report"];
    let metrics = &report["benchmark"];
    let jobs = &report["jobs"];
    ensure!(
        report["commit"] == payload["candidate"]
            && report["passed"] == true
            && report["executed"] == 1
            && report["executor_calls"] == 1
            && report["hits"] == 0
            && metrics["vm_launches"].as_u64().is_some_and(|n| n > 0)
            && jobs.as_object().is_some_and(|j| j.len() == 1)
            && jobs["pricing"]["status"] == "executed",
        "Missing uncached ZipCI execution"
    );
    let artifact = field(evidence, "artifact")?;
    ensure!(
        artifact.len() <= 512
            && artifact.is_ascii()
            && metrics["output_bytes"] == artifact.len()
            && jobs["pricing"]["digest"] == artifact_digest(artifact.as_bytes()),
        "Invalid ZipCI artifact"
    );
    let mut lines = artifact
        .strip_suffix('\n')
        .context("Truncated proof")?
        .split('\n');
    let header = format!(
        "{} {}",
        binding(payload, profile)?,
        field(payload, "source_sha256")?
    );
    ensure!(
        lines.next() == Some(header.as_str()),
        "Mismatched proof header"
    );
    let status = lines.next_back().context("Missing proof status")?;
    ensure!(evidence["status"] == status, "Contradictory status");
    if status == "unsupported" {
        ensure!(lines.next().is_none(), "Unexpected examples");
        return Ok(false);
    }
    let unit = payload["unit"].as_u64().context("Missing unit")?;
    let fee = payload["fee"].as_u64().context("Missing fee")?;
    let mut passed = true;
    for n in [0, 1, 11, 101] {
        let row = lines.next().context("Missing proof row")?;
        let amount = row.strip_prefix(&format!("{n} ")).context("Wrong input")?;
        ensure!(
            !amount.is_empty() && amount.bytes().all(|b| b.is_ascii_digit()),
            "Malformed sample"
        );
        passed &= amount == (n * unit + fee).to_string();
    }
    ensure!(
        lines.next().is_none() && status == if passed { "passed" } else { "mismatch" },
        "Incorrect proof status"
    );
    Ok(passed)
}

#[cfg(test)]
pub(crate) fn fixture(payload: &Value, profile: &str, expression: &str) -> Result<Value> {
    use serde_json::json;
    // Run the real guest script locally and supply a synthetic transport report.
    let root = tempfile::tempdir()?;
    std::fs::write(
        root.path().join("price.rs"),
        crate::repository::source(expression),
    )?;
    let spec = pipeline(payload, profile)?;
    let script: String = serde_json::from_str(spec.split_once("command=").unwrap().1)?;
    let status = std::process::Command::new("sh")
        .current_dir(root.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("ZIPCI_OUT", root.path())
        .args(["-ec", &script])
        .status()?;
    assert!(status.success());
    assert!(!root.path().join("executed").exists());
    let artifact = std::fs::read_to_string(root.path().join("proof"))?;
    Ok(json!({
        "report":{"commit":payload["candidate"],"passed":true,"executed":1,"executor_calls":1,"hits":0,
            "benchmark":{"vm_launches":1,"output_bytes":artifact.len()},
            "jobs":{"pricing":{"status":"executed","digest":artifact_digest(artifact.as_bytes())}}},
        "artifact":artifact,"status":artifact.lines().last(),"pipeline_sha256":hash(spec),"profile_id":profile
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(expr: &str) -> Value {
        json!({"candidate":"b".repeat(40),"fingerprint":"c".repeat(64),"unit":5,"fee":2,
               "source_sha256":hash(crate::repository::source(expr))})
    }

    #[test]
    fn guest_accepts_equivalent_examples_and_refuses_untrusted_text() -> Result<()> {
        let profile = "a".repeat(64);
        for expr in [
            "n * 5 + 2",
            "(5*n)+2",
            "2 + (n*5)",
            "(2+5*n)",
            "3",
            "4*n+2",
            "n*n",
            "$(touch executed)",
            "n*(5+2)",
        ] {
            let mut payload = sample(expr);
            if expr == "3" {
                payload["unit"] = json!(0);
                payload["fee"] = json!(3);
            }
            let evidence = fixture(&payload, &profile, expr)?;
            let green = validate(&payload, &evidence, &profile)?;
            assert_eq!(
                green,
                matches!(
                    expr,
                    "n * 5 + 2" | "(5*n)+2" | "2 + (n*5)" | "(2+5*n)" | "3"
                )
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_stale_cached_or_substituted_proof() -> Result<()> {
        let profile = "a".repeat(64);
        let payload = sample("n*5+2");
        let mut evidence = fixture(&payload, &profile, "n*5+2")?;
        for key in payload.as_object().unwrap().keys() {
            let mut changed = payload.clone();
            changed[key] = match payload[key].as_str() {
                Some(s) => json!("e".repeat(s.len())),
                None => json!(0),
            };
            assert!(validate(&changed, &evidence, &profile).is_err());
        }
        assert!(validate(&payload, &evidence, &"d".repeat(64)).is_err());
        for path in [
            "/status",
            "/profile_id",
            "/pipeline_sha256",
            "/artifact",
            "/report/commit",
            "/report/passed",
            "/report/hits",
            "/report/executed",
            "/report/benchmark/vm_launches",
        ] {
            let mut changed = evidence.clone();
            *changed.pointer_mut(path).unwrap() = json!("changed");
            assert!(validate(&payload, &changed, &profile).is_err());
        }
        let forged = field(&evidence, "artifact")?.replace("11 57", "11 58");
        evidence["artifact"] = json!(forged);
        assert!(validate(&payload, &evidence, &profile).is_err());
        evidence["report"]["jobs"]["pricing"]["digest"] = json!(artifact_digest(forged.as_bytes()));
        assert!(validate(&payload, &evidence, &profile).is_err());
        Ok(())
    }
}
