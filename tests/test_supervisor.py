import os
import tempfile
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

from garden.ledger import journal
from garden.repository import Repository
from garden.supervisor import Supervisor


class SupervisorTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.worker = Supervisor(root, {"codex": dict(image="test", description="test only")})
        running = patch("garden.sandbox.running_turns", return_value=set())
        self.running = running.start()
        self.addCleanup(running.stop)
        self.worker.recover()
        with journal(self.worker.db) as tx:
            self.task = tx.command("req-start", "start", unit=3, fee=8)

    def test_interrupted_lease_is_reclaimed_before_deadline_under_exclusive_lock(self):
        with journal(self.worker.db) as tx:
            old = tx.claim(self.worker.repo.head(), ["codex"])
        self.running.return_value = {"garden-turn-" + old["lease"]}
        with patch("garden.sandbox.stop") as stop:
            self.worker.recover()
            stop.assert_called_once_with(old["lease"])
        with journal(self.worker.db) as tx:
            new = tx.claim(self.worker.repo.head(), ["codex"])
            self.assertNotEqual(new["lease"], old["lease"])
            self.assertEqual(new["infra"], 1)

    def test_local_harness_rejects_a_fleet_journal(self):
        from garden.fleet import Fleet
        with journal(self.worker.db) as tx:
            Fleet(tx)
        with self.assertRaisesRegex(RuntimeError, "garden.control"):
            self.worker.recover()

    def test_real_git_repair_replays_independent_evidence(self):
        def run(config, lease, payload, heartbeat, log):
            heartbeat()
            log("committing")
            with tempfile.TemporaryDirectory() as directory:
                repo = Repository(Path(directory) / "worker")
                repo.checkout(payload["snapshot"], payload["base"])
                expr = "3*n"
                if "feedback" in payload:
                    self.assertIn("found (3, 0)", payload["feedback"])
                    expr += "+8"
                result = repo.propose(expr, payload["base"], payload["stamp"])
                return {"outcome": "ok"}, {"proposal": result}

        with patch("garden.sandbox.execute", run):
            self.worker.step()
            self.worker.recover()
            self.worker.step()
        with journal(self.worker.db) as tx:
            task = tx.tasks[self.task]
            self.assertEqual((task["stage"], task["attempts"]), ("review", 2))
            tx.command("req-approve", "approve", task=self.task, version=task["version"],
                       proof=task["proof"]["id"])
        self.assertFalse(self.worker.step())
        self.assertEqual(self.worker.repo.expression(self.worker.repo.head()), "3*n+8")

    def test_late_proposal_cannot_overwrite_cancellation(self):
        def run(config, lease, payload, heartbeat, log):
            with journal(self.worker.db) as tx:
                tx.command("req-stop", "cancel", task=self.task, version=tx.tasks[self.task]["version"])
            return {"outcome": "ok"}, {"proposal": {}}

        with patch("garden.sandbox.execute", run):
            self.worker.step()
        with journal(self.worker.db) as tx:
            self.assertEqual(tx.tasks[self.task]["stage"], "cancelled")

    def test_provider_limits_do_not_spin(self):
        with patch("garden.sandbox.execute", return_value=({"outcome": "limited"}, None)):
            self.assertTrue(self.worker.step())
            self.assertFalse(self.worker.step())

    @unittest.skipUnless(os.getenv("GARDEN_TEST_IMAGE"), "requires Docker and the native image")
    def test_real_checkout_is_offline_and_receives_only_one_model_result(self):
        image = os.environ["GARDEN_TEST_IMAGE"]
        self.worker.providers = {"codex": dict(image=image, description="native test")}
        result = ("3*n + 8", dict(session="fixture", cost=None, outcome="ok"))
        with patch("garden.model.call", return_value=result) as invoke:
            self.worker.step()
        invoke.assert_called_once()
        with journal(self.worker.db) as tx:
            task = tx.tasks[self.task]
            self.assertEqual(task["stage"], "review", tx.events)
            self.assertEqual(self.worker.repo.expression(task["candidate"]), "3*n + 8")

    def test_only_own_revoked_sandbox_is_removed_on_restart(self):
        with journal(self.worker.db) as tx:
            job = tx.claim(self.worker.repo.head(), ["codex"])
            tx.command("req-cancel", "cancel", task=self.task, version=job["version"])
        self.running.return_value = {"garden-turn-" + job["lease"], "garden-turn-unrelated"}
        with patch("garden.sandbox.stop") as stop:
            self.worker.recover()
            stop.assert_called_once_with(job["lease"])
        with journal(self.worker.db) as tx:
            self.assertEqual(tx.tasks[self.task]["stage"], "cancelled")

    def test_lost_main_is_never_reseeded_under_an_existing_journal(self):
        self.worker.repo.git("update-ref", "-d", "refs/heads/main")
        with self.assertRaises(subprocess.CalledProcessError):
            self.worker.recover()
        self.assertEqual(self.worker.repo.git("for-each-ref", "refs/heads/main"), "")

    def test_missing_journal_requires_restore(self):
        self.worker.db.unlink()
        with self.assertRaises(RuntimeError):
            self.worker.recover()
        self.assertFalse(self.worker.db.exists())

    def test_orphaned_inference_is_stopped_even_after_the_checkout_exited(self):
        with journal(self.worker.db) as tx:
            lease = tx.claim(self.worker.repo.head(), ["codex"])["lease"]
        self.running.return_value = {"garden-model-" + lease, "garden-model-unrelated"}
        with patch("garden.sandbox.stop") as stop:
            self.worker.recover()
        stop.assert_called_once_with(lease)
