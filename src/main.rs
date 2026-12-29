//! Single binary, separate processes and privilege boundaries.
use anyhow::{bail, ensure, Context, Result};
use garden::{channel, control, is_hex, service, string, web};
use garden_execution::docker::Profile;
use garden_worker::release::{self, Deployment};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn config(root: &Path) -> Result<Value> {
    ensure!(
        root.is_absolute() && root.canonicalize()? == root,
        "Invalid runner path"
    );
    let cfg = serde_json::from_slice(&fs::read(root.join("worker.json"))?)?;
    ensure!(
        channel::address(&cfg)?.port() > 0 && is_hex(string(&cfg, "runtime")?, 64),
        "Invalid worker settings"
    );
    Ok(cfg)
}

fn check_builder(root: &Path) -> Result<String> {
    let cfg = config(root)?;
    let providers: Value = serde_json::from_slice(&fs::read(root.join("providers.json"))?)?;
    let providers = providers.as_object().context("Missing providers")?;
    let image = fs::read_to_string(root.join("native.id"))?;
    let image = image.trim();
    let tools = cfg["tools"].as_array().context("Missing tools")?;
    ensure!(
        !tools.is_empty()
            && tools.len() == providers.len()
            && image == format!("sha256:{}", string(&cfg, "runtime")?)
            && cfg["brokers"] == json!(["/sockets/build.sock"])
            && cfg["relay"] == "/sockets/api.sock"
            && cfg["data"] == "/data"
            && cfg["ca"] == "/ca.pem"
            && root.join("ca.pem").is_file()
            && cfg.get("zipci").is_none(),
        "Check broker scope and private paths"
    );
    for (name, data) in providers {
        let p = Profile::from_config(root, name, data)?;
        ensure!(
            tools.contains(&json!(name)) && image == p.image,
            "Unexpected tools or native image"
        );
        if !p.path.try_exists()? && !p.path.is_symlink() {
            // A crash between promotion renames may leave only the previous profile.
            let old = p.path.with_file_name(format!(".signin-{name}")).join("old");
            ensure!(
                old.is_dir() && old.canonicalize()? == old,
                "Missing profile"
            );
        } else {
            p.check()?;
        }
    }
    Ok(channel::address(&cfg)?.to_string())
}

fn check_verifier(root: &Path, scratch: &Path) -> Result<()> {
    let cfg = config(root)?;
    ensure!(
        cfg["tools"] == json!(["zipci"])
            && cfg["runtime"] == cfg["zipci"]["profile_id"]
            && Path::new(string(&cfg, "data")?) == root.join("data")
            && Path::new(string(&cfg["zipci"], "scratch")?) == scratch
            && cfg.get("brokers").is_none(),
        "Check verification scope and private paths"
    );
    Ok(())
}

fn ready(socket: &Path, revision: &str) -> Result<()> {
    let home = socket.parent().context("Missing state path")?;
    ensure!(
        release::Stage(socket).observed_revision()? == revision,
        "Revision unavailable"
    );
    let mut tls = channel::client(
        channel::address(&control::config(home)?)?,
        &home.join("../edge/server.pem"),
    )?;
    tls.conn.complete_io(&mut tls.sock)?;
    Ok(())
}

fn main() -> Result<()> {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let args: Vec<_> = env::args().skip(1).collect();
    let (cmd, rest) = args.split_first().context("Expected a Garden command")?;
    let home = || env::var("GARDEN_HOME").map(PathBuf::from);
    let built = option_env!("GARDEN_BUILD_REVISION").unwrap_or("development");
    if built != "development" {
        ensure!(is_hex(built, 40), "Invalid build revision");
        if matches!(cmd.as_str(), "web" | "control") {
            ensure!(
                garden::queries::revision() == built,
                "Binary revision mismatch"
            );
        }
    }
    match (cmd.as_str(), rest) {
        ("revision", []) => {
            println!("{built}");
            Ok(())
        }
        ("web", []) => web::run(&home()?),
        ("control", []) => service::run(&home()?),
        ("worker", []) => garden_worker::worker(),
        ("broker", []) => garden_execution::broker(channel::maintain),
        ("agent" | "native" | "login" | "exercise", _) => garden_execution::run(cmd, rest),
        ("release", []) => release::verify(&env::current_dir()?),
        ("confirm", [repo, branch, revision, socket]) => {
            release::confirm(repo, branch, revision, Path::new(socket))
        }
        ("ready", [socket, revision]) => ready(Path::new(socket), revision),
        ("check-builder", [root]) => {
            println!("{}", check_builder(Path::new(root))?);
            Ok(())
        }
        ("check-verifier", [root, scratch]) => check_verifier(Path::new(root), Path::new(scratch)),
        _ => bail!("Unexpected Garden command or arguments"),
    }
}

#[test]
fn separate_builder_and_verification_scopes() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let profile = root.join("profiles/codex");
    fs::create_dir_all(&profile)?;
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o700))?;
    let runtime = "a".repeat(64);
    let image = format!("sha256:{runtime}");
    fs::write(root.join("ca.pem"), "fixture")?;
    fs::write(root.join("native.id"), &image)?;
    fs::write(
        root.join("providers.json"),
        json!({"codex":{"image":image,"profile":profile}}).to_string(),
    )?;
    let file = root.join("worker.json");
    let builder = json!({"runtime":runtime,"data":"/data","ca":"/ca.pem","relay":"/sockets/api.sock","brokers":["/sockets/build.sock"],"tools":["codex"],"address":"127.0.0.1","port":9447});
    fs::write(&file, builder.to_string())?;
    assert_eq!(check_builder(root)?, "127.0.0.1:9447");
    assert!(check_verifier(root, root).is_err());
    let verifier = json!({"runtime":runtime,"tools":["zipci"],"data":root.join("data"),"address":"127.0.0.1","port":9447,"zipci":{"profile_id":runtime,"scratch":root}});
    fs::write(&file, verifier.to_string())?;
    check_verifier(root, root)?;
    assert!(check_verifier(root, &root.join("other")).is_err());
    assert!(check_builder(root).is_err());
    Ok(())
}
