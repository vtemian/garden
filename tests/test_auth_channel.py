import json
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock

from garden import auth_channel, compute, control
from garden.fleet import Denied, Fleet, digest
from garden.ledger import Conflict, journal


class BrokerChannel(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name)
        self.root = home / "state"
        self.pins = home / "edge/brokers"
        self.pins.mkdir(parents=True)
        self.root.mkdir()
        self.db = self.root / "events.sqlite"
        self.ids = []
        with journal(self.db) as tx:
            fleet = Fleet(tx)
            for i, arch in enumerate(("arm64", "amd64")):
                code = fleet.announce(str(i)*64, str(i+2)*64, arch, ["codex","claude"], 1, "b"*64)
                worker = fleet.register(code, arch, fleet.lookup(code))
                self.ids.append(worker)
                fleet.heartbeat(fleet.workers[worker])
                (self.pins / worker).write_text(digest(str(i+4)*64))
        cert, key = home / "ca.pem", home / "server.key"
        subprocess.run(["openssl", "req", "-x509", "-nodes", "-newkey", "ec",
                        "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=localhost",
                        "-addext", "subjectAltName=IP:127.0.0.1", "-keyout", key, "-out", cert],
                       check=True, capture_output=True)
        server = control.Endpoint(("127.0.0.1", 0), control.Handler)
        server.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        server.context.load_cert_chain(cert, key)
        server.control = SimpleNamespace(root=self.root)
        threading.Thread(target=server.serve_forever, args=(.03,), daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        (home / "worker.json").write_text(json.dumps(dict(address="127.0.0.1", port=server.server_port)))
        (home / "signin.worker").write_text(self.ids[1])
        self.key = home / "signin.key"
        self.key.touch(mode=0o600)
        self.broker = SimpleNamespace(root=home, dispatch=Mock(return_value=dict(state="starting")))

    def send(self, index):
        with journal(self.db) as tx:
            return compute.signin(self.root, tx, "login", self.ids[index], "claude", "c"*32)

    def test_pinned_outbound_tls_separate_from_worker_rpc(self):
        for secret in ("3"*64, "4"*64):  # daemon credential, other broker's key
            self.key.write_text(secret)
            with self.assertRaises(Denied):
                auth_channel.connect(self.broker)
        self.key.write_text("5"*64)

        def run():
            with self.assertRaises(OSError):
                auth_channel.connect(self.broker)

        thread = threading.Thread(target=run, daemon=True)
        thread.start()
        for _ in range(100):
            if auth_channel.route(self.root, self.ids[1]):
                break
            time.sleep(.02)
        self.assertEqual([w["signins"] for w in compute.view(self.root)["workers"]], [False, True])
        with self.assertRaises(Conflict):
            self.send(0)
        self.assertEqual(self.send(1), dict(state="starting"))
        self.broker.dispatch.assert_called_once_with(action="login", worker=self.ids[1], provider="claude",
                                                     token="c"*32, code="", runtime="b"*64)
        with self.assertRaises(Denied):
            auth_channel.connect(self.broker)
        (self.pins / self.ids[1]).write_text(digest("6"*64))
        with self.assertRaises(Conflict):
            self.send(1)
        thread.join(5)
        self.assertFalse(thread.is_alive())

    def test_challenges_have_a_fixed_shape_and_origin(self):
        reply = dict(state="waiting", url="https://auth.openai.com/codex/device", code="ABCDE-EFGH")
        self.assertEqual(auth_channel.checked("codex", reply | dict(secret="no")), reply)
        for url in ("https://example.org", "https://claude.ai.evil/oauth/authorize?code=secret"):
            for agent in ("codex", "claude"):
                with self.assertRaises(ValueError):
                    auth_channel.checked(agent, reply | dict(url=url))
