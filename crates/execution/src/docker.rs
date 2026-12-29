//! Host-owned Docker commands. No checkout or worker supplied mounts or options.
use crate::native;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub fn nonce(bytes: usize) -> Result<String> {
    use std::io::Read;
    let mut random = vec![0; bytes];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.try_lock()?;
    Ok(file)
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub image: String,
    pub path: PathBuf,
    pub provider: String,
}
impl Profile {
    pub fn from_config(root: &Path, provider: &str, data: &Value) -> Result<Self> {
        native::status(provider)?;
        let image = data["image"].as_str().context("missing image")?;
        ensure!(image.strip_prefix("sha256:").is_some_and(|id| hex(id, 64)));
        let path = root.join("profiles").join(provider);
        ensure!(path.is_absolute() && data["profile"].as_str() == path.to_str());
        Ok(Self {
            image: image.into(),
            path,
            provider: provider.into(),
        })
    }

    pub fn check(&self) -> Result<()> {
        let path = &self.path;
        ensure!(
            path.ends_with(&self.provider) && path.canonicalize()?.as_os_str() == path.as_os_str()
        );
        ensure!(path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(c)));
        let meta = path.metadata()?;
        // SAFETY: getuid/getgid do not take pointers and have no preconditions.
        ensure!(
            meta.is_dir() && meta.mode() & 0o077 == 0 && meta.uid() == unsafe { libc::getuid() },
            "expected private agent profile"
        );
        Ok(())
    }

    pub fn lock(&self) -> Result<File> {
        self.check()?;
        lock(&self.path.with_extension("lock"))
    }

    fn base(&self) -> Result<Command> {
        ensure!(self
            .image
            .strip_prefix("sha256:")
            .is_some_and(|id| hex(id, 64)));
        let mut cmd = Command::new("docker");
        cmd.args([
            "run",
            "--pull=never",
            "--rm",
            "--init",
            "--read-only",
            "--network=none",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--log-driver=none",
            "--cpu-shares=64",
        ]);
        Ok(cmd)
    }

    pub fn checkout(&self, name: &str) -> Result<Command> {
        let mut cmd = self.base()?;
        cmd.args([
            "--user=1000:1000",
            "--cpus=3",
            "--memory=6g",
            "--memory-swap=6g",
            "--pids-limit=256",
            "--tmpfs=/tmp:rw,size=256m,mode=1777",
            "--workdir=/tmp",
            "--tmpfs=/home/node:rw,size=64m,mode=700,uid=1000,gid=1000",
            "-e",
            "HOME=/home/node",
        ]);
        self.entry(&mut cmd, name, "180", "agent")?;
        Ok(cmd)
    }

    fn cli(&self) -> Result<Command> {
        self.check()?;
        let mut cmd = self.base()?;
        let home = match self.provider.as_str() {
            "codex" => "CODEX_HOME=/profile",
            "claude" => "CLAUDE_CONFIG_DIR=/profile",
            _ => bail!("unsupported provider"),
        };
        // SAFETY: these read the real identity of the current broker process.
        let user = unsafe { format!("{}:{}", libc::getuid(), libc::getgid()) };
        cmd.args([
            "--pids-limit=128",
            "--memory=1g",
            "--memory-swap=1g",
            "--cpus=1",
            "--tmpfs=/tmp:rw,size=128m,mode=1777",
            "--user",
            &user,
            "-w",
            "/tmp",
            "-e",
            "HOME=/tmp",
            "-e",
            home,
            "--mount",
            &format!("type=bind,src={},dst=/profile", self.path.display()),
        ]);
        Ok(cmd)
    }

    pub fn probe(&self) -> Result<bool> {
        let mut probe = Command::new("timeout");
        let status = probe
            .args(["-k", "2", "12", "docker"])
            .args(self.cli()?.get_args())
            .args([&self.image, "timeout", "8"])
            .args(native::status(&self.provider)?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => bail!("CLI status unavailable"),
        }
    }

    pub fn invoke(
        &self,
        name: &str,
        routes: &crate::egress::Routes,
        operation: Option<&str>,
    ) -> Result<Command> {
        let mut cmd = self.cli()?;
        cmd.args(&routes.flags);
        if let Some(operation) = operation {
            self.entry(&mut cmd, name, "620", "login")?;
            cmd.args([&self.provider, operation]);
        } else {
            self.entry(&mut cmd, name, "152", "native")?;
        }
        Ok(cmd)
    }

    fn entry(&self, cmd: &mut Command, name: &str, timeout: &str, subcommand: &str) -> Result<()> {
        let exe = std::env::current_exe()?;
        let path = exe.to_str().context("invalid executable path")?;
        ensure!(!path.contains(','));
        cmd.args([
            "-i",
            "--name",
            name,
            "--mount",
            &format!("type=bind,src={path},dst=/garden,readonly"),
            &self.image,
            "timeout",
            "-k",
            "2",
            timeout,
            "/garden",
            subcommand,
        ]);
        Ok(())
    }
}

pub(crate) fn remove(name: &str) -> Result<()> {
    ensure!(
        [
            ("garden-model-", 32),
            ("garden-turn-", 32),
            ("garden-signin-", 24)
        ]
        .iter()
        .any(|(prefix, len)| name.strip_prefix(prefix).is_some_and(|id| hex(id, *len))),
        "unexpected container name"
    );
    let output = Command::new("timeout")
        .args(["-k", "2", "8", "docker", "rm", "-f", name])
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        output.status.success()
            || String::from_utf8_lossy(&output.stderr).contains("No such container"),
        "failed to reap managed container"
    );
    Ok(())
}

pub fn reap(marker: &Path) -> Result<()> {
    if marker.try_exists()? {
        let lease = std::fs::read_to_string(marker)?;
        ensure!(hex(&lease, 32), "invalid turn marker");
        for role in ["model", "turn"] {
            remove(&format!("garden-{role}-{lease}"))?;
        }
        std::fs::remove_file(marker)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn host_controls_isolation_and_profile() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("profiles/codex");
        fs::create_dir_all(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o700))?;
        let cfg = json!({"image":format!("sha256:{}","b".repeat(64)),"profile":path});
        let p = Profile::from_config(root.path(), "codex", &cfg)?;
        assert!(Profile::from_config(root.path(), "claude", &cfg).is_err());
        assert!(Profile::from_config(
            root.path(),
            "codex",
            &json!({"image":"latest","profile":path})
        )
        .is_err());
        let lock = p.lock()?;
        assert!(p.lock().is_err());
        drop(lock);
        let turn = format!("{:?}", p.checkout("test")?);
        assert!(
            turn.contains("--cpus=3")
                && turn.contains("--memory=6g")
                && turn.contains("--pids-limit=256")
        );
        assert!(!turn.contains("/profile") && !turn.contains("CODEX_HOME"));
        let cli = format!("{:?}", p.cli()?);
        assert!(cli.contains("CODEX_HOME=/profile") && !cli.contains("CLAUDE_CONFIG_DIR"));
        for cmd in [&turn, &cli] {
            assert!(
                cmd.contains("--network=none")
                    && cmd.contains("--read-only")
                    && cmd.contains("--cap-drop=ALL")
            );
            assert!(!cmd.contains("docker.sock") && !cmd.contains("--env-file"));
        }
        fs::set_permissions(&path, Permissions::from_mode(0o750))?;
        assert!(p.lock().is_err());
        Ok(())
    }

    #[test]
    fn invalid_markers_are_never_passed_to_docker() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), "other")?;
        assert!(reap(file.path()).is_err());
        assert!(remove("fixture").is_err());
        assert!(remove("garden-turn-unrelated").is_err());
        assert!(file.path().exists());
        assert!(hex(&nonce(16)?, 32));
        Ok(())
    }
}
