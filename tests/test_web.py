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

    def request(self, data=None, path=None, **headers):
        client = http.client.HTTPConnection("localhost")
        client.sock = socket.socket(socket.AF_UNIX)
        client.sock.settimeout(3)
        client.sock.connect(str(self.root / "garden.sock"))
        try:
            if data is None:
                client.request("GET", path or "/api/state", headers=headers)
            else:
                defaults = {"X-Garden": "operator", "Content-Type": "application/json"}
                client.request("POST", path or "/api/command", json.dumps(data), defaults | headers)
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

    def test_scoped_operator_commands_and_thousand_task_pagination(self):
        from garden.fleet import Fleet
        from garden.scheduler import claim
        with journal(self.root / "events.sqlite") as tx:
            code = Fleet(tx).announce("1"*64, "2"*64, "arm64", ["codex"], 1, "b"*64)
            for i in range(1000):
                tx.command(f"request-{i}", "start", unit=i, fee=8, note="withheld")
        lookup = dict(action="lookup", code=code)
        path = "/api/fleet"
        self.assertEqual(self.request(lookup, path, Origin="http://bad.example")[0], 403)
        status, spec = self.request(lookup, path)
        self.assertEqual(status, 200)
        body = dict(action="register", code=code, name="first", spec=spec, request="req-register")
        self.assertEqual(self.request(body | {"spec": {}}, path)[0], 409)
        worker = self.request(body, path)[1]["worker"]
        self.assertEqual(self.request(body, path), (200, {"worker": worker}))
        self.assertEqual(self.request(body | {"request": "new-req-id"}, path)[0], 409)
        self.assertEqual(self.request(body | {"name": "other"}, path)[0], 409)
        with journal(self.root / "events.sqlite") as tx:
            fleet = Fleet(tx)
            fleet.heartbeat(fleet.workers[worker])
            claim(tx, fleet.workers[worker], "head", {"parcel": dict(quota=1, pool="compute", profile="a"*64)})
        status, data = self.request(path="/api/compute?limit=999&page=2")
        self.assertEqual((status, data["count"], len(data["tasks"])), (200, 1000, 100))
        self.assertEqual(data["tasks"][0]["title"], "899 per item + 8 fee")
        self.assertEqual(data["workers"][0]["running"], 1)
        active = data["workers"][0]["active"][0]
        self.assertNotIn(active, data["tasks"])  # Worker details are independent of pagination.
        self.assertEqual(active["tool"], "codex")
        self.assertGreaterEqual(active["started"], active["created"])
        self.assertEqual(data["environments"][0]["running"], 1)
        for key in ["identity", "enrollment", "lease", "withheld"]:
            self.assertNotIn(key, json.dumps(data))
        filtered = self.request(path=f"/api/compute?state=working&zone={worker}&q=Codex")[1]
        self.assertEqual(filtered["count"], 1)
        for action in ("drain", "resume", "drain"):
            self.assertEqual(self.request(dict(action=action, request="req-"+action, worker=worker), path)[0], 200)
        self.assertEqual(self.request(path="/api/compute")[1]["workers"][0]["status"], "active")
        self.assertEqual(self.request(dict(action="revoke", request="req-revoke", worker=worker), path)[0], 200)
        _, data = self.request(path="/api/compute?state=queued")
        self.assertEqual(data["count"], 1000)
        self.assertFalse(data["workers"])
