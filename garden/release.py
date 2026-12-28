"""Check an authenticated ZipCI receipt against an immutable Garden release directory."""

import hashlib
import json
import re
import sys
from pathlib import Path

from garden.zipci import artifact_digest, require


def manifest(root):
    rows = []
    for path in sorted(root.rglob("*"), key=lambda p: p.relative_to(root).as_posix()):
        name = path.relative_to(root).as_posix()
        require(not path.is_symlink() and re.fullmatch(r"[a-zA-Z0-9_./-]+", name))
        if path.is_dir():
            continue
        require(path.is_file())
        mode = "100755" if path.stat().st_mode & 0o111 else "100644"
        rows.append(f"{mode} {hashlib.sha256(path.read_bytes()).hexdigest()} {name}\n")
    return "".join(rows)


def verify(root, profile, receipt):
    report = receipt["report"]
    require(re.fullmatch("[a-f0-9]{40}", root.name) and report["commit"] == root.name)
    require(re.fullmatch("[a-f0-9]{64}", profile))
    require(receipt["profile"] == dict(id=profile, fixed_root=True, writable_root=False, https_host=None))
    require(report["passed"] is True and report["executed"] == report["executor_calls"] == 1)
    require(report["hits"] == 0 and report["benchmark"]["vm_launches"] == 1)
    require(list(report["jobs"]) == ["garden"])
    job = report["jobs"]["garden"]
    proof = receipt["proof"]
    require(proof and proof == manifest(root))
    require(job["status"] == "executed" and job["digest"] == artifact_digest(proof.encode()))


if __name__ == "__main__":
    root = Path.cwd()
    profile = json.loads((root.parents[1] / "edge/config.json").read_text())["projects"]["parcel"]["profile"]
    verify(root, profile, json.loads((root.parents[1] / "receipts" / (root.name + ".json")).read_text()))
    print("ZipCI release manifest verified", root.name)
