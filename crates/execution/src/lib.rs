//! Private builder, model and sandbox protocols.
mod protocol;

pub use protocol::{redact, result, usage, Events};
pub mod agent;
mod broker;
pub mod docker;
pub mod egress;
pub mod login;
pub mod native;
pub mod process;
pub mod sandbox;
pub mod signin;
pub use broker::broker;

/// Route container entry points. Remote broker installations call broker(channel).
pub fn run(command: &str, args: &[String]) -> anyhow::Result<()> {
    match command {
        "agent" => agent::run(),
        "native" => native::run(),
        "login" => native::login(args),
        "broker" => broker(|_| {}),
        "exercise" if args.len() == 1 => sandbox::exercise(&args[0]),
        _ => anyhow::bail!("unexpected builder command"),
    }
}
