//! Native commands run only inside isolated model and sign-in containers.
use crate::egress::Routes;
use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

pub fn status(provider: &str) -> Result<&'static [&'static str]> {
    match provider {
        "codex" => Ok(&["codex", "login", "status"]),
        "claude" => Ok(&["claude", "auth", "status"]),
        _ => bail!("unsupported provider"),
    }
}

pub fn login(args: &[String]) -> Result<()> {
    let [provider, operation] = args else {
        bail!("expected provider and operation")
    };
    let cmd: &[&str] = match (provider.as_str(), operation.as_str()) {
        ("codex", "login") => &["codex", "login", "--device-auth"],
        ("codex", "logout") => &["codex", "logout"],
        ("claude", "login") => &["claude", "auth", "login", "--claudeai"],
        ("claude", "logout") => &["claude", "auth", "logout"],
        _ => bail!("unsupported operation"),
    };
    let _routes = Routes::loopback(provider)?;
    ensure!(
        Command::new(cmd[0]).args(&cmd[1..]).status()?.success(),
        "CLI operation failed"
    );
    Ok(())
}

fn arguments<'a>(provider: &str, instructions: &'a str) -> Result<Vec<&'a str>> {
    Ok(match provider {
        "codex" => vec![
            "codex",
            "exec",
            "--ignore-user-config",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--disable",
            "shell_tool",
            "--web-search",
            "disabled",
            "--no-subagents",
            "--json",
            "-c",
            "model_instructions_file=\"/tmp/instructions.md\"",
            "-o",
            "/tmp/out",
            "-",
        ],
        "claude" => vec![
            "claude",
            "-p",
            "--model",
            "opus",
            "--output-format",
            "json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-session-persistence",
            "--max-budget-usd",
            "0.25",
            "--system-prompt",
            instructions,
        ],
        _ => bail!("unsupported provider"),
    })
}

pub fn failure(outcome: &str) -> Value {
    json!(["",{"outcome":outcome,"session":"","cost":null}])
}

fn response(answer: &str, usage: Value) -> Result<Value> {
    crate::usage(&usage)?;
    // Only successful answers may leave the model container.
    let output = if usage["outcome"] == "ok" {
        answer.chars().take(1400).collect::<String>()
    } else {
        String::new()
    };
    Ok(json!([output, usage]))
}

fn codex(stdout: &str, ok: bool, path: &std::path::Path) -> Result<Value> {
    let events = stdout
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    if !ok || events.iter().any(|e| e["type"] == "turn.failed") {
        let limited = events
            .iter()
            .any(|e| e["error"].to_string().contains("rate_limit"));
        return Ok(failure(if limited { "limited" } else { "error" }));
    }
    let find = |kind: &str| {
        events
            .iter()
            .find(|e| e["type"] == kind)
            .context("incomplete Codex turn")
    };
    let usage = &find("turn.completed")?["usage"];
    let tokens = usage["input_tokens"]
        .as_u64()
        .context("missing input usage")?
        .checked_add(
            usage["output_tokens"]
                .as_u64()
                .context("missing output usage")?,
        )
        .context("invalid token count")?;
    let session = &find("thread.started")?["thread_id"];
    let answer = std::fs::read_to_string(path)?;
    ensure!(!answer.trim().is_empty());
    response(
        answer.trim(),
        json!({"outcome":"ok","session":session,"tokens":tokens,"cost":null}),
    )
}

fn claude(stdout: &str, ok: bool) -> Result<Value> {
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^[^|\n]*(usage|rate) limit[^|\n]*\| resets \S+$").unwrap()
    });
    let data: Value =
        serde_json::from_str(stdout.trim().lines().next_back().context("empty reply")?)?;
    let msg = data["result"].as_str().unwrap_or("").trim();
    let subtype = data["subtype"].as_str().unwrap_or("");
    let cost = match data.get("total_cost_usd") {
        Some(Value::String(s)) => s.parse::<f64>()?,
        Some(v) => v.as_f64().context("bad cost")?,
        None => 0.0,
    };
    ensure!(cost.is_finite() && cost >= 0.0);
    let failed = !ok || subtype.starts_with("error") || data["is_error"] == true;
    let rate = |v: &Value| {
        matches!(
            v.to_string().trim_matches('"').to_lowercase().as_str(),
            "429" | "529" | "rate_limit" | "overloaded"
        )
    };
    let outcome = if subtype == "error_max_budget_usd" {
        "budget"
    } else if rate(&data["api_error_status"])
        || rate(&data["error"])
        || subtype.contains("rate_limit")
        || (failed && msg.len() <= 200 && LIMIT.is_match(msg))
    {
        "limited"
    } else if failed || msg.is_empty() {
        "error"
    } else {
        "ok"
    };
    let session = data["session_id"].as_str().unwrap_or("");
    response(
        msg,
        json!({"outcome":outcome,"session":session,"cost":cost}),
    )
}

fn infer(request: &Value) -> Result<Value> {
    let provider = request["provider"].as_str().context("missing provider")?;
    let prompt = request["prompt"].as_str().context("missing prompt")?;
    let instructions = request["instructions"]
        .as_str()
        .context("missing instructions")?;
    let cmd = arguments(provider, instructions)?;
    if provider == "codex" {
        std::fs::write("/tmp/instructions.md", instructions)?;
    }
    let _routes = Routes::loopback(provider)?;
    let mut child = Command::new("timeout")
        .args(["-k", "2", "145"])
        .args(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let wrote = child
        .stdin
        .take()
        .context("missing prompt pipe")?
        .write_all(prompt.as_bytes());
    let output = child.wait_with_output()?;
    wrote?;
    let stdout = std::str::from_utf8(&output.stdout)?;
    if provider == "codex" {
        codex(stdout, output.status.success(), "/tmp/out".as_ref())
    } else {
        claude(stdout, output.status.success())
    }
}

pub fn run() -> Result<()> {
    let request: Value = serde_json::from_reader(io::stdin().lock().take(64 * 1024))?;
    println!("{}", infer(&request).unwrap_or_else(|_| failure("error")));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_only_commands() -> Result<()> {
        let cmd = arguments("codex", "prompt")?;
        assert_eq!(&cmd[..2], ["codex", "exec"]);
        assert!(cmd.contains(&"--ignore-user-config") && cmd.contains(&"--ephemeral"));
        assert!(!cmd.contains(&"--oss") && !cmd.join(" ").contains("model_provider"));
        assert_eq!(status("codex")?, ["codex", "login", "status"]);
        let cmd = arguments("claude", "prompt")?;
        assert_eq!(&cmd[..4], ["claude", "-p", "--model", "opus"]);
        assert!(cmd.contains(&"--no-session-persistence") && cmd.contains(&"--max-budget-usd"));
        assert!(cmd.windows(2).any(|p| p == ["--tools", ""]));
        assert!(status("other").is_err() && arguments("other", "").is_err());
        Ok(())
    }

    #[test]
    fn codex_usage_without_invented_price() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), "n+1\n")?;
        let reply = r#"{"type":"thread.started","thread_id":"abc"}
{"type":"turn.completed","usage":{"input_tokens":12,"output_tokens":3}}"#;
        assert_eq!(
            codex(reply, true, file.path())?,
            json!(["n+1",{"session":"abc","tokens":15,"outcome":"ok","cost":null}])
        );
        assert_eq!(codex(reply, false, file.path())?, failure("error"));
        assert_eq!(
            codex(
                r#"{"type":"turn.failed","error":"rate_limit"}"#,
                true,
                file.path()
            )?,
            failure("limited")
        );
        Ok(())
    }

    #[test]
    fn claude_limits_keep_cost_and_session_but_no_error_text() -> Result<()> {
        let reply = r#"banner
{"result":"private","subtype":"error_max_budget_usd","session_id":"abc","total_cost_usd":"0.25"}"#;
        assert_eq!(
            claude(reply, false)?,
            json!(["",{"outcome":"budget","session":"abc","cost":0.25}])
        );
        let limit = r#"{"result":"Usage limit reached | resets 3pm"}"#;
        assert_eq!(claude(limit, true)?[1]["outcome"], "ok");
        assert_eq!(claude(limit, false)?[1]["outcome"], "limited");
        assert_eq!(
            claude(r#"{"result":"rate limits"}"#, false)?[1]["outcome"],
            "error"
        );
        for status in [429, 529] {
            assert_eq!(
                claude(&json!({"api_error_status":status}).to_string(), true)?[1]["outcome"],
                "limited"
            );
        }
        assert!(claude(r#"{"total_cost_usd":"NaN"}"#, true).is_err());
        Ok(())
    }
}
