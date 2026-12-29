use crate::{field, hex_id};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const MAIN: &str = "refs/heads/main";
const PREFIX: &str = "pub fn total(n: u32) -> u64 {\n    let n = u64::from(n);\n    ";
const SUFFIX: &str = "\n}\n";

pub(crate) fn source(expression: &str) -> String {
    format!("{PREFIX}{expression}{SUFFIX}")
}

pub struct Repository {
    pub path: PathBuf,
}

pub(crate) fn check_tree(listing: &[u8]) -> Result<()> {
    let id = listing
        .strip_prefix(b"100644 blob ")
        .and_then(|line| line.strip_suffix(b"\tprice.rs\0"))
        .context("Unexpected tree")?;
    hex_id(std::str::from_utf8(id)?, 40)?;
    Ok(())
}

impl Repository {
    pub(crate) fn git(&self, args: &[&str], data: &str, stamp: Option<i64>) -> Result<Vec<u8>> {
        let mut cmd = Command::new("timeout");
        cmd.current_dir(&self.path)
            .args(["-k", "2", "10", "git"])
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        for role in ["AUTHOR", "COMMITTER"] {
            cmd.env(format!("GIT_{role}_NAME"), "Garden worker")
                .env(format!("GIT_{role}_EMAIL"), "worker@garden.invalid");
            if let Some(stamp) = stamp {
                cmd.env(format!("GIT_{role}_DATE"), format!("@{stamp} +0000"));
            }
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let sent = child
            .stdin
            .take()
            .context("Git stdin unavailable")?
            .write_all(data.as_bytes());
        let output = child.wait_with_output()?;
        sent?;
        ensure!(output.status.success(), "Git {} failed", args[0]);
        Ok(output.stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.git(args, "", None)?)?
            .trim_end_matches('\n')
            .to_owned())
    }
    pub fn initialize(&self) -> Result<()> {
        fs::create_dir_all(&self.path)?;
        self.text(&["init", "--bare", "-b", "main"])?;
        if self.text(&["for-each-ref", MAIN])?.is_empty() {
            let first = self.commit("n", None, 1700000000)?;
            self.text(&["update-ref", MAIN, &first, &"0".repeat(40)])?;
        }
        Ok(())
    }
    pub fn head(&self) -> Result<String> {
        self.text(&["rev-parse", "--verify", MAIN])
    }
    pub fn expression(&self, sha: &str) -> Result<String> {
        hex_id(sha, 40)?;
        let listing = self.git(&["ls-tree", "-z", sha], "", None)?;
        // Historical bases remain readable. Only a reviewed proposal can change the target.
        let (file, prefix, suffix) = if let Some(id) = listing
            .strip_prefix(b"100644 blob ")
            .and_then(|s| s.strip_suffix(b"\tprice.py\0"))
        {
            hex_id(std::str::from_utf8(id)?, 40)?;
            ("price.py", "def total(n):\n    return ", "\n")
        } else {
            check_tree(&listing)?;
            ("price.rs", PREFIX, SUFFIX)
        };
        let bytes = self.git(&["show", &format!("{sha}:{file}")], "", None)?;
        Ok(std::str::from_utf8(&bytes)?
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
            .context("Unexpected source")?
            .to_owned())
    }
    pub fn snapshot(&self, base: &str) -> Result<Value> {
        ensure!(self.head()? == base, "Base moved before dispatch");
        Ok(json!(STANDARD.encode(self.git(
            &["bundle", "create", "-", MAIN],
            "",
            None
        )?)))
    }

    pub fn checkout(&self, snapshot: &str, base: &str) -> Result<()> {
        fs::create_dir(&self.path)?;
        let bundle = self.path.canonicalize()?.with_file_name("input.bundle");
        fs::File::create_new(&bundle)?.write_all(&STANDARD.decode(snapshot)?)?;
        self.text(&[
            "clone",
            "--quiet",
            "-b",
            "main",
            bundle.to_str().context("Invalid bundle path")?,
            ".",
        ])?;
        ensure!(self.head()? == base, "Wrong worker base");
        self.text(&["switch", "-c", "proposal"])?;
        Ok(())
    }
    pub fn commit(&self, expression: &str, base: Option<&str>, stamp: i64) -> Result<String> {
        ensure!(
            (1..=120).contains(&expression.len())
                && expression.bytes().all(|b| (32..=126).contains(&b)),
            "Expected short printable expression"
        );
        let object = |args: &[&str], data: &str| -> Result<String> {
            let raw = String::from_utf8(self.git(args, data, Some(stamp))?)?;
            Ok(hex_id(raw.trim_end(), 40)?.to_owned())
        };
        let blob = object(&["hash-object", "-w", "--stdin"], &source(expression))?;
        let tree = object(&["mktree"], &format!("100644 blob {blob}\tprice.rs\n"))?;
        match base {
            Some(parent) => object(
                &["commit-tree", &tree, "-p", hex_id(parent, 40)?],
                "Update parcel pricing\n",
            ),
            None => object(&["commit-tree", &tree], "Initialize parcel pricing\n"),
        }
    }

    pub fn propose(&self, expression: &str, base: &str, stamp: i64) -> Result<Value> {
        let sha = self.commit(expression, Some(base), stamp)?;
        self.text(&["reset", "--hard", &sha])?;
        ensure!(
            self.text(&["branch", "--show-current"])? == "proposal"
                && self.text(&["status", "--porcelain"])?.is_empty()
                && self.text(&["rev-parse", "HEAD"])? == sha,
            "Expected clean proposal branch"
        );
        Ok(json!({"sha":sha,"expression":expression}))
    }

    // Only the expression is accepted from a builder. Reconstruct the tree and commit locally.
    pub fn import_proposal(
        &self,
        proposal: &Value,
        base: &str,
        stamp: i64,
    ) -> Result<(String, String)> {
        ensure!(
            proposal.as_object().is_some_and(|o| o.len() == 2),
            "Unexpected worker fields"
        );
        let sha = self.commit(field(proposal, "expression")?, Some(base), stamp)?;
        ensure!(proposal["sha"] == sha, "Commit mismatch");
        self.text(&["update-ref", &format!("refs/candidates/{sha}"), &sha])?;
        let diff = self.text(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            base,
            &sha,
        ])?;
        Ok((sha, diff))
    }
    pub fn publish(&self, sha: &str, base: &str) -> Result<()> {
        hex_id(sha, 40)?;
        hex_id(base, 40)?;
        ensure!(
            self.text(&["rev-list", "--parents", "-1", sha])? == format!("{sha} {base}"),
            "Expected one fast-forward commit"
        );
        self.text(&["update-ref", MAIN, sha, base])?;
        ensure!(self.head()? == sha, "Unexpected integration tip");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconstruct_publish_and_fence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = Repository {
            path: dir.path().join("parcel.git"),
        };
        let worker = Repository {
            path: dir.path().join("worker"),
        };
        host.initialize()?;
        let base = host.head()?;
        worker.checkout(host.snapshot(&base)?.as_str().unwrap(), &base)?;
        let stamp = 1770000000;
        let result = worker.propose("n * 5 + 2", &base, stamp)?;
        for (key, value) in [
            ("done", json!(true)),
            ("sha", json!("main")),
            ("expression", json!("4")),
        ] {
            let mut bad = result.clone();
            bad[key] = value;
            assert!(host.import_proposal(&bad, &base, stamp).is_err());
        }
        let (sha, diff) = host.import_proposal(&result, &base, stamp)?;
        assert_eq!(host.head()?, base);
        assert!(diff.contains("+    n * 5 + 2"));
        assert!(Command::new("rustc")
            .current_dir(&worker.path)
            .args(["--crate-type=lib", "--emit=metadata", "price.rs"])
            .status()?
            .success());
        host.publish(&sha, &base)?;
        assert_eq!(host.expression(&host.head()?)?, "n * 5 + 2");
        let other = host.commit("1", Some(&base), stamp)?;
        assert!(host.publish(&other, &base).is_err());
        assert!(host.snapshot(&base).is_err());
        assert_eq!(host.head()?, sha);
        Ok(())
    }
}
