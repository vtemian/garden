"""Git transport for the disposable, single-file project."""

import base64
import os
import re
import subprocess
from pathlib import Path

MAIN = "refs/heads/main"
PREFIX = "def total(n):\n    return "


class Repository:
    def __init__(self, path):
        self.path = Path(path)

    def git(self, *args, data="", stamp=None, binary=False):
        env = dict(PATH=os.environ["PATH"], GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
                   LC_ALL="C", GIT_NO_REPLACE_OBJECTS="1", GIT_TERMINAL_PROMPT="0")
        for role in ("AUTHOR", "COMMITTER"):
            env[f"GIT_{role}_NAME"] = "Garden worker"
            env[f"GIT_{role}_EMAIL"] = "worker@garden.invalid"
            if stamp is not None:
                env[f"GIT_{role}_DATE"] = f"@{stamp} +0000"
        result = subprocess.run(["git", *args], cwd=self.path, env=env, input=data.encode(),
                                capture_output=True, timeout=10, check=True)
        return result.stdout if binary else result.stdout.decode().rstrip("\n")

    def initialize(self):
        self.path.mkdir(exist_ok=True)
        self.git("init", "--bare", "-b", "main")
        if not self.git("for-each-ref", MAIN):
            first = self.commit("n", None, 1700000000)
            self.git("update-ref", MAIN, first, "0" * 40)

    def head(self):
        return self.git("rev-parse", "--verify", MAIN)

    def expression(self, sha):
        listing = self.git("ls-tree", "-z", sha)
        if not re.fullmatch(r"100644 blob [a-f0-9]{40}\tprice\.py\x00", listing):
            raise ValueError("Unexpected tree")
        source = self.git("show", f"{sha}:price.py", binary=True).decode()
        if not source.startswith(PREFIX) or not source.endswith("\n"):
            raise ValueError("Unexpected source")
        return source[len(PREFIX):-1]

    def snapshot(self, base):
        if self.head() != base:
            raise ValueError("Base moved before dispatch")
        bundle = self.git("bundle", "create", "-", MAIN, binary=True)
        return base64.b64encode(bundle).decode()

    def checkout(self, snapshot, base):
        self.path.mkdir()
        bundle = self.path.parent / "input.bundle"
        bundle.write_bytes(base64.b64decode(snapshot, validate=True))
        self.git("clone", "--quiet", "-b", "main", str(bundle.absolute()), ".")
        if self.head() != base:
            raise ValueError("Wrong worker base")
        self.git("switch", "-c", "proposal")

    def commit(self, expression, base, stamp):
        if (not isinstance(expression, str) or not expression.isascii()
                or not expression.isprintable() or not 1 <= len(expression) <= 120):
            raise ValueError("Expected one short ASCII expression")
        blob = self.git("hash-object", "-w", "--stdin", data=PREFIX + expression + "\n")
        tree = self.git("mktree", data=f"100644 blob {blob}\tprice.py\n")
        parent = ["-p", base] if base else []
        return self.git("commit-tree", tree, *parent, stamp=stamp,
                        data="Update parcel pricing\n" if base else "Initialize parcel pricing\n")

    def propose(self, expression, base, stamp):
        sha = self.commit(expression, base, stamp)
        self.git("reset", "--hard", sha)
        if (self.git("branch", "--show-current") != "proposal" or self.git("status", "--porcelain")
                or self.git("rev-parse", "HEAD") != sha):
            raise ValueError("Worker branch must be clean and committed")
        return {"sha": sha, "expression": expression}

    def import_proposal(self, proposal, base, stamp):
        if not isinstance(proposal, dict) or set(proposal) != {"sha", "expression"}:
            raise ValueError("Unexpected worker fields")
        sha = self.commit(proposal["expression"], base, stamp)
        if proposal["sha"] != sha:
            raise ValueError("Commit mismatch")
        self.git("update-ref", f"refs/candidates/{sha}", sha)
        diff = self.git("diff", "--no-ext-diff", "--no-textconv", "--no-renames", base, sha)
        return sha, diff

    def publish(self, sha, base):
        if self.git("rev-list", "--parents", "-1", sha) != f"{sha} {base}":
            raise ValueError("Expected one fast-forward commit")
        self.git("update-ref", MAIN, sha, base)
        if self.head() != sha:
            raise ValueError("Unexpected integration tip")
