"""Model-only process. No checkout, Docker socket or worker credentials."""

import json
import subprocess
import sys
from pathlib import Path

from garden.agent import claude_result
from garden.egress import loopback


def status(provider):
    if provider == "codex":
        return ["codex", "login", "status"]
    if provider == "claude":
        return ["claude", "auth", "status"]
    raise ValueError("Unknown provider")


def command(provider, instructions):
    if provider == "codex":
        return ["codex", "exec", "--ignore-user-config", "--ephemeral", "--skip-git-repo-check",
                "--sandbox", "read-only", "--disable", "shell_tool", "--web-search", "disabled",
                "--no-subagents", "--json", "-c", "model_instructions_file=\"/tmp/instructions.md\"",
                "-o", "/tmp/out", "-"]
    if provider == "claude":
        return ["claude", "-p", "--model", "opus", "--output-format", "json", "--tools", "",
                "--strict-mcp-config", "--setting-sources", "", "--no-session-persistence",
                "--max-budget-usd", "0.25", "--system-prompt", instructions]
    raise ValueError("Unknown provider")


def failure(outcome="error"):
    return "", dict(outcome=outcome, session="", cost=None)


def codex_result(stdout, returncode, output):
    events = [json.loads(line) for line in stdout.splitlines()]
    if returncode or any(e.get("type") == "turn.failed" for e in events):
        limited = any("rate_limit" in str(e.get("error", "")) for e in events)
        return failure("limited" if limited else "error")
    usage = next(e["usage"] for e in events if e["type"] == "turn.completed")
    session = next(e["thread_id"] for e in events if e["type"] == "thread.started")
    answer = output.read_text().strip()
    if not answer:
        return failure()
    return answer, dict(outcome="ok", session=session, cost=None,
                        tokens=usage["input_tokens"] + usage["output_tokens"])


def infer(provider, prompt, instructions):
    if provider == "codex":
        Path("/tmp/instructions.md").write_text(instructions)
    try:
        result = subprocess.run(command(provider, instructions), input=prompt, text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=145)
        if provider == "codex":
            return codex_result(result.stdout, result.returncode, Path("/tmp/out"))
        return claude_result(result.stdout, result.returncode)
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError,
            StopIteration, subprocess.TimeoutExpired):
        return failure()


if __name__ == "__main__":
    request = json.load(sys.stdin)
    with loopback(request["provider"]):
        answer, usage = infer(**request)
    # Never relay error prose, login prompts, stderr, or raw CLI events.
    print(json.dumps([answer[:1400] if usage["outcome"] == "ok" else "", usage]))
