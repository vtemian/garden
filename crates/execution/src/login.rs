//! Native sign-in with staged profiles and restart recovery under the instance lock.
use crate::{
    docker::{self, Profile},
    egress::Routes,
    process::{Container, Readiness},
    signin::Shared,
};
use anyhow::{ensure, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, SystemTime};

const OPENAI: &str = "https://auth.openai.com/codex/device";

fn challenge(provider: &str, bytes: &[u8]) -> Result<Option<Value>> {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[\d;]*m").unwrap());
    static CODE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Z0-9]{4,6}-[A-Z0-9]{4,6}$").unwrap());
    static CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^https://claude\.ai/oauth/authorize\?[a-zA-Z0-9._~%&=+/-]{10,3072}$").unwrap()
    });
    ensure!(bytes.len() <= 16_384);
    let output = String::from_utf8_lossy(bytes);
    let plain = ANSI.replace_all(&output, "");
    let Some((complete, _)) = plain.rsplit_once('\n') else {
        return Ok(None);
    };
    let mut lines = complete.lines().map(str::trim);
    Ok(match provider {
        "codex" if lines.any(|s| s == OPENAI) => lines
            .find(|s| CODE.is_match(s))
            .map(|code| json!({"url":OPENAI,"code":code})),
        "claude" if plain.contains("Paste code here") => lines
            .find(|s| CLAUDE.is_match(s))
            .map(|url| json!({"url":url})),
        _ => None,
    })
}

fn invoke(session: &Shared, profile: &Profile, dir: &Path, op: &str) -> Result<bool> {
    let name = format!("garden-signin-{}", docker::nonce(12)?);
    let routes = Routes::outbound(&profile.provider)?;
    let cmd = profile.invoke(&name, &routes, Some(op))?;
    fs::write(dir.join("container"), &name)?;
    let mut child = Container::spawn(cmd, name, 620, 16384, true)?;
    let mut output = Vec::new();
    let mut sent = false;
    loop {
        let response = {
            let mut s = session.lock().unwrap();
            if !s.live() {
                return Ok(false);
            }
            s.take_response()
        };
        if let Some(code) = response {
            ensure!(!sent);
            child.send(code.as_bytes(), false)?;
            sent = true;
        }
        match child.next_chunk()? {
            Readiness::Silence => continue,
            Readiness::Exit(ok) => return Ok(ok),
            Readiness::Data(bytes) => output.extend(bytes),
        }
        if !sent {
            if let Some(info) = challenge(&profile.provider, &output)? {
                session.lock().unwrap().show(info);
            }
        }
    }
}

fn scratch(profile: &Profile) -> PathBuf {
    profile
        .path
        .with_file_name(format!(".signin-{}", profile.provider))
}

pub fn recover(profile: &Profile) -> Result<()> {
    let dir = scratch(profile);
    if !dir.try_exists()? {
        return Ok(());
    }
    ensure!(dir.canonicalize()? == dir && dir.is_dir());
    let marker = dir.join("container");
    if marker.try_exists()? {
        let name = fs::read_to_string(marker)?;
        ensure!(name
            .strip_prefix("garden-signin-")
            .is_some_and(|id| docker::hex(id, 24)));
        docker::remove(&name)?;
    }
    let old = dir.join("old");
    if !profile.path.try_exists()? && old.is_dir() {
        ensure!(old.canonicalize()? == old);
        fs::rename(old, &profile.path)?;
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

fn authenticate(
    session: &Shared,
    profile: &Profile,
    op: &str,
    dir: &Path,
    probe: impl Fn(&Profile) -> Result<bool>,
    interactive: impl Fn(&Shared, &Profile, &Path, &str) -> Result<bool>,
) -> Result<bool> {
    let active = probe(profile)?;
    if !session.lock().unwrap().live() {
        return Ok(false);
    }
    if op == "logout" {
        return Ok(!active || (interactive(session, profile, dir, op)? && !probe(profile)?));
    }
    if active {
        return Ok(true);
    }
    let staged = Profile {
        path: dir.join(&profile.provider),
        ..profile.clone()
    };
    fs::DirBuilder::new().mode(0o700).create(&staged.path)?;
    if !interactive(session, &staged, dir, op)? || !probe(&staged)? {
        return Ok(false);
    }
    let live = profile.path.clone();
    let old = dir.join("old");
    session.lock().unwrap().prepare(move || {
        fs::rename(&live, old)?;
        fs::rename(staged.path, live)?;
        Ok(())
    });
    loop {
        {
            let s = session.lock().unwrap();
            if s.installed() || !s.live() {
                return Ok(s.installed());
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn run(session: &Shared, profile: &Profile, op: &str) -> Result<bool> {
    let lock = profile.lock()?;
    let dir = scratch(profile);
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let result = authenticate(session, profile, op, &dir, Profile::probe, invoke);
    recover(profile)?;
    lock.set_modified(SystemTime::now())?;
    result
}

pub fn start(session: Shared, profile: Profile, op: String) {
    let target = session.clone();
    if thread::Builder::new()
        .spawn(move || {
            let ok = run(&target, &profile, &op).unwrap_or(false);
            target.lock().unwrap().finish(ok);
        })
        .is_err()
    {
        session.lock().unwrap().finish(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signin::Sessions;
    #[test]
    fn only_complete_native_challenges_leave_the_host() -> Result<()> {
        let codex = "\x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\r\n  ABCD-12345";
        assert!(challenge("codex", codex.as_bytes())?.is_none());
        let reply = format!("{codex}\nprivate\n");
        assert_eq!(
            challenge("codex", reply.as_bytes())?,
            Some(json!({"url":OPENAI,"code":"ABCD-12345"}))
        );
        assert!(challenge("codex", reply.replace(".com", ".com.evil").as_bytes())?.is_none());
        let url = "https://claude.ai/oauth/authorize?request_id=example123";
        let reply = format!("{url}\nPaste code here if prompted > ");
        assert_eq!(
            challenge("claude", reply.as_bytes())?,
            Some(json!({"url":url}))
        );
        assert!(challenge("claude", reply.replace(".ai/", ".ai@other/").as_bytes())?.is_none());
        assert!(challenge("claude", url.as_bytes())?.is_none());
        assert!(challenge("claude", &[0; 16385]).is_err());
        Ok(())
    }

    #[test]
    fn staged_credentials_require_probe_and_fresh_poll() -> Result<()> {
        for (verified, confirm) in [(false, false), (true, false), (true, true)] {
            let home = tempfile::tempdir()?;
            let profile = Profile {
                path: home.path().join("codex"),
                provider: "codex".into(),
                image: "sha256:image".into(),
            };
            let dir = scratch(&profile);
            fs::create_dir(&dir)?;
            fs::create_dir(&profile.path)?;
            let worker = "1".repeat(24);
            let mut cmd = json!({"worker":worker,"action":"login","provider":"codex","runtime":"image","token":"2".repeat(32)});
            let mut sessions = Sessions::default();
            let mut target = None;
            sessions.dispatch(&worker, &profile, &cmd, |owner| target = Some(owner))?;
            let session = target.unwrap();
            let ok = thread::scope(|scope| -> Result<bool> {
                let task = scope.spawn(|| {
                    authenticate(
                        &session,
                        &profile,
                        "login",
                        &dir,
                        |p| Ok(verified && p.path != profile.path),
                        |_, p, _, _| {
                            assert_ne!(p.path, profile.path);
                            fs::write(p.path.join("fixture"), "")?;
                            Ok(true)
                        },
                    )
                });
                cmd["action"] = json!(if confirm { "poll" } else { "cancel" });
                for _ in 0..100 {
                    if task.is_finished() {
                        break;
                    }
                    sessions.dispatch(&worker, &profile, &cmd, |_| panic!())?;
                    thread::sleep(Duration::from_millis(10));
                }
                if !task.is_finished() {
                    cmd["action"] = json!("cancel");
                    sessions.dispatch(&worker, &profile, &cmd, |_| panic!())?;
                }
                task.join().unwrap()
            })?;
            recover(&profile)?;
            assert_eq!(ok, confirm);
            assert_eq!(profile.path.join("fixture").exists(), confirm);
            assert!(!dir.exists());
        }
        Ok(())
    }

    #[test]
    fn restore_profile_between_renames() -> Result<()> {
        let home = tempfile::tempdir()?;
        let p = Profile {
            path: home.path().join("claude"),
            provider: "claude".into(),
            image: String::new(),
        };
        let dir = scratch(&p);
        fs::create_dir_all(dir.join("old"))?;
        fs::write(dir.join("old/before"), "")?;
        fs::write(dir.join("container"), "unmanaged")?;
        assert!(recover(&p).is_err());
        fs::remove_file(dir.join("container"))?;
        recover(&p)?;
        assert!(p.path.join("before").exists());
        assert!(!dir.exists());
        Ok(())
    }
}
