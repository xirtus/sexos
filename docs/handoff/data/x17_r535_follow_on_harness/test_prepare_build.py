import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent


class PrepareBuildTests(unittest.TestCase):
    def test_reflink_order_and_hash_gate(self):
        with tempfile.TemporaryDirectory(prefix="r535-fixture-", dir=ROOT) as temp:
            root = Path(temp)
            source = root / "source"
            source.mkdir()
            subprocess.run(["git", "init", "-q", str(source)], check=True)
            (source / "marker.txt").write_text("v6\n")
            iso = root / "baseline.iso"
            iso.write_bytes(b"disposable baseline")
            patch = root / "v7.patch"
            patch.write_text("diff --git a/marker.txt b/marker.txt\n"
                             "--- a/marker.txt\n+++ b/marker.txt\n"
                             "@@ -1 +1 @@\n-v6\n+v7\n")
            digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
            data = {"schema": 1, "source_tree": str(source),
                    "baseline_iso": {"path": str(iso), "sha256": digest(iso)},
                    "base_applied": ["v5", "v6"],
                    "pinned_files": [{"path": "marker.txt",
                                      "sha256": digest(source / "marker.txt")}],
                    "patches": [{"name": "v7", "path": str(patch),
                                 "sha256": digest(patch)}]}
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps(data))
            command = ["python3", str(ROOT / "prepare_build.py"), str(manifest)]
            good = subprocess.run(command + [str(root / "prepared")], capture_output=True)
            self.assertEqual(good.returncode, 0, good.stderr)
            receipt = json.loads((root / "prepared.build-stage.json").read_text())
            self.assertEqual(receipt["state"], "PREPARED_SOURCE_ONLY")
            self.assertTrue(all(value == "PENDING" for value in receipt["gates"].values()))
            self.assertEqual((root / "prepared/marker.txt").read_text(), "v7\n")
            self.assertEqual((source / "marker.txt").read_text(), "v6\n")
            data["baseline_iso"]["sha256"] = "0" * 64
            manifest.write_text(json.dumps(data))
            bad = subprocess.run(command + [str(root / "rejected")], capture_output=True)
            self.assertEqual(bad.returncode, 1)
            self.assertFalse((root / "rejected").exists())
            failure = json.loads((root / "rejected.build-stage.json").read_text())
            self.assertEqual(failure["state"], "FAILED")


if __name__ == "__main__":
    unittest.main()
