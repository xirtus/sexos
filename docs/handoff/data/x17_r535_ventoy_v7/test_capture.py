import io
import json
import os
import tempfile
import unittest
from pathlib import Path
import struct

from bound_stream import capture
from decode_gpfifo import HEADER, RECORD, decode
from validate import expected_ring_entry, validate


class CaptureTests(unittest.TestCase):
    def test_bounded_stream_drains_and_counts(self):
        with tempfile.TemporaryDirectory() as td:
            path = os.path.join(td, "out")
            result = capture(io.BytesIO(b"abcdefghij"), path, 4)
            self.assertEqual(Path(path).read_bytes(), b"abcd")
            self.assertEqual(result["dropped_bytes"], 6)
            self.assertTrue(result["truncated"])

    def test_complete_exec_and_push_dump(self):
        with tempfile.TemporaryDirectory() as td:
            paths = [os.path.join(td, n) for n in ("exec", "push", "receipt")]
            Path(paths[0]).write_text(
                "E 0 123 4 9 1 0 0 0\n"
                "P 0 0 0000000010000000 16 00000000\n"
                "Z 1 0 0 99\n"
            )
            Path(paths[1]).write_text(
                "HDR 20000004 subch 4 NINC\n"
                "fence_result=0\nfull_byte_match=yes\n"
            )
            Path(paths[2]).write_text(json.dumps({
                "truncated": False, "dropped_bytes": 0, "retained_bytes": 55,
            }))
            result = validate(*paths)
            self.assertEqual(result["channels"], [9])
            self.assertEqual(result["push_descriptors"], 1)
            self.assertEqual(result["derived_ring_entries_first_16"], [[0x10000000, 0x1000]])
            ring = os.path.join(td, "ring")
            Path(ring).write_bytes(
                HEADER.pack(b"R535GPF7", 1, 7, 1, 0, RECORD.size) +
                RECORD.pack(123, 0x10000000, 7, 16, 1, 9, 0xabc, 0,
                            0x10000000, 0x1000, 0, 0, 1, 2))
            self.assertEqual(validate(*paths, ring)["matched_exec_pushes"], 1)
            Path(paths[0]).write_text("E 0 123 4 9 1 0 0 0\nZ 1 0 0 99\n")
            with self.assertRaisesRegex(ValueError, "descriptor truncation"):
                validate(*paths)

    def test_gpfifo_bounds(self):
        self.assertEqual(expected_ring_entry("0000000112345000", 64, "00000001"),
                         [0x12345000, 0x80004001])
        with self.assertRaisesRegex(ValueError, "invalid EXEC push"):
            expected_ring_entry("0000000012345002", 64, "00000000")

    def test_ring_snapshot(self):
        hdr = HEADER.pack(b"R535GPF7", 1, 7, 1, 0, RECORD.size)
        rec = RECORD.pack(123, 0x12345000, 7, 64, 1, 9, 0xabc, 0,
                          0x12345000, 0x4000, 0, 1, 1, 2)
        out = decode(hdr + rec)
        self.assertTrue(out["complete"])
        self.assertEqual(out["records"][0]["token"], 0xabc)
        with self.assertRaisesRegex(ValueError, "ring readback"):
            decode(hdr + rec[:-24] + struct.pack("<I", 0) + rec[-20:])


if __name__ == "__main__":
    unittest.main()
