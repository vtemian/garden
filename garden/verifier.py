"""Deterministic sample adapter. Interpret a tiny grammar without evaluating Python."""

import ast
import hashlib
import json
import re
import sys
from pathlib import Path

from garden.ledger import MAX_REPAIRS

REQUIRED = ("source", "linear pricing", "changed tree")
POLICY = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()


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


def verify(repo, job, sha):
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
    return dict(proof, id=digest(proof))


def inspect_proposal(tx, repo, task, lease, proposal):
    job = tx.require(task, lease)
    sha, diff = repo.import_proposal(proposal, job["base"], job["stamp"])
    proof = verify(repo, job, sha)
    repairs = job["repairs"]
    if repo.head() != job["base"]:
        stage, reason = "stale", "Base moved during verification"
    elif proof["passed"]:
        stage, reason = "review", ""
    elif repairs >= MAX_REPAIRS:
        stage, reason = "failed", "Repair budget exhausted. " + proof["detail"]
    else:
        stage, reason = "repair", proof["detail"]
        repairs += 1
    tx.require(task, lease)
    return tx.record(task, "verified", "verifier", candidate=sha, diff=diff, proof=proof,
                     stage=stage, reason=reason, repairs=repairs, infra=0)


def reconcile(tx, repo):
    """Run inside the writer transaction. The approve event is durable before Git moves."""
    for task, job in tx.tasks.items():
        if job["stage"] not in {"landing", "review"}:
            continue
        sha, base = job["candidate"], job["base"]
        head = repo.head()
        approved = job["stage"] == "landing"
        if approved and head == sha:
            proof = job["proof"]
            if not (proof["passed"] and proof["id"] == job["approved"]
                    and proof["inputs"]["candidate"] == head):
                raise ValueError("Inconsistent approval journal")
            changed = proof["inputs"]["policy"] != POLICY or proof["inputs"]["python"] != sys.version.split()[0]
            tx.record(task, "recovered", "lander", stage="landed", landed=sha,
                      reason="Landed under previous verifier" if changed else "")
            continue
        if head != base:
            tx.record(task, "moved", "lander", stage="stale", reason="Review base moved")
            continue
        if not approved and job["proof"]["inputs"]["policy"] == POLICY:
            continue
        fresh = verify(repo, job, sha)
        if not fresh["passed"] or fresh != job["proof"] or fresh["id"] != job.get("approved"):
            tx.record(task, "invalidated", "lander", stage="stale", reason="Verdict changed")
            continue
        repo.publish(sha, base)
        tx.record(task, "landed", "lander", stage="landed", landed=sha)
