import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from garden import cli_login, model


class LoginTest(unittest.TestCase):
    def test_only_complete_native_challenges_leave_the_host(self):
        codex = b"  \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\r\n  ABCD-12345"
        self.assertIsNone(cli_login.challenge("codex", codex))
        self.assertEqual(cli_login.challenge("codex", codex + b"\nsecret\n"),
                         dict(url=cli_login.OPENAI, code="ABCD-12345"))
        self.assertIsNone(cli_login.challenge("codex", codex.replace(b".com", b".com.evil") + b"\n"))
        url = b"https://claude.ai/oauth/authorize?request_id=example123"
        reply = url + b"\nPaste code here if prompted > "
        self.assertEqual(cli_login.challenge("claude", reply), dict(url=url.decode()))
        self.assertIsNone(cli_login.challenge("claude", reply.replace(b".ai/", b".ai@other/")))
        self.assertIsNone(cli_login.challenge("claude", url + b"\n"))
        with self.assertRaises(ValueError):
            cli_login.challenge("claude", b"x"*16385)

    @patch("garden.model.probe")
    @patch("garden.cli_login.invoke")
    def test_isolated_profile_requires_exit_probe_and_confirmation(self, invoke, probe):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / "claude"
            path.mkdir(mode=0o700)
            config = dict(profile=str(path))
            session = Mock(provider="claude", operation="login", **{"live.return_value": True})

            def login(_, staged):
                temporary = model.profile_path("claude", staged)
                self.assertNotEqual(path, temporary)
                (temporary / "fixture").touch()
                return True

            invoke.side_effect = login
            for verified, confirmed in [(False, False), (True, False), (True, True)]:
                probe.side_effect = [False, verified]
                session.confirm.side_effect = lambda install: confirmed and install() is None
                self.assertEqual(cli_login.run(session, config), confirmed)
                self.assertEqual((path / "fixture").exists(), confirmed)
                self.assertFalse(list(path.parent.glob("login-*")))
            probe.side_effect = [True]
            invoke.reset_mock()
            self.assertTrue(cli_login.run(session, config))
            invoke.assert_not_called()
            session.operation = "logout"
            probe.side_effect = [True, True]
            invoke.side_effect = None
            self.assertFalse(cli_login.run(session, config))
            invoke.assert_called_once_with(session, config)

    @patch("garden.model.subprocess.run", return_value=Mock(returncode=125))
    def test_infrastructure_failure_is_not_a_signed_out_profile(self, run):
        with patch("garden.model.container", return_value=[]):
            with self.assertRaisesRegex(subprocess.SubprocessError, "status unavailable"):
                model.probe("codex", dict(image="pinned"))
