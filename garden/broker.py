"""One private socket per build slot. Only this trusted launcher can use Docker."""

import fcntl
import json
import os
import select
import socketserver
import subprocess
from pathlib import Path
from uuid import uuid4

from garden import sandbox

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
        if path.is_socket():
            path.unlink()
        super().__init__(str(path), Handler)
        path.chmod(0o600)

    def verify_request(self, connection, address):
        if self.marker.exists():
            sandbox.stop(self.marker.read_text())
            self.marker.unlink()
        return True


if __name__ == "__main__":
    os.umask(0o077)
    root = Path(os.environ["GARDEN_RUNNER"])
    providers = json.loads((root / "providers.json").read_text())
    with (root / "broker.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with Broker(root / "broker" / "build.sock", providers, root / "active") as server:
            server.serve_forever()
