"""Deterministic sample adapter. Interpret a tiny grammar without evaluating Python."""

import ast
import base64
import hashlib
import json
import re
import sys
from pathlib import Path

from garden import zipci
from garden.ledger import Conflict, MAX_REPAIRS

REQUIRED = ("source", "linear pricing", "changed tree")
POLICY = hashlib.sha256(Path(__file__).read_bytes() + Path(zipci.__file__).read_bytes()).hexdigest()


def digest(values):
    return hashlib.sha256(json.dumps(values, sort_keys=True).encode()).hexdigest()


def coefficients(node):
    if isinstance(node, ast.Name) and node.id == "n":
        return 1, 0
    if isinstance(node, ast.Constant) and type(node.value) is int:
        return 0, node.value
    if isinstance(node, ast.BinOp):
        a, b = coefficients(node.left)
        c, d = coefficients(node.right)
        if isinstance(node.op, ast.Add):
            return a + c, b + d
        if isinstance(node.op, ast.Sub):
            return a - c, b - d
        if isinstance(node.op, ast.Mult) and not a * c:
            return a * d + b * c, b * d
    raise ValueError("Expected integer linear arithmetic")


def binding(repo, job, sha, fingerprint):
    source = repo.git("show", f"{sha}:price.py", binary=True)
    return dict(candidate=sha, fingerprint=fingerprint, source_sha256=hashlib.sha256(source).hexdigest(),
                unit=job["goal"]["unit"], fee=job["goal"]["fee"])


def check_payload(repo, job):
    sha = job["candidate"]
    payload = binding(repo, job, sha, job["proof"]["fingerprint"])
    bundle = repo.git("bundle", "create", "-", f"refs/candidates/{sha}", binary=True)
    return dict(payload, snapshot=base64.b64encode(bundle).decode())


def verify(repo, job, sha, evidence=None):
    expression = repo.expression(sha)
    goal = job["goal"]
    expected = goal["unit"], goal["fee"]
    actual = None
    if re.fullmatch(r"[n0-9+*() -]{1,120}", expression):
        try:
            actual = coefficients(ast.parse(expression.strip(), mode="eval").body)
        except (SyntaxError, ValueError):
            pass
    results = {
        "source": actual is not None,
        "linear pricing": actual == expected,
        "changed tree": expression != repo.expression(job["base"]),
    }
    inputs = dict(project=job["project"], task=job["id"], run=job["run"], goal=goal,
                  answer=job.get("answer", ""), base=job["base"], candidate=sha, policy=POLICY,
                  python=sys.version.split()[0], required=list(REQUIRED))
    passed = set(results) == set(REQUIRED) and all(results.values())
    detail = f"Expected (unit, fee) {expected}, found {actual}"
    if not results["changed tree"]:
        detail += ". No change to price.py"
    if actual is None:
        detail += ". Use only integers, n, +, -, * and parentheses"
    proof = dict(adapter="deterministic parcel", inputs=inputs, fingerprint=digest(inputs),
                 results=results, passed=passed, detail=detail)
    if job.get("profile"):
        inputs.update(profile=job["profile"], builder=job["builder"], image=job["build_image"],
                      provider=job["provider"], attempt=job["attempts"])
        inputs["required"].append("ZipCI")
        proof.update(fingerprint=digest(inputs), passed=False)
        if passed:
            results["ZipCI"] = None
            proof["detail"] = "Awaiting independent ZipCI verification"
            if evidence is not None:
                context = binding(repo, job, sha, proof["fingerprint"])
                green = zipci.validate(context, evidence, job["profile"])
                results["ZipCI"] = green
                proof.update(passed=green, evidence=evidence, verifier=job["worker"],
                             adapter="deterministic parcel + ZipCI",
                             detail=detail if green else "ZipCI refused formula. Use unit * n + fee")
    return dict(proof, id=digest(proof))


def inspect_proposal(tx, repo, task, lease, proposal):
    job = tx.require(task, lease)
    if job.get("operation", "build") != "build":
        raise Conflict("Expected builder")
    sha, diff = repo.import_proposal(proposal, job["base"], job["stamp"])
    proof = verify(repo, job, sha)
    return verdict(tx, repo, task, lease, sha, diff, proof)


def inspect_evidence(tx, repo, task, lease, evidence):
    job = tx.require(task, lease)
    if (job["operation"] != "verify" or job["worker"] == job["builder"]
            or job["runtime_id"] != job["profile"] or not isinstance(evidence, dict)):
        raise Conflict("Expected independent verifier")
    sha = job["candidate"]
    if verify(repo, job, sha) != job["proof"]:
        return tx.record(task, "invalidated", "verifier", stage="stale", reason="Inputs changed")
    proof = verify(repo, job, sha, evidence)
    return verdict(tx, repo, task, lease, sha, job["diff"], proof)


def verdict(tx, repo, task, lease, sha, diff, proof):
    job = tx.require(task, lease)
    repairs = job["repairs"]
    if repo.head() != job["base"]:
        stage, reason = "stale", "Base moved during verification"
    elif proof["passed"]:
        stage, reason = "review", ""
    elif proof["results"].get("ZipCI", False) is None:
        stage, reason = "checking", proof["detail"]
    elif repairs >= MAX_REPAIRS:
        stage, reason = "failed", "Repair budget exhausted. " + proof["detail"]
    else:
        stage, reason = "repair", proof["detail"]
        repairs += 1
    tx.require(task, lease)
    return tx.record(task, "verified", "verifier", candidate=sha, diff=diff, proof=proof,
                     stage=stage, reason=reason, repairs=repairs, infra=0)


def reconcile(tx, repo, policies=None):
    """Run inside the writer transaction. The approve event is durable before Git moves."""
    head = None
    landed = {j["landed"] for j in tx.tasks.values() if j["stage"] == "landed"}
    for task, job in tx.tasks.items():
        if job["stage"] not in {"landing", "review"}:
            continue
        sha, base = job["candidate"], job["base"]
        if head is None:
            head = repo.head()
        approved = job["stage"] == "landing"
        if sha in landed:
            tx.record(task, "moved", "lander", stage="stale", reason="Commit already landed")
            continue
        if approved and head == sha:
            proof = job["proof"]
            if not (proof["passed"] and proof["id"] == job["approved"]
                    and proof["inputs"]["candidate"] == head):
                raise ValueError("Inconsistent approval journal")
            changed = proof["inputs"]["policy"] != POLICY or proof["inputs"]["python"] != sys.version.split()[0]
            tx.record(task, "recovered", "lander", stage="landed", landed=sha,
                      reason="Landed under previous verifier" if changed else "")
            landed.add(sha)
            continue
        if head != base:
            tx.record(task, "moved", "lander", stage="stale", reason="Review base moved")
            continue
        if policies is not None and job.get("profile") != policies[job["project"]]["profile"]:
            tx.record(task, "invalidated", "lander", stage="stale", reason="Verification policy changed")
            continue
        if not approved and job["proof"]["inputs"]["policy"] == POLICY:
            continue
        try:
            fresh = verify(repo, job, sha, job["proof"].get("evidence"))
        except ValueError:
            fresh = {"passed": False}
        if not fresh["passed"] or fresh != job["proof"] or fresh["id"] != job.get("approved"):
            tx.record(task, "invalidated", "lander", stage="stale", reason="Verdict changed")
            continue
        repo.publish(sha, base)
        tx.record(task, "landed", "lander", stage="landed", landed=sha)
        head = sha  # publish checked the actual ref. Invalidate other reviews of the old base.
        landed.add(sha)
