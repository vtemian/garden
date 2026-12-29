use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

pub fn redact(text: &str) -> String {
    static ENV: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^[A-Z0-9_]+=.*(?:\n|$)").unwrap());
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\bgh[po]_[\w-]+|\bgithub_pat_\w+|\bcrsr_[\w-]+|\bsk-[\w-]+",
            r"|\bxox[a-z]-[\w-]+|\bBearer\s+\S+|\bx-access-token:\S+"
        ))
        .unwrap()
    });
    TOKEN
        .replace_all(&ENV.replace_all(text, ""), "[redacted]")
        .into_owned()
}

pub fn usage(data: &Value) -> Result<()> {
    let obj = data.as_object().context("missing usage")?;
    ensure!(obj
        .keys()
        .all(|k| matches!(k.as_str(), "session" | "outcome" | "cost" | "tokens")));
    ensure!(matches!(
        data["outcome"].as_str(),
        Some("ok" | "limited" | "budget" | "error" | "invalid")
    ));
    let session = data["session"].as_str().context("missing session")?;
    ensure!(
        session.len() <= 80
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    );
    if let Some(tokens) = data.get("tokens") {
        ensure!(tokens.as_u64().is_some_and(|n| n <= 100_000_000));
    }
    let cost = data.get("cost").context("missing cost")?;
    ensure!(cost.is_null() || cost.as_f64().is_some_and(|n| (0.0..=1000.0).contains(&n)));
    Ok(())
}

pub fn result(event: &Value) -> Result<Value> {
    ensure!(event.as_object().is_some_and(|obj| obj.len() == 1));
    if let Some(q) = event["question"].as_str() {
        let q = redact(q);
        ensure!(!q.trim().is_empty());
        return Ok(json!({"question": q.chars().take(400).collect::<String>()}));
    }
    if let Some(draft) = event["brainstorm"].as_str() {
        ensure!(draft.chars().count() <= 1400);
        return Ok(json!({"brainstorm": redact(draft)}));
    }
    ensure!(event["proposal"].is_object(), "unexpected sandbox event");
    Ok(event.clone())
}

/// Checkout is a one-time event. Only the broker may provide the model reply.
#[derive(Default)]
pub struct Events {
    started: bool,
    usage: Option<Value>,
    result: Option<Value>,
    size: usize,
}

impl Events {
    pub fn push(&mut self, line: &[u8]) -> Result<Option<Value>> {
        ensure!(line.len() <= 4096 && self.result.is_none());
        self.size += line.len() + 1;
        ensure!(self.size <= 16384, "sandbox output exceeded budget");
        let event: Value = serde_json::from_slice(line)?;
        ensure!(event.as_object().is_some_and(|obj| obj.len() == 1));
        if !self.started {
            ensure!(event["checkout"].is_object());
            self.started = true;
            return Ok(Some(event));
        }
        if let Some(log) = event["log"].as_str() {
            let text = redact(log);
            let start = text.chars().count().saturating_sub(500);
            return Ok(Some(
                json!({"log": text.chars().skip(start).collect::<String>()}),
            ));
        }
        if let Some(data) = event.get("usage") {
            ensure!(self.usage.is_none(), "duplicate usage");
            usage(data)?;
            self.usage = Some(data.clone());
        } else {
            ensure!(self.usage.is_some());
            self.result = Some(result(&event)?);
        }
        Ok(None)
    }

    pub fn finish(self) -> Result<Value> {
        let data = self.usage.context("missing usage")?;
        if (data["outcome"] == "ok") != self.result.is_some() {
            bail!("incomplete sandbox result")
        }
        Ok(json!({"usage": data, "result": self.result}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BEGIN: &[u8] = br#"{"checkout":{"branch":"proposal"}}"#;
    const OK: &[u8] = br#"{"usage":{"session":"agent","outcome":"ok","cost":null,"tokens":1}}"#;

    #[test]
    fn validates_and_redacts() -> Result<()> {
        let mut events = Events::default();
        events.push(BEGIN)?;
        assert_eq!(
            events.push(br#"{"log":"TOKEN=secret\nBearer hidden"}"#)?,
            Some(json!({"log":"[redacted]"}))
        );
        events.push(OK)?;
        events.push(br#"{"question":"Which price?"}"#)?;
        assert_eq!(events.finish()?["result"]["question"], "Which price?");
        assert!(result(&json!({"question":"\n"})).is_err());
        assert!(result(&json!({"brainstorm":"x".repeat(1401)})).is_err());
        Ok(())
    }

    #[test]
    fn cannot_claim_a_host_action_or_emit_multiple_results() -> Result<()> {
        let mut events = Events::default();
        assert!(events.push(OK).is_err());
        events.push(BEGIN)?;
        events.push(OK)?;
        for line in [
            BEGIN,
            OK,
            br#"{"done":true}"#,
            br#"{"log":"ok","actor":"host"}"#,
            br#"{"usage":{}}"#,
            &[0; 4097],
        ] {
            assert!(events.push(line).is_err());
        }
        events.push(br#"{"proposal":{}}"#)?;
        assert!(events.push(br#"{"log":"trailing"}"#).is_err());
        Ok(())
    }

    #[test]
    fn rejects_bad_usage_and_missing_results() -> Result<()> {
        let mut events = Events::default();
        events.push(BEGIN)?;
        events.push(OK)?;
        assert!(events.finish().is_err());
        let mut data = json!({"session":"", "cost":0, "outcome":"invalid"});
        usage(&data)?;
        for (k, v) in [
            ("tokens", json!(false)),
            ("cost", json!(-1)),
            ("session", json!("bad/key")),
            ("outcome", json!("landed")),
            ("extra", json!(1)),
        ] {
            let mut bad = data.clone();
            bad[k] = v;
            assert!(usage(&bad).is_err());
        }
        data["cost"] = Value::Null;
        let mut events = Events::default();
        events.push(BEGIN)?;
        events.push(json!({"usage":data}).to_string().as_bytes())?;
        assert!(events.finish()?["result"].is_null());
        Ok(())
    }
}
