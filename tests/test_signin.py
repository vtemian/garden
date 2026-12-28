import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from garden.signin import Session, Signins


class SessionTest(unittest.TestCase):
    def test_only_live_owner_poll_commits(self):
        for action in ("cancel", "poll", "expire"):
            session = Session("codex", "login", "a"*32)
            install, prepared = Mock(), threading.Event()

            def run():
                with session.condition:
                    prepared.set()
                    session.confirm(install)

            thread = threading.Thread(target=run)
            thread.start()
            self.assertTrue(prepared.wait(2))
            with session.condition:
                if action == "expire":
                    session.deadline = 0
            session.command(action, "")
            thread.join(2)
            self.assertFalse(thread.is_alive())
            self.assertEqual(install.call_count, int(action == "poll"))

    def test_single_line_one_time_claude_response(self):
        for provider in ("codex", "claude"):
            session = Session(provider, "login", "b"*32)
            session.show(dict(url="example"))
            for code in ("line\nbreak", "ctrl\x1btest", "x"*1025):
                with self.assertRaises(ValueError):
                    session.command("respond", code)
            if provider == "codex":
                with self.assertRaises(ValueError):
                    session.command("respond", "one-shot")
                continue
            self.assertEqual(session.command("respond", "one-shot"), {"state":"checking"})
            self.assertEqual(session.take_response(), "one-shot")
            self.assertIsNone(session.take_response())
            with self.assertRaises(ValueError):
                session.command("respond", "one-shot")

    @patch("garden.signin.threading.Thread")
    def test_bind_operator_attempt_to_worker_profile_and_image(self, thread):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            config = dict(image="sha256:abc")
            (root/"signin.worker").write_text("a"*24)
            args = dict(worker="a"*24, provider="codex", runtime="abc", token="1"*32)
            with Signins(root, dict(codex=config, claude=config)) as server:
                self.assertEqual((root/"signin.sock").stat().st_mode & 0o777, 0o600)
                server.dispatch("login", **args)
                server.session.show(dict(code="private"))
                self.assertEqual(server.dispatch("login", **args)["code"], "private")
                self.assertEqual(server.dispatch("login", **(args | dict(token="2"*32))), dict(state="busy"))
                thread.return_value.start.assert_called_once()
                for other in (dict(worker="e"*24), dict(provider="claude"), dict(token="2"*32),
                              dict(runtime="other"), dict(code="value")):
                    with self.assertRaises(ValueError):
                        server.dispatch("poll", **(args | other))
                self.assertEqual(server.dispatch("cancel", **args), dict(state="cancelled"))
                self.assertFalse(server.session.live())
                server.session.done = True
                server.dispatch("login", **(args | dict(token="3"*32)))
                server.session.done = True
                with self.assertRaises(ValueError):
                    server.dispatch("login", **args)
                (root/"signin.worker").write_text("e"*24)
                with self.assertRaises(ValueError):
                    server.dispatch("poll", **(args | dict(worker="e"*24)))
