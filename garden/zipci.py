"""Verify the disposable parcel commit on a pinned offline ZipCI worker."""

import base64
import hashlib
import json
import os
import re
import shutil
import signal
import struct
import subprocess
import tempfile
import time
from pathlib import Path

# Only decimal captures enter arithmetic. Candidate text is never a shell program.
CHECK = r"""
digest=$(sha256sum price.py)
exec > "$ZIPCI_OUT/proof"
echo "$binding ${digest%% *}"
unsupported() { echo unsupported; exit 0; }
mapfile -t lines < price.py
[[ ${#lines[@]} == 2 && ${lines[0]} == 'def total(n):' && ${lines[1]} == '    return '* ]] || unsupported
x=${lines[1]#'    return '}
[[ ! $x =~ [0-9]' '+[0-9] ]] || unsupported
x=${x// /}
group='^\(([^()]*)\)$'
num='(0|[1-9][0-9]{0,2})'
if [[ $x =~ $group ]]; then x=${BASH_REMATCH[1]}; fi
fee=0
if [[ $x =~ ^$num\+(.+)$ ]]; then
    fee=${BASH_REMATCH[1]}; x=${BASH_REMATCH[2]}
elif [[ $x =~ ^(.+)\+$num$ ]]; then
    fee=${BASH_REMATCH[2]}; x=${BASH_REMATCH[1]}
elif [[ $x =~ ^$num$ ]]; then
    fee=$x; x='0*n'
fi
if [[ $x =~ $group ]]; then x=${BASH_REMATCH[1]}; fi
if [[ $x == n ]]; then unit=1
elif [[ $x =~ ^n\*$num$ || $x =~ ^$num\*n$ ]]; then unit=${BASH_REMATCH[1]}
else unsupported
fi
status=passed
for n in 0 1 11 101; do
    actual=$((n * unit + fee))
    echo "$n $actual"
    [[ $actual == $((n * expected_unit + expected_fee)) ]] || status=mismatch
done
echo "$status"
"""


def require(ok):
    if not ok:
        raise ValueError("Invalid ZipCI binding or execution evidence")


def binding(payload, profile_id):
    sha, fp, source = (payload[k] for k in ("candidate", "fingerprint", "source_sha256"))
    require(re.fullmatch("[0-9a-f]{40}", sha))
    require(all(re.fullmatch("[0-9a-f]{64}", s) for s in (fp, source, profile_id)))
    unit, fee = payload["unit"], payload["fee"]
    require(all(type(v) is int and 0 <= v <= 999 for v in (unit, fee)))
    return f"{sha} {fp} {unit} {fee} {profile_id}"


def pipeline(payload, profile_id):
    header = binding(payload, profile_id)
    script = (f"/bin/bash -eu -o pipefail <<'CHECK'\nbinding='{header}'\n"
              f"expected_unit={payload['unit']}\nexpected_fee={payload['fee']}\n{CHECK}\nCHECK\n")
    return ('[jobs.pricing]\ninputs=["price.py"]\ncache=false\ntimeout_secs=10\ncommand='
            + json.dumps(script) + "\n").encode()


def artifact_digest(body):
    # ZipCI wire::tree_digest for the one non-executable output named proof.
    return hashlib.sha256(struct.pack("<Q5sQB", 5, b"proof", len(body), 0) + body).hexdigest()


def validate(payload, evidence, profile_id):
    """True for green, False for a verified red, ValueError for untrusted evidence."""
    try:
        require(evidence["profile_id"] == profile_id)
        require(evidence["pipeline_sha256"] == hashlib.sha256(pipeline(payload, profile_id)).hexdigest())
        report = evidence["report"]
        require(report["commit"] == payload["candidate"] and report["passed"] is True)
        counts = [report["executed"], report["executor_calls"], report["hits"]]
        require(all(type(n) is int for n in counts) and counts == [1, 1, 0])
        metrics = report["benchmark"]
        require(type(metrics["vm_launches"]) is int and metrics["vm_launches"] >= 1)
        require(list(report["jobs"]) == ["pricing"])
        job = report["jobs"]["pricing"]
        artifact = evidence["artifact"].encode("ascii")
        require(len(artifact) <= 512 and metrics["output_bytes"] == len(artifact))
        require(job["status"] == "executed" and job["digest"] == artifact_digest(artifact))
        header, *rows, status, tail = evidence["artifact"].split("\n")
        require(header == binding(payload, profile_id) + " " + payload["source_sha256"])
        require(not tail and status == evidence["status"])
        if status == "unsupported":
            require(not rows)
            return False
        cases = (0, 1, 11, 101)
        require(len(rows) == len(cases))
        require(all(re.fullmatch(f"{n} [0-9]+", row) for n, row in zip(cases, rows)))
        passed = rows == [f"{n} {n * payload['unit'] + payload['fee']}" for n in cases]
        require(status == ("passed" if passed else "mismatch"))
        return passed
    except (AttributeError, KeyError, TypeError) as error:
        raise ValueError("Malformed ZipCI evidence") from error


def run(config, payload, heartbeat=lambda: None):
    """Run one uncached gate. Infrastructure errors never produce a candidate verdict."""
    scratch = Path(config["scratch"]).resolve()
    profile, profile_id = config["profile"], config["profile_id"]
    spec = pipeline(payload, profile_id)
    sha = payload["candidate"]
    require(len(payload["snapshot"]) <= 2 ** 20)
    deadline = time.monotonic() + 30

    def guard():
        heartbeat()
        # Always leave headroom for the shared verifier filesystem, even if misconfigured.
        if shutil.disk_usage(scratch).free <= max(15 * 1024**3, config["min_free_bytes"]):
            raise RuntimeError("ZipCI storage reserve reached")

    def invoke(*args):
        guard()
        env = dict(PATH="/usr/bin:/bin", HOME=str(root), TMPDIR=str(root), LC_ALL="C",
                   GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0",
                   ZIPCI_BENCHMARK_METRICS="1")
        proc = subprocess.Popen(args, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, start_new_session=True)
        try:
            while True:
                guard()
                if time.monotonic() >= deadline:
                    raise TimeoutError("ZipCI subprocess timed out")
                try:
                    output, _ = proc.communicate(timeout=0.2)
                    break
                except subprocess.TimeoutExpired:
                    continue
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.communicate()
        guard()
        if proc.returncode:
            raise RuntimeError(f"ZipCI {args[1]} failed with exit {proc.returncode}")
        return output

    guard()
    with tempfile.TemporaryDirectory(dir=scratch) as name:
        root = Path(name)
        cli = config["binary"]
        check = json.loads(invoke(cli, "server", "doctor", "--profile", profile, "--json"))
        require(check["ok"] is True and check["profile"] == dict(
            id=profile_id, fixed_root=True, writable_root=False, https_host=None))
        (root / "job.toml").write_bytes(spec)
        (root / "input.bundle").write_bytes(base64.b64decode(payload["snapshot"], validate=True))
        invoke("git", "init", "--bare", "-q", "repo")
        git = ("git", "-C", "repo")
        heads = invoke(*git, "bundle", "unbundle", "../input.bundle")
        require(heads == f"{sha} refs/candidates/{sha}\n".encode())
        require(re.fullmatch(rb"100644 blob [a-f0-9]{40}\tprice\.py\x00", invoke(*git, "ls-tree", "-z", sha)))
        require(int(invoke(*git, "cat-file", "-s", f"{sha}:price.py")) <= 150)
        report = json.loads(invoke(cli, "client", "run", "--repo", "repo", "--rev", sha,
                                   "--pipeline", "job.toml", "--json", "--jobs", "1",
                                   "--profile", profile, "--state", "state", "--artifacts", "artifacts"))
        with (root / "artifacts/pricing/proof").open("rb") as handle:
            artifact = handle.read(513).decode("ascii")
        evidence = dict(profile_id=profile_id, pipeline_sha256=hashlib.sha256(spec).hexdigest(),
                        report=report, artifact=artifact, status=artifact.strip().split("\n")[-1])
        validate(payload, evidence, profile_id)
        return evidence
