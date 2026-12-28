import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from garden.ledger import Conflict
from garden.worker import credentials, execute, ready_tools


class WorkerTest(unittest.TestCase):
    def setUp(self):
        self.rpc = Mock()
        self.assignment = dict(task="task", lease="lease", operation="build", payload={"goal": {}})
        self.config = dict(brokers=["a", "b"], zipci={"scratch": "isolated"})

    def test_identity_is_persistent_and_private(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / "key"
            keys = credentials(path)
            self.assertEqual(keys, credentials(path))
            self.assertNotEqual(keys["credential"], keys["enrollment"])
            path.chmod(0o644)
            with self.assertRaises(PermissionError):
                credentials(path)

    def test_assignment_fence_failure_stops_without_result(self):
        self.rpc.side_effect = Conflict()
        with patch("garden.worker.build") as run:
            execute(self.rpc, self.config, 0, self.assignment)
            run.assert_not_called()
        self.rpc.assert_called_once_with("renew", task="task", lease="lease")

    def test_renew_until_submit_and_use_only_allocated_socket(self):
        def run(path, payload, renew, log, ready):
            self.assertEqual(path, "b")
            self.assertNotIn("lease", payload)
            ready(dict(base="abc", branch="proposal"))
            log("building")
            renew()
            return dict(usage={}, result={})

        with patch("garden.worker.build", side_effect=run), patch("garden.worker.time.monotonic",
                                                                 side_effect=[10, 10, 16, 16, 17]):
            execute(self.rpc, self.config, 1, self.assignment)
        self.assertEqual([c.args[0] for c in self.rpc.mock_calls], ["renew", "workspace", "log", "renew", "submit"])

    def test_interrupted_guest_never_submits(self):
        with patch("garden.zipci.run", side_effect=OSError):
            execute(self.rpc, self.config, 0, self.assignment | {"operation": "verify"})
        self.assertEqual([c.args[0] for c in self.rpc.mock_calls], ["renew", "log", "interrupt"])

    def test_only_fresh_signed_in_tools_on_the_enrolled_image_are_ready(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / "build.sock"
            cfg = dict(brokers=[str(path)], tools=["claude", "codex"], runtime="abc")
            self.assertEqual(ready_tools(cfg), [])
            status = path.with_suffix(".ready")
            status.write_text(json.dumps(dict(codex="sha256:abc", claude="sha256:def", other="sha256:abc")))
            self.assertEqual(ready_tools(cfg), ["codex"])
            os.utime(status, (0, 0))
            self.assertEqual(ready_tools(cfg), [])
            status.write_text("invalid")
            self.assertEqual(ready_tools(cfg), [])
