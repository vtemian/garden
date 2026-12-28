import json
import unittest

from garden import definition


class DefinitionTest(unittest.TestCase):
    def setUp(self):
        self.state = definition.draft("Charge 7 per parcel")
        self.goal = self.state["goal"]

    def test_missing_prices_and_invented_checks_cannot_be_confirmed(self):
        proposal = definition.proposal(self.goal, '{"unit":7,"fee":2,"command":"run","passed":true}')
        self.assertEqual(proposal["stage"], "clarify")
        self.assertIn("flat fee", proposal["question"])
        self.assertNotIn("command", json.dumps(proposal))
        with self.assertRaises(ValueError):
            definition.decide(self.state | proposal, "confirm", "")

    def test_followup_preserves_context_and_freezes_the_result(self):
        proposed = definition.proposal(self.goal, '{"unit":7,"question":"Shipping?","choices":["2","4"]}')
        state = self.state | proposed
        state.update(definition.decide(state, "refine", "2."))
        self.assertIn("Shipping?", definition.prompt(state["goal"]))
        ready = definition.proposal(state["goal"], '{"unit":7,"fee":2,"human":"Review the changed file"}')
        state.update(ready, version=18)
        goal = definition.decide(state, "confirm", "")["goal"]
        self.assertEqual(goal["definition_version"], 18)
        self.assertEqual(goal["gates"][-1]["evidence"], "Review the changed file")
        self.assertEqual((goal["unit"], goal["fee"]), (7,2))
        self.assertNotIn("draft", goal)

    def test_untrusted_or_unusable_output_does_not_authorize_execution(self):
        for raw in ('[]', '{"choices":"yes"}', '{"outcome":42}', "not JSON"):
            with self.assertRaises(ValueError):
                definition.proposal(self.goal, raw)
        for amt in [True, -7, 1000, 7.5]:
            result = definition.proposal(self.goal, json.dumps(dict(unit=7, fee=amt)))
            self.assertEqual(result["stage"], "clarify")
