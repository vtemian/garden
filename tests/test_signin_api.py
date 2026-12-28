import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

from garden import compute, signin
from garden.fleet import Fleet
from garden.ledger import Conflict, journal


class SigninAPI(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        home = Path(folder.name)
        self.root, self.runner = home / "state", home / "runner"
        self.root.mkdir()
        self.runner.mkdir()
        self.db = self.root / "events.sqlite"
        with journal(self.db) as tx:
            fleet = Fleet(tx)
            code = fleet.announce("a"*64, "b"*64, "arm64", ["claude", "codex"], 1, "c"*64)
            self.worker = fleet.register(code, "Spark", fleet.lookup(code))
            fleet.heartbeat(fleet.workers[self.worker], ready=["codex"])
        self.args = dict(worker=self.worker, token="d"*32, provider="claude")
        server = signin.Signins(self.runner, {p:dict(image="sha256:" + "c"*64) for p in ["codex","claude"]})
        threading.Thread(target=server.serve_forever, args=(.02,), daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        (self.runner / "signin.worker").write_text(self.worker)

    def send(self, action, **args):
        with journal(self.db) as tx:
            return compute.signin(self.root, tx, action, **(self.args | args))

    def test_only_local_eligible_host_no_session_data_in_journal(self):
        self.assertTrue(compute.view(self.root)["workers"][0]["signins"])
        entered = threading.Event()

        def run(session, config):
            session.show(dict(url="private-challenge"))
            entered.set()
            while session.live():
                if session.take_response() == "operator-input":
                    return session.confirm(lambda: None)
                time.sleep(.005)
            return False

        with patch("garden.cli_login.run", run):
            self.assertEqual(self.send("login")["state"], "starting")
            self.assertTrue(entered.wait(2))
            self.assertEqual(self.send("poll")["url"], "private-challenge")
            self.send("respond", code="operator-input")
            for _ in range(50):
                if self.send("poll")["state"] == "success":
                    break
                time.sleep(.01)
            else:
                self.fail("Login did not finish")
        with journal(self.db) as tx:
            dump = str(list(tx.db.iterdump()))
            for secret in ("operator-input", "private-challenge", self.args["token"]):
                self.assertNotIn(secret, dump)

    def test_wrong_role_provider_offline_unbound_and_revoked_workers(self):
        with self.assertRaises(Conflict):
            self.send("login", provider="zipci")
        with self.assertRaises(Conflict):
            self.send("login", worker="a"*24)
        with self.assertRaises(ValueError):
            self.send("login", code="operator-input")
        with journal(self.db) as tx:
            tx.db.execute("UPDATE pulses SET at=0")
        with self.assertRaises(Conflict):
            self.send("login")
        with journal(self.db) as tx:
            fleet = Fleet(tx)
            fleet.heartbeat(fleet.workers[self.worker])
            fleet.manage(self.worker, "revoke")
        with self.assertRaises(Conflict):
            self.send("poll")

    def test_lost_logout_reply_still_fences_the_profile(self):
        with patch("garden.signin.Handler.handle", lambda handler: handler.rfile.readline()):
            self.assertEqual(self.send("logout", provider="codex"), {"state":"failed"})
        with journal(self.db) as tx:
            fleet = Fleet(tx)
            fleet.heartbeat(fleet.workers[self.worker], ready=["codex"])
            self.assertEqual(fleet.public()[0]["ready"], [])

    def test_logout_fences_scheduling_until_fresh_signed_out_heartbeat(self):
        with journal(self.db) as tx:
            task = tx.command("req-start", "start", unit=2, fee=8)
            tx.record(task, "claim", "host", stage="working", worker=self.worker)
        with self.assertRaises(Conflict):
            self.send("logout", provider="codex")
        with journal(self.db) as tx:
            tx.record(task, "stop", "host", stage="cancelled")
        with patch("garden.cli_login.run", return_value=True):
            self.assertEqual(self.send("logout", provider="codex")["state"], "starting")
        with journal(self.db) as tx:
            fleet = Fleet(tx)
            for tools, ready in [(["codex","claude"], ["claude"]), ([], []), (["codex"], ["codex"])]:
                fleet.heartbeat(fleet.workers[self.worker], ready=tools)
                self.assertEqual(fleet.public()[0]["ready"], ready)
