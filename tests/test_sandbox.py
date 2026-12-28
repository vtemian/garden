import json
import subprocess
import unittest
from unittest.mock import patch

from garden.sandbox import decode, launch, stop, stream

USAGE = dict(usage=dict(session="agent", outcome="ok", cost=0, tokens=300))


class SandboxTest(unittest.TestCase):
    def decode(self, *events):
        self.logs = []
        return decode((json.dumps(e).encode() for e in events), self.logs.append)

    def test_log_redaction_preserves_question(self):
        usage, event = self.decode({"log": "TOKEN=secret\nBearer hidden"}, USAGE,
                                   {"question": "Which price?"})
        self.assertEqual(self.logs, ["[redacted]"])
        self.assertEqual(event["question"], "Which price?")
        self.assertEqual(usage["tokens"], 300)

    def test_reject_host_events_duplicates_missing_usage_and_oversize(self):
        for event in ({"done": True}, {"pass": True}, {"stage": "landed"}, {"log": "x"*5000},
                      {"usage": {}}, {"log": "hi", "actor": "host"}, {"question": []}):
            with self.assertRaises(ValueError):
                self.decode(event, USAGE, {"proposal": {}})
        with self.assertRaises(ValueError):
            self.decode(USAGE, USAGE, {"proposal": {}})
        with self.assertRaises(ValueError):
            self.decode({"proposal": {}})

    def test_exit_failure_cannot_leave_a_valid_proposal(self):
        with subprocess.Popen(["sh", "-c", "echo partial && exit 1"], stdout=subprocess.PIPE) as proc:
            with self.assertRaises(RuntimeError):
                list(stream(proc, lambda: None))

    def test_only_host_pinned_offline_image_and_read_only_mounts(self):
        config = dict(image="sha256:" + "1"*64, profile="/private/profile")
        argv = launch("codex", "lease", config)
        for provider in ("codex", "claude"):
            command = launch(provider, "lease", config)
            self.assertNotIn("/private/profile", str(command))
            self.assertNotIn("--env-file", command)
            self.assertIn("--network=none", command)
        self.assertIn("--cpus=3", argv)
        self.assertIn("--cpu-shares=64", argv)
        self.assertIn("--cap-drop=ALL", argv)
        self.assertNotIn("--env-file", argv)
        for i, flag in enumerate(argv):
            if flag == "-v":
                self.assertTrue(argv[i+1].endswith(":ro"))
        with self.assertRaises(ValueError):
            launch("codex", "lease", dict(image="latest"))

    def test_explicit_malformed_turn_is_distinct_from_interruption(self):
        usage, event = self.decode({"usage": {"outcome": "invalid", "session": "", "cost": 0}})
        self.assertEqual(usage["outcome"], "invalid")
        self.assertIsNone(event)

    def test_recovery_refuses_to_overlap_a_surviving_model_container(self):
        with patch("garden.sandbox.running_turns", return_value={"garden-model-lease"}), \
                patch("garden.sandbox.subprocess.run") as run:
            run.return_value.returncode = 1
            with self.assertRaises(RuntimeError):
                stop("lease")
            self.assertEqual(run.call_args.args[0],
                             ["docker", "rm", "-f", "garden-model-lease", "garden-turn-lease"])
