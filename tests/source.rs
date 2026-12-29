//! Run the source check from the actual offline guest definition without requiring KVM.
use anyhow::Result;
use std::{fs, process::Command};

#[test]
fn zipci_accepts_rust_and_typescript_and_rejects_other_application_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = &dir.path().join("repo");
    for file in [
        "src/main.rs",
        "Cargo.lock",
        "crates/worker/src/lib.rs",
        "console/app.ts",
        "package-lock.json",
        "ops/launch.sh",
        "garden/static/index.html",
    ] {
        let path = repo.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "# fixture\n")?;
    }
    let script = include_str!("../zipci.toml").split("'''").nth(1).unwrap();
    let check = || {
        Command::new("sh")
            .current_dir(repo)
            .env("ZIPCI_OUT", dir.path())
            .args(["-ec", script])
            .output()
    };
    assert!(check()?.status.success());
    assert_eq!(
        fs::read_to_string(dir.path().join("proof"))?
            .lines()
            .count(),
        7
    );
    for file in [
        "src/web.py",
        "console/chat.jsx",
        "console/app.js",
        "src/server.ts",
        "tests/test_worker.py",
        "console/module.mjs",
        "src/worker.go",
    ] {
        let path = repo.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, "")?;
        assert!(!check()?.status.success(), "{file}");
        fs::remove_file(path)?;
    }
    Ok(())
}
