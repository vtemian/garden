import tempfile
import unittest
from pathlib import Path

from garden.fleet import Fleet
from garden.ledger import Conflict, journal
from garden.scheduler import claim, owns, reap, renew


class SchedulingTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.now = 100
        self.db = Path(directory.name) / "journal"
        self.policies = {"parcel": dict(quota=2, pool="compute", profile="a"*64)}
        with self.open() as tx:
            self.task = tx.command("req-start", "start", unit=1, fee=8)
            workers = []
            fleet = Fleet(tx)
            for i, tool in enumerate(("codex", "codex", "zipci")):
                code = fleet.announce(str(i)*64, str(i+4)*64, "amd64" if i == 2 else "arm64",
                                      [tool], 1, "a"*64)
                worker = fleet.register(code, f"w{i}", fleet.lookup(code))
                workers.append(fleet.workers[worker])
            self.one, self.two, self.verifier = workers

    def open(self):
        return journal(self.db, clock=lambda: self.now)

    def test_quota_slots_pool_capability_and_drain(self):
        with self.open() as tx:
            tx.command("req-child", "start", unit=2, fee=0)
            for worker in (self.verifier, dict(self.one, pool="other"), dict(self.one, status="draining")):
                self.assertIsNone(claim(tx, worker, "main", self.policies))
            job = claim(tx, self.one, "main", self.policies)
            self.assertIsNone(claim(tx, self.one, "main", self.policies))
            self.policies["parcel"]["quota"] = 1
            self.assertIsNone(claim(tx, self.two, "main", self.policies))
            self.now += 10
            self.one["status"] = "draining"
            self.assertEqual(renew(tx, self.one, self.task, job["lease"]), 140)

    def test_lost_worker_cannot_finish_or_renew_after_reassignment(self):
        with self.open() as tx:
            old = claim(tx, self.one, "main", self.policies)["lease"]
        self.now += 31
        with self.open() as tx:
            reap(tx, Fleet(tx))
            second = claim(tx, self.two, "main", self.policies)
            with self.assertRaises(Conflict):
                renew(tx, self.one, self.task, old)
            with self.assertRaises(Conflict):
                owns(tx, self.one, self.task, second["lease"])
            self.assertEqual(second["infra"], 1)
            tx.record(self.task, "submitted", "host", stage="checking", candidate="abc")
            with self.assertRaises(Conflict):
                owns(tx, self.two, self.task, second["lease"])
            self.assertIsNone(claim(tx, self.one, "main", self.policies))
            self.assertIsNone(claim(tx, dict(self.verifier, runtime="other"), "main", self.policies))
            check = claim(tx, self.verifier, "main", self.policies)
            self.assertEqual(check["operation"], "verify")
            self.assertEqual(check["attempts"], 2)

    def test_revoke_requeues_immediately_and_renewals_cannot_extend_deadline(self):
        with self.open() as tx:
            job = claim(tx, self.one, "main", self.policies)
            for _ in range(19):
                self.now += 10
                renew(tx, self.one, self.task, job["lease"])
            self.assertEqual(job["expires"], job["deadline"])
            fleet = Fleet(tx)
            fleet.manage(self.one["id"], "revoke")
            reap(tx, fleet)
            self.assertEqual(job["stage"], "queued")
