"""Trusted adapter contracts. Nothing here is configured from the task payload."""

import argparse
import json
import re
import socket
import urllib.request
from dataclasses import dataclass
from http.client import HTTPConnection
from pathlib import Path
from typing import Protocol
from urllib.parse import quote


class RevisionSource(Protocol):
    def head(self) -> str: ...


class Target(RevisionSource, Protocol):
    def publish(self, sha: str, base: str) -> None: ...


class Deployment(Protocol):
    def observed_revision(self) -> str: ...


@dataclass(frozen=True)
class GateInput:
    repository: str
    candidate: str
    base: str
    fingerprint: str
    gate: str
    tool: str


@dataclass(frozen=True)
class GateResult:
    inputs: GateInput
    passed: bool
    artifact_sha256: str


class Check(Protocol):
    """Implementations must fetch from an authenticated verifier and validate provenance."""

    def inspect(self, inputs: GateInput) -> GateResult: ...


def check_artifact(adapter: Check, expected: GateInput, digest: str) -> bool:
    evidence = adapter.inspect(expected)
    return (evidence.inputs == expected and evidence.passed is True
            and re.fullmatch("[0-9a-f]{64}", digest) is not None
            and evidence.artifact_sha256 == digest)


@dataclass(frozen=True)
class GitHub:
    repository: str
    branch: str

    def head(self):
        if not re.fullmatch(r"[a-zA-Z0-9_-]+/[a-zA-Z0-9_.-]+", self.repository):
            raise ValueError("Invalid repository")
        if not re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_./-]*", self.branch) or ".." in self.branch:
            raise ValueError("Invalid branch")
        ref = quote(self.branch, safe="/")
        request = urllib.request.Request(
            f"https://api.github.com/repos/{self.repository}/git/ref/heads/{ref}",
            headers={"Accept": "application/vnd.github+json", "Cache-Control": "no-cache"},
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            data = json.loads(response.read(65536))
        obj = data["object"]
        if (data["ref"] != "refs/heads/" + self.branch or obj["type"] != "commit"
                or not re.fullmatch("[0-9a-f]{40}", obj["sha"])):
            raise ValueError("Unexpected GitHub ref")
        return obj["sha"]


@dataclass(frozen=True)
class Stage:
    path: Path

    def observed_revision(self):
        client = HTTPConnection("localhost", timeout=5)
        client.sock = socket.socket(socket.AF_UNIX)
        try:
            client.sock.settimeout(5)
            client.sock.connect(str(self.path))
            client.request("GET", "/api/state")
            response = client.getresponse()
            if response.status != 200:
                raise RuntimeError("Stage is unavailable")
            data = json.load(response)
        finally:
            client.close()
        if not data["online"] or data["revision"] != data["worker"]["revision"]:
            raise RuntimeError("Worker unavailable or running a different revision")
        return data["revision"]


def confirm(source: RevisionSource, deployment: Deployment, revision: str):
    if source.head() != revision or deployment.observed_revision() != revision:
        raise RuntimeError("Remote ref and running revision must both match the release")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check a private deployment against a public GitHub ref")
    parser.add_argument("repository")
    parser.add_argument("branch")
    parser.add_argument("revision")
    parser.add_argument("socket", type=Path)
    args = parser.parse_args()
    confirm(GitHub(args.repository, args.branch), Stage(args.socket), args.revision)
    print("Remote ref, supervisor and console agree on", args.revision)
