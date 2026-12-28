import io
import json
import unittest
from dataclasses import replace
from unittest.mock import Mock, patch

from garden.adapters import GateInput, GateResult, GitHub, check_artifact, confirm


class IntegrationTest(unittest.TestCase):
    def test_artifact_requires_exact_tool_and_input_binding(self):
        expected = GateInput("repo", "head", "base", "inputs", "rules", "seedbed-version")
        adapter = Mock()
        adapter.inspect.return_value = GateResult(expected, True, "1"*64)
        self.assertTrue(check_artifact(adapter, expected, "1"*64))
        self.assertFalse(check_artifact(adapter, expected, "2"*64))
        for field in vars(expected):
            self.assertFalse(check_artifact(adapter, replace(expected, **{field: "different"}), "1"*64))
        adapter.inspect.return_value = GateResult(expected, False, "1"*64)
        self.assertFalse(check_artifact(adapter, expected, "1"*64))

    def test_github_rejects_mismatched_ref_and_release_drift(self):
        source = GitHub("owner/repo", "main")
        deployment = Mock()
        deployment.observed_revision.return_value = "b"*40
        ref = dict(ref="refs/heads/main", object=dict(type="commit", sha="a"*40))
        with patch("urllib.request.urlopen", return_value=io.BytesIO(json.dumps(ref).encode())):
            with self.assertRaises(RuntimeError):
                confirm(source, deployment, "a"*40)
        ref["ref"] = "refs/tags/main"
        with patch("urllib.request.urlopen", return_value=io.BytesIO(json.dumps(ref).encode())):
            with self.assertRaises(ValueError):
                source.head()
