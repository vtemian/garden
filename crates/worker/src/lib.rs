//! Private Garden worker protocols and the independent Parcel verification adapter.
pub mod client;
mod daemon;
pub use client::tls_config;
pub use daemon::worker;
mod repository;
pub use repository::Repository;

use anyhow::{ensure, Context, Result};
use serde_json::Value;

fn field<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    item[key].as_str().with_context(|| format!("Missing {key}"))
}

fn hex_id(id: &str, len: usize) -> Result<&str> {
    ensure!(
        id.len() == len
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Invalid identifier"
    );
    Ok(id)
}
pub mod assignment;
pub mod metrics;
pub mod release;
pub mod verifier;
pub mod zipci;
