"""Only the host can select a runtime, mounts and limits."""

import json
import math
import os
import re
import selectors
import subprocess
import time
from pathlib import Path

from garden import model
from garden.ledger import TURN_SECONDS

SECRET_LINE_RE = re.compile(r"^[A-Z0-9_]+=.*(?:\n|$)", re.MULTILINE)
TOKEN_RE = re.compile(
    r"\bgh[po]_[\w-]+|\bgithub_pat_\w+|\bcrsr_[\w-]+|\bsk-[\w-]+|\bxox[a-z]-[\w-]+|\bBearer\s+\S+|\bx-access-token:\S+",
    re.IGNORECASE,
)


def redact_evidence(text):
    without_assignments = SECRET_LINE_RE.sub("", text)
    return TOKEN_RE.sub("[redacted]", without_assignments)


def container_name(lease):
    return "garden-turn-" + lease


def launch(provider, lease, config):
    image = config["image"]
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", image):
        raise ValueError("Pin a local image ID")
    command = [
        "docker", "run", "--pull=never", "--rm", "--init", "--name", container_name(lease), "-i",
        "--user=1000:1000", "--cap-drop=ALL", "--security-opt=no-new-privileges", "--read-only",
        "--cpus=3", "--cpu-shares=64", "--memory=6g", "--memory-swap=6g", "--pids-limit=256", "--log-driver=none",
        "--tmpfs=/tmp:rw,size=256m,mode=1777", "--workdir=/tmp",
        "--tmpfs=/home/node:rw,size=64m,mode=700,uid=1000,gid=1000", "-e", "HOME=/home/node",
        "-e", "PYTHONPATH=/opt/app", "-v", f"{Path(__file__).parent.resolve()}:/opt/app/garden:ro",
    ]
    if provider not in ("codex", "claude"):
        raise ValueError("Unsupported provider")
    command.append("--network=none")
    return [*command, image, "timeout", "-k", "2", str(TURN_SECONDS), "python3", "-B", "-m", "garden.agent"]


def usage_record(data):
    if (not isinstance(data, dict) or set(data) - {"session", "outcome", "tokens", "cost"}
            or data.get("outcome") not in ("ok", "limited", "budget", "error", "invalid")
            or not isinstance(data.get("session"), str)
            or not re.fullmatch(r"[a-zA-Z0-9-]{0,80}", data["session"])
            or type(data.get("tokens", 0)) is not int or not 0 <= data.get("tokens", 0) <= 10**8
            or "cost" not in data or (data["cost"] is not None and (
                type(data["cost"]) not in (int, float) or not 0 <= data["cost"] <= 1000
                or not math.isfinite(data["cost"])))):
        raise ValueError("Bad usage data")
    return data


def decode(lines, log, checkout=None):
    usage = result = None
    for index, line in enumerate(lines):
        if len(line) > 4096 or result is not None:
            raise ValueError("Oversized or trailing event")
        event = json.loads(line.decode())
        if not isinstance(event, dict) or len(event) != 1:
            raise ValueError("Malformed event")
        key, value = next(iter(event.items()))
        if key == "checkout" and index == 0 and checkout is not None:
            checkout(value)
        elif key == "log" and isinstance(value, str):
            log(redact_evidence(value)[-500:])
        elif key == "usage" and usage is None:
            usage = usage_record(value)
        elif key == "question" and isinstance(value, str) and value.strip():
            result = {"question": redact_evidence(value)[:400]}
        elif key == "brainstorm" and isinstance(value, str) and len(value) <= 1400:
            result = {"brainstorm": redact_evidence(value)}
        elif key == "proposal" and isinstance(value, dict):
            result = {"proposal": value}
        else:
            raise ValueError("Unrecognized worker event")
    if usage is None or (usage["outcome"] == "ok") != bool(result):
        raise ValueError("Incomplete turn")
    return usage, result


def stream(process, heartbeat):
    deadline = time.monotonic() + TURN_SECONDS + 5
    pending = b""
    size = 0
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        while time.monotonic() < deadline:
            heartbeat()
            if not selector.select(1):
                continue
            chunk = os.read(process.stdout.fileno(), 4096)
            if not chunk:
                if pending or process.wait(timeout=3):
                    raise RuntimeError("Sandbox stopped without a clean exit")
                return
            size += len(chunk)
            if size > 16384:
                raise ValueError("Output budget exhausted")
            pending += chunk
            while b"\n" in pending:
                line, pending = pending.split(b"\n", 1)
                yield line
    raise TimeoutError("Turn exceeded deadline")


def running_turns():
    result = subprocess.run(["docker", "ps", "-a", "--filter", "name=^/garden-(turn|model)-",
                             "--format", "{{.Names}}"], timeout=8, capture_output=True,
                            text=True, check=True)
    return set(result.stdout.splitlines())


def stop(lease):
    names = {container_name(lease), "garden-model-" + lease}
    result = subprocess.run(["docker", "rm", "-f", *sorted(names)], timeout=8, capture_output=True)
    if result.returncode and names.intersection(running_turns()):
        raise RuntimeError("Could not stop the previous turn")


def execute(config, lease, payload, heartbeat, log, ready=None):
    def checkout(value):
        if value != dict(base=payload["base"], branch="proposal"):
            raise ValueError("Unexpected sandbox checkout")
        if ready is not None:
            ready(value)
        log("Checked out main · isolated branch proposal")
        log("Requesting " + {"codex": "Codex CLI · OpenAI", "claude": "Claude Code · Opus"}[payload["provider"]])
        heartbeat()
        answer, usage = model.call(config, lease, payload, heartbeat)
        heartbeat()
        process.stdin.write(json.dumps([answer, usage_record(usage)]).encode() + b"\n")
        process.stdin.close()

    argv = launch(payload["provider"], lease, config)
    process = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        process.stdin.write(json.dumps(payload).encode() + b"\n")
        process.stdin.flush()
        return decode(stream(process, heartbeat), log, checkout)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
            stop(lease)
        process.stdout.close()
        process.stdin.close()
