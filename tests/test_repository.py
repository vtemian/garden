import subprocess
import tempfile
import unittest
from pathlib import Path

from garden.repository import Repository


class RepositoryTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.host = Repository(root / "parcel.git")
        self.host.initialize()
        self.base = self.host.head()
        self.worker = Repository(root / "worker")
        self.worker.checkout(self.host.snapshot(self.base), self.base)

    def test_worker_makes_commit_and_host_reconstructs_it(self):
        result = self.worker.propose("n * 5 + 2", self.base, 1770000000)
        self.assertEqual(self.host.head(), self.base)
        sha, diff = self.host.import_proposal(result, self.base, 1770000000)
        self.assertIn("+    return n * 5 + 2", diff)
        self.assertEqual(sha, self.worker.git("rev-parse", "HEAD"))
        self.host.publish(sha, self.base)
        self.assertEqual(self.host.expression(self.host.head()), "n * 5 + 2")

    def test_impersonation_and_mismatched_results_rejected(self):
        proposal = self.worker.propose("3", self.base, 1770000000)
        for changes in (dict(expression="4"), dict(done=True), dict(sha="main"), dict(pass_gate=True)):
            with self.assertRaises(ValueError):
                self.host.import_proposal(proposal | changes, self.base, 1770000000)
        self.assertEqual(self.host.head(), self.base)

    def test_conditional_publish_refuses_moved_main(self):
        first, second = [self.host.commit(expr, self.base, 1770000000) for expr in ("1", "2")]
        self.host.publish(first, self.base)
        with self.assertRaises(subprocess.CalledProcessError):
            self.host.publish(second, self.base)
        self.assertEqual(self.host.head(), first)
        with self.assertRaises(ValueError):
            self.host.snapshot(self.base)
