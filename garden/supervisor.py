"""Shared turn handling and a standalone harness for isolated adapter tests."""

import fcntl
import json
import os
import subprocess
import time
from pathlib import Path

from garden import definition, sandbox
from garden.ledger import Conflict, journal
from garden.repository import Repository
from garden.verifier import inspect_proposal, reconcile


def pulse(root, providers):
    target = root / "pulse.json"
    if target.exists() and time.time() - target.stat().st_mtime < 2:
        return
    temp = root / "pulse.tmp"
    temp.write_text(json.dumps(dict(at=time.time(), providers=list(providers),
                                    revision=os.environ.get("GARDEN_REVISION", "development"))))
    temp.replace(target)


def payload_for(job, repo):
    payload = {name: job[name] for name in ("provider", "goal", "base", "stamp")}
    payload["snapshot"] = repo.snapshot(job["base"])
    payload["answer"] = job.get("answer", "")
    if job.get("candidate"):
        previous = repo.expression(job["candidate"])
        payload["feedback"] = f"{previous}. {job['proof']['detail']}"
    return payload


def accept(tx, repo, task, lease, usage, result):
    job = tx.require(task, lease)
    tx.record(task, "turn", "worker", usage=usage)
    outcome = usage["outcome"]
    if outcome == "limited":
        tx.interrupted(task, lease, "Provider rate limit")
        tx.record(task, "backoff", "host", resume_after=time.time() + 60)
    elif outcome != "ok":
        tx.record(task, "stopped", "host", stage="failed", reason=f"Provider outcome · {outcome}")
    elif job["goal"].get("draft"):
        if not result or set(result) != {"brainstorm"}:
            raise Conflict("Drafts cannot submit changes")
        try:
            suggestion = definition.proposal(job["goal"], result["brainstorm"])
        except (ValueError, RecursionError):
            suggestion = dict(stage="clarify", definition=None, choices=[],
                              question="Could you restate the intended change and how to verify it?")
        tx.record(task, "suggested", "host", **suggestion)
    elif "brainstorm" in result:
        raise Conflict("Unexpected definition")
    elif "question" in result:
        tx.record(task, "question", "worker", stage="waiting", question=result["question"])
    else:
        inspect_proposal(tx, repo, task, lease, result["proposal"])


class Supervisor:
    def __init__(self, root, providers):
        self.root = root
        self.db = root / "events.sqlite"
        self.repo = Repository(root / "parcel.git")
        self.providers = providers

    def recover(self):
        if self.repo.path.exists() and not self.db.exists():
            raise RuntimeError("Missing journal. Restore the matching backup.")
        with journal(self.db) as tx:
            if tx.db.execute("SELECT 1 FROM sqlite_master WHERE name='fleet_events'").fetchone():
                raise RuntimeError("Registered workers require garden.control")
            if tx.events:
                self.repo.head()  # Never reseed a missing ref under an existing journal.
            else:
                self.repo.initialize()
            leases = {e["data"]["lease"] for e in tx.events if e["kind"] == "claimed"}
            if leases:
                running = sandbox.running_turns()
                for lease in leases:
                    if {sandbox.container_name(lease), "garden-model-" + lease}.intersection(running):
                        sandbox.stop(lease)
            for task, job in tx.tasks.items():
                if job["stage"] == "working":
                    tx.interrupted(task, job["lease"], "Supervisor restarted",
                                   expired=tx.clock() >= job["expires"])
            reconcile(tx, self.repo)

    def step(self):
        pulse(self.root, self.providers)
        with journal(self.db, create=False) as tx:
            reconcile(tx, self.repo)
            job = tx.claim(self.repo.head(), self.providers)
            if job is None:
                return False
            config = self.providers[job["provider"]]
            task, lease = job["id"], job["lease"]
            tx.record(task, "dispatch", "host", image=config["image"],
                      runtime=config["description"], revision=os.environ.get("GARDEN_REVISION", "development"))

        try:
            self.run(job, config)
        except Conflict:
            pass  # The host revoked this lease. No subsequent result is authoritative.
        except (ValueError, RecursionError, RuntimeError, subprocess.SubprocessError, OSError) as exc:
            with journal(self.db, create=False) as tx:
                try:
                    tx.require(task, lease)
                except Conflict:
                    return True
                if isinstance(exc, (ValueError, RecursionError)):
                    tx.record(task, "refused", "host", stage="failed", reason="Invalid proposal or snapshot")
                else:
                    tx.interrupted(task, lease, f"Execution interrupted · {type(exc).__name__}")
        return True

    def run(self, job, config):
        task, lease = job["id"], job["lease"]

        def heartbeat():
            pulse(self.root, self.providers)
            with journal(self.db, write=False, create=False) as tx:
                tx.require(task, lease)

        def log(message):
            with journal(self.db, create=False) as tx:
                tx.require(task, lease)
                tx.record(task, "log", "worker", log=message)

        payload = payload_for(job, self.repo)
        usage, result = sandbox.execute(config, lease, payload, heartbeat, log)
        with journal(self.db, create=False) as tx:
            accept(tx, self.repo, task, lease, usage, result)

    def serve(self):
        with (self.root / "supervisor.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.recover()
            while True:
                if not self.step():
                    time.sleep(1)


if __name__ == "__main__":
    os.umask(0o077)
    home = Path(os.environ["GARDEN_HOME"])
    Supervisor(home, json.loads((home / "providers.json").read_text())).serve()
