#!/usr/bin/env python3
"""Regression checks against the immutable physical v6 binary windows."""

import tempfile
import unittest
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from trace_rm_lifecycle import lifecycle, records


HERE = Path(__file__).resolve().parent
BOOT = HERE / "v6-deec2a70-ba4d-4695-bf34-422a8c510a64"


class LifecycleTests(unittest.TestCase):
    def test_physical_windows_and_ambiguous_zero_handle(self):
        for filename in ("control.bin", "copy.bin"):
            result = lifecycle(BOOT / filename)
            self.assertEqual((result["records"], result["allocs"], result["frees"],
                              result["live_at_end"]), (202, 42, 42, 0))
            ambiguous = [event for event in result["events"]
                         if event.get("identity_ambiguous")]
            self.assertEqual([event["request_offset"] for event in ambiguous],
                             ["0x5d48", "0x5e68"])
            self.assertEqual({candidate["parent"] for candidate
                              in ambiguous[0]["candidate_allocations"]},
                             {"0xf1f00010", "0xf1f00018"})

    def test_loss_counter_rejected(self):
        raw = bytearray((BOOT / "control.bin").read_bytes())
        raw[16] = 1  # dropped count in the 24-byte snapshot header
        with self.assertRaisesRegex(ValueError, "loss counter"):
            list(records(raw))

    def test_truncated_record_rejected(self):
        raw = (BOOT / "control.bin").read_bytes()[:-1]
        with self.assertRaisesRegex(ValueError, "size.*mismatch"):
            list(records(raw))

    def test_unknown_free_rejected(self):
        raw = bytearray((BOOT / "control.bin").read_bytes())
        for offset in (0x698, 0x6e0):
            raw[offset + 24 + 32 + 8:offset + 24 + 32 + 12] = (0x12345678).to_bytes(4, "little")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "mutated.bin"
            path.write_bytes(raw)
            with self.assertRaisesRegex(ValueError, "FREE of untracked object"):
                lifecycle(path)


if __name__ == "__main__":
    unittest.main()
