"""Private, single-operator API. Transport identity is the owner of the SSH socket."""

import fcntl
import json
import os
import re
import socketserver
import sqlite3
import time
from contextlib import closing
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import parse_qs

from garden import compute
from garden.ledger import Conflict, MAX_REPAIRS, MAX_TURNS, TURN_SECONDS, journal
from garden.repository import Repository

STATIC = Path(__file__).with_name("static")
ASSETS = {"/": ("index.html", "text/html"), "/app.js": ("app.js", "text/javascript"),
          "/navigation.js": ("navigation.js", "text/javascript"),
          "/compute.js": ("compute.js", "text/javascript"),
          "/compute.css": ("compute.css", "text/css"),
          "/timeline.js": ("timeline.js", "text/javascript"),
          "/timeline.css": ("timeline.css", "text/css"),
          "/goal.js": ("goal.js", "text/javascript"),
          "/goal.css": ("goal.css", "text/css"),
          "/definition.js": ("definition.js", "text/javascript"),
          "/signin.js": ("signin.js", "text/javascript"),
          "/agents.js": ("agents.js", "text/javascript"),
          "/agents.css": ("agents.css", "text/css"),
          "/definition.css": ("definition.css", "text/css"),
          "/history.js": ("history.js", "text/javascript"),
          "/style.css": ("style.css", "text/css")}


def public(data):
    return {key: value for key, value in data.items() if key != "lease"}


def status(root):
    pulse = root / "pulse.json"
    worker = json.loads(pulse.read_text()) if pulse.exists() else {"at": 0, "providers": []}
    return dict(revision=os.environ.get("GARDEN_REVISION", "development"),
                online=time.time() - worker["at"] < 10, worker=worker,
                budget=dict(turns=MAX_TURNS, seconds=TURN_SECONDS, repairs=MAX_REPAIRS))


def snapshot(root):
    with journal(root / "events.sqlite", write=False, create=False) as tx:
        return dict(tasks=[public(task) for task in tx.tasks.values()],
                    events=[event | dict(data=public(event["data"])) for event in tx.events],
                    project=dict(name="Parcel", branch="main", head=Repository(root / "parcel.git").head()),
                    **status(root))


def transition(data):
    # Never include arbitrary event payloads in the system-wide replay.
    fields = ("stage", "after", "project", "provider", "worker", "worker_name", "operation",
              "run", "repairs", "attempts", "started", "expires", "question")
    result = {key: data[key] for key in fields if key in data}
    if "goal" in data:
        goal = data["goal"]
        result["goal"] = {k: goal[k] for k in ("unit", "fee", "intent", "draft") if k in goal}
    return result


def changes(root, query):
    """Cursor over the immutable journal. Only one requested goal gets its full history."""
    args = parse_qs(query, keep_blank_values=True, max_num_fields=2, strict_parsing=True)
    if set(args) - {"since", "goal"} or any(len(v) != 1 for v in args.values()):
        raise ValueError("Invalid parameters")
    since = int(args.get("since", ["0"])[0])
    goal = args.get("goal", [None])[0]
    if since < 0 or (goal is not None and not re.fullmatch("[0-9a-f]{32}", goal)):
        raise ValueError("Invalid cursor or goal")
    uri = (root / "events.sqlite").resolve().as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.execute("BEGIN")
        latest = db.execute("SELECT COALESCE(MAX(seq),0) FROM events").fetchone()[0]
        cursor = 0 if since > latest else since
        sql = "SELECT seq,task,kind,actor,at,data FROM events WHERE seq > ?"
        params = (cursor,)
        if goal:
            sql += " AND task = ?"
            params += (goal,)
        rows = db.execute(sql + " ORDER BY seq LIMIT 512", params).fetchall()
        events = []
        for cursor, task, kind, actor, at, raw in rows:
            data = (public if goal else transition)(json.loads(raw))
            if data:
                events.append(dict(seq=cursor, task=task, kind=kind, actor=actor, at=at, data=data))
        if len(rows) < 512:
            cursor = latest
    return dict(events=events, cursor=cursor, more=cursor < latest, reset=since > latest,
                now=time.time(), **status(root))


class Handler(BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *args):
        pass

    def headers_for(self, code, mime, size=None):
        self.send_response(code)
        self.send_header("Content-Type", mime + "; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Content-Security-Policy",
                         "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")
        if size is not None:
            self.send_header("Content-Length", str(size))
        self.end_headers()

    def reply(self, code, data):
        body = json.dumps(data).encode()
        self.headers_for(code, "application/json", len(body))
        self.wfile.write(body)

    def authorized(self):
        host = self.headers.get("Host", "")
        return (re.fullmatch(r"(127\.0\.0\.1|localhost)(:[0-9]{1,5})?", host)
                and self.headers.get("Origin", "http://" + host) == "http://" + host)

    def do_GET(self):
        if not self.authorized():
            return self.reply(403, {"error": "Use the SSH forward"})
        if self.path == "/api/state":
            return self.reply(200, snapshot(self.server.root))
        path, _, query = self.path.partition("?")
        if path == "/api/compute":
            return self.reply(200, compute.view(self.server.root))
        if path in {"/api/goals", "/api/changes"}:
            try:
                read = changes if path == "/api/changes" else compute.goals
                return self.reply(200, read(self.server.root, query))
            except ValueError:
                return self.reply(400, {"error": "Invalid filters"})
            except sqlite3.OperationalError:
                return self.reply(503, {"error": "Journal unavailable"})
        if self.path == "/api/events":
            return self.stream()
        if self.path in ASSETS and (STATIC / ASSETS[self.path][0]).is_file():
            name, mime = ASSETS[self.path]
            body = (STATIC / name).read_bytes()
            self.headers_for(200, mime, len(body))
            self.wfile.write(body)
            return
        self.reply(404, {"error": "Unknown route"})

    def stream(self):
        self.headers_for(200, "text/event-stream")
        previous = None
        try:
            while True:
                data = snapshot(self.server.root)
                marker = (len(data["events"]), data["online"], data["worker"]["at"], data["project"]["head"])
                if marker != previous:
                    self.wfile.write(b"data: " + json.dumps(data).encode() + b"\n\n")
                    previous = marker
                else:
                    self.wfile.write(b": keepalive\n\n")
                time.sleep(1)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            return

    def do_POST(self):
        if (not self.authorized() or self.headers.get("X-Garden") != "operator"
                or self.headers.get("Content-Type") != "application/json"):
            return self.reply(403, {"error": "Expected a same-origin operator command"})
        if self.path not in {"/api/command", "/api/fleet", "/api/signin"}:
            return self.reply(404, {"error": "Unknown route"})
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= 4096 or "Transfer-Encoding" in self.headers:
                raise ValueError("Invalid size")
            body = json.loads(self.rfile.read(size))
            with journal(self.server.root / "events.sqlite", create=False) as tx:
                if self.path == "/api/signin":
                    response = compute.signin(self.server.root, tx, **body)
                elif self.path == "/api/fleet":
                    response = compute.manage(self.server.root, tx, **body)
                else:
                    response = {"task": tx.command(**body)}
        except sqlite3.OperationalError:
            return self.reply(503, {"error": "Journal unavailable. Retry with the same request ID."})
        except Conflict as exc:
            return self.reply(409, {"error": str(exc)})
        except (ValueError, KeyError, TypeError, RecursionError):
            return self.reply(400, {"error": "Invalid command or goal"})
        self.reply(200, response)


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

    def __init__(self, root):
        self.root = root
        path = root / "garden.sock"
        if path.is_socket():
            path.unlink()
        super().__init__(str(path), Handler)
        path.chmod(0o600)


if __name__ == "__main__":
    os.umask(0o077)
    home = Path(os.environ["GARDEN_HOME"])
    with (home / "web.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with Server(home) as server:
            server.serve_forever()
