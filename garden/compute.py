"""Operator-only fleet commands and bounded, searchable views of the work queue."""

import json
import re
import socket
from urllib.parse import parse_qs

from garden import auth_channel, scheduler
from garden.fleet import Fleet
from garden.ledger import Conflict, journal


def signin(root, tx, action, worker, provider, token, code=""):
    # Never relay an arbitrary command, profile, host or URL. No session data in the journal.
    if (action not in ("login", "logout", "poll", "cancel", "respond")
            or not re.fullmatch("[0-9a-f]{32}", token)
            or not isinstance(code, str) or len(code) > 1024
            or (code and (action != "respond" or provider != "claude"))):
        raise ValueError("Invalid sign-in request")
    fleet = Fleet(tx)
    target = next((w for w in fleet.public() if w["id"] == worker), None)
    if (not target or target["role"] != "build" or provider not in target["tools"]
            or not target["online"] or not (path := auth_channel.route(root, worker))):
        raise Conflict("Sign-in unavailable for this worker")
    if action == "logout" and any(job["stage"] == "working" and job.get("worker") == worker
                                  and job["provider"] == provider for job in tx.tasks.values()):
        raise Conflict("Wait for this agent to finish before signing out.")
    message = dict(action=action, worker=worker, runtime=target["runtime"],
                   provider=provider, token=token, code=code)
    sent = False
    try:
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(1)
            sock.connect(str(path))
            sock.sendall(json.dumps(message).encode() + b"\n")
            sent = True
            with sock.makefile("rb") as stream:
                reply = json.loads(stream.readline(4096))
    except (OSError, ValueError):
        if sent and action == "logout":
            # The broker may have started logout before the reply was lost.
            # Return a failure normally so the transaction commits the fence.
            fleet.signing_out(worker, provider)
            return dict(state="failed")
        raise Conflict("Sign-in service unavailable") from None
    if action == "logout" and reply["state"] == "starting":
        fleet.signing_out(worker, provider)
    return reply


def manage(root, tx, action, request=None, **args):
    fleet = Fleet(tx)
    if action == "lookup":
        return fleet.lookup(args["code"])
    if not isinstance(request, str) or not re.fullmatch(r"[a-zA-Z0-9-]{8,64}", request):
        raise ValueError("Invalid request ID")
    tx.db.execute("""CREATE TABLE IF NOT EXISTS fleet_commands (
        request TEXT PRIMARY KEY, body TEXT NOT NULL, worker TEXT NOT NULL)""")
    body = json.dumps([action, args], sort_keys=True, allow_nan=False)
    prior = tx.db.execute("SELECT body,worker FROM fleet_commands WHERE request=?", (request,)).fetchone()
    if prior:
        if prior[0] != body:
            raise Conflict("Request ID reused with different input")
        return dict(worker=prior[1])
    if action == "register":
        spec = fleet.lookup(args["code"])
        if spec["role"] == "verify":
            policy = json.loads((root.parent / "edge/config.json").read_text())["projects"]["parcel"]
            if spec["runtime"] != policy["profile"] or spec["arch"] != "amd64":
                raise Conflict("Unrecognized verification profile")
        worker = fleet.register(args["code"], args["name"], args["spec"], cohost=args.get("cohost"))
    else:
        worker = args["worker"]
        fleet.manage(worker, action)
        scheduler.reap(tx, fleet)
    tx.db.execute("INSERT INTO fleet_commands VALUES(?,?,?)", (request, body, worker))
    return dict(worker=worker)


def summary(task):
    # Queued work has no placement. Keep completed placements for inspection.
    placed = task["stage"] not in {"queued", "repair", "checking"}
    operation = task.get("operation") if placed else None
    tool = "zipci" if operation == "verify" or task["stage"] == "checking" else task["provider"]
    title = task["goal"].get("intent") or f"{task['goal']['unit']} per item + {task['goal']['fee']} fee"
    return dict(id=task["id"], state=task["stage"], provider=task["provider"],
                title=title,
                zone=task.get("worker") if placed else None, name=task.get("worker_name") if placed else None,
                operation=operation, tool=tool, started=task.get("started") if placed else None,
                created=task["created"], updated=task["updated"])


def view(root):
    with journal(root / "events.sqlite", write=False, create=False) as tx:
        workers = Fleet(tx).public()
        by_id = {w["id"]: w for w in workers}
        for w in workers:
            w["signins"] = w["role"] == "build" and bool(auth_channel.route(root, w["id"]))
            w["running"] = 0
        environments = []
        now = tx.clock()
        for job in tx.tasks.values():
            if job["stage"] != "working" or job["expires"] <= now:
                continue
            owner = by_id.get(job.get("worker"))
            if not owner:
                continue
            owner["running"] += 1
            if job["operation"] != "build" or job.get("ready") is None:
                continue
            # Parcel uses a fresh Git clone per sandbox and needs no data services.
            environments.append(dict(id=job["workspace"], worker=owner["id"], name=owner["name"],
                                     project=job["project"], branch="proposal", base=job["base"],
                                     agent=job["provider"], services=[], started=job["ready"]))
        linked = set()
        for builder in workers:
            if check := by_id.get(builder.get("verifier")):
                linked.add(check["id"])
                builder["verification"] = check
                builder["running"] += check["running"]
                builder["slots"] += check["slots"]
        return dict(workers=[w for w in workers if w["id"] not in linked],
                    environments=environments, now=now)


def goals(root, query):
    args = {k: v[0] for k, v in parse_qs(query, max_num_fields=8).items()}
    limit = min(100, max(1, int(args.get("limit", 25))))
    page = max(1, int(args.get("page", 1)))
    term = args.get("q", "").strip().casefold()
    with journal(root / "events.sqlite", write=False, create=False) as tx:
        tasks = [summary(t) for t in reversed(tx.tasks.values())]
        zones = {w["verifier"]: w["id"] for w in Fleet(tx).public() if "verifier" in w}
        for task in tasks:
            task["zone"] = zones.get(task["zone"], task["zone"])
        found = [t for t in tasks if (not args.get("zone") or args["zone"] == t["zone"])
                 and (not args.get("state") or args["state"] == t["state"])
                 and (not term or term in " ".join((t["title"], t["tool"], t["id"])).casefold())]
        page = min(page, max(1, (len(found) + limit - 1) // limit))
        return dict(goals=found[(page - 1) * limit:page * limit], page=page, limit=limit,
                    count=len(found), total=len(tasks), now=tx.clock())
