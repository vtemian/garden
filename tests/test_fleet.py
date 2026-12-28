import tempfile
import unittest
from pathlib import Path

from garden.fleet import Denied, Fleet
from garden.ledger import Conflict, journal

KEY = "1" * 64
ENROLL = "2" * 64
RUNTIME = "3" * 64


class FleetTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.db = Path(folder.name) / "events.sqlite"
        self.now = 100
        self.args = (ENROLL, KEY, "arm64", ["codex"], 1, RUNTIME)

    def open(self):
        return journal(self.db, clock=lambda: self.now)

    def test_scoped_pairing_and_revocation_survive_restart(self):
        with self.open() as tx:
            fleet = Fleet(tx)
            code = fleet.announce(*self.args)
            self.assertEqual(fleet.announce(*self.args), code)
            with self.assertRaises(Denied):
                fleet.authenticate(KEY)
            spec = fleet.lookup(code)
            with self.assertRaises(Conflict):
                fleet.register(code, "worker", dict(spec, role="verify"))
            worker = fleet.register(code, "worker", spec)
        with self.open() as tx:
            fleet = Fleet(tx)
            with self.assertRaises(Denied):
                fleet.authenticate(ENROLL)
            with self.assertRaises(Conflict):
                fleet.lookup(code)
            fleet.heartbeat(fleet.authenticate(KEY))
            visible = fleet.public()[0]
            self.assertTrue(visible["online"])
            self.assertNotIn("identity", visible)
            self.assertEqual(visible["role"], "build")
            fleet.manage(worker, "drain")
        self.now += 31
        with self.open() as tx:
            fleet = Fleet(tx)
            self.assertFalse(fleet.public()[0]["online"])
            self.assertEqual(fleet.authenticate(KEY)["status"], "draining")
            fleet.manage(worker, "revoke")
        with self.open() as tx:
            with self.assertRaises(Denied):
                Fleet(tx).authenticate(KEY)
            with self.assertRaises(Denied):
                Fleet(tx).announce(*self.args)

    def test_expired_code_and_mixed_authority_refused(self):
        with self.open() as tx:
            fleet = Fleet(tx)
            with self.assertRaises(ValueError):
                fleet.announce(ENROLL, KEY, "amd64", ["codex", "zipci"], 2, RUNTIME)
            code = fleet.announce(*self.args)
            self.now += 601
            with self.assertRaises(Conflict):
                fleet.lookup(code)
