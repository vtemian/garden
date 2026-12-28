"""One ordered journal. The materialized task view lives only within a transaction."""

import json
import re
import sqlite3
import time
from pathlib import Path
from contextlib import contextmanager
from uuid import uuid4

from garden import definition

MAX_REPAIRS = 2
MAX_REQUEUES = 3
TURN_SECONDS = 180
LEASE_SECONDS = TURN_SECONDS + 30
MAX_TURNS = 8


class Conflict(ValueError):
    pass


@contextmanager
def journal(path, *, write=True, clock=time.time, create=True):
    uri = Path(path).resolve().as_uri() + ("?mode=rwc" if create else "?mode=rw")
    db = sqlite3.connect(uri, uri=True, isolation_level=None, timeout=10)
    try:
        # Audit readers can outlive a dispatch or approval.
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA synchronous=FULL")
        db.execute("BEGIN IMMEDIATE" if write else "BEGIN")
        db.execute("""CREATE TABLE IF NOT EXISTS events (
            seq INTEGER PRIMARY KEY, task TEXT NOT NULL, kind TEXT NOT NULL,
            actor TEXT NOT NULL, at REAL NOT NULL, data TEXT NOT NULL,
            request TEXT UNIQUE, body TEXT)""")
        if write:
            db.execute("CREATE INDEX IF NOT EXISTS task_events ON events(task,seq)")
        yield Journal(db, clock)
        db.commit()
    finally:
        db.close()


class Journal:
    def __init__(self, db, clock):
        self.db = db
        self.clock = clock
        self.tasks = {}
        self.events = []
        for row in db.execute("SELECT seq,task,kind,actor,at,data FROM events ORDER BY seq"):
            self.apply(*row)

    def apply(self, seq, task, kind, actor, at, data):
        values = json.loads(data)
        self.events.append(dict(seq=seq, task=task, kind=kind, actor=actor, at=at, data=values))
        state = self.tasks.setdefault(task, dict(id=task, created=at))
        state.update(values, version=seq, updated=at)
        return state

    def record(self, task, kind, actor, *, request=None, body=None, **changes):
        args = (task, kind, actor, self.clock(), json.dumps(changes, allow_nan=False))
        cursor = self.db.execute(
            "INSERT INTO events(task,kind,actor,at,data,request,body) VALUES(?,?,?,?,?,?,?)",
            (*args, request, body),
        )
        return self.apply(cursor.lastrowid, *args)

    def command(self, request, action, **args):
        if not isinstance(request, str) or not re.fullmatch(r"[a-zA-Z0-9-]{8,64}", request):
            raise ValueError("Invalid request ID")
        body = json.dumps([action, args], sort_keys=True, allow_nan=False)
        prior = self.db.execute("SELECT body,task FROM events WHERE request=?", (request,)).fetchone()
        if prior:
            if prior[0] != body:
                raise Conflict("Request ID reused with different input")
            return prior[1]

        if action in {"start", "define"}:
            task = uuid4().hex
            target = args.pop("requested_builder", None)
            changes = self.start(**args) if action == "start" else definition.draft(**args)
            if target is not None:
                from garden.fleet import Fleet
                if not any(w["id"] == target and w["role"] == "build" and w["status"] == "active"
                           and w["project"] == changes["project"] and w["pool"] == "compute"
                           and changes["provider"] in w["ready"] for w in Fleet(self).public()):
                    raise Conflict("The selected agent is unavailable on this worker.")
                changes["requested_builder"] = target
        else:
            task = args.pop("task")
            changes = self.decide(self.tasks[task], action, **args)
        self.record(task, action, "operator", request=request, body=body, **changes)
        return task

    def start(self, unit, fee, after=None, provider="codex", note=""):
        if any(type(x) is not int or not 0 <= x <= 999 for x in (unit, fee)):
            raise ValueError("Unit price and fee must be integers between 0 and 999")
        if after is not None and after not in self.tasks:
            raise ValueError("Unknown dependency")
        if provider not in ("codex", "claude") or not isinstance(note, str) or len(note) > 400:
            raise ValueError("Invalid provider or instructions")
        return dict(project="parcel", goal=dict(unit=unit, fee=fee, note=note), after=after,
                    provider=provider, stage="queued", attempts=0, repairs=0, infra=0, run=1)

    def decide(self, state, action, version, text="", proof=None):
        stage = state["stage"]
        if state["version"] != version:
            raise Conflict("Task changed. Review the latest evidence.")
        if not isinstance(text, str) or len(text) > 400:
            raise ValueError("Invalid response")
        if action == "cancel" and stage in {"definition", "clarify", "queued", "working", "repair", "review", "waiting", "checking"}:
            return dict(stage="cancelled", reason=text or "Cancelled by operator")
        if action == "retry" and stage in {"failed", "rejected", "cancelled", "stale"}:
            return dict(stage="queued", attempts=0, repairs=0, infra=0, run=state["run"] + 1,
                        candidate=None, proof=None, reason="", question="", answer="", diff="")
        if state["goal"].get("draft") and stage in {"clarify", "definition"}:
            return definition.decide(state, action, text)
        if action == "answer" and stage == "waiting" and text.strip():
            return dict(stage="queued", answer=text.strip(), question="")
        if stage == "review" and proof and proof == state["proof"]["id"]:
            if action == "approve":
                return dict(stage="landing", approved=proof)
            if action == "reject":
                return dict(stage="rejected", reason=text or "Rejected by operator")
        raise Conflict("Decision does not match the current stage or verdict")

    def claim(self, head, providers):
        for task, state in self.tasks.items():
            if state["stage"] == "working":
                if self.clock() < state["expires"]:
                    return None
                self.interrupted(task, state["lease"], "Lease expired", expired=True)
        for task, state in self.tasks.items():
            if state["stage"] not in {"queued", "repair"} or state.get("requested_builder"):
                continue
            if state.get("resume_after", 0) > self.clock():
                continue
            if state["after"] and self.tasks[state["after"]]["stage"] != "landed":
                continue
            if state["provider"] not in providers:
                self.record(task, "unavailable", "host", stage="failed", reason="Provider offline")
                continue
            if state["attempts"] >= MAX_TURNS:
                self.record(task, "budget", "host", stage="failed", reason="Turn budget exhausted")
                continue
            if state.get("candidate") and state["base"] != head:
                self.record(task, "moved", "host", stage="stale", reason="Base changed during repair")
                continue
            return self.record(task, "claimed", "host", stage="working", base=head,
                               lease=uuid4().hex, stamp=int(self.clock()), expires=self.clock() + LEASE_SECONDS,
                               attempts=state["attempts"] + 1)
        return None

    def require(self, task, lease):
        state = self.tasks[task]
        if (state["stage"] != "working" or state["lease"] != lease
                or self.clock() >= state["expires"]):
            raise Conflict("Lease expired or revoked")
        return state

    def interrupted(self, task, lease, reason, *, expired=False):
        state = self.tasks[task]
        if not expired:
            self.require(task, lease)
        elif state["lease"] != lease or self.clock() < state["expires"] or state["stage"] != "working":
            raise Conflict("Lease not expired")
        count = state["infra"] + 1
        return self.record(task, "interrupted", "host", infra=count, reason=reason,
                           stage="queued" if count <= MAX_REQUEUES else "failed")
