//! One short-lived browser-initiated sign-in per broker. No secrets persisted.
use crate::docker::{hex, Profile};
use anyhow::{ensure, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub type Shared = Arc<Mutex<Session>>;
pub struct Session {
    owner: String,
    token: String,
    provider: String,
    operation: String,
    status: Value,
    response: Option<String>,
    deadline: Instant,
    last: Instant,
    done: bool,
    install: Option<Box<dyn FnOnce() -> Result<()> + Send>>,
}

impl Session {
    pub fn live(&self) -> bool {
        !self.done
            && self.status["state"] != "cancelled"
            && Instant::now() < self.deadline
            && self.last.elapsed() < Duration::from_secs(90)
    }

    pub fn show(&mut self, info: Value) {
        if self.live() && self.status["state"] == "starting" {
            self.status = info;
            self.status["state"] = json!("waiting");
        }
    }

    pub fn take_response(&mut self) -> Option<String> {
        self.response.take()
    }

    pub fn prepare(&mut self, install: impl FnOnce() -> Result<()> + Send + 'static) {
        if self.live() {
            self.install = Some(Box::new(install));
            self.status = json!({"state":"checking"});
        }
    }

    pub fn installed(&self) -> bool {
        self.status["state"] == "success"
    }

    pub fn finish(&mut self, success: bool) {
        self.done = true;
        self.response = None;
        self.install = None;
        self.status = json!({"state":if success{"success"}else{"failed"}});
    }

    fn command(&mut self, action: &str, code: &str) -> Result<Value> {
        if self.done || self.installed() {
            return Ok(self.status.clone());
        }
        if action == "cancel" || !self.live() {
            self.response = None;
            self.install = None;
            self.status = json!({"state":"cancelled"});
            return Ok(self.status.clone());
        }
        self.last = Instant::now();
        if action == "respond" {
            static RESPONSE: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9._~%#+/=-]{8,1024}$").unwrap());
            ensure!(
                self.provider == "claude"
                    && self.status["state"] == "waiting"
                    && RESPONSE.is_match(code),
                "invalid response"
            );
            self.response = Some(code.to_owned());
            self.status = json!({"state":"checking"});
        }
        if action == "poll" {
            // Only a fresh poll from the operator can promote the staged account.
            if let Some(install) = self.install.take() {
                self.status = json!({"state":"cancelled"});
                install()?;
                self.status = json!({"state":"success"});
            }
        }
        Ok(self.status.clone())
    }
}

#[derive(Default)]
pub struct Sessions {
    started: VecDeque<String>,
    current: Option<Shared>,
}
impl Sessions {
    pub fn dispatch(
        &mut self,
        worker: &str,
        profile: &Profile,
        body: &Value,
        start: impl FnOnce(Shared),
    ) -> Result<Value> {
        let action = body["action"].as_str().context("missing action")?;
        let token = body["token"].as_str().context("missing token")?;
        let runtime = body["runtime"].as_str().context("missing image")?;
        let code = body
            .get("code")
            .map_or(Some(""), Value::as_str)
            .context("invalid code")?;
        ensure!(matches!(
            action,
            "login" | "logout" | "poll" | "cancel" | "respond"
        ));
        ensure!(action == "respond" || code.is_empty());
        ensure!(hex(worker, 24) && worker == body["worker"] && hex(token, 32));
        ensure!(
            profile.image == format!("sha256:{runtime}") && profile.provider == body["provider"]
        );
        let starting = matches!(action, "login" | "logout");
        if let Some(current) = &self.current {
            let mut session = current.lock().unwrap();
            if token == session.token
                && profile.provider == session.provider
                && worker == session.owner
            {
                ensure!(!starting || action == session.operation);
                return session.command(action, code);
            }
            ensure!(starting);
            if !session.done {
                return Ok(json!({"state":"busy"}));
            }
        }
        ensure!(starting && !self.started.iter().any(|key| key == token));
        let now = Instant::now();
        let session = Arc::new(Mutex::new(Session {
            owner: worker.into(),
            provider: profile.provider.clone(),
            operation: action.into(),
            token: token.into(),
            status: json!({"state":"starting"}),
            response: None,
            deadline: now + Duration::from_secs(if action == "login" { 600 } else { 45 }),
            last: now,
            done: false,
            install: None,
        }));
        self.started.push_back(token.into());
        if self.started.len() > 256 {
            self.started.pop_front();
        }
        self.current = Some(session.clone());
        start(session);
        Ok(json!({"state":"starting"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    fn profile() -> Profile {
        Profile {
            provider: "claude".into(),
            path: "/example".into(),
            image: "sha256:image".into(),
        }
    }
    fn request() -> Value {
        json!({"worker":"a".repeat(24),"token":"1".repeat(32),"provider":"claude","runtime":"image","action":"login"})
    }

    #[test]
    fn only_a_live_poll_promotes() -> Result<()> {
        for action in ["cancel", "expire", "poll"] {
            let mut sessions = Sessions::default();
            let p = profile();
            let mut cmd = request();
            let worker = "a".repeat(24);
            let promoted = Arc::new(AtomicBool::new(false));
            let flag = promoted.clone();
            sessions.dispatch(&worker, &p, &cmd, |owner| {
                let mut s = owner.lock().unwrap();
                s.prepare(move || {
                    flag.store(true, Ordering::Relaxed);
                    Ok(())
                });
                if action == "expire" {
                    s.deadline = Instant::now();
                }
            })?;
            cmd["action"] = json!(if action == "cancel" { "cancel" } else { "poll" });
            sessions.dispatch(&worker, &p, &cmd, |_| panic!())?;
            assert_eq!(action == "poll", promoted.load(Ordering::Relaxed));
        }
        Ok(())
    }

    #[test]
    fn one_time_response_and_attempt_binding() -> Result<()> {
        let mut sessions = Sessions::default();
        let p = profile();
        let worker = "a".repeat(24);
        let mut cmd = request();
        sessions.dispatch(&worker, &p, &cmd, |owner| {
            owner.lock().unwrap().show(json!({"url":"private"}))
        })?;
        let mut next = cmd.clone();
        next["token"] = json!("2".repeat(32));
        assert_eq!(
            sessions.dispatch(&worker, &p, &next, |_| panic!())?["state"],
            "busy"
        );
        cmd["action"] = json!("poll");
        for field in ["worker", "provider", "runtime", "token"] {
            let mut wrong = cmd.clone();
            wrong[field] = json!("0".repeat(32));
            assert!(sessions
                .dispatch(&worker, &p, &wrong, |_| panic!())
                .is_err());
        }
        cmd["action"] = json!("respond");
        for code in ["line\nbreak", "ctrl\x1btest", &"x".repeat(1025)] {
            cmd["code"] = json!(code);
            assert!(sessions.dispatch(&worker, &p, &cmd, |_| panic!()).is_err());
        }
        cmd["code"] = json!("one-shot");
        sessions.dispatch(&worker, &p, &cmd, |_| panic!())?;
        assert!(sessions.dispatch(&worker, &p, &cmd, |_| panic!()).is_err());
        {
            let mut s = sessions.current.as_ref().unwrap().lock().unwrap();
            assert_eq!(s.take_response().as_deref(), Some("one-shot"));
            assert!(s.take_response().is_none());
            s.finish(true);
        }
        sessions.dispatch(&worker, &p, &next, |s| s.lock().unwrap().finish(true))?;
        assert!(sessions
            .dispatch(&worker, &p, &request(), |_| panic!())
            .is_err());
        Ok(())
    }
}
