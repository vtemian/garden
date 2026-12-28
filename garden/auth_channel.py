"""An outbound, authenticated sign-in channel for one trusted broker per builder."""

import fcntl
import hashlib
import http.client
import json
import re
import secrets
import select
import socket
import ssl
import time

from garden import cli_login
from garden.fleet import Denied, Fleet, digest
from garden.ledger import journal


def binding(root, worker):
    if not isinstance(worker, str) or not re.fullmatch("[0-9a-f]{24}", worker):
        raise Denied("Invalid broker")
    try:
        fingerprint = (root.parent / "edge" / "brokers" / worker).read_text().strip()
    except OSError:
        return None
    if re.fullmatch("[0-9a-f]{64}", fingerprint):
        return fingerprint


def address(root, worker, fingerprint):
    # A rotated key must never send a challenge down the previous connection.
    return root / "s" / hashlib.sha256((worker + fingerprint).encode()).hexdigest()[:32]


def route(root, worker):
    try:
        return lookup(root, worker)
    except OSError:
        return None


def lookup(root, worker):
    if pin := binding(root, worker):
        path = address(root, worker, pin)
        if path.is_socket() and time.time() - path.stat().st_mtime < 10:
            return path
    else:
        runner = root.parent / "runner"
        path = runner / "signin.sock"
        if (not (runner / "signin.key").exists() and path.is_socket()
                and (runner / "signin.worker").read_text().strip() == worker):
            return path


def read(stream):
    line = stream.readline(4097)
    if len(line) > 4096 or not line.endswith(b"\n"):
        raise ConnectionError
    return json.loads(line)


def frame(message):
    return json.dumps(message, allow_nan=False).encode() + b"\n"


def checked(provider, reply):
    state = reply["state"]
    if state in ("starting", "busy", "checking", "cancelled", "failed", "success"):
        return dict(state=state)
    if state == "waiting":
        if (provider == "codex" and reply["url"] == cli_login.OPENAI
                and re.fullmatch("[A-Z0-9]{4,6}-[A-Z0-9]{4,6}", reply["code"])):
            return dict(state=state, url=cli_login.OPENAI, code=reply["code"])
        if provider == "claude" and cli_login.CLAUDE.fullmatch(reply["url"]):
            return dict(state=state, url=reply["url"])
    raise ValueError("Invalid challenge")


def bridge(handler, listener, path, worker, pin):
    root = handler.server.control.root
    handler.send_response_only(101)
    handler.send_header("Connection", "Upgrade")
    handler.send_header("Upgrade", "garden-signin")
    handler.end_headers()
    listener.settimeout(3)
    while binding(root, worker) == pin:
        try:
            client, _ = listener.accept()
        except TimeoutError:
            handler.wfile.write(frame({}))
            if read(handler.rfile) != {}:
                return
        else:
            with client, client.makefile("rb") as stream:
                client.settimeout(2)
                command = read(stream)
                if command["worker"] != worker or binding(root, worker) != pin:
                    return
                if select.select([client], [], [], 0)[0]:
                    # The web request expired while this connection was busy.
                    continue
                handler.wfile.write(frame(command))
                reply = checked(command["provider"], read(handler.rfile))
                client.sendall(frame(reply))
        path.touch(exist_ok=True)


def accept(handler, worker, credential):
    root = handler.server.control.root
    pin = binding(root, worker)
    if not pin or not secrets.compare_digest(pin, digest(credential)):
        raise Denied("Unpaired broker")
    with journal(root / "events.sqlite", write=False, create=False) as tx:
        item = Fleet(tx).workers.get(worker)
        if not item or item["role"] != "build" or item["status"] == "revoked":
            raise Denied("No eligible builder")
    path = address(root, worker, pin)
    path.parent.mkdir(mode=0o700, exist_ok=True)
    with path.with_suffix(".lock").open("a") as lock, socket.socket(socket.AF_UNIX) as listener:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Denied("Broker already connected") from None
        path.unlink(missing_ok=True)
        listener.bind(str(path))
        try:
            path.chmod(0o600)
            listener.listen(4)
            bridge(handler, listener, path, worker, pin)
        except (OSError, KeyError, TypeError, ValueError, RecursionError):
            pass  # Drop invalid frames. Never log the payload.
        finally:
            path.unlink(missing_ok=True)


def connect(logins):
    root = logins.root
    config = json.loads((root / "worker.json").read_text())
    key = root / "signin.key"
    if key.stat().st_mode & 0o077:
        raise PermissionError("Keep the broker key private")
    body = dict(worker=(root / "signin.worker").read_text().strip(), credential=key.read_text().strip())
    ctx = ssl.create_default_context(cafile=str(root / "ca.pem"))
    client = http.client.HTTPSConnection(config["address"], config["port"], timeout=9, context=ctx)
    try:
        client.request("POST", "/broker", json.dumps(body),
                       {"Connection": "Upgrade", "Upgrade": "garden-signin"})
        with client.sock.makefile("rb") as stream:
            if stream.readline(128).split()[1:2] != [b"101"]:
                raise Denied("Broker rejected")
            headers = http.client.parse_headers(stream)
            if headers.get("Upgrade") != "garden-signin":
                raise ConnectionError
            while True:
                command = read(stream)
                try:
                    reply = logins.dispatch(**command) if command else {}
                except (ValueError, KeyError, TypeError, OSError):
                    reply = dict(state="failed")
                client.sock.sendall(frame(reply))
    finally:
        client.close()


def maintain(logins):
    while True:
        try:
            connect(logins)
        except (http.client.HTTPException, OSError, TypeError, KeyError, ValueError, RecursionError):
            time.sleep(3)
