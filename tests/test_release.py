import os
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from garden.release import verify
from garden.zipci import artifact_digest


class ReleaseTest(unittest.TestCase):
    def test_guest_and_host_compare_every_file_and_mode(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / ("a"*40)
            for path in ("ops/install-stage.sh", "runtime/fetch-model.sh", ".gitignore", "garden/web.py"):
                (root / path).parent.mkdir(exist_ok=True, parents=True)
                (root / path).write_text("# test")
            (root / "ops/install-stage.sh").chmod(0o700)
            gate = tomllib.loads(Path("zipci.toml").read_text())["jobs"]["garden"]
            subprocess.run(["sh", "-ec", gate["command"]], cwd=root,
                           env=os.environ | {"ZIPCI_OUT": name}, timeout=5, check=True)
            proof = (root.parent / "proof").read_text()
            profile = dict(id="b"*64, fixed_root=True, writable_root=False, https_host=None)
            job = dict(status="executed", digest=artifact_digest(proof.encode()))
            report = dict(passed=True, commit=root.name, executed=1, executor_calls=1, hits=0,
                          benchmark=dict(vm_launches=1), jobs=dict(garden=job))
            receipt = dict(profile=profile, report=report, proof=proof)
            verify(root, profile["id"], receipt)
            for change in (dict(commit="c"*40), dict(hits=1), dict(passed=False)):
                with self.assertRaises(ValueError):
                    verify(root, profile["id"], receipt | {"report": report | change})
            (root / "garden/web.py").write_text("different")
            with self.assertRaises(ValueError):
                verify(root, profile["id"], receipt)
