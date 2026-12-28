import os
import socket
import unittest
from unittest.mock import patch

from garden import egress


class RoutesTest(unittest.TestCase):
    def test_isolated_routes_are_torn_down_and_never_accept_a_requested_destination(self):
        upstream, receiver = socket.socketpair()
        with upstream, receiver:
            receiver.settimeout(2)
            with patch("garden.egress.socket.create_connection", return_value=upstream) as dial:
                with egress.outbound("codex") as flags:
                    self.assertNotIn("anthropic", str(flags))
                    self.assertIn("--add-host=chatgpt.com:127.0.0.2", flags)
                    directory = flags[1].split("src=")[1].split(",")[0]
                    self.assertEqual(os.stat(directory).st_mode & 0o777, 0o700)
                    with egress.connect(directory + "/route-2") as client:
                        client.sendall(b"untrusted destination")
                        self.assertEqual(receiver.recv(40), b"untrusted destination")
                        receiver.sendall(b"reply")
                        self.assertEqual(client.recv(10), b"reply")
                    dial.assert_called_once_with(("chatgpt.com", 443), timeout=15)
                self.assertFalse(os.path.exists(directory))

    def test_claude_has_no_routes_to_openai_or_user_supplied_hosts(self):
        with egress.outbound("claude") as flags:
            self.assertIn("--add-host=api.anthropic.com:127.0.0.2", flags)
            self.assertNotIn("openai", str(flags))
            self.assertNotIn("chatgpt", str(flags))
        with self.assertRaises(KeyError):
            with egress.outbound("arbitrary"):
                self.fail()
