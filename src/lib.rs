//! Garden's durable control plane.
use anyhow::{anyhow, Result};
use rand::{rngs::OsRng, RngCore};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn token(bytes: usize) -> String {
    let mut buffer = vec![0; bytes];
    OsRng.fill_bytes(&mut buffer);
    hex::encode(buffer)
}
pub fn string<'a>(v: &'a Value, field: &str) -> Result<&'a str> {
    v[field]
        .as_str()
        .ok_or_else(|| anyhow!("Expected a string field {field}"))
}
pub fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
pub mod channel;
pub mod commands;
pub mod control;
pub mod definition;
pub mod fleet;
pub mod http;
pub mod journal;
pub mod presence;
pub mod queries;
pub mod scheduler;
pub mod service;
pub mod signin;
pub mod web;
