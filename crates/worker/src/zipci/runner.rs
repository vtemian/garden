use super::{hash, pipeline, validate};
use crate::{field, repository};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustix::process::{kill_process_group, Pid, Signal};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Seek};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FLOOR: u64 = 15 * 1024 * 1024 * 1024;

fn invoke(
    root: &Path,
    guard: &mut impl FnMut() -> Result<()>,
    bin: &str,
    args: &[&str],
) -> Result<Vec<u8>> {
    guard()?;
    // A temporary descriptor keeps a verbose child from blocking periodic lease checks.
    let mut output = tempfile::tempfile_in(root)?;
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("ZIPCI_BENCHMARK_METRICS", "1")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let status = loop {
        match guard().and_then(|_| Ok(child.try_wait()?)) {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                if let Some(pid) = Pid::from_raw(child.id() as i32) {
                    let _ = kill_process_group(pid, Signal::KILL);
                }
                let _ = child.wait();
                return Err(e);
            }
        }
    };
    guard()?;
    ensure!(status.success(), "ZipCI subprocess failed");
    output.rewind()?;
    let mut bytes = Vec::new();
    output.take(1_048_577).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1_048_576, "ZipCI response too large");
    Ok(bytes)
}

pub fn run(
    config: &Value,
    payload: &Value,
    mut heartbeat: impl FnMut() -> Result<()>,
) -> Result<Value> {
    let scratch = Path::new(field(config, "scratch")?).canonicalize()?;
    let reserve = config["min_free_bytes"]
        .as_u64()
        .context("Invalid ZipCI storage reserve")?
        .max(FLOOR);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut guard = || -> Result<()> {
        heartbeat()?;
        ensure!(Instant::now() < deadline, "ZipCI deadline reached");
        let stat = rustix::fs::statvfs(&scratch)?;
        ensure!(
            stat.f_bavail.saturating_mul(stat.f_frsize) > reserve,
            "ZipCI storage reserve reached"
        );
        Ok(())
    };
    guard()?;
    let cli = field(config, "binary")?;
    let profile = field(config, "profile")?;
    let id = field(config, "profile_id")?;
    let spec = pipeline(payload, id)?;
    let candidate = field(payload, "candidate")?;
    let snapshot = field(payload, "snapshot")?;
    ensure!(snapshot.len() <= 1_048_576, "Oversized candidate bundle");

    let dir = tempfile::tempdir_in(&scratch)?;
    let root = dir.path();
    let mut execute = |bin: &str, args: &[&str]| invoke(root, &mut guard, bin, args);
    let check: Value = serde_json::from_slice(&execute(
        cli,
        &["server", "doctor", "--profile", profile, "--json"],
    )?)?;
    ensure!(
        check["ok"] == true
            && check["profile"]
                == json!({
                    "id":id,"fixed_root":true,"writable_root":false,"https_host":null
                }),
        "Unapproved ZipCI profile"
    );

    fs::write(root.join("job.toml"), &spec)?;
    fs::write(root.join("input.bundle"), STANDARD.decode(snapshot)?)?;
    execute("git", &["init", "--bare", "-q", "repo"])?;
    let heads = execute(
        "git",
        &["-C", "repo", "bundle", "unbundle", "../input.bundle"],
    )?;
    ensure!(
        heads == format!("{candidate} refs/candidates/{candidate}\n").as_bytes(),
        "Unexpected candidate refs"
    );
    repository::check_tree(&execute(
        "git",
        &["-C", "repo", "ls-tree", "-z", candidate],
    )?)?;
    let size = execute(
        "git",
        &[
            "-C",
            "repo",
            "cat-file",
            "-s",
            &format!("{candidate}:price.rs"),
        ],
    )?;
    ensure!(
        std::str::from_utf8(&size)?.trim().parse::<usize>()? <= 192,
        "Unexpected source size"
    );

    let raw = execute(
        cli,
        &[
            "client",
            "run",
            "--repo",
            "repo",
            "--rev",
            candidate,
            "--pipeline",
            "job.toml",
            "--json",
            "--jobs",
            "1",
            "--profile",
            profile,
            "--state",
            "state",
            "--artifacts",
            "artifacts",
        ],
    )?;
    let report: Value = serde_json::from_slice(&raw)?;
    let mut artifact = String::new();
    fs::File::open(root.join("artifacts/pricing/proof"))?
        .take(513)
        .read_to_string(&mut artifact)?;
    let evidence = json!({"profile_id":id,"pipeline_sha256":hash(spec),
        "report":report,"artifact":artifact,"status":artifact.lines().last()});
    validate(payload, &evidence, id)?;
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reserve_prevents_even_starting_guest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cfg = json!({"scratch":dir.path(),"min_free_bytes":u64::MAX});
        let err = run(&cfg, &Value::Null, || Ok(())).unwrap_err();
        assert!(err.to_string().contains("reserve"));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn cancellation_interrupts_running_guest() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut ticks = 0;
        let mut guard = || {
            ticks += 1;
            ensure!(ticks < 3, "lease lost");
            Ok(())
        };
        let err = invoke(root.path(), &mut guard, "sleep", &["10"]).unwrap_err();
        assert_eq!(err.to_string(), "lease lost");
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
        Ok(())
    }
}
