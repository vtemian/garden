import json
import unittest
from unittest.mock import Mock, patch

from garden import native, sandbox


class NativeTest(unittest.TestCase):
    def test_native_commands_use_first_party_defaults_without_inherited_configuration(self):
        codex = native.command("codex", "task")
        self.assertEqual(codex[:2], ["codex", "exec"])
        self.assertIn("--ignore-user-config", codex)
        self.assertNotIn("--oss", codex)
        self.assertFalse(any("model_provider" in arg for arg in codex))
        self.assertIn("--ephemeral", codex)
        self.assertEqual(native.status("codex"), ["codex", "login", "status"])
        self.assertEqual(native.status("claude"), ["claude", "auth", "status"])
        with self.assertRaises(ValueError):
            native.command("local", "task")

    def test_codex_usage_has_no_invented_price(self):
        stream = '\n'.join(json.dumps(e) for e in [
            dict(type="thread.started", thread_id="one"),
            dict(type="turn.completed", usage=dict(input_tokens=12, output_tokens=3))])
        answer, usage = native.codex_result(stream, 0, Mock(read_text=lambda: "n+1\n"))
        self.assertEqual(answer, "n+1")
        self.assertEqual(sandbox.usage_record(usage), dict(outcome="ok", session="one", cost=None, tokens=15))
        self.assertEqual(native.codex_result(stream, 1, None), native.failure())
        self.assertEqual(native.codex_result(stream+'\n{"type":"turn.failed"}', 0, None), native.failure())

    def test_claude_uses_the_factory_model_and_json_protocol(self):
        result = Mock(stdout='{"result":"3*n","session_id":"abc","total_cost_usd":0.04}', returncode=0)
        with patch("garden.native.subprocess.run", return_value=result) as run:
            answer, usage = native.infer("claude", "the request", "the instructions")
        self.assertEqual((answer, usage["cost"]), ("3*n", .04))
        self.assertEqual(run.call_args.kwargs["input"], "the request")
        args = run.call_args.args[0]
        self.assertEqual(args[:4], ["claude", "-p", "--model", "opus"])
        self.assertIn("--max-budget-usd", args)
        self.assertEqual(args[args.index("--tools")+1], "")
        self.assertIn("--no-session-persistence", args)

    def test_failed_cli_does_not_expose_its_diagnostics(self):
        with patch("garden.native.subprocess.run", return_value=Mock(stdout="sensitive", returncode=1)):
            self.assertEqual(native.infer("claude", "request", "task"), native.failure())
