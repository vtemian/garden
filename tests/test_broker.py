import json
import os
import socket
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from garden.broker import Broker, request
from garden.worker import ready_tools


class BrokerTest(unittest.TestCase):
    def setUp(self):
        self.providers = {"codex": {"image": "trusted"}}
        self.payload = dict(provider="codex", base="a", stamp=10, goal={}, answer="", snapshot="abc")

    def test_only_host_picks_image_and_options(self):
        for extra in [dict(lease="stolen"), dict(provider="claude"), dict(mount="/"), dict(image="bad")]:
            with self.assertRaises(ValueError):
                request(json.dumps(self.payload | extra).encode() + b"\n", self.providers)

    def test_broker_advertises_images_without_secrets_for_each_login(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            providers = dict(codex=dict(image="one", profile="private"),
                             claude=dict(image="two", profile="other"))
            with Broker(root / "build.sock", providers, root / "active") as server:
                with patch("garden.model.authenticated", side_effect=[True, False]) as check:
                    server.service_actions()
                    server.service_actions()
                self.assertEqual(check.call_count, 2)
                self.assertEqual(json.loads((root / "build.ready").read_text()), {"codex":"one"})

    def test_disconnect_cancels_and_cleans_before_next_launch(self):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name) / "broker"
            marker = Path(name) / "active"
            with Broker(path, self.providers, marker) as server:
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                started = threading.Event()
                resume = threading.Event()
                leases = []

                def execute(config, lease, payload, connected, log, ready):
                    self.assertEqual(config, self.providers["codex"])
                    leases.append(lease)
                    started.set()
                    resume.wait(2)
                    connected()
                    ready(dict(branch="proposal", base="a"))
                    log("running")
                    return dict(outcome="ok"), dict(question="ok?")

                def send():
                    client = socket.socket(socket.AF_UNIX)
                    client.settimeout(3)
                    client.connect(str(path))
                    client.sendall(json.dumps(self.payload).encode() + b"\n")
                    return client

                with patch("garden.sandbox.execute", side_effect=execute), patch("garden.sandbox.stop") as stop:
                    t = threading.Thread(target=lambda: [server.handle_request() for _ in range(2)], daemon=True)
                    t.start()
                    with send():
                        self.assertTrue(started.wait(2))
                    resume.set()
                    with send() as client, client.makefile("rb") as stream:
                        self.assertEqual(json.loads(stream.readline())["checkout"]["branch"], "proposal")
                        self.assertEqual(json.loads(stream.readline())["log"], "running")
                        self.assertEqual(json.loads(stream.readline())["result"]["question"], "ok?")
                    t.join(3)
                    stop.assert_called_once_with(leases[0])
                    self.assertNotEqual(*leases)
                    self.assertFalse(marker.exists())

    @patch("garden.sandbox.stop")
    def test_only_recover_a_valid_turn_marker(self, stop):
        with tempfile.TemporaryDirectory() as name:
            path = Path(name)
            marker = path / "active"
            with Broker(path / "build.sock", self.providers, marker) as server:
                marker.write_text("invalid")
                with self.assertRaises(ValueError):
                    server.cleanup()
                stop.assert_not_called()
                marker.write_text("d"*32)
                server.cleanup()
                stop.assert_called_once_with("d"*32)
                self.assertFalse(marker.exists())

    def test_long_request_refreshes_broker_liveness_without_reopening_login(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            path = root / "build.sock"
            cfg = dict(brokers=[str(path)], tools=["codex","claude"], runtime="abc")
            with Broker(path, self.providers, root / "active") as server:
                server.readiness.write_text(json.dumps(dict(codex="sha256:abc")))
                os.utime(server.readiness, (0, 0))
                self.assertEqual(ready_tools(cfg), [])
                with patch("garden.model.authenticated") as check:
                    server.keep_alive()
                    check.assert_not_called()
                self.assertEqual(ready_tools(cfg), ["codex"])
