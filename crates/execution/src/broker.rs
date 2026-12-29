//! Single-slot broker. Only this process gets Docker access on the worker host.
use crate::{
    agent::read_frame,
    docker::{self, Profile},
    login,
    process::readable,
    sandbox,
    signin::Sessions,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

type Providers = BTreeMap<String, Profile>;

fn bind(path: &Path) -> Result<UnixListener> {
    if path.try_exists()? {
        ensure!(path.symlink_metadata()?.file_type().is_socket());
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn auth(
    stream: &UnixStream,
    root: &Path,
    providers: &Providers,
    sessions: &mut Sessions,
) -> Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let request = read_frame(&mut BufReader::new(stream), 4096)?;
    let worker = fs::read_to_string(root.join("signin.worker"))?;
    let p = profile(providers, &request)?;
    let action = request["action"].as_str().context("missing action")?;
    sessions.dispatch(worker.trim(), p, &request, |s| {
        login::start(s, p.clone(), action.to_owned())
    })
}

fn profile<'a>(providers: &'a Providers, body: &Value) -> Result<&'a Profile> {
    providers
        .get(body["provider"].as_str().context("missing provider")?)
        .context("unsupported provider")
}

fn request<'a>(providers: &'a Providers, job: &Value) -> Result<&'a Profile> {
    let obj = job.as_object().context("bad request")?;
    let required = ["provider", "base", "stamp", "snapshot", "goal", "answer"];
    ensure!(required.iter().all(|k| obj.contains_key(*k)));
    ensure!(obj.len() == required.len() + usize::from(obj.contains_key("feedback")));
    profile(providers, job)
}

fn turn(mut stream: UnixStream, profiles: &Providers, marker: &Path, status: &Path) -> Result<()> {
    let deadline = Some(Duration::from_secs(8));
    stream.set_read_timeout(deadline)?;
    stream.set_write_timeout(deadline)?;
    let mut reader = BufReader::new(&stream);
    let job = read_frame(&mut reader, 1 << 20)?;
    let p = request(profiles, &job)?;
    ensure!(reader.buffer().is_empty() && !readable(&stream, 0)?);
    let lease = docker::nonce(16)?;
    let pending = marker.with_extension("tmp");
    fs::write(&pending, &lease)?;
    fs::rename(pending, marker)?;
    let mut next_touch = Instant::now();
    let result = sandbox::execute(p, &lease, &job, |event| {
        ensure!(
            !readable(&stream, 0)?,
            "worker disconnected or sent extra data"
        );
        if Instant::now() >= next_touch {
            // Keep the last probe current without reopening an active CLI profile.
            File::open(status)?.set_modified(SystemTime::now())?;
            next_touch = Instant::now() + Duration::from_secs(5);
        }
        if let Some(value) = event {
            writeln!(stream, "{value}")?;
        }
        Ok(())
    })?;
    fs::remove_file(marker)?;
    writeln!(stream, "{result}")?;
    Ok(())
}

#[derive(Default)]
struct Readiness {
    previous: BTreeMap<String, Probe>,
}
struct Probe {
    stamp: Option<(SystemTime, SystemTime)>,
    deadline: Instant,
    ready: bool,
}

impl Readiness {
    fn stamp(p: &Profile) -> Option<(SystemTime, SystemTime)> {
        Some((
            p.path.metadata().ok()?.modified().ok()?,
            p.path
                .with_extension("lock")
                .metadata()
                .ok()?
                .modified()
                .ok()?,
        ))
    }

    fn update(
        &mut self,
        profiles: &Providers,
        path: &Path,
        probe: impl Fn(&Profile) -> Result<bool>,
    ) -> Result<()> {
        let mut available = BTreeMap::new();
        for (provider, p) in profiles {
            let stamp = Self::stamp(p);
            if self
                .previous
                .get(provider)
                .is_none_or(|entry| stamp != entry.stamp || Instant::now() >= entry.deadline)
            {
                let result = probe(p);
                let seconds = if result.is_ok() { 120 } else { 5 };
                self.previous.insert(
                    provider.clone(),
                    Probe {
                        stamp: Self::stamp(p),
                        deadline: Instant::now() + Duration::from_secs(seconds),
                        ready: result.unwrap_or(false),
                    },
                );
            }
            if self.previous[provider].ready {
                available.insert(provider, &p.image);
            }
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&available)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

pub fn broker(channel: fn(PathBuf)) -> Result<()> {
    let root = PathBuf::from(std::env::var("GARDEN_RUNNER")?);
    ensure!(root.is_absolute() && root.canonicalize()? == root);
    let _instance = docker::lock(&root.join("broker.lock"))?;
    let marker = root.join("active");
    docker::reap(&marker)?;
    let config: BTreeMap<String, Value> =
        serde_json::from_slice(&fs::read(root.join("providers.json"))?)?;
    let mut providers = Providers::new();
    for (name, data) in config {
        let p = Profile::from_config(&root, &name, &data)?;
        login::recover(&p)?;
        p.check()?;
        providers.insert(name, p);
    }
    ensure!(!providers.is_empty());
    let signins = bind(&root.join("signin.sock"))?;
    let path = root.join("broker/build.sock");
    let listener = bind(&path)?;
    let status = path.with_extension("ready");
    let profiles = providers.clone();
    let base = root.clone();
    let logins = thread::Builder::new().spawn(move || {
        let mut sessions = Sessions::default();
        for mut stream in signins.incoming().flatten() {
            let response = auth(&stream, &base, &profiles, &mut sessions)
                .unwrap_or_else(|_| json!({"state":"failed"}));
            let _ = writeln!(stream, "{response}");
        }
    })?;
    let remote = if root.join("signin.key").try_exists()? {
        Some(thread::Builder::new().spawn(move || channel(root))?)
    } else {
        None
    };
    let mut readiness = Readiness::default();
    while !logins.is_finished() && remote.as_ref().is_none_or(|t| !t.is_finished()) {
        readiness.update(&providers, &status, |p| {
            let _lock = p.lock()?;
            p.probe()
        })?;
        if readable(&listener, 5000)?
            && turn(listener.accept()?.0, &providers, &marker, &status).is_err()
        {
            docker::reap(&marker)?;
            eprintln!("Build interrupted");
        }
    }
    anyhow::bail!("sign-in service stopped")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_host_controls_launch_options() -> Result<()> {
        let p = Profile {
            provider: "codex".into(),
            path: "/private".into(),
            image: "trusted".into(),
        };
        let providers = BTreeMap::from([(p.provider.clone(), p)]);
        let job = json!({"provider":"codex","base":"a","stamp":10,"goal":{},"answer":"","snapshot":"abc"});
        request(&providers, &job)?;
        for k in ["provider", "lease", "mount", "image"] {
            let mut input = job.clone();
            input[k] = json!("other");
            assert!(request(&providers, &input).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_ready_images_advertised_until_login_changes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("build.ready");
        let p = Profile {
            provider: "codex".into(),
            path: home.path().join("codex"),
            image: "trusted".into(),
        };
        let providers = BTreeMap::from([(p.provider.clone(), p)]);
        let mut cache = Readiness::default();
        cache.update(&providers, &path, |_| Ok(true))?;
        cache.update(&providers, &path, |_| panic!("reopened"))?;
        assert_eq!(fs::read_to_string(&path)?, r#"{"codex":"trusted"}"#);
        File::create(home.path().join("codex"))?;
        File::create(home.path().join("codex.lock"))?;
        cache.update(&providers, &path, |_| Ok(false))?;
        assert_eq!(fs::read_to_string(&path)?, "{}");
        Ok(())
    }
}
