import json
import unittest

from garden.agent import claude_result, prompt_for


class AdapterTest(unittest.TestCase):
    def parse(self, code=0, **payload):
        return claude_result("banner\n" + json.dumps(payload), code)[1]

    def test_limit_detection_requires_structured_signal_or_failed_reset_line(self):
        message = "Usage limit reached | resets 3pm"
        self.assertEqual(self.parse(result=message)["outcome"], "ok")
        self.assertEqual(self.parse(1, result=message)["outcome"], "limited")
        self.assertEqual(self.parse(1, result="Document rate limits")["outcome"], "error")
        for code in (429, 529):
            self.assertEqual(self.parse(api_error_status=code)["outcome"], "limited")

    def test_budget_keeps_session_and_cost(self):
        usage = self.parse(1, session_id="run", total_cost_usd="0.25",
                           subtype="error_max_budget_usd")
        self.assertEqual(usage, dict(outcome="budget", session="run", cost=0.25))
        with self.assertRaises(ValueError):
            self.parse(total_cost_usd="NaN")

    def test_repair_uses_independent_evidence_and_contract(self):
        job = dict(goal=dict(unit=5, fee=8, note="draft"), feedback="actual fee 2", answer="use cents")
        prompt = prompt_for(job)
        self.assertIn("actual fee 2", prompt)
        self.assertIn("8 shipping", prompt)
        self.assertIn("use cents", prompt)
        self.assertNotIn("draft", prompt)
