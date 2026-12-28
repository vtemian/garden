"""Outbound Linux worker. No repository write credentials or control-plane storage."""

import fcntl
import http.client
import json
import os
import platform
import secrets
import select
import socket
import ssl
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from garden import metrics, zipci
from garden.fleet import Denied, HEARTBEAT_SECONDS, MAX_SLOTS
from garden.ledger import Conflict


def credentials(path):
    if not path.exists():
        temp = path.with_suffix(".tmp")
        temp.write_text(json.dumps(dict(enrollment=secrets.token_hex(32), credential=secrets.token_hex(32))))
        temp.chmod(0o600)
        temp.replace(path)
    if path.stat().st_mode & 0o077:
        raise PermissionError("Worker key must be private")
    return json.loads(path.read_text())


class Client:
    def __init__(self, config, key):
        self.config, self.key = config, key
        self.context = ssl.create_default_context(cafile=config["ca"])

    def __call__(self, action, **data):
        host = self.config["address"]
        conn = http.client.HTTPSConnection(host, self.config["port"], timeout=7, context=self.context)
        try:
            if self.config.get("relay"):
                with socket.socket(socket.AF_UNIX) as raw:
                    raw.settimeout(7)
                    raw.connect(self.config["relay"])
                    conn.sock = self.context.wrap_socket(raw, server_hostname=host)
            body = json.dumps(dict(action=action, credential=self.key, **data), allow_nan=False)
            conn.request("POST", "/worker", body, {"Content-Type": "application/json"})
            response = conn.getresponse()
            if response.status == 403:
                raise Denied("Unpaired or revoked")
            if response.status == 409:
                raise Conflict("Assignment expired or revoked")
            if response.status != 200:
                raise RuntimeError(f"Worker API status {response.status}")
            return json.loads(response.read(2**21))
        finally:
            conn.close()


def build(path, payload, renew, log, ready):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(8)
        sock.connect(path)
        sock.sendall(json.dumps(payload).encode() + b"\n")
        pending = b""
        while True:
            renew()
            if not select.select([sock], [], [], 1)[0]:
                continue
            chunk = sock.recv(4096)
            if not chunk or len(pending) > 16384:
                raise ConnectionError("Broker interrupted")
            pending += chunk
            while b"\n" in pending:
                raw, pending = pending.split(b"\n", 1)
                event = json.loads(raw)
                if "checkout" in event:
                    ready(event["checkout"])
                elif "log" in event:
                    log(event["log"])
                else:
                    return dict(usage=event["usage"], result=event["result"])


def execute(rpc, config, slot, assignment):
    ref = {k: assignment[k] for k in ("task", "lease")}
    due = 0

    def renew():
        nonlocal due
        if time.monotonic() >= due:
            rpc("renew", **ref)
            due = time.monotonic() + HEARTBEAT_SECONDS

    def log(message):
        rpc("log", **ref, message=message)

    try:
        payload = assignment["payload"]
        renew()
        if assignment["operation"] == "verify":
            log("Starting independent ZipCI check")
            output = dict(evidence=zipci.run(config["zipci"], payload, renew))
        else:
            output = build(config["brokers"][slot], payload, renew, log,
                           lambda checkout: rpc("workspace", **ref, checkout=checkout))
        renew()
        rpc("submit", **ref, **output)
    except (Denied, Conflict):
        print("Assignment withdrawn", ref["task"], flush=True)
    except Exception as error:
        print("Turn interrupted", ref["task"], type(error).__name__, flush=True)
        rpc("interrupt", **ref)


def ready_tools(config):
    if "zipci" in config:
        return ["zipci"]
    ready = set(config["tools"])
    for path in config["brokers"]:
        status = Path(path).with_suffix(".ready")
        try:
            if not 0 <= time.time() - status.stat().st_mtime < 30:
                return []
            report = json.loads(status.read_text())
            ready.intersection_update(k for k, v in report.items() if v == "sha256:" + config["runtime"])
        except (OSError, ValueError, AttributeError):
            return []
    return sorted(ready)


def serve(config, keys):
    arch = {"aarch64": "arm64", "x86_64": "amd64"}[platform.machine()]
    slots = 1 if "zipci" in config else len(set(config["brokers"]))
    if platform.system() != "Linux" or not 1 <= slots <= MAX_SLOTS:
        raise ValueError("Expected bounded Linux capacity")
    scope = dict(slots=slots, arch=arch, tools=sorted(set(config["tools"])), runtime=config["runtime"])
    rpc = Client(config, keys["credential"])
    sampler = metrics.Sampler(config["data"])
    code = None
    active = {}
    with ThreadPoolExecutor(max_workers=slots) as pool:
        while True:
            try:
                for slot, future in list(active.items()):
                    if future.done():
                        del active[slot]
                        future.result()
                try:
                    status = rpc("heartbeat", scope=scope, metrics=sampler.sample(), ready=ready_tools(config))
                except Denied:
                    pending = rpc("announce", enrollment=keys["enrollment"], **scope)
                    if pending != code:
                        print("Garden pairing code", pending, flush=True)
                        code = pending
                else:
                    if status == "active":
                        for slot in range(slots):
                            if slot in active:
                                continue
                            job = rpc("claim", scope=scope)
                            if job is None:
                                break
                            print("Claimed", job["task"], job["operation"], flush=True)
                            active[slot] = pool.submit(execute, rpc, config, slot, job)
            except Exception as error:
                print("Worker polling interrupted", type(error).__name__, flush=True)
            time.sleep(HEARTBEAT_SECONDS)


if __name__ == "__main__":
    os.umask(0o077)
    config = json.loads(Path(os.environ["GARDEN_WORKER"]).read_text())
    root = Path(config["data"])
    with (root / "worker.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        serve(config, credentials(root / "identity.json"))
