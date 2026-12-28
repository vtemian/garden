import http.client
import json
import socket
import tempfile
import threading
import unittest
from pathlib import Path

from garden.ledger import journal
from garden.repository import Repository
from garden.web import Server


class WebTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        Repository(self.root / "parcel.git").initialize()
        with journal(self.root / "events.sqlite"):
            pass
        server = Server(self.root)
        threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)

    def request(self, data=None, **headers):
        client = http.client.HTTPConnection("localhost")
        client.sock = socket.socket(socket.AF_UNIX)
        client.sock.settimeout(3)
        client.sock.connect(str(self.root / "garden.sock"))
        try:
            if data is None:
                client.request("GET", "/api/state", headers=headers)
            else:
                defaults = {"X-Garden": "operator", "Content-Type": "application/json"}
                client.request("POST", "/api/command", json.dumps(data), defaults | headers)
            response = client.getresponse()
            return response.status, json.loads(response.read())
        finally:
            client.close()

    def test_operator_only_and_no_arbitrary_events(self):
        self.assertEqual((self.root / "garden.sock").stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.request(Host="other.example")[0], 403)
        self.assertEqual(self.request({}, Origin="https://other.example")[0], 403)
        self.assertEqual(self.request({}, **{"X-Garden": ""})[0], 403)
        body = dict(request="req-start", action="start", unit=3, fee=8)
        self.assertEqual(self.request(body | {"actor": "verifier"})[0], 400)
        self.assertEqual(self.request(body | {"action": "landed"})[0], 400)
        self.assertEqual(self.request()[1]["tasks"], [])

    def test_duplicate_safe_and_private_lease(self):
        body = dict(request="req-start", action="start", unit=3, fee=8)
        first = self.request(body)
        self.assertEqual(first[0], 200)
        self.assertEqual(self.request(body), first)
        self.assertEqual(self.request(body | {"unit": 12})[0], 409)
        with journal(self.root / "events.sqlite") as tx:
            lease = tx.claim("base", ["codex"])["lease"]
        status, state = self.request()
        self.assertEqual(status, 200)
        self.assertNotIn(lease, json.dumps(state))
        self.assertEqual(len(state["tasks"]), 1)

    def test_operator_cannot_silently_create_a_missing_journal(self):
        path = self.root / "events.sqlite"
        path.unlink()
        self.assertEqual(self.request(dict(request="req-new1", action="start", unit=3, fee=8))[0], 503)
        self.assertFalse(path.exists())
