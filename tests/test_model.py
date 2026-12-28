import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from garden import definition, model, native


class ModelTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        home = Path(directory.name).resolve() / "codex"
        home.mkdir(mode=0o700)
        self.config = dict(image="sha256:" + "a"*64, profile=str(home))
        self.job = definition.draft("charge 3 per parcel") | dict(snapshot="never forward source")

    def test_only_model_instructions_and_prompt_cross_from_checkout(self):
        args = model.request(self.job)
        self.assertEqual(set(args), {"provider", "instructions", "prompt"})
        self.assertNotIn("never forward source", str(args))
        self.assertIn("charge 3", args["prompt"])
        argv = model.container("codex", self.config)
        self.assertIn("--network=none", argv)
        self.assertNotIn("--env-file", argv)
        self.assertIn("CODEX_HOME=/profile", argv)
        self.assertNotIn("CLAUDE_CONFIG_DIR", str(argv))
        self.assertNotIn("docker.sock", str(argv))

    def test_wrong_profile_unlocked_credentials_and_shared_sessions_are_rejected(self):
        self.assertFalse(model.authenticated("claude", self.config))
        with model.locked("codex", self.config):
            self.assertFalse(model.authenticated("codex", self.config))
        os.chmod(self.config["profile"], 0o750)
        self.assertFalse(model.authenticated("codex", self.config))

    def test_missing_login_never_opens_egress_or_uses_a_fallback(self):
        with patch("garden.model.probe", return_value=False), patch("garden.egress.outbound") as routes:
            result = model.call(self.config, "lease", self.job, lambda: None)
        self.assertEqual(result, native.failure())
        routes.assert_not_called()

    def test_disconnect_during_login_probe_does_not_start_a_model(self):
        def disconnected():
            raise ConnectionAbortedError()

        with patch("garden.model.probe", return_value=True), patch("garden.egress.outbound") as routes:
            with self.assertRaises(ConnectionAbortedError):
                model.call(self.config, "lease", self.job, disconnected)
        routes.assert_not_called()
