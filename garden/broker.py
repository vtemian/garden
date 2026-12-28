"""One private socket per build slot. Only this trusted launcher can use Docker."""

import fcntl
import json
import os
import re
import select
import socketserver
import subprocess
import threading
import time
from pathlib import Path
from uuid import uuid4

from garden import auth_channel, model, sandbox, signin

MAX_REQUEST = 2**20


def request(line, providers):
    if not line.endswith(b"\n") or len(line) > MAX_REQUEST:
        raise ValueError("Invalid request size")
    payload = json.loads(line)
    required = {"provider", "base", "stamp", "snapshot", "goal", "answer"}
    if (not isinstance(payload, dict) or not required <= payload.keys() <= required | {"feedback"}
            or payload["provider"] not in providers):
        raise ValueError("Invalid build request")
    return providers[payload["provider"]], payload


class Handler(socketserver.StreamRequestHandler):
    timeout = 8

    def send(self, **fields):
        self.wfile.write(json.dumps(fields).encode() + b"\n")

    def connected(self):
        if select.select([self.connection], [], [], 0)[0]:
            raise ConnectionAbortedError("Build client disappeared or sent extra data")
        self.server.keep_alive()

    def handle(self):
        try:
            config, payload = request(self.rfile.readline(MAX_REQUEST + 1), self.server.providers)
            self.connected()
            lease = uuid4().hex
            marker = self.server.marker
            marker.write_text(lease)
            usage, result = sandbox.execute(config, lease, payload, self.connected,
                                            lambda message: self.send(log=message),
                                            lambda checkout: self.send(checkout=checkout))
            marker.unlink()
            self.send(usage=usage, result=result)
        except (ValueError, KeyError, TypeError, RecursionError, RuntimeError,
                OSError, subprocess.SubprocessError) as error:
            print("Build interrupted", type(error).__name__, flush=True)


class Broker(socketserver.UnixStreamServer):
    def __init__(self, path, providers, marker):
        self.marker = marker
        self.providers = providers
        self.readiness = path.with_suffix(".ready")
        self.next_check = 0
        self.next_touch = 0
        self.previous = {}
        if path.is_socket():
            path.unlink()
        super().__init__(str(path), Handler)
        path.chmod(0o600)

    def service_actions(self):
        if time.monotonic() < self.next_check:
            return
        self.next_check = time.monotonic() + 5
        available = {}
        for provider, config in self.providers.items():
            try:
                path = model.profile_path(provider, config)
                stamp = (path.stat().st_mtime_ns, path.with_suffix(".lock").stat().st_mtime_ns)
            except (OSError, ValueError, KeyError):
                stamp = None
            previous, deadline, ready = self.previous.get(provider, (None, 0, False))
            if stamp != previous or time.monotonic() >= deadline:
                ready = model.authenticated(provider, config)
                self.previous[provider] = stamp, time.monotonic() + 120, ready
            if ready:
                available[provider] = config["image"]
        tmp = self.readiness.with_suffix(".tmp")
        tmp.write_text(json.dumps(available))
        tmp.replace(self.readiness)

    def keep_alive(self):
        # This single-slot server cannot run service_actions while serving a turn.
        # Keep the last local probes fresh without competing for the CLI profile lock.
        if time.monotonic() >= self.next_touch and self.readiness.exists():
            self.readiness.touch()
            self.next_touch = time.monotonic() + 5

    def cleanup(self):
        if self.marker.exists():
            lease = self.marker.read_text()
            if not re.fullmatch("[0-9a-f]{32}", lease):
                raise ValueError("Invalid turn marker")
            sandbox.stop(lease)
            self.marker.unlink()

    def verify_request(self, connection, address):
        self.cleanup()
        return True


if __name__ == "__main__":
    os.umask(0o077)
    root = Path(os.environ["GARDEN_RUNNER"])
    providers = json.loads((root / "providers.json").read_text())
    with (root / "broker.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with Broker(root / "broker" / "build.sock", providers, root / "active") as server, \
                signin.Signins(root, providers) as logins:
            server.cleanup()
            remote = (root / "signin.key").exists()
            target, args = (auth_channel.maintain, (logins,)) if remote else (logins.serve_forever, (.1,))
            threading.Thread(target=target, args=args, daemon=True).start()
            server.serve_forever()
