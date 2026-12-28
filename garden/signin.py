"""Short-lived, operator-only native CLI sessions on the broker host."""

import json
import re
import socketserver
import subprocess
import threading
import time
from collections import deque

from garden import cli_login


class Session:
    def __init__(self, provider, operation, token):
        self.provider, self.operation, self.token = provider, operation, token
        self.condition = threading.Condition()
        self.status = {"state": "starting"}
        self.response = None
        self.deadline = time.monotonic() + (600 if operation == "login" else 45)
        self.last = time.monotonic()
        self.done = False
        self.cancelled = False
        self.install = None

    def live(self):
        now = time.monotonic()
        return not self.cancelled and now < min(self.deadline, self.last + 90)

    def show(self, info):
        with self.condition:
            if self.live() and self.status["state"] == "starting":
                self.status = dict(state="waiting", **info)

    def take_response(self):
        with self.condition:
            value, self.response = self.response, None
            return value

    def confirm(self, install):
        # A fresh authorized operator poll must commit any new profile.
        with self.condition:
            self.install = install
            self.status = dict(state="checking")
            while self.live() and self.install:
                self.condition.wait(1)
            return self.install is None

    def run(self, config):
        ok = False
        try:
            ok = cli_login.run(self, config)
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError):
            pass  # Never include CLI output or submitted codes in errors.
        finally:
            with self.condition:
                self.done = True
                self.install = self.response = None
                self.status = dict(state="success" if ok else "failed")

    def command(self, action, code):
        with self.condition:
            if self.done or self.status["state"] == "success":
                return self.status
            if action == "cancel" or not self.live():
                self.cancelled = True
                self.status = dict(state="cancelled")
                self.response = None
                self.condition.notify_all()
                return self.status
            self.last = time.monotonic()
            if action == "respond":
                if (self.provider != "claude" or self.status["state"] != "waiting"
                        or not re.fullmatch(r"[a-zA-Z0-9._~%#+/=-]{8,1024}", code)):
                    raise ValueError("Invalid response")
                self.response = code
                self.status = dict(state="checking")
            if action == "poll" and self.install:
                try:
                    self.install()
                except OSError:
                    self.cancelled = True
                    raise
                finally:
                    self.condition.notify_all()
                self.install = None
                self.status = dict(state="success")
            return self.status


class Handler(socketserver.StreamRequestHandler):
    timeout = 2

    def handle(self):
        try:
            line = self.rfile.readline(4097)
            if not line.endswith(b"\n") or len(line) > 4096:
                return
            result = self.server.dispatch(**json.loads(line))
        except (OSError, TypeError, ValueError, RecursionError):
            result = {"state": "failed"}
        self.wfile.write(json.dumps(result).encode() + b"\n")


class Signins(socketserver.UnixStreamServer):
    """The socket lives outside all worker, model and checkout mounts."""

    def __init__(self, root, providers):
        self.providers = providers
        self.root = root
        self.session = None
        self.owner = None
        self.started = deque(maxlen=256)
        for provider, config in providers.items():
            profile = root / "profiles" / provider
            if provider in ("claude", "codex") and config.get("profile") == str(profile):
                cli_login.recover(profile)
        path = root / "signin.sock"
        if path.is_socket():
            path.unlink()
        super().__init__(str(path), Handler)
        path.chmod(0o600)

    def dispatch(self, action, worker, runtime, provider, token, code=""):
        if (provider not in self.providers or "sha256:" + runtime != self.providers[provider]["image"]
                or not re.fullmatch("[0-9a-f]{24}", worker)
                or worker != (self.root / "signin.worker").read_text().strip()
                or not re.fullmatch("[0-9a-f]{32}", token)
                or action not in ("login", "logout", "respond", "poll", "cancel")
                or (action != "respond" and code)):
            raise ValueError("Invalid session request")
        session = self.session
        if session and token == session.token and provider == session.provider and worker == self.owner:
            if action in ("login", "logout") and action != session.operation:
                raise ValueError("Conflicting session")
            return session.command(action, code)
        if action not in ("login", "logout"):
            raise ValueError("Unknown attempt")
        if token in self.started:
            raise ValueError("Superseded attempt")
        if session and not session.done:
            return dict(state="busy")
        self.started.append(token)
        self.owner = worker
        self.session = Session(provider, action, token)
        threading.Thread(target=self.session.run, args=(self.providers[provider],), daemon=True).start()
        return dict(state="starting")
