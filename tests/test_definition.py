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
        self.assertIn("flat fee", definition.prompt(state["goal"]))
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


class AdapterTest(unittest.TestCase):
    def test_draft_worker_never_proposes_a_commit(self):
        from unittest.mock import patch
        from garden import agent, sandbox
        result = '{"unit":7,"fee":2,"outcome":"One fee"}'
        with patch.object(agent, "Repository") as repo, patch.object(agent, "emit") as emit, \
                patch.dict(agent.PROVIDERS, codex=lambda *args: (result, {"outcome":"ok","cost":0,"session":"id"})):
            repo.return_value.head.return_value = "abc"
            repo.return_value.git.return_value = "proposal"
            agent.work(definition.draft("7 each plus 2") | {"base":"abc","snapshot":"bundle"})
            repo.return_value.propose.assert_not_called()
            events = [json.dumps(args.kwargs).encode() for args in emit.call_args_list]
            _, data = sandbox.decode(events, lambda _: None, lambda _: None)
            self.assertEqual(data, {"brainstorm": result})


class MissingAmountsTest(unittest.TestCase):
    def test_one_number_cannot_fill_both_fields(self):
        goal = definition.draft("Charge 7 per parcel.")["goal"]
        result = definition.proposal(goal, '{"unit":7,"fee":7}')
        self.assertIn("flat fee", result["question"])

    def test_repeated_price_question_after_answer_advances_only_to_review(self):
        state = definition.draft("Charge 7 per parcel.")
        initial = definition.proposal(state["goal"], '{"unit":7}')
        revised = definition.decide(state | initial, "refine", "A flat fee of 3 once per order.")
        model = dict(unit=7, fee=3, question="What is the flat fee for the Parcel?",
                     choices=["recommended answer", "alternative answer"])
        result = definition.proposal(revised["goal"], json.dumps(model))
        self.assertEqual((result["stage"], result["choices"]), ("definition", []))
        self.assertEqual(result["definition"]["fee"], 3)
        model.update(question="Do you also need a human check for rounding?")
        result = definition.proposal(revised["goal"], json.dumps(model))
        self.assertEqual((result["stage"], result["choices"]), ("clarify", []))

    def test_inferred_free_shipping_and_template_placeholders_require_a_real_answer(self):
        state = definition.draft("Charge 7 per parcel.")
        model = '{"unit":7,"fee":0,"choices":["recommended answer","alternative answer"]}'
        suggested = definition.proposal(state["goal"], model)
        self.assertEqual(suggested["stage"], "clarify")
        self.assertNotIn("recommended answer", suggested["choices"])
        self.assertIn("0", suggested["choices"][0])
        revised = definition.decide(state | suggested, "refine", suggested["choices"][0])
        self.assertEqual(definition.proposal(revised["goal"], model)["stage"], "definition")
