import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from garden.ledger import Conflict, journal
from garden.repository import Repository
from garden.verifier import inspect_proposal, reconcile, verify


class VerifierTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.db = root / "events.sqlite"
        self.repo = Repository(root / "repo")
        self.repo.initialize()
        self.base = self.repo.head()
        with journal(self.db) as tx:
            self.task = tx.command("req-start", "start", unit=5, fee=2)

    def propose(self, expr):
        with journal(self.db) as tx:
            job = tx.claim(self.base, ["codex"])
            sha = self.repo.commit(expr, self.base, job["stamp"])
            return inspect_proposal(tx, self.repo, self.task, job["lease"],
                                    dict(sha=sha, expression=expr))

    def approve(self, job):
        with journal(self.db) as tx:
            tx.command("req-approve", "approve", task=self.task, version=job["version"],
                       proof=job["proof"]["id"])

    def test_bad_grammar_and_incorrect_coefficients_hit_repair_cap(self):
        for expr, stage in (("open('file')", "repair"), ("n * n", "repair"), ("5*n", "failed")):
            job = self.propose(expr)
            self.assertFalse(job["proof"]["passed"])
            self.assertEqual(job["stage"], stage)
        self.assertEqual(job["repairs"], 2)
        self.assertEqual(self.repo.head(), self.base)

    def test_repair_then_approved_landing_survives_restart(self):
        red = self.propose("n")
        job = self.propose("(n * 5) + 2")
        self.assertEqual(job["stage"], "review")
        self.assertEqual(self.repo.head(), self.base)
        with self.assertRaises(Conflict), journal(self.db) as tx:
            tx.command("req-stale", "approve", task=self.task, version=job["version"],
                       proof=red["proof"]["id"])
        self.approve(job)
        with self.assertRaises(RuntimeError), journal(self.db) as tx:
            reconcile(tx, self.repo)
            raise RuntimeError("interrupted after ref move")
        with journal(self.db) as tx:
            self.assertEqual(tx.tasks[self.task]["stage"], "landing")
            reconcile(tx, self.repo)
            reconcile(tx, self.repo)
            self.assertEqual(tx.tasks[self.task]["landed"], job["candidate"])
            self.assertEqual(tx.events[-1]["kind"], "recovered")
        self.assertEqual(self.repo.head(), job["candidate"])

    def test_stale_base_invalidates_even_after_approval(self):
        job = self.propose("2 + 5*n")
        self.approve(job)
        other = self.repo.commit("1", self.base, 1770000000)
        self.repo.publish(other, self.base)
        with journal(self.db) as tx:
            reconcile(tx, self.repo)
            self.assertEqual(tx.tasks[self.task]["stage"], "stale")
        self.assertEqual(self.repo.head(), other)

    def test_verdict_binds_every_input_and_required_gate(self):
        job = self.propose("2 + 5*n")
        self.approve(job)
        updated = verify(self.repo, job | {"answer": "different"}, job["candidate"])
        self.assertNotEqual(updated["id"], job["proof"]["id"])
        with patch("garden.verifier.REQUIRED", ("extra gate",)), journal(self.db) as tx:
            reconcile(tx, self.repo)
            self.assertEqual(tx.tasks[self.task]["stage"], "stale")
        self.assertEqual(self.repo.head(), self.base)

    def test_rejection_prevents_landing(self):
        job = self.propose("2 + 5*n")
        with journal(self.db) as tx:
            tx.command("req-reject", "reject", task=self.task, version=job["version"],
                       proof=job["proof"]["id"])
            reconcile(tx, self.repo)
            self.assertEqual(tx.tasks[self.task]["stage"], "rejected")
        self.assertEqual(self.repo.head(), self.base)

    def test_published_revision_is_recovered_across_verifier_upgrade(self):
        job = self.propose("2 + 5*n")
        self.approve(job)
        self.repo.publish(job["candidate"], self.base)
        with patch("garden.verifier.POLICY", "new"), journal(self.db) as tx:
            reconcile(tx, self.repo)
            self.assertEqual(tx.tasks[self.task]["stage"], "landed")
            self.assertIn("previous verifier", tx.tasks[self.task]["reason"])
