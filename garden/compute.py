"""Operator-only fleet commands and bounded, searchable views of the work queue."""

import json
from urllib.parse import parse_qs

from garden import scheduler
from garden.fleet import Fleet
from garden.ledger import Conflict, journal


def manage(root, tx, action, **args):
    fleet = Fleet(tx)
    if action == "lookup":
        return fleet.lookup(args["code"])
    if action == "register":
        spec = fleet.lookup(args["code"])
        if spec["role"] == "verify":
            policy = json.loads((root.parent / "edge/config.json").read_text())["projects"]["parcel"]
            if spec["runtime"] != policy["profile"] or spec["arch"] != "amd64":
                raise Conflict("Unrecognized verification profile")
        return dict(worker=fleet.register(args["code"], args["name"], args["spec"]))
    fleet.manage(args["worker"], action)
    scheduler.reap(tx, fleet)
    return dict(worker=args["worker"])


def summary(task):
    # Queued work has no placement. Keep completed placements for inspection.
    placed = task["stage"] not in {"queued", "repair", "checking"}
    return dict(id=task["id"], state=task["stage"], provider=task["provider"],
                title=f"{task['goal']['unit']} per item + {task['goal']['fee']} fee",
                zone=task.get("worker") if placed else None, name=task.get("worker_name") if placed else None,
                operation=task.get("operation") if placed else None,
                created=task["created"], updated=task["updated"])


def view(root, query):
    args = {k: v[0] for k, v in parse_qs(query, max_num_fields=8).items()}
    limit = min(100, max(1, int(args.get("limit", 25))))
    page = max(1, int(args.get("page", 1)))
    term = args.get("q", "").strip().casefold()
    with journal(root / "events.sqlite", write=False, create=False) as tx:
        workers = Fleet(tx).public()
        tasks = [summary(t) for t in reversed(tx.tasks.values())]
        for w in workers:
            w["running"] = sum(t["state"] == "working" and t["zone"] == w["id"] for t in tasks)
        environments = [dict(worker=w["id"], name=w["name"], runtime=w["runtime"], tool=tool,
                             online=w["online"]) for w in workers for tool in w["tools"]]
        found = [t for t in tasks if (not args.get("zone") or args["zone"] == t["zone"])
                 and (not args.get("state") or args["state"] == t["state"])
                 and (not term or term in (t["title"] + " " + t["provider"] + " " + t["id"]).casefold())]
        page = min(page, max(1, (len(found) + limit - 1) // limit))
        return dict(workers=workers, environments=environments, recent=tasks[:2],
                    tasks=found[(page - 1) * limit:page * limit], page=page, limit=limit,
                    count=len(found), total=len(tasks), now=tx.clock())
