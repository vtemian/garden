"""A worker proposes a scope. Only operator approval can grant that exact scope."""

import hashlib
import json
import re
import secrets

from garden import metrics
from garden.ledger import Conflict

PAIR_SECONDS = 600
HEARTBEAT_SECONDS = 5
RENEW_SECONDS = 30
MAX_SLOTS = 4
SCOPE = {"codex": "build", "claude": "build", "zipci": "verify"}


class Denied(PermissionError):
    pass


def digest(secret):
    if not isinstance(secret, str) or not re.fullmatch("[a-f0-9]{64}", secret):
        raise Denied("Invalid credential")
    return hashlib.sha256(secret.encode()).hexdigest()


class Fleet:
    def __init__(self, tx):
        self.tx = tx
        self.db = tx.db
        self.db.execute("""CREATE TABLE IF NOT EXISTS pairing (
            code TEXT PRIMARY KEY, enrollment TEXT UNIQUE, identity TEXT UNIQUE,
            expires REAL, spec TEXT)""")
        self.db.execute("""CREATE TABLE IF NOT EXISTS fleet_events (
            seq INTEGER PRIMARY KEY, worker TEXT NOT NULL, action TEXT, at REAL, data TEXT)""")
        self.db.execute("""CREATE TABLE IF NOT EXISTS pulses (
            worker TEXT PRIMARY KEY, at REAL NOT NULL, metrics TEXT)""")
        if "metrics" not in {row[1] for row in self.db.execute("PRAGMA table_info(pulses)")}:
            self.db.execute("ALTER TABLE pulses ADD COLUMN metrics TEXT")
        if "ready" not in {row[1] for row in self.db.execute("PRAGMA table_info(pulses)")}:
            self.db.execute("ALTER TABLE pulses ADD COLUMN ready TEXT")
        self.db.execute("""CREATE TABLE IF NOT EXISTS signing_out (
            worker TEXT, tool TEXT, until REAL, PRIMARY KEY(worker, tool))""")
        self.workers = {}
        for worker, data in self.db.execute("SELECT worker,data FROM fleet_events ORDER BY seq"):
            self.workers.setdefault(worker, {"id": worker}).update(json.loads(data))

    def announce(self, enrollment, credential, arch, tools, slots, runtime):
        enrollment, identity = digest(enrollment), digest(credential)
        if enrollment == identity:
            raise Denied("Credentials must differ")
        if (arch not in ("arm64", "amd64") or not isinstance(tools, list) or not tools
                or any(tool not in SCOPE for tool in tools)
                or len({SCOPE[t] for t in tools}) != 1
                or type(slots) is not int or not 1 <= slots <= MAX_SLOTS
                or not isinstance(runtime, str) or not re.fullmatch("[a-f0-9]{64}", runtime)):
            raise ValueError("Invalid Linux capabilities")
        spec = json.dumps(dict(arch=arch, tools=sorted(set(tools)), role=SCOPE[tools[0]],
                               slots=slots, runtime=runtime), sort_keys=True)
        if any(identity == w["identity"] or enrollment == w["enrollment"] for w in self.workers.values()):
            raise Denied("Enrollment already used")
        self.db.execute("DELETE FROM pairing WHERE expires<=?", (self.tx.clock(),))
        prior = self.db.execute("SELECT code,identity,spec FROM pairing WHERE enrollment=?",
                                (enrollment,)).fetchone()
        if prior:
            if prior[1:] != (identity, spec):
                raise Denied("Enrollment changed")
            return prior[0]
        if self.db.execute("SELECT COUNT(*) FROM pairing").fetchone()[0] >= 64:
            raise Conflict("Pairing queue full")
        code = secrets.token_hex(4).upper()
        self.db.execute("INSERT INTO pairing VALUES (?,?,?,?,?)",
                        (code, enrollment, identity, self.tx.clock() + PAIR_SECONDS, spec))
        return code

    def lookup(self, code):
        row = self.db.execute("SELECT spec FROM pairing WHERE code=? AND expires>?",
                              (code, self.tx.clock())).fetchone()
        if not row:
            raise Conflict("Unknown or expired pairing code")
        return json.loads(row[0])

    def record(self, worker, action, changes):
        self.db.execute("INSERT INTO fleet_events(worker,action,at,data) VALUES(?,?,?,?)",
                        (worker, action, self.tx.clock(), json.dumps(changes)))
        self.workers.setdefault(worker, {"id": worker}).update(changes)

    def register(self, code, name, spec, pool="compute", project="parcel", *, cohost=None):
        if (not re.fullmatch("[a-zA-Z0-9_-]{1,32}", name)
                or not re.fullmatch("[a-z0-9-]{1,32}", pool)):
            raise ValueError("Invalid worker or pool")
        approved = self.lookup(code)
        if approved != spec:
            raise Conflict("Review advertised capabilities before pairing")
        # A second identity in a zone requires explicit operator approval.
        matches = [w for w in self.workers.values()
                   if w["name"].lower() == name.lower() and w["status"] != "revoked"]
        status = "active"
        if cohost is not None:
            peer = self.workers.get(cohost)
            if (not peer or matches != [peer] or peer["name"] != name
                    or peer["role"] == approved["role"] or peer["arch"] != approved["arch"]
                    or peer["project"] != project or peer["pool"] != pool):
                raise Conflict("Expected the other role on the same approved zone")
            status = peer["status"]
        elif matches:
            raise Conflict("Worker name already in use")
        enrollment, identity = self.db.execute(
            "SELECT enrollment,identity FROM pairing WHERE code=?", (code,)).fetchone()
        worker = secrets.token_hex(12)
        self.record(worker, "register", dict(approved, name=name, pool=pool, project=project,
                                             status=status, identity=identity, enrollment=enrollment))
        if cohost is not None:
            builder, verifier = (worker, cohost) if approved["role"] == "build" else (cohost, worker)
            self.record(builder, "cohost", dict(verifier=verifier))
        self.db.execute("DELETE FROM pairing WHERE code=?", (code,))
        return worker

    def manage(self, worker, action):
        state = self.workers[worker]
        if state["status"] == "revoked":
            raise Conflict("Decommissioned worker")
        target = {"drain": "draining", "resume": "active", "revoke": "revoked"}[action]
        for item in self.workers.values():
            if item.get("verifier") == worker:
                raise Conflict("Manage the linked zone through its builder")
        if "verifier" in state:
            self.record(state["verifier"], action, dict(status=target))
        self.record(worker, action, dict(status=target))

    def authenticate(self, credential):
        key = digest(credential)
        for worker in self.workers.values():
            if secrets.compare_digest(key, worker["identity"]) and worker["status"] != "revoked":
                return worker
        raise Denied("Worker is not registered")

    def signing_out(self, worker, tool):
        # Fence stale heartbeats before releasing the dispatch transaction.
        self.db.execute("INSERT OR REPLACE INTO signing_out VALUES(?,?,?)",
                        (worker, tool, self.tx.clock() + 300))

    def heartbeat(self, worker, sample=None, ready=None):
        if ready is None:
            ready = ["zipci"] if worker["role"] == "verify" else []
        if not isinstance(ready, list) or any(t not in worker["tools"] for t in ready):
            raise Denied("Unregistered capability")
        for tool in set(worker["tools"]) - set(ready):
            self.db.execute("DELETE FROM signing_out WHERE worker=? AND tool=?", (worker["id"], tool))
        self.db.execute("INSERT OR REPLACE INTO pulses(worker,at,metrics,ready) VALUES(?,?,?,?)",
                        (worker["id"], self.tx.clock(), metrics.encode(sample), json.dumps(sorted(set(ready)))))

    def public(self):
        blocked = set(self.db.execute("SELECT worker,tool FROM signing_out WHERE until>?", (self.tx.clock(),)))
        pulses = {key: (at, sample, ready) for key, at, sample, ready in
                  self.db.execute("SELECT worker,at,metrics,ready FROM pulses")}
        result = []
        for worker in self.workers.values():
            if worker["status"] == "revoked":
                continue
            visible = {k: v for k, v in worker.items() if k not in ("identity", "enrollment")}
            last, sample, ready = pulses.get(worker["id"], (None, None, None))
            online = last is not None and self.tx.clock() - last < RENEW_SECONDS
            tools = json.loads(ready) if online and ready else []
            result.append(dict(visible, last=last, metrics=json.loads(sample) if sample else None,
                               online=online, ready=[t for t in tools if (worker["id"], t) not in blocked]))
        return result
