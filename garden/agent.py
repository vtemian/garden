"""Entrypoint inside the disposable sandbox. Only stdout proposals cross the boundary."""

import json
import math
import os
import re
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

from garden import definition
from garden.repository import Repository

CLI_LIMIT_MESSAGE_RE = re.compile(r"[^|\n]*(usage|rate) limit[^|\n]*\| resets \S+", re.IGNORECASE)
RATE_LIMIT_STATUSES = frozenset({"429", "529"})
RATE_LIMIT_ERRORS = frozenset({"rate_limit", "overloaded"})
INSTRUCTIONS = ("You generate Python code. Respond only with the requested expression. "
                "Do not use tools. No quotes, markdown or code fences. Output a single line of plain text.")
CONFIG = """
approval_policy = "never"
model = "qwen3"
model_provider = "local_cpu"
model_instructions_file = "/tmp/instructions.md"
model_context_window = 8192
[model_providers.local_cpu]
name = "Qwen3 on CPU"
base_url = "http://127.0.0.1:8080/v1"
wire_api = "responses"
request_max_retries = 0
stream_max_retries = 0
[analytics]
enabled = false
"""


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


def claude(prompt, cwd, instructions=INSTRUCTIONS):
    command = ["claude", "-p", prompt, "--output-format", "json", "--tools", "",
               "--max-budget-usd", "0.25", "--no-session-persistence"]
    command.extend(["--system-prompt", instructions])
    result = subprocess.run(command, cwd=cwd, capture_output=True, text=True, timeout=150)
    return claude_result(result.stdout, result.returncode)


def wait_for_model(server):
    for _ in range(60):
        if server.poll() is not None:
            raise RuntimeError("Model stopped")
        try:
            with urllib.request.urlopen("http://127.0.0.1:8080/health", timeout=1):
                return
        except OSError:
            time.sleep(0.5)
    raise RuntimeError("Model unavailable")


def codex(prompt, cwd, instructions=INSTRUCTIONS):
    home = Path(os.environ["CODEX_HOME"])
    home.mkdir(exist_ok=True)
    (home / "config.toml").write_text(CONFIG)
    Path("/tmp/instructions.md").write_text(instructions)
    launch = ["llama-server", "-m", "/model.gguf", "--host", "127.0.0.1", "--port", "8080",
              "-a", "qwen3", "-c", "8192", "-t", "3", "-tb", "3", "-np", "1", "-ngl", "0",
              "--threads-http", "2", "--reasoning", "off", "--temp", "0", "--seed", "42"]
    server = subprocess.Popen(launch, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        wait_for_model(server)
        emit(log="Qwen3 ready · launching Codex CLI")
        command = ["codex", "exec", "--ephemeral", "--sandbox", "read-only", "--disable",
                   "shell_tool", "--web-search", "disabled", "--no-subagents", "--json",
                   "-o", "/tmp/out", prompt]
        result = subprocess.run(command, cwd=cwd, capture_output=True, text=True, timeout=140, check=True)
        events = [json.loads(line) for line in result.stdout.splitlines()]
        usage = next(e["usage"] for e in events if e["type"] == "turn.completed")
        session = next(e["thread_id"] for e in events if e["type"] == "thread.started")
        return Path("/tmp/out").read_text(), dict(outcome="ok", session=session, cost=0,
                                                 tokens=usage["input_tokens"] + usage["output_tokens"])
    finally:
        server.kill()
        server.wait()


PROVIDERS = {"claude": claude, "codex": codex}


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


def work(job):
    repo = Repository(Path.cwd() / "work")
    repo.checkout(job["snapshot"], job["base"])
    emit(checkout=dict(base=repo.head(), branch=repo.git("branch", "--show-current")))
    provider = PROVIDERS[job["provider"]]
    if job["goal"].get("draft"):
        output, usage = provider(definition.prompt(job["goal"]), repo.path, definition.INSTRUCTIONS)
        emit(usage=usage)
        if usage["outcome"] == "ok":
            emit(brainstorm=output[:1400])
        return
    output, usage = provider(prompt_for(job), repo.path)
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
    work(json.load(sys.stdin))
