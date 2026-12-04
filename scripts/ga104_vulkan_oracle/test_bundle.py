# SPDX-License-Identifier: GPL-3.0-only
import json
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import bundle


class OracleBundleTest(unittest.TestCase):
    def setUp(self):
        self.directory = TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name)

    def test_all_expected_outputs_are_checked(self):
        for phase in bundle.PHASES:
            for filename, expected in bundle.expected_files(phase).items():
                path = self.path / filename
                path.write_bytes(expected)
                self.assertEqual(bundle.check_bytes(path, expected), bundle.digest(path))
                path.write_bytes(expected[:-1])
                with self.assertRaisesRegex(ValueError, "byte comparison failed"):
                    bundle.check_bytes(path, expected)

    def transfer_calls(self, fence=17, close=True):
        functions = [
            ("vkCreateInstance", "VK_SUCCESS", {}),
            ("vkCmdCopyBuffer", None, {}),
            ("vkCmdCopyBuffer", None, {}),
            ("vkQueueSubmit", "VK_SUCCESS", {"fence": 17}),
            ("vkWaitForFences", "VK_SUCCESS", {"pFences": [fence]}),
        ]
        if close:
            functions.append(("vkDestroyInstance", None, {}))
        records = [{"header": {}}]
        for index, (name, result, args) in enumerate(functions, 1):
            records.append({"index": index, "function": {"name": name, "return": result, "args": args}})
        return ("\n".join(json.dumps(row) for row in records) + "\n").encode()

    def convert(self, capture):
        (self.path / "api.gfxr").write_bytes(b"fixture")
        with patch.object(bundle.subprocess, "run", return_value=CompletedProcess([], 0, capture)):
            bundle.convert(self.path, "transfer", "converter")

    def test_fenced_transfer_join_rejects_outside_job(self):
        self.convert(self.transfer_calls())
        (self.path / "workload.stdout").write_text(
            "submit_seq=1 before_submit_ns=101\nsubmit_seq=1 after_fence_ns=198\n")
        (self.path / "producer-export").mkdir()
        link = {"producer_exec": 8, "kernel_exec": 4, "ring_records": [1, 2]}
        bundle.json_write(self.path / "producer-export/manifest.json", {"kernel_join": [link]})
        job = {"seq": 4, "time_ns": 110, "run_end": {"time_ns": 158}}
        kernel = self.path / "kernel-exec.json"
        bundle.json_write(kernel, {"jobs": [job]})
        join = bundle.join_submits(self.path, "transfer", True)[0]
        self.assertEqual(join["api_submit_blocks"], [4])
        self.assertEqual(join["bounded_wire_chains"], [link])
        job["run_end"]["time_ns"] = 200
        kernel.unlink()
        bundle.json_write(kernel, {"jobs": [job]})
        with self.assertRaisesRegex(ValueError, "no joined producer"):
            bundle.join_submits(self.path, "transfer", True)

    def test_readable_api_prefix_does_not_pass(self):
        with self.assertRaisesRegex(ValueError, "vkDestroyInstance"):
            self.convert(self.transfer_calls(close=False))

    def test_mismatched_api_fence_does_not_pass(self):
        with self.assertRaisesRegex(ValueError, "fence without submit"):
            self.convert(self.transfer_calls(fence=51))

    def test_committed_v6_rpc_matches_complete_capture(self):
        raw = next((bundle.GR.parent / "x17_r535_ventoy_v6").glob("hardware_x17_*/*/control.bin"))
        report = bundle.decode_rpc(raw)
        self.assertTrue(report["records"])
        truncated = self.path / "rpc.bin"
        truncated.write_bytes(raw.read_bytes()[:-1])
        with self.assertRaisesRegex(ValueError, "recorded usage"):
            bundle.decode_rpc(truncated)


if __name__ == "__main__":
    unittest.main()
