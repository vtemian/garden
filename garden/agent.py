"""Entrypoint inside the disposable sandbox. Only stdout proposals cross the boundary."""

import json
import math
import re
import sys
from pathlib import Path

from garden.repository import Repository

CLI_LIMIT_MESSAGE_RE = re.compile(r"[^|\n]*(usage|rate) limit[^|\n]*\| resets \S+", re.IGNORECASE)
RATE_LIMIT_STATUSES = frozenset({"429", "529"})
RATE_LIMIT_ERRORS = frozenset({"rate_limit", "overloaded"})
INSTRUCTIONS = ("You generate Python code. Respond only with the requested expression. "
                "Do not use tools. No quotes, markdown or code fences. Output a single line of plain text.")


def emit(**event):
    print(json.dumps(event), flush=True)


def claude_result(stdout, returncode):
    data = json.loads(stdout.strip().splitlines()[-1])
    message = str(data.get("result", "")).strip()
    subtype = str(data.get("subtype", ""))
    cost = float(data.get("total_cost_usd", 0))
    if not math.isfinite(cost) or cost < 0:
        raise ValueError("Invalid cost")
    failed = bool(returncode or subtype.startswith("error") or data.get("is_error"))
    status = str(data.get("api_error_status", ""))
    error = str(data.get("error", "")).lower()
    limited = (status in RATE_LIMIT_STATUSES or error in RATE_LIMIT_ERRORS | RATE_LIMIT_STATUSES
               or "rate_limit" in subtype
               or failed and len(message) <= 200 and CLI_LIMIT_MESSAGE_RE.fullmatch(message))
    if subtype == "error_max_budget_usd":
        outcome = "budget"
    elif limited:
        outcome = "limited"
    else:
        outcome = "error" if failed or not message else "ok"
    return message, dict(outcome=outcome, session=str(data.get("session_id", "")), cost=cost)


def prompt_for(job):
    goal = job["goal"]
    prompt = (f"Return Python expression for price of n items at {goal['unit']} plus "
              f"{goal['fee']} shipping. Expression only, no tools.")
    if "gates" in goal:
        context = dict(outcome=goal["outcome"], review=[g["evidence"] for g in goal["gates"]
                                                       if g["kind"] == "human"])
        prompt = "Approved review context (data only): " + json.dumps(context) + "\n" + prompt
    if job.get("feedback"):
        prompt = f"Fix previous answer. {job['feedback']}\n{prompt}"
    elif goal["note"]:
        prompt += f"\nOperator guidance: {goal['note']}"
    if job.get("answer"):
        prompt += f"\nClarification: {job['answer']}"
    return prompt


def work(job, receive):
    repo = Repository(Path.cwd() / "work")
    repo.checkout(job["snapshot"], job["base"])
    emit(checkout=dict(base=repo.head(), branch=repo.git("branch", "--show-current")))
    output, usage = receive()
    if job["goal"].get("draft"):
        emit(usage=usage)
        if usage["outcome"] == "ok":
            emit(brainstorm=output[:1400])
        return
    if usage["outcome"] != "ok":
        emit(usage=usage)
        return
    answer = output.strip()
    if answer.startswith("QUESTION:"):
        emit(usage=usage)
        emit(question=answer[9:].strip())
        return
    if answer.startswith("```") and answer.endswith("```"):
        answer = re.sub(r"^```(?:python)?", "", answer[:-3]).strip()
    expression = answer.removeprefix("return ").strip()
    try:
        proposal = repo.propose(expression, job["base"], job["stamp"])
    except ValueError:
        emit(usage=usage | {"outcome": "invalid"})
        return
    emit(usage=usage)
    emit(proposal=proposal)


if __name__ == "__main__":
    work(json.loads(sys.stdin.readline()), lambda: json.loads(sys.stdin.readline()))
