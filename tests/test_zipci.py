import hashlib
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from garden.zipci import artifact_digest, pipeline, run, validate

PROFILE = "a" * 64


class ZipCITest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.payload = dict(candidate="b" * 40, fingerprint="c" * 64, unit=5, fee=2)

    def gate(self, expression):
        # Exercise the actual trusted job script, with a synthetic transport report.
        source = f"def total(n):\n    return {expression}\n".encode()
        (self.root / "price.py").write_bytes(source)
        self.payload["source_sha256"] = hashlib.sha256(source).hexdigest()
        spec = pipeline(self.payload, PROFILE)
        command = tomllib.loads(spec.decode())["jobs"]["pricing"]["command"]
        subprocess.run(["sh", "-ec", command], cwd=self.root, timeout=5, check=True,
                       env=dict(ZIPCI_OUT=str(self.root), PATH="/usr/bin:/bin"))
        proof = (self.root / "proof").read_bytes()
        job = dict(status="executed", digest=artifact_digest(proof))
        report = dict(commit=self.payload["candidate"], passed=True, executed=1, executor_calls=1,
                      hits=0, benchmark=dict(vm_launches=1, output_bytes=len(proof)), jobs=dict(pricing=job))
        return dict(report=report, artifact=proof.decode(), status=proof.decode().splitlines()[-1],
                    pipeline_sha256=hashlib.sha256(spec).hexdigest(), profile_id=PROFILE)

    def test_guest_understands_equivalent_formulas(self):
        for expression in ("n * 5 + 2", "(5*n)+2", "2 + (n*5)", "(2+5*n)"):
            self.assertTrue(validate(self.payload, self.gate(expression), PROFILE))
        self.payload.update(unit=0, fee=3)
        self.assertTrue(validate(self.payload, self.gate("3"), PROFILE))

    def test_arithmetic_and_unsupported_source_are_verified_red(self):
        for expression, expected in (("4*n+2", "mismatch"), ("n*n", "unsupported"),
                                     ("$(touch executed)", "unsupported"), ("n*(5+2)", "unsupported")):
            evidence = self.gate(expression)
            self.assertEqual(evidence["status"], expected)
            self.assertFalse(validate(self.payload, evidence, PROFILE))
            self.assertFalse((self.root / "executed").exists())

    def test_reject_stale_and_unbound_evidence(self):
        evidence = self.gate("n*5+2")
        for key in self.payload:
            value = self.payload[key]
            changed = 0 if isinstance(value, int) else "e" * len(value)
            with self.assertRaises(ValueError):
                validate(self.payload | {key: changed}, evidence, PROFILE)
        with self.assertRaises(ValueError):
            validate(self.payload, evidence, "d" * 64)
        for field in ("status", "artifact", "profile_id", "pipeline_sha256", "report"):
            with self.assertRaises(ValueError):
                validate(self.payload, evidence | {field: "changed"}, PROFILE)

    def test_reject_cached_failed_and_substituted_outputs(self):
        evidence = self.gate("n*5+2")
        report = evidence["report"]
        for change in (dict(passed=False), dict(hits=1), dict(commit="x"), dict(executed=0),
                       dict(benchmark=report["benchmark"] | {"vm_launches": 0})):
            with self.assertRaises(ValueError):
                validate(self.payload, evidence | {"report": report | change}, PROFILE)
        evidence["artifact"] = evidence["artifact"].replace("11 57", "11 58")
        with self.assertRaises(ValueError):
            validate(self.payload, evidence, PROFILE)
        report["jobs"]["pricing"]["digest"] = artifact_digest(evidence["artifact"].encode())
        with self.assertRaises(ValueError):
            validate(self.payload, evidence, PROFILE)

    def test_storage_reserve_stops_before_launch(self):
        config = dict(scratch=self.root, profile="unused", profile_id=PROFILE, min_free_bytes=2**64)
        with self.assertRaisesRegex(RuntimeError, "reserve"):
            run(config, self.payload | dict(source_sha256="d" * 64, snapshot=""))
        self.assertEqual(list(self.root.iterdir()), [])
        with patch("garden.zipci.shutil.disk_usage") as disk:
            disk.return_value.free = 15 * 1024**3
            config["min_free_bytes"] = 0
            with self.assertRaisesRegex(RuntimeError, "reserve"):
                run(config, self.payload | dict(source_sha256="d" * 64, snapshot=""))
