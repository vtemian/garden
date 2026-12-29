//! Trusted deployment and verification adapters. Tasks cannot choose network targets.
use super::component;
use crate::{field, hex_id, Repository};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

pub trait RevisionSource {
    fn head(&self) -> Result<String>;
}
pub trait Target: RevisionSource {
    fn publish(&self, sha: &str, base: &str) -> Result<()>;
}
pub trait Deployment {
    fn observed_revision(&self) -> Result<String>;
}
impl RevisionSource for Repository {
    fn head(&self) -> Result<String> {
        Repository::head(self)
    }
}
impl Target for Repository {
    fn publish(&self, sha: &str, base: &str) -> Result<()> {
        Repository::publish(self, sha, base)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct GateInput {
    pub repository: String,
    pub candidate: String,
    pub base: String,
    pub fingerprint: String,
    pub gate: String,
    pub tool: String,
}
pub struct GateResult {
    pub inputs: GateInput,
    pub passed: bool,
    pub artifact_sha256: String,
}
pub trait Check {
    fn inspect(&self, inputs: &GateInput) -> Result<GateResult>;
}
pub fn check_artifact(adapter: &impl Check, expected: &GateInput, digest: &str) -> Result<bool> {
    let proof = adapter.inspect(expected)?;
    Ok(proof.inputs == *expected
        && proof.passed
        && hex_id(digest, 64).is_ok()
        && proof.artifact_sha256 == digest)
}

pub struct GitHub<'a> {
    pub repository: &'a str,
    pub branch: &'a str,
}

fn curl() -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.env_clear().env("PATH", "/usr/bin:/bin").args([
        "--disable",
        "--fail",
        "--silent",
        "--noproxy",
        "*",
        "--write-out",
        "\n%{http_code}",
    ]);
    cmd
}
fn response(cmd: &mut Command) -> Result<Value> {
    let output = cmd.output()?;
    ensure!(output.status.success(), "Release probe failed");
    let json = output
        .stdout
        .strip_suffix(b"\n200")
        .context("Unexpected response from release probe")?;
    Ok(serde_json::from_slice(json)?)
}

impl GitHub<'_> {
    fn url(&self) -> Result<String> {
        let (owner, repo) = self
            .repository
            .split_once('/')
            .context("Invalid repository")?;
        ensure!(
            !owner.is_empty()
                && owner.bytes().all(|c| component(c) && c != b'.')
                && !matches!(repo, "" | "." | "..")
                && repo.bytes().all(component),
            "Invalid repository"
        );
        ensure!(
            !self.branch.starts_with('.')
                && !self.branch.contains("..")
                && self
                    .branch
                    .split('/')
                    .all(|segment| !matches!(segment, "" | ".") && segment.bytes().all(component)),
            "Invalid branch"
        );
        Ok(format!(
            "https://api.github.com/repos/{}/git/ref/heads/{}",
            self.repository, self.branch
        ))
    }
    fn parse(&self, data: &Value) -> Result<String> {
        ensure!(
            data["ref"] == format!("refs/heads/{}", self.branch)
                && data["object"]["type"] == "commit",
            "Unexpected GitHub ref"
        );
        Ok(hex_id(field(&data["object"], "sha")?, 40)?.to_owned())
    }
}

impl RevisionSource for GitHub<'_> {
    fn head(&self) -> Result<String> {
        // Fixed HTTPS origin, no redirects, proxy credentials, or curl configuration.
        let data = response(curl().args([
            "--proto",
            "=https",
            "--max-time",
            "10",
            "--max-filesize",
            "65536",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "Cache-Control: no-cache",
            "--url",
            &self.url()?,
        ]))?;
        self.parse(&data)
    }
}

pub struct Stage<'a>(pub &'a Path);
impl Deployment for Stage<'_> {
    fn observed_revision(&self) -> Result<String> {
        let data = response(
            curl()
                .args([
                    "--max-time",
                    "5",
                    "--max-filesize",
                    "33554432",
                    "--unix-socket",
                ])
                .arg(self.0.canonicalize()?)
                .arg("http://localhost/api/status"),
        )?;
        ensure!(
            data["online"] == true && data["revision"] == data["worker"]["revision"],
            "Worker unavailable or running a different revision"
        );
        Ok(hex_id(field(&data, "revision")?, 40)?.to_owned())
    }
}

pub fn confirm(owner_repo: &str, branch: &str, revision: &str, socket: &Path) -> Result<()> {
    let remote = GitHub {
        repository: owner_repo,
        branch,
    };
    hex_id(revision, 40)?;
    ensure!(
        remote.head()? == revision && Stage(socket).observed_revision()? == revision,
        "Remote ref and running revision must both match the release"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{Read, Write},
        os::unix::net::UnixListener,
        thread,
        time::Duration,
    };

    #[test]
    fn rejects_drift_tags_and_untrusted_paths() -> Result<()> {
        for (repository, branch) in [
            ("../other", "main"),
            ("org/repo#frag", "main"),
            ("org/repo", "../../evil"),
            ("user:pw@host/repo", "main"),
            ("org/repo", "x?y"),
        ] {
            assert!(GitHub { repository, branch }.url().is_err());
        }
        let source = GitHub {
            repository: "org/repo",
            branch: "feature/build",
        };
        assert_eq!(
            source.url()?,
            "https://api.github.com/repos/org/repo/git/ref/heads/feature/build"
        );
        let mut response = json!({"ref":"refs/heads/feature/build","object":{"type":"commit","sha":"a".repeat(40)}});
        assert_eq!(source.parse(&response)?, "a".repeat(40));
        response["ref"] = json!("refs/tags/feature/build");
        assert!(source.parse(&response).is_err());
        Ok(())
    }

    #[test]
    fn unix_stage_checks_both_revisions_and_liveness() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("stage.sock");
        let socket = UnixListener::bind(&path)?;
        let stage = Stage(&path);
        for (online, worker, healthy) in
            [(true, "a", true), (false, "a", false), (true, "b", false)]
        {
            let body=json!({"online":online,"revision":"a".repeat(40),"worker":{"revision":worker.repeat(40)}}).to_string();
            thread::scope(|s| -> Result<()> {
                let probe = s.spawn(|| stage.observed_revision());
                socket.set_nonblocking(true)?;
                let (mut client, _) = loop {
                    if let Ok(client) = socket.accept() {
                        break client;
                    }
                    ensure!(!probe.is_finished(), "Stage did not receive request");
                    thread::sleep(Duration::from_millis(5));
                };
                client.set_read_timeout(Some(Duration::from_secs(2)))?;
                let mut head = [0; 1024];
                let n = client.read(&mut head)?;
                assert!(head[..n].starts_with(b"GET /api/status "));
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )?;
                assert_eq!(probe.join().unwrap().is_ok(), healthy);
                Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn gate_requires_exact_inputs_and_digest() -> Result<()> {
        struct Fixture(GateInput);
        impl Check for Fixture {
            fn inspect(&self, _: &GateInput) -> Result<GateResult> {
                Ok(GateResult {
                    inputs: self.0.clone(),
                    passed: true,
                    artifact_sha256: "1".repeat(64),
                })
            }
        }
        let mut inputs = GateInput {
            repository: "repo".into(),
            candidate: "sha".into(),
            base: "base".into(),
            fingerprint: "inputs".into(),
            gate: "rules".into(),
            tool: "tool-version".into(),
        };
        let check = Fixture(inputs.clone());
        assert!(check_artifact(&check, &inputs, &"1".repeat(64))?);
        assert!(!check_artifact(&check, &inputs, &"2".repeat(64))?);
        inputs.tool = "other".into();
        assert!(!check_artifact(&check, &inputs, &"1".repeat(64))?);
        Ok(())
    }
}
