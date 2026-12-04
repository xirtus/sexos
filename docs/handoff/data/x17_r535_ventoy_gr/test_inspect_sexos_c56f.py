#!/usr/bin/env python3
"""Host fixtures for the raw x17 golden C56F allocation capture."""

import importlib.util
import struct
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("inspect_sexos_c56f", HERE / "inspect_sexos_c56f.py")
inspect = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inspect)


def frame() -> bytearray:
    data = bytearray(inspect.FRAME_BYTES)
    for offset, value in [(0, 0xC1D00002), (4, 0xDE1D0000), (8, 0xF1F00000),
                          (12, 0xC56F), (20, 360), (32 + 16, 512),
                          (32 + 20, (1 << 5) | (1 << 21)),
                          (32 + 28, 0x90F10002), (32 + 128, 1)]:
        struct.pack_into("<I", data, offset, value)
    return data


def log(request: bytes, reply: bytes, *, drop: tuple[str, int] | None = None,
        wire_extra: int = 0) -> str:
    lines = []
    for side, data in (("request", request), ("reply", reply)):
        extra = " rows=25" if side == "request" else f" captured={len(data)}"
        lines.append(f"[nvidia.gr.fresh_vas] phase=golden_channel_raw side={side} bytes={len(data) + (wire_extra if side == 'reply' else 0)}{extra} complete={0 if wire_extra and side == 'reply' else 1}")
        for offset in range(0, len(data), 16):
            if drop == (side, offset):
                continue
            payload = ", ".join(f"{part:02x}" for part in data[offset:offset + 16])
            lines.append(f"[nvidia.gr.fresh_vas] phase=golden_channel_raw_row side={side} offset=0x{offset:02x} data=[{payload}]")
    return "\n".join(lines)


class CaptureTests(unittest.TestCase):
    def test_accepts_complete_correlated_pair_and_reports_both_output_words(self):
        request = frame()
        reply = bytearray(request)
        struct.pack_into("<I", reply, 32 + 0x84, 1)
        struct.pack_into("<I", reply, 32 + 0xF0, 0xC9F00000)
        result = inspect.inspect(log(request, reply))
        self.assertTrue(result["correlated"])
        self.assertTrue(result["accepted_backing"])
        self.assertEqual([d["offset"] for d in result["request_reply_word_differences"]],
                         [32 + 0x84, 32 + 0xF0])
        self.assertEqual(result["request"]["vas"], 0x90F10002)

    def test_rejects_gap_and_duplicate_capture(self):
        data = frame()
        with self.assertRaisesRegex(inspect.CaptureError, "gap/reorder"):
            inspect.extract(log(data, data, drop=("reply", 0x10)))
        with self.assertRaisesRegex(inspect.CaptureError, "multiple request"):
            inspect.extract(log(data, data) + "\n" + log(data, data))

    def test_refuses_oversize_or_partial_wire_reply(self):
        data = frame()
        with self.assertRaisesRegex(inspect.CaptureError, "reply incomplete"):
            inspect.extract(log(data, data, wire_extra=16))
        with self.assertRaisesRegex(inspect.CaptureError, "reply incomplete"):
            inspect.extract(log(data, data[:-16]))

    def test_rejects_changed_backing_and_uncorrelated_status(self):
        request = frame()
        reply = bytearray(request)
        struct.pack_into("<I", reply, 32 + 28, 0x90F10003)
        self.assertFalse(inspect.inspect(log(request, reply))["accepted_backing"])
        reply = bytearray(request)
        struct.pack_into("<I", reply, 8, 0xF1F00001)
        self.assertFalse(inspect.inspect(log(request, reply))["accepted_backing"])
        reply = bytearray(request)
        struct.pack_into("<I", reply, 16, 0x1F)
        self.assertFalse(inspect.inspect(log(request, reply))["accepted_backing"])
        wrong_class = bytearray(request)
        struct.pack_into("<I", wrong_class, 12, 0xC7C0)
        self.assertFalse(inspect.inspect(log(wrong_class, wrong_class))["accepted_backing"])

    def test_reference_diff_preserves_raw_addresses(self):
        reference = frame()
        request = bytearray(reference)
        struct.pack_into("<I", request, 32 + 144, 0x2080000)
        result = inspect.inspect(log(request, request), reference)
        self.assertEqual(result["reference_request_word_differences"][0]["offset"], 32 + 144)
        self.assertEqual(result["reference_request_word_differences"][0]["right"], 0x2080000)


if __name__ == "__main__":
    unittest.main()
