"""Transactional, pull-based scheduling across registered Linux hosts."""

from uuid import uuid4

from garden.fleet import RENEW_SECONDS
from garden.ledger import Conflict, MAX_REQUEUES, MAX_TURNS, TURN_SECONDS


def owns(tx, worker, task, lease):
    state = tx.require(task, lease)
    if (worker["status"] == "revoked" or state["worker"] != worker["id"]
            or state["operation"] != worker["role"] or state["project"] != worker["project"]):
        raise Conflict("Assignment belongs to another identity")
    return state


def renew(tx, worker, task, lease):
    state = owns(tx, worker, task, lease)
    expires = min(tx.clock() + RENEW_SECONDS, state["deadline"])
    if expires - state["expires"] >= 5:
        tx.record(task, "renew", "scheduler", expires=expires)
    return state["expires"]


def release(tx, job, reason):
    count = job["infra"] + 1
    stage = "checking" if job["operation"] == "verify" else "queued"
    tx.record(job["id"], "interrupted", "scheduler", reason=reason, infra=count,
              stage=stage if count <= MAX_REQUEUES else "failed")


def reap(tx, fleet):
    for job in tx.tasks.values():
        target = job.get("requested_builder")
        if target and job["stage"] in {"queued", "repair"} and fleet.workers[target]["status"] == "revoked":
            tx.record(job["id"], "unavailable", "scheduler", stage="failed", reason="Selected worker revoked")
            continue
        if job["stage"] != "working":
            continue
        owner = fleet.workers.get(job.get("worker"))
        if not owner or owner["status"] == "revoked":
            release(tx, job, "Worker revoked")
        elif tx.clock() >= job["expires"]:
            release(tx, job, "Worker disconnected")


def claim(tx, worker, head, policies):
    project = worker["project"]
    policy = policies.get(project)
    if not policy or worker["status"] != "active" or worker["pool"] != policy["pool"]:
        return None
    active = [j for j in tx.tasks.values() if j["stage"] == "working"]
    if sum(j.get("worker") == worker["id"] for j in active) >= worker["slots"]:
        return None
    if sum(j["project"] == project for j in active) >= policy["quota"]:
        return None

    for job in tx.tasks.values():
        if job["project"] != project or job["stage"] not in {"queued", "repair", "checking"}:
            continue
        if job.get("resume_after", 0) > tx.clock():
            continue
        if job["after"] and tx.tasks[job["after"]]["stage"] != "landed":
            continue
        verifying = job["stage"] == "checking"
        if not verifying and job.get("requested_builder") not in (None, worker["id"]):
            continue
        tool = "zipci" if verifying else job["provider"]
        if tool not in worker["tools"]:
            continue
        if verifying and job["profile"] != policy["profile"]:
            tx.record(job["id"], "moved", "scheduler", stage="stale", reason="Verifier profile changed")
            continue
        if verifying and (worker["arch"] != "amd64" or worker["runtime"] != policy["profile"]
                          or job["builder"] == worker["id"]):
            continue
        task = job["id"]
        if job.get("candidate") and job["base"] != head:
            tx.record(task, "moved", "scheduler", stage="stale", reason="Base changed")
            continue
        if not verifying and job["attempts"] >= MAX_TURNS:
            tx.record(task, "budget", "scheduler", stage="failed", reason="Turn budget exhausted")
            continue
        now = tx.clock()
        assignment = dict(worker=worker["id"], worker_name=worker["name"], operation=worker["role"],
                          lease=uuid4().hex, expires=now + RENEW_SECONDS, deadline=now + TURN_SECONDS + 15,
                          stage="working", started=now, reason="", runtime_id=worker["runtime"])
        if not verifying:
            assignment.update(base=head, builder=worker["id"], attempts=job["attempts"] + 1,
                              stamp=int(now), profile=policy["profile"], build_image=worker["runtime"],
                              workspace=uuid4().hex, ready=None)
        return tx.record(task, "claimed", "scheduler", **assignment)
    return None
