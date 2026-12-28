import tempfile
import unittest
from pathlib import Path

from garden.compute import view
from garden.control import Control
from garden.fleet import Denied, Fleet
from garden.ledger import Conflict, journal

BUILD, VERIFY = "1"*64, "2"*64


class ControlTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        gate = "a"*64
        self.api = Control(Path(folder.name), {"parcel": dict(quota=2, pool="compute", profile=gate)})
        self.api.initialize()
        self.rpc = self.api.rpc
        for key, tools, name in [(BUILD, ["codex"], "build"), (VERIFY, ["zipci"], "verify")]:
            code = self.rpc("announce", key, enrollment="f"*63+key[0], arch="amd64",
                            tools=tools, slots=1, runtime=gate)
            with self.assertRaises(Denied):
                self.rpc("claim", key)
            with journal(self.api.db) as tx:
                fleet = Fleet(tx)
                fleet.register(code, name, fleet.lookup(code))
            self.rpc("heartbeat", key)
        with journal(self.api.db) as tx:
            self.task = tx.command("req-start", "start", unit=3, fee=8)

    def test_death_recovery_including_late_completion_and_new_control_process(self):
        old = self.rpc("claim", BUILD)
        self.api.initialize()
        self.api.tick()
        self.assertIsNone(self.rpc("claim", BUILD))
        with journal(self.api.db) as tx:
            tx.record(self.task, "test-expiry", "test", expires=0)
        self.api.tick()
        new = self.rpc("claim", BUILD)
        self.assertNotEqual(old["lease"], new["lease"])
        args = dict(lease=new["lease"], task=self.task)
        self.rpc("renew", BUILD, **args)
        with self.assertRaises(Conflict):
            self.rpc("submit", BUILD, **dict(args, lease=old["lease"]))
        with self.assertRaises(Conflict):
            self.rpc("submit", VERIFY, **args)
        with self.assertRaises(Denied):
            self.rpc("approve", BUILD, **args)
        with self.assertRaises(ValueError):
            self.rpc("submit", BUILD, **args, usage={"outcome": "landed"}, result=None)

        self.rpc("log", BUILD, **args, message="Bearer hidden")
        payload = new["payload"]
        self.assertFalse(view(self.api.root)["environments"])
        checkout = dict(base=payload["base"], branch="proposal")
        with self.assertRaises(Conflict):
            self.rpc("workspace", BUILD, **args, checkout=checkout | {"base": "unrelated"})
        self.rpc("workspace", BUILD, **args, checkout=checkout)
        with self.assertRaises(Conflict):
            self.rpc("workspace", BUILD, **args, checkout=checkout)
        env, = view(self.api.root)["environments"]
        self.assertEqual((env["agent"], env["branch"], env["base"]), ("codex", "proposal", payload["base"]))
        self.assertEqual(env["services"], [])
        self.assertNotEqual(env["id"], new["lease"])
        sha = self.api.repo.commit("3*n+8", payload["base"], payload["stamp"])
        proposal = dict(sha=sha, expression="3*n+8")
        self.rpc("submit", BUILD, **args, usage=dict(outcome="ok", session="abc", cost=0),
                 result=dict(proposal=proposal))
        with self.assertRaises(Conflict):
            self.rpc("submit", BUILD, **args)
        self.assertIsNone(self.rpc("claim", BUILD))
        check = self.rpc("claim", VERIFY)
        self.assertEqual(check["payload"]["candidate"], sha)
        overview = view(self.api.root)
        self.assertEqual([w["running"] for w in overview["workers"]], [0, 1])
        self.assertEqual(overview["environments"], [])
        args.update(lease=check["lease"])
        with self.assertRaises(Conflict):
            self.rpc("submit", BUILD, **args, evidence={})
        with self.assertRaises(ValueError):
            self.rpc("submit", VERIFY, **args, evidence={})
        self.rpc("interrupt", VERIFY, **args)
        with journal(self.api.db) as tx:
            state = tx.tasks[self.task]
            self.assertEqual(state["log"], "[redacted]")
            self.assertEqual(state["stage"], "checking")
            self.assertEqual(self.api.repo.head(), payload["base"])

    def test_cancel_stops_all_further_writes(self):
        job = self.rpc("claim", BUILD)
        self.rpc("workspace", BUILD, lease=job["lease"], task=self.task,
                 checkout=dict(base=job["payload"]["base"], branch="proposal"))
        self.assertEqual(len(view(self.api.root)["environments"]), 1)
        with journal(self.api.db) as tx:
            tx.command("req-cancel", "cancel", task=self.task, version=tx.tasks[self.task]["version"])
        self.assertEqual(view(self.api.root)["environments"], [])
        for action in ("log", "renew", "submit", "interrupt"):
            with self.assertRaises(Conflict):
                self.rpc(action, BUILD, lease=job["lease"], task=self.task)
