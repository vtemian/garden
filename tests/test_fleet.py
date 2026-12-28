import tempfile
import unittest
from pathlib import Path

from garden import compute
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

    def test_operator_groups_roles_without_sharing_authority(self):
        root = self.db.parent
        with journal(self.db) as tx:
            f = Fleet(tx)
            code = f.announce(ENROLL, KEY, "amd64", ["zipci"], 1, RUNTIME)
            verifier = f.register(code, "Bastion", f.lookup(code))
            f.manage(verifier, "drain")
            for arch, tools in [("arm64", ["codex"]), ("amd64", ["zipci"])]:
                token = "6" if arch == "arm64" else "7"
                code = f.announce(token*64, "a"+token*63, arch, tools, 1, RUNTIME)
                with self.assertRaises(Conflict):
                    f.register(code, "Bastion", f.lookup(code), cohost=verifier)
            code = f.announce("4"*64, "5"*64, "amd64", ["codex", "claude"], 1, "b"*64)
            spec = f.lookup(code)
            for name, peer in [("Bastion",None), ("elsewhere",verifier), ("Bastion","x"*24)]:
                with self.assertRaises(Conflict):
                    f.register(code, name, spec, cohost=peer)
            builder = compute.manage(root, tx, "register", request="link-builder", code=code,
                                     name="Bastion", spec=spec, cohost=verifier)["worker"]
        with journal(self.db) as tx:
            f = Fleet(tx)
            self.assertEqual(f.authenticate("5"*64)["status"], "draining")
            self.assertEqual(f.authenticate(KEY)["tools"], ["zipci"])
            with self.assertRaises(Denied):
                f.heartbeat(f.authenticate(KEY), ready=["codex"])
            with self.assertRaises(Conflict):
                f.manage(verifier, "resume")
            f.manage(builder, "resume")
            f.heartbeat(f.authenticate("5"*64), ready=["claude"])
            f.heartbeat(f.authenticate(KEY))
            task = tx.command("req-start", "start", unit=3, fee=8)
            tx.record(task, "claim", "host", stage="working", operation="verify", worker=verifier,
                      expires=tx.clock()+60)
        zone, = compute.view(root)["workers"]
        self.assertEqual((zone["id"], zone["ready"], zone["running"], zone["slots"]),
                         (builder, ["claude"], 1, 2))
        self.assertEqual(zone["verification"]["status"], "active")
        self.assertEqual(zone["verification"]["ready"], ["zipci"])
        self.assertEqual(compute.goals(root, "zone="+builder)["count"], 1)
        with journal(self.db) as tx:
            Fleet(tx).manage(builder, "revoke")
        self.assertEqual(compute.view(root)["workers"], [])

    def test_metrics_reflect_host_deltas_and_only_keep_the_last_sample(self):
        from garden.metrics import Sampler
        root = self.db.parent
        (root / "meminfo").write_text("MemTotal: 1024 kB\nMemAvailable: 600 kB\n")
        (root / "stat").write_text("cpu 10 0 0 90 0 0 0 0 10 0\n")
        monitor = Sampler(root, root)
        (root / "stat").write_text("cpu 20 0 0 120 0 0 0 0 20 0\n")
        sample = monitor.sample()
        self.assertEqual(sample["cpu"], 25)
        self.assertEqual(sample["ram"], [424*1024, 1024*1024])
        with self.open() as tx:
            fleet = Fleet(tx)
            code = fleet.announce(*self.args)
            fleet.register(code, "worker", fleet.lookup(code))
            worker = fleet.authenticate(KEY)
            for invalid in [dict(cpu=float("nan")), dict(disk=[4, 2]), dict(cores=True), dict(secret="x")]:
                with self.assertRaises(ValueError):
                    fleet.heartbeat(worker, sample | invalid)
            fleet.heartbeat(worker, sample)
            fleet.heartbeat(worker, dict(sample, cpu=99))
        with self.open() as tx:
            self.assertEqual(Fleet(tx).public()[0]["metrics"]["cpu"], 99)
            self.assertEqual(tx.db.execute("SELECT COUNT(*) FROM pulses").fetchone()[0], 1)
