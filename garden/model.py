"""Broker-side isolation for a single model call, separate from the task checkout."""

import contextlib
import fcntl
import json
import os
import re
import subprocess
import time
from pathlib import Path

from garden import agent, definition, egress, native


def profile_path(provider, config):
    directory = Path(config["profile"])
    if (provider not in egress.HOSTS or directory.name != provider or not directory.is_absolute()
            or directory.resolve() != directory or not directory.is_dir()
            or directory.stat().st_uid != os.getuid() or directory.stat().st_mode & 0o077
            or not re.fullmatch(r"/[A-Za-z0-9._/-]+", str(directory))):
        raise ValueError("Expected a private profile directory for this provider")
    return directory


@contextlib.contextmanager
def locked(provider, config):
    path = profile_path(provider, config)
    with path.with_suffix(".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def container(provider, config):
    image = config["image"]
    if not re.fullmatch(r"sha256:[a-f0-9]{64}", image):
        raise ValueError("Pin the native CLI image")
    profile = profile_path(provider, config)
    home = "CODEX_HOME" if provider == "codex" else "CLAUDE_CONFIG_DIR"
    return ["docker", "run", "--pull=never", "--rm", "--init", "--read-only", "--network=none",
            "--cap-drop=ALL", "--security-opt=no-new-privileges", "--log-driver=none",
            "--pids-limit=128", "--memory=1g", "--memory-swap=1g", "--cpus=1", "--cpu-shares=64",
            "--tmpfs=/tmp:rw,size=128m,mode=1777", "--user", f"{os.getuid()}:{os.getgid()}",
            "-w", "/tmp", "-e", "HOME=/tmp", "-e", home + "=/profile",
            "--mount", f"type=bind,src={profile},dst=/profile"]


def authenticated(provider, config):
    try:
        with locked(provider, config):
            return probe(provider, config)
    except (OSError, KeyError, ValueError, subprocess.SubprocessError):
        return False


def probe(provider, config):
    args = [*container(provider, config), config["image"], "timeout", "8", *native.status(provider)]
    result = subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, timeout=12)
    if result.returncode not in (0, 1):
        raise subprocess.SubprocessError("CLI status unavailable")
    return result.returncode == 0


def request(job):
    draft = job["goal"].get("draft")
    return dict(provider=job["provider"],
                instructions=definition.INSTRUCTIONS if draft else agent.INSTRUCTIONS,
                prompt=definition.prompt(job["goal"]) if draft else agent.prompt_for(job))


def call(config, lease, job, heartbeat):
    provider = job["provider"]
    with locked(provider, config):
        if not probe(provider, config):
            return native.failure()
        heartbeat()
        with egress.outbound(provider) as flags:
            name = "garden-model-" + lease
            argv = [*container(provider, config), "--name", name, "-i", *flags,
                    "-e", "PYTHONPATH=/app", "-v", f"{Path(__file__).parent.resolve()}:/app/garden:ro",
                    config["image"], "timeout", "-k", "2", "152", "python3", "-B", "-m", "garden.native"]
            data = json.dumps(request(job)).encode()
            process = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=subprocess.DEVNULL)
            try:
                deadline = time.monotonic() + 155
                while time.monotonic() < deadline:
                    heartbeat()
                    try:
                        output, _ = process.communicate(data, timeout=.5)
                        if process.returncode or len(output) > 20000:
                            return native.failure()
                        return json.loads(output)
                    except subprocess.TimeoutExpired:
                        data = None
                return native.failure()
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
                    subprocess.run(["docker", "rm", "-f", name], timeout=8, capture_output=True)
