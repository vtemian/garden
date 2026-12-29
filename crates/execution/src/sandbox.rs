//! One pinned checkout, one model invocation and a clean exit before submission.
use crate::{
    docker::{self, Profile},
    process::{self, Container, Readiness},
    Events,
};
use anyhow::{ensure, Context, Result};
use garden_worker::Repository;
use serde_json::{json, Value};

fn drive(
    mut child: Container,
    job: &Value,
    mut progress: impl FnMut(Option<Value>) -> Result<()>,
    call: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<Value>,
) -> Result<Value> {
    let mut output = Vec::new();
    let mut events = Events::default();
    let mut model = Some(call);
    child.send(&serde_json::to_vec(job)?, false)?;
    loop {
        progress(None)?;
        match child.next_chunk()? {
            Readiness::Silence => continue,
            Readiness::Exit(clean) => {
                ensure!(
                    clean && output.is_empty(),
                    "checkout exited with incomplete output"
                );
                return events.finish();
            }
            Readiness::Data(chunk) => output.extend(chunk),
        }
        while let Some(index) = output.iter().position(|&b| b == b'\n') {
            let event = events.push(&output[..index])?;
            output.drain(..=index);
            let Some(event) = event else { continue };
            if let Some(checkout) = event.get("checkout") {
                ensure!(checkout == &json!({"base":job["base"],"branch":"proposal"}));
                progress(Some(event))?;
                progress(Some(
                    json!({"log":"Checked out main · isolated branch proposal"}),
                ))?;
                let name = if job["provider"] == "codex" {
                    "Codex CLI · OpenAI"
                } else {
                    "Claude Code · Opus"
                };
                progress(Some(json!({"log":format!("Requesting {name}")})))?;
                progress(None)?;
                let answer =
                    model.take().context("unexpected repeated checkout")?(&mut || progress(None))?;
                progress(None)?;
                child.send(&serde_json::to_vec(&answer)?, true)?;
            } else {
                progress(Some(event))?;
            }
        }
        ensure!(output.len() <= 4096, "oversized checkout line");
    }
}

pub fn execute(
    profile: &Profile,
    lease: &str,
    job: &Value,
    progress: impl FnMut(Option<Value>) -> Result<()>,
) -> Result<Value> {
    let name = format!("garden-turn-{lease}");
    let child = Container::spawn(profile.checkout(&name)?, name, 185, 16384, false)?;
    drive(child, job, progress, |mut check| {
        process::model(profile, lease, job, &mut check)
    })
}

/// Exercise the real sandbox and Git protocol with no profile or model access.
pub fn exercise(image: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository {
        path: dir.path().join("parcel.git"),
    };
    repo.initialize()?;
    let base = repo.head()?;
    let stamp = 1700000010;
    let job = json!({"provider":"codex","base":base,"stamp":stamp,
        "snapshot":repo.snapshot(&base)?,"goal":{"unit":3,"fee":7,"note":""},"answer":""});
    let name = format!("garden-turn-{}", docker::nonce(16)?);
    let p = Profile {
        path: dir.path().join("absent"),
        provider: "codex".into(),
        image: image.into(),
    };
    let child = Container::spawn(p.checkout(&name)?, name, 185, 16384, false)?;
    let result = drive(
        child,
        &job,
        |_| Ok(()),
        |_| Ok(json!(["3*n+7",{"outcome":"ok","cost":null,"session":"fixture"}])),
    )?;
    let (sha, _) = repo.import_proposal(&result["result"]["proposal"], &base, stamp)?;
    ensure!(repo.expression(&sha)? == "3*n+7" && repo.head()? == base);
    println!("Offline checkout and fixture proposal verified {sha}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn fixture(script: &str) -> Result<Container> {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        Container::spawn(cmd, "fixture".into(), 5, 16384, false)
    }

    #[test]
    fn one_model_reply_and_verified_checkout_before_submission() -> Result<()> {
        let script = r#"read job
echo '{"checkout":{"base":"base","branch":"proposal"}}'
read model
test -n "$model" || exit 1
echo '{"usage":{"outcome":"ok","session":"fixture","cost":null}}'
echo '{"question":"Fee?"}'"#;
        let mut log = Vec::new();
        let job = json!({"provider":"codex","base":"base"});
        let result = drive(
            fixture(script)?,
            &job,
            |event| {
                log.extend(event);
                Ok(())
            },
            |check| {
                check()?;
                Ok(json!(["QUESTION: Fee?", {}]))
            },
        )?;
        assert_eq!(log[0]["checkout"]["branch"], "proposal");
        assert!(log[2]["log"].as_str().unwrap().contains("Codex"));
        assert_eq!(result["result"]["question"], "Fee?");
        let failed = format!("{script}\nexit 1");
        assert!(drive(
            fixture(&failed)?,
            &job,
            |_| Ok(()),
            |_| Ok(json!(["ok", {}]))
        )
        .is_err());
        let wrong = json!({"base":"wrong"});
        assert!(drive(
            fixture(script)?,
            &wrong,
            |_| Ok(()),
            |_| panic!("incorrect base")
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn disconnect_prevents_model_call() -> Result<()> {
        let script = r#"read job
echo '{"checkout":{"base":"base","branch":"proposal"}}'
read model"#;
        let job = json!({"base":"base","provider":"claude"});
        let result = drive(
            fixture(script)?,
            &job,
            |event| {
                ensure!(event.is_none());
                Ok(())
            },
            |_| panic!("disconnected"),
        );
        assert!(result.is_err());
        Ok(())
    }
}
