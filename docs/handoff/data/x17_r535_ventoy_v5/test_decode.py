import struct
import subprocess
import unittest
from pathlib import Path

from decode import CAPACITY, HEADER, MAILBOX, RECORD, RPC, TRANSITION, decode


def record(ns, kind, function, body, original=None):
    return RECORD.pack(ns, kind, function, original or len(body), len(body)) + body


def rpc(function, payload=b"", result=0):
    return RPC.pack(1, 0, RPC.size + len(payload), function, result, result, 0, 0) + payload


def snapshot(records, dropped=0, truncated=0):
    return HEADER.pack(
        b"R535V5\0\0", CAPACITY - HEADER.size, len(records), dropped, truncated
    ) + records


class CaptureTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.v4_event = subprocess.check_output([
            "git", "show",
            "d46074dcdc8b7fac4bf2274bb7667f9950edcf33:docs/handoff/data/"
            "x17_r535_ventoy_v4/gsp-msg-4098-event-payload.bin",
        ], cwd=Path(__file__).resolve().parent)

    def test_v4_wire_comparison_and_mailbox_timeout(self):
        mailbox = MAILBOX.pack(4_000_000_000, -110, 0x110040, 1 << 31, 1 << 31,
                               4_000_000, 0, 2, 2, 10, 1, 0)
        mailbox += TRANSITION.pack(80, 2, 0) + bytes(7 * TRANSITION.size)
        records = b"".join((
            record(1, 1, 72, rpc(72)),
            record(2, 1, 73, rpc(73)),
            record(3, 5, 0, struct.pack("<II", 1, 2)),
            record(4, 6, 0, struct.pack("<IIi", 0, 1, 0)),
            record(5, 2, 72, rpc(72)),
            record(20, 3, 4098, rpc(4098, self.v4_event)),
            record(120, 4, 4098, mailbox),
            record(4_000_000_125, 3, 4097, rpc(4097, result=0x59)),
        ))
        report = decode(snapshot(records), self.v4_event)
        self.assertEqual(len(report["records"]), 8)
        self.assertEqual(report["first_event_to_mailbox_ns"], 100)
        event, poll, completion = report["records"][-3:]
        self.assertTrue(event["matches_v4_event_payload"])
        self.assertEqual(event["payload_sha256"],
                         "02cd06b2b22c33f366676801430028ff8e5c8822e35f891ee8a3c1506e388aff")
        self.assertEqual(poll["ptimer_result_ns"], -110)
        self.assertEqual(poll["transitions"], [{"since_start_ns": 80, "value": 2}])
        self.assertTrue(completion["matches_v4_init_done_result"])

    def test_bounds_and_truncation(self):
        data = rpc(4098, bytes(9000))
        rec = record(1, 3, 4098, data[:8192], len(data))
        report = decode(snapshot(rec, dropped=2, truncated=1))
        self.assertEqual(report["dropped_records"], 2)
        self.assertEqual(report["records"][0]["captured_bytes"], 8192)
        with self.assertRaisesRegex(ValueError, "count disagrees"):
            decode(snapshot(rec))
        with self.assertRaisesRegex(ValueError, "record length"):
            decode(snapshot(rec[:-1], truncated=1))
        with self.assertRaisesRegex(ValueError, "snapshot length"):
            decode(snapshot(rec, truncated=1)[:-1])

    def test_empty_snapshot_leaves_mailbox_unknown(self):
        report = decode(snapshot(b""))
        self.assertIsNone(report["first_event_to_mailbox_ns"])
        self.assertEqual(report["records"], [])


if __name__ == "__main__":
    unittest.main()
