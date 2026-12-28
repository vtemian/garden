"""Private worker RPC. No operator actions, database handles or model keys on the wire."""

import fcntl
import ipaddress
import json
import os
import re
import ssl
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from garden import auth_channel, sandbox, scheduler, supervisor, verifier
from garden.fleet import Denied, Fleet
from garden.ledger import Conflict, journal
from garden.repository import Repository


class Control:
    def __init__(self, root, policies):
        for policy in policies.values():
            profile = policy.get("profile")
            if not isinstance(profile, str) or not re.fullmatch("[0-9a-f]{64}", profile):
                raise ValueError("An approved ZipCI profile is required for every project")
        self.root, self.policies = root, policies
        self.db = root / "events.sqlite"
        self.repo = Repository(root / "parcel.git")

    def initialize(self):
        if self.repo.path.exists() and not self.db.exists():
            raise RuntimeError("Restore the journal before starting")
        with journal(self.db) as tx:
            if tx.events:
                self.repo.head()
            else:
                self.repo.initialize()
            Fleet(tx)
            for task, job in tx.tasks.items():
                if job["stage"] == "working" and not job.get("operation"):
                    tx.interrupted(task, job["lease"], "Previous supervisor replaced",
                                   expired=tx.clock() >= job["expires"])

    def tick(self):
        with journal(self.db, create=False) as tx:
            fleet = Fleet(tx)
            scheduler.reap(tx, fleet)
            verifier.reconcile(tx, self.repo, self.policies)
            tools = {tool for w in fleet.public() if w["online"] and w["status"] == "active"
                     and w["role"] == "build" for tool in w["ready"]}
        supervisor.pulse(self.root, sorted(tools))

    def rpc(self, action, credential, **data):
        with journal(self.db, create=False) as tx:
            fleet = Fleet(tx)
            if action == "announce":
                return fleet.announce(credential=credential, **data)
            worker = fleet.authenticate(credential)
            if action in {"heartbeat", "claim"}:
                scope = {k: worker[k] for k in ("arch", "tools", "slots", "runtime")}
                if data.get("scope") != scope:
                    raise Conflict("Changed capabilities require new enrollment")
            if action == "heartbeat":
                fleet.heartbeat(worker, data.get("metrics"), data.get("ready"))
                return worker["status"]
            if action == "claim":
                ready = next(w["ready"] for w in fleet.public() if w["id"] == worker["id"])
                if not ready:
                    return None
                job = scheduler.claim(tx, dict(worker, tools=ready), self.repo.head(), self.policies)
                if job is None:
                    return None
                task = job["id"]
                payload = (verifier.check_payload(self.repo, job) if job["operation"] == "verify"
                           else supervisor.payload_for(job, self.repo))
                tx.record(task, "dispatch", "host", image=worker["runtime"], runtime=worker["name"],
                          revision=os.environ.get("GARDEN_REVISION", "development"), lines=0)
                return dict(task=task, lease=job["lease"], operation=worker["role"], payload=payload)

            task, lease = data["task"], data["lease"]
            job = scheduler.owns(tx, worker, task, lease)
            if action == "renew":
                return scheduler.renew(tx, worker, task, lease)
            if action == "interrupt":
                scheduler.release(tx, job, "Worker could not finish this attempt")
            elif action == "workspace":
                if (worker["role"] != "build" or job.get("ready") is not None
                        or data["checkout"] != dict(base=job["base"], branch="proposal")):
                    raise Conflict("Unexpected checkout")
                # Telemetry only. Commit reconstruction and verification remain independent.
                tx.record(task, "workspace", "worker", ready=tx.clock())
            elif action == "log":
                if not isinstance(data["message"], str) or job["lines"] >= 32:
                    raise ValueError("Invalid log")
                tx.record(task, "log", "worker", log=sandbox.redact_evidence(data["message"])[:500],
                          lines=job["lines"] + 1)
            elif action == "submit" and worker["role"] == "verify":
                verifier.inspect_evidence(tx, self.repo, task, lease, data["evidence"])
            elif action == "submit":
                events = [{"usage": data["usage"]}]
                if data["result"] is not None:
                    events.append(data["result"])
                usage, result = sandbox.decode([json.dumps(ev).encode() for ev in events], lambda _: None)
                supervisor.accept(tx, self.repo, task, lease, usage, result)
            else:
                raise Denied("Unknown worker action")
            return True


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if "Transfer-Encoding" in self.headers or not 1 <= size <= 65536:
                raise ValueError("Invalid request")
            body = json.loads(self.rfile.read(size), parse_constant=lambda _: None)
            if self.path == "/broker" and self.headers.get("Upgrade") == "garden-signin":
                return auth_channel.accept(self, **body)
            if self.path != "/worker":
                raise ValueError("Invalid request")
            result = self.server.control.rpc(**body)
        except Denied:
            self.send_error(403)
        except Conflict:
            self.send_error(409)
        except (ValueError, KeyError, TypeError, RecursionError):
            self.send_error(400)
        else:
            content = json.dumps(result, allow_nan=False).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)


class Endpoint(ThreadingHTTPServer):
    def finish_request(self, request, client_address):
        request.settimeout(8)
        try:
            with self.context.wrap_socket(request, server_side=True) as tls:
                super().finish_request(tls, client_address)
        except (ssl.SSLError, ConnectionError, TimeoutError):
            pass


def serve(root):
    edge = root.parent / "edge"
    config = json.loads((edge / "config.json").read_text())
    address = ipaddress.ip_address(config["address"])
    if not (address.is_loopback or address in ipaddress.ip_network("100.64.0.0/10")):
        raise ValueError("Only loopback or private overlay addresses are supported")
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(edge / "server.pem", edge / "server.key")
    with (root / "supervisor.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        api = Control(root, config["projects"])
        api.initialize()
        with Endpoint((str(address), config["port"]), Handler) as server:
            server.control, server.context = api, ctx
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            while thread.is_alive():
                api.tick()
                time.sleep(1)
            raise RuntimeError("Worker endpoint stopped")


if __name__ == "__main__":
    os.umask(0o077)
    serve(Path(os.environ["GARDEN_HOME"]))
