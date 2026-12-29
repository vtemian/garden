//! Verify an immutable source archive against a receipt delivered over the trusted ZipCI channel.
mod adapters;
pub use adapters::*;

use crate::{field, hex_id, zipci};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn component(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.')
}

pub fn manifest(root: &Path) -> Result<String> {
    ensure!(
        root.symlink_metadata()?.is_dir(),
        "Expected a release directory"
    );
    // Match LC_ALL=C sorting of complete relative paths in the fixed ZipCI job.
    let mut entries = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("Invalid source path")?;
            ensure!(
                name.bytes().all(|c| component(c) || c == b'/'),
                "Unexpected source path"
            );
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            ensure!(meta.is_file(), "Unexpected release entry");
            let mode = if meta.mode() & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            };
            let digest = zipci::hash(fs::read(&path)?);
            entries.insert(name.to_owned(), format!("{mode} {digest} {name}\n"));
        }
    }
    Ok(entries.into_values().collect())
}

pub fn verify(root: &Path) -> Result<()> {
    ensure!(!root.is_symlink(), "Unexpected release symlink");
    let root = root.canonicalize()?;
    let instance = root
        .parent()
        .and_then(Path::parent)
        .context("Expected releases/<sha>")?;
    let sha = hex_id(
        root.file_name()
            .and_then(|v| v.to_str())
            .context("Missing revision")?,
        40,
    )?;
    let cfg: Value = serde_json::from_slice(&fs::read(instance.join("edge/config.json"))?)?;
    let profile = hex_id(field(&cfg["projects"]["parcel"], "profile")?, 64)?;
    let receipt: Value = serde_json::from_slice(&fs::read(
        instance.join("receipts").join(format!("{sha}.json")),
    )?)?;
    ensure!(
        receipt["profile"]
            == json!({"id":profile,"fixed_root":true,"writable_root":false,"https_host":null}),
        "Unapproved ZipCI profile"
    );
    let report = &receipt["report"];
    let job = &report["jobs"]["garden"];
    ensure!(
        report["commit"] == sha
            && report["passed"] == true
            && report["executed"] == 1
            && report["executor_calls"] == 1
            && report["hits"] == 0
            && report["benchmark"]["vm_launches"] == 1
            && report["jobs"]
                .as_object()
                .is_some_and(|jobs| jobs.len() == 1)
            && job["status"] == "executed",
        "Expected an uncached ZipCI execution of the selected release"
    );
    let proof = field(&receipt, "proof")?;
    ensure!(
        !proof.is_empty()
            && job["digest"] == zipci::artifact_digest(proof.as_bytes())
            && proof == manifest(&root)?,
        "ZipCI release manifest mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn exact_release_paths_modes_content_and_provenance() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let sha = "a".repeat(40);
        let profile = "b".repeat(64);
        let source = root.join("releases").join(&sha);
        fs::create_dir_all(source.join("ops"))?;
        fs::create_dir(root.join("edge"))?;
        fs::create_dir(root.join("receipts"))?;
        let config = json!({"projects":{"parcel":{"profile":profile}}});
        fs::write(root.join("edge/config.json"), config.to_string())?;
        let installer = source.join("ops/check.sh");
        let text = source.join("ops.txt");
        fs::write(&installer, "exit 0\n")?;
        fs::set_permissions(&installer, fs::Permissions::from_mode(0o700))?;
        fs::write(&text, "source")?;
        let proof = format!(
            "100644 {} ops.txt\n100755 {} ops/check.sh\n",
            zipci::hash("source"),
            zipci::hash("exit 0\n")
        );
        let receipt = json!({
            "profile":{"id":profile,"fixed_root":true,"writable_root":false,"https_host":null},
            "proof":proof,
            "report":{"commit":sha,"passed":true,"executed":1,"executor_calls":1,"hits":0,
                "benchmark":{"vm_launches":1},"jobs":{"garden":{"status":"executed","digest":zipci::artifact_digest(proof.as_bytes())}}}
        });
        let receipt_file = root.join("receipts").join(format!("{sha}.json"));
        for (path, value) in [
            ("/report/commit", json!("c".repeat(40))),
            ("/report/hits", json!(1)),
            ("/profile/writable_root", json!(true)),
            ("/report/passed", json!(false)),
            ("/report/benchmark/vm_launches", json!(0)),
            ("/report/jobs/garden/digest", json!("d".repeat(64))),
        ] {
            let mut bad = receipt.clone();
            *bad.pointer_mut(path).unwrap() = value;
            fs::write(&receipt_file, bad.to_string())?;
            assert!(verify(&source).is_err());
        }
        fs::write(receipt_file, receipt.to_string())?;
        verify(&source)?;
        fs::set_permissions(&installer, fs::Permissions::from_mode(0o600))?;
        assert!(verify(&source).is_err());
        fs::set_permissions(&installer, fs::Permissions::from_mode(0o700))?;
        fs::write(&text, "changed")?;
        assert!(verify(&source).is_err());
        fs::remove_file(&text)?;
        symlink(&installer, &text)?;
        assert!(manifest(&source).is_err());
        Ok(())
    }
}
