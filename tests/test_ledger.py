import tempfile
import unittest
from pathlib import Path

from garden.ledger import Conflict, LEASE_SECONDS, journal


class LedgerTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "journal.sqlite"
        self.now = 10
        with self.open() as tx:
            self.task = tx.command("req-start", "start", unit=3, fee=0)

    def open(self):
        return journal(self.path, clock=lambda: self.now)

    def test_replay_duplicate_and_rollback(self):
        with self.assertRaises(Conflict), self.open() as tx:
            tx.claim("base", ["codex"])
            tx.command("req-start", "start", unit=2, fee=0)
        with self.open() as tx:
            self.assertEqual(tx.command("req-start", "start", fee=0, unit=3), self.task)
            self.assertEqual(len(tx.events), 1)
            self.assertEqual(tx.tasks[self.task]["stage"], "queued")
            with self.assertRaises(TypeError):
                tx.command("req-forge", "start", unit=2, fee=3, actor="verifier")

    def test_expiry_fences_late_worker_and_infrastructure_is_bounded(self):
        with self.open() as tx:
            old = tx.claim("base", ["codex"])["lease"]
            self.assertIsNone(tx.claim("base", ["codex"]))
        for count in range(1, 5):
            self.now += LEASE_SECONDS
            with self.open() as tx:
                result = tx.claim("base", ["codex"])
                with self.assertRaises(Conflict):
                    tx.require(self.task, old)
                self.assertEqual(tx.tasks[self.task]["repairs"], 0)
                self.assertEqual(result is None, count == 4)
                if result:
                    old = result["lease"]
        self.assertEqual(tx.tasks[self.task]["stage"], "failed")

    def test_cancel_wins_and_dependency_waits_for_landing(self):
        with self.open() as tx:
            child = tx.command("req-child", "start", unit=2, fee=3, after=self.task)
            job = tx.claim("base", ["codex"])
            cancel = dict(task=self.task, version=job["version"])
            tx.command("req-stop", "cancel", **cancel)
            tx.command("req-stop", "cancel", **cancel)
            with self.assertRaises(Conflict):
                tx.require(self.task, job["lease"])
            self.assertIsNone(tx.claim("base", ["codex"]))
            tx.command("req-retry", "retry", task=self.task, version=job["version"])
            self.assertEqual(job["run"], 2)
            tx.record(self.task, "landed", "host", stage="landed")
            self.assertEqual(tx.claim("new", ["codex"])["id"], child)

    def test_answers_are_versioned(self):
        with self.open() as tx:
            task = tx.record(self.task, "question", "host", stage="waiting", question="Which unit?")
            args = dict(task=self.task, version=task["version"], text="Cents")
            tx.command("req-answer", "answer", **args)
            with self.assertRaises(Conflict):
                tx.command("req-again", "answer", **args)
            self.assertEqual(tx.claim("base", ["codex"])["answer"], "Cents")

    def test_long_audit_reader_does_not_block_replay_or_new_events(self):
        with journal(self.path, write=False) as reader:
            with self.open() as writer:
                self.assertEqual(writer.command("req-start", "start", unit=3, fee=0), self.task)
                writer.claim("base", ["codex"])
            self.assertEqual(reader.db.execute("SELECT COUNT(*) FROM events").fetchone()[0], 1)
        with self.open() as tx:
            self.assertEqual(len(tx.events), 2)
