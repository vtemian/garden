"""A single native login container. Only its allowlisted challenge leaves the host."""

import os
import re
import select
import subprocess
import tempfile
from pathlib import Path

from garden import egress, model

OPENAI = "https://auth.openai.com/codex/device"
CLAUDE = re.compile(r"https://claude\.ai/oauth/authorize\?[a-zA-Z0-9._~%&=+/-]{10,3072}")
COMMANDS = {
    ("codex", "login"): ["codex", "login", "--device-auth"],
    ("codex", "logout"): ["codex", "logout"],
    ("claude", "login"): ["claude", "auth", "login", "--claudeai"],
    ("claude", "logout"): ["claude", "auth", "logout"],
}
# The login process has only the same provider-specific TLS routes as inference.
ENTRY = """import subprocess,sys
from garden.egress import loopback
with loopback(sys.argv[1]):
    sys.exit(subprocess.call(sys.argv[2:]))
"""


def challenge(provider, output):
    if len(output) > 16384:
        raise ValueError("Unexpected CLI output")
    text = re.sub(r"\x1b\[[\d;]*m", "", output.decode(errors="replace"))
    lines = [line.strip() for line in text.split("\n")[:-1]]
    if provider == "codex" and OPENAI in lines:
        for line in lines[lines.index(OPENAI)+1:]:
            if re.fullmatch(r"[A-Z0-9]{4,6}-[A-Z0-9]{4,6}", line):
                return dict(url=OPENAI, code=line)
    if provider == "claude" and "Paste code here" in text:
        for line in lines:
            if CLAUDE.fullmatch(line):
                return dict(url=line)
    return None


def relay(proc, session):
    output = b""
    sent = False
    while proc.poll() is None:
        if not session.live():
            return False
        if not sent and (response := session.take_response()):
            proc.stdin.write(response.encode("ascii") + b"\n")
            proc.stdin.flush()
            sent = True
        if select.select([proc.stdout], [], [], .25)[0]:
            data = os.read(proc.stdout.fileno(), 4096)
            if not data:
                return proc.wait(timeout=3) == 0
            output += data
            info = challenge(session.provider, output)
            if info and not sent:
                session.show(info)
    return proc.returncode == 0


def invoke(session, config):
    provider = session.provider
    command = COMMANDS[provider, session.operation]
    name = "garden-signin-" + os.urandom(12).hex()
    with egress.outbound(provider) as routes:
        argv = [*model.container(provider, config), "-i", "--name", name, *routes,
                "-v", f"{Path(__file__).parent.resolve()}:/app/garden:ro", "-e", "PYTHONPATH=/app",
                config["image"], "timeout", "-k", "2", "620", "python3", "-B", "-c",
                ENTRY, provider, *command]
        with subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT) as proc:
            try:
                return relay(proc, session)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=8)


def run(session, config):
    provider = session.provider
    profile = model.profile_path(provider, config)
    with model.locked(provider, config):
        try:
            active = model.probe(provider, config)
            if not session.live():
                return False
            if session.operation == "logout":
                return not active or (invoke(session, config) and not model.probe(provider, config))
            if active:
                return True
            # A cancelled or abandoned callback must never sign in the actual worker.
            with tempfile.TemporaryDirectory(dir=profile.parent, prefix="login-") as directory:
                pending = Path(directory) / provider
                pending.mkdir(mode=0o700)
                staged = dict(config, profile=str(pending))
                if not invoke(session, staged) or not model.probe(provider, staged):
                    return False

                def install():
                    old = Path(directory) / "old"
                    profile.rename(old)
                    try:
                        pending.rename(profile)
                    except OSError:
                        old.rename(profile)
                        raise

                return session.confirm(install)
        finally:
            # Wake the broker even if the CLI replaced a file in place.
            profile.with_suffix(".lock").touch()
