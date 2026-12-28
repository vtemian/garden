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
        self.scopes = {}
        for key, tools, name in [(BUILD, ["codex"], "build"), (VERIFY, ["zipci"], "verify")]:
            self.scopes[key] = dict(arch="amd64", tools=tools, slots=1, runtime=gate)
            code = self.rpc("announce", key, enrollment="f"*63+key[0], **self.scopes[key])
            with self.assertRaises(Denied):
                self.rpc("claim", key)
            with journal(self.api.db) as tx:
                fleet = Fleet(tx)
                fleet.register(code, name, fleet.lookup(code))
            self.rpc("heartbeat", key, ready=tools)
        with journal(self.api.db) as tx:
            self.task = tx.command("req-start", "start", unit=3, fee=8)

    def rpc(self, action, key, **data):
        if action in {"heartbeat", "claim"}:
            data["scope"] = self.scopes[key]
        return self.api.rpc(action, key, **data)

    def test_control_cannot_start_in_deterministic_only_mode(self):
        for profile in (None, "", "wrong", "g"*64):
            with self.assertRaisesRegex(ValueError, "ZipCI"):
                Control(self.api.root, {"parcel": dict(quota=2, pool="compute", profile=profile)})

    def test_signed_out_or_expired_workers_are_ineligible_without_losing_pairing(self):
        self.rpc("heartbeat", BUILD)
        self.api.tick()
        from garden.web import status
        self.assertEqual(status(self.api.root)["worker"]["providers"], [])
        self.assertIsNone(self.rpc("claim", BUILD))
        with self.assertRaises(Denied):
            self.rpc("heartbeat", BUILD, ready=["claude"])
        self.rpc("heartbeat", BUILD, ready=["codex"])
        with journal(self.api.db) as tx:
            tx.db.execute("UPDATE pulses SET at=0")
        self.assertIsNone(self.rpc("claim", BUILD))
        self.rpc("heartbeat", BUILD, ready=["codex"])
        self.assertEqual(self.rpc("claim", BUILD)["task"], self.task)

    def test_only_the_signed_in_agent_on_a_shared_builder_can_claim(self):
        key = "c"*64
        self.scopes[key] = dict(self.scopes[BUILD], tools=["claude","codex"])
        code = self.rpc("announce", key, enrollment="d"*64, **self.scopes[key])
        with journal(self.api.db) as tx:
            fleet = Fleet(tx)
            fleet.register(code, "both", fleet.lookup(code))
            other = tx.command("req-other", "define", intent="set unit to 3", provider="claude")
        self.rpc("heartbeat", key, ready=["claude"])
        self.assertEqual(self.rpc("claim", key)["task"], other)

    def test_scope_drift_requires_new_enrollment(self):
        for action in ("heartbeat", "claim"):
            for change in (None, dict(arch="arm64"), dict(tools=["claude"]), dict(slots=2),
                           dict(runtime="b"*64)):
                scope = self.scopes[BUILD] | change if change else None
                with self.assertRaises(Conflict):
                    self.api.rpc(action, BUILD, scope=scope)
        self.assertEqual(self.rpc("claim", BUILD)["task"], self.task)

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

    def draft(self):
        with journal(self.api.db) as tx:
            tx.command("req-cancel", "cancel", task=self.task, version=tx.tasks[self.task]["version"])
            return tx.command("new-goal", "define", intent="Charge 7 per parcel")

    def suggest(self, task, raw):
        job = self.rpc("claim", BUILD)
        self.assertEqual(job["task"], task)
        args = dict(lease=job["lease"], task=task, usage=dict(outcome="ok", session="abc", cost=0))
        with self.assertRaises(Conflict):
            self.rpc("submit", BUILD, **args, result={"proposal":{}})
        self.rpc("submit", BUILD, **args, result={"brainstorm":raw})
        self.assertIsNone(self.rpc("claim", BUILD))
        self.assertIsNone(self.rpc("claim", VERIFY))
        with journal(self.api.db) as tx:
            return tx.tasks[task]

    def test_brainstorm_restarts_and_explicit_version_bound_confirmation(self):
        task = self.draft()
        head = self.api.repo.head()
        question = self.suggest(task, '{"unit":7,"question":"Shipping?"}')
        self.assertEqual(question["stage"], "clarify")
        self.api.initialize()
        self.api.tick()
        with journal(self.api.db) as tx:
            with self.assertRaises(ValueError):
                tx.command("too-soon", "confirm", task=task, version=question["version"])
            tx.command("answer-one", "refine", task=task, text="3 flat", version=question["version"])
        ready = self.suggest(task, '{"unit":7,"fee":3,"human":"Review the diff"}')
        self.assertEqual(self.api.repo.head(), head)
        self.assertEqual(ready["stage"], "definition")
        with journal(self.api.db) as tx:
            with self.assertRaises(Conflict):
                tx.command("old-spec", "confirm", task=task, version=question["version"])
            for _ in range(2):
                tx.command("accept-spec", "confirm", task=task, version=ready["version"])
        build = self.rpc("claim", BUILD)
        payload = build["payload"]
        self.assertEqual(payload["goal"]["gates"][-1]["evidence"], "Review the diff")
        self.assertNotIn("draft", payload["goal"])
        sha = self.api.repo.commit("7*n+3", head, payload["stamp"])
        self.rpc("submit", BUILD, task=task, lease=build["lease"], usage=dict(outcome="ok",session="",cost=0),
                 result=dict(proposal=dict(sha=sha, expression="7*n+3")))
        with journal(self.api.db) as tx:
            proof = tx.tasks[task]["proof"]
            self.assertEqual(proof["inputs"]["goal"], payload["goal"])
            self.assertFalse(proof["passed"])

    def test_unreadable_suggestion_and_cancel_never_start_build(self):
        task = self.draft()
        question = self.suggest(task, "unreadable")
        self.assertEqual(question["stage"], "clarify")
        with journal(self.api.db) as tx:
            tx.command("stop-draft", "cancel", task=task, version=question["version"])
        self.assertIsNone(self.rpc("claim", BUILD))
