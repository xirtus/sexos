import tempfile
import unittest
from pathlib import Path

from apply_exec_capture import DRIVER, patch_source
from extract_exec import HEADER, RECORD, decode, join_ring
from decode_gpfifo import HEADER as RING_HEADER, RECORD as RING_RECORD, decode as decode_ring


def event(ns, seq, kind, index=0, va=0, length=0, flags=0, status=0, chid=24):
    return RECORD.pack(ns, seq, va, kind, chid, index, length, flags, status)


def snapshot(rows, dropped=0, armed=0):
    return HEADER.pack(b"R535EXEC", 1, 7, len(rows), RECORD.size, armed, 0,
                       len(rows) + dropped, dropped) + b"".join(rows)


def ring_snapshot(rows, dropped=0):
    records = []
    for ns, va, length, flag, index in rows:
        hi = va >> 32 | length << 8 | flag << 31
        records.append(RING_RECORD.pack(ns, va, 11, length, 3, 24, 0x30018,
                                        index, va & 0xffffffff, hi, 2, 2,
                                        (index + 1) & 0x3ff, flag | 2))
    return RING_HEADER.pack(b"R535GPF7", 1, 11, len(records), dropped, RING_RECORD.size) + b"".join(records)


class ExecSnapshotTest(unittest.TestCase):
    def setUp(self):
        self.va = 0x3f_fffa_0000
        self.rows = [
            event(10, 40, 1, index=2),
            event(11, 40, 2, index=2),
            event(12, 40, 3, index=0, va=self.va, length=36),
            event(13, 40, 3, index=1, va=self.va, length=116, flags=1),
            event(14, 40, 4, index=3),
            event(15, 41, 1, index=2),
            event(16, 41, 5, status=-2),
            event(17, 40, 6, index=3),
            event(31, 40, 7, index=3),
            event(32, 40, 5),
        ]
        self.ring_rows = [(16, self.va, 36, 0, 3),
                          (20, self.va, 36, 0, 4),
                          (25, self.va, 116, 1, 5),
                          (30, self.va + 4096, 8, 0, 6)]

    def test_async_run_and_failed_ioctl_and_bounded_ring_join(self):
        report = decode(snapshot(self.rows))
        self.assertEqual(report["epoch"], 7)
        self.assertEqual(report["jobs"][1]["return"]["status"], -2)
        self.assertEqual(report["jobs"][1]["pushes"], [])
        self.assertEqual(report["jobs"][0]["return"]["time_ns"], 32)
        joined = join_ring(report, ring_snapshot(self.ring_rows))
        self.assertEqual(joined["ring_epoch"], 11)
        self.assertEqual([m["ring_index"] for m in joined["matches"]], [4, 5])
        self.assertEqual(joined["unmatched_ring_records"], 2)

    def test_ring_rejects_40bit_and_slot_aliases(self):
        for va, length, slot in [
            (1 << 40, 4, 0), ((1 << 40) - 4, 8, 0), (0x400000, 4, 1024),
        ]:
            with self.subTest(va=va, length=length, slot=slot), self.assertRaisesRegex(
                ValueError, "invalid GPFIFO push fields",
            ):
                decode_ring(ring_snapshot([(1, va, length, 0, slot)]))

        maximum = decode_ring(ring_snapshot([(1, (1 << 40) - 4, 4, 1, 1023)]))
        self.assertEqual(maximum["records"][0]["gp_put_after"], 0)

        raw = bytearray(ring_snapshot([(1, 0x400000, 4, 0, 0)]))
        raw[RING_HEADER.size + 45] |= 1  # entry_hi bit 8 is outside VA and length.
        with self.assertRaisesRegex(ValueError, "ring readback differs"):
            decode_ring(raw)

    def test_refuses_loss_incomplete_jobs_and_wrong_descriptor_order(self):
        for raw in (snapshot(self.rows, armed=1), snapshot(self.rows, dropped=1),
                    snapshot(self.rows)[:-1], snapshot(self.rows[:-1]),
                    snapshot(self.rows[:2] + self.rows[3:]),
                    snapshot(self.rows[:8] + self.rows[9:])):
            with self.subTest(length=len(raw)):
                with self.assertRaises(ValueError):
                    decode(raw)

    def test_refuses_ambiguous_or_lossy_ring(self):
        report = decode(snapshot(self.rows))
        extra = (21, self.va, 36, 0, 7)
        for rows in (self.ring_rows[:2] + [extra] + self.ring_rows[2:],
                     self.ring_rows[:2], [self.ring_rows[2], self.ring_rows[1]]):
            with self.assertRaisesRegex(ValueError, "missing or ambiguous"):
                join_ring(report, ring_snapshot(rows))
        with self.assertRaisesRegex(ValueError, "lossy v7 FIFO"):
            join_ring(report, ring_snapshot(self.ring_rows, dropped=1))

    def test_patcher_rejects_unpinned_input_before_modifying_it(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / DRIVER).mkdir(parents=True)
            path = root / DRIVER / "nouveau_exec.c"
            path.write_text("other release")
            with self.assertRaisesRegex(ValueError, "differs from pinned"):
                patch_source(root, apply=True)
            self.assertEqual(path.read_text(), "other release")
