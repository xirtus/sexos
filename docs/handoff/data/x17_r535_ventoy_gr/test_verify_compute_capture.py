# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
import hashlib
from pathlib import Path
import struct
import tempfile
import unittest

from nvk_producer.decode import HEADER, KINDS, MAGIC
from test_extract_exec import event, ring_snapshot, snapshot
from verify_compute_capture import verify_phase


QMD = 0x400400
ROOT = 0x401000
PROGRAM = 0x402080
PUSH = 0x403000


def raw_qmd(program=PROGRAM, root=ROOT, size=256, grid=1, threads=1, gprs=8, extra=0):
    w = ((3 << 580) | (program << 1536) | (root << 1024) | (gprs << 648) |
         ((size >> 4) << 1075) | (1 << 640) |
         (grid << 384) | (1 << 416) | (1 << 448) |
         (threads << 592) | (1 << 608) | (1 << 624) | extra)
    return w.to_bytes(256, "little")


def test_capture(directory, *, dispatch=True, qmd=None, pcas=None,
                 action=3, bind_class=0xc7c0, remap=False, bad_ring=False,
                 alias=None, late_upload=False, sm=86, extra_methods=(), split=False,
                 witness_readback=None):
    producer_records = bytearray(MAGIC)
    seq = 0

    def producer_record(kind, *values, payload=b""):
        nonlocal seq
        seq += 1
        producer_records.extend(HEADER.pack(KINDS.index(kind), seq, len(payload),
                                            *values, *([0] * (8 - len(values)))))
        producer_records.extend(payload)
        return seq

    bind = producer_record("bind", 7, 1)
    producer_record("bind_op", bind, 0, 0, 0, 42, 0x400000, 0x4000, 0)
    producer_record("bind_result", bind, 0)
    producer_record("channel", 7, 24, 0xf, 0xc797, 0xc7c0)
    if witness_readback is not None:
        for gem, va in ((51, 0x410000), (52, 0x420000), (53, 0x430000)):
            witness_bind = producer_record("bind", 7, 1)
            producer_record("bind_op", witness_bind, 0, 0, 0, gem, va, 0x1000, 0)
            producer_record("bind_result", witness_bind, 0)
        producer_record("memory_bind", 0x111, 0xaaa, 0x410000, 0, 0x1000)
        producer_record("memory_bind", 0x222, 0xbbb, 0x420000, 0, 0x1000)
        producer_record("ssbo", 0x430000, 0x430000, 0x410000, 0x1000,
                        0x111, 0, 0, payload=struct.pack("<QII", 0x410000, 0x1000, 0))
        producer_record("buffer_copy", 0x420000, 0x410000, 0x1000,
                        0x222, 0x111, 0, 0, 0x333)
    qmd_va, program_va = QMD, PROGRAM
    if alias is not None:
        # Use three page-aligned VAs to make the corresponding same-GEM
        # offsets overlap only for the requested pair.
        vas = {"qmd": 0x400000, "root": ROOT, "program": 0x402000}
        first, second = alias
        bind = producer_record("bind", 7, 1)
        producer_record("bind_op", bind, 0, 0, 0, 42, vas[second], 0x1000,
                        vas[first] - 0x400000)
        producer_record("bind_result", bind, 0)
        qmd_va, program_va = vas["qmd"], vas["program"]
    if pcas is None:
        pcas = qmd_va

    def upload():
        producer_record("program", program_va, 5, program_va, sm, 8, payload=bytes(64))
        root = bytearray(256)
        if witness_readback is not None:
            struct.pack_into("<QII", root, 32, 0x430000, 16, 0)
        producer_record("root", ROOT, 0x430000 if witness_readback is not None else 0,
                        16 if witness_readback is not None else 0,
                        32 if witness_readback is not None else 0, payload=root)
        producer_record("qmd", qmd_va, program_va, ROOT, 1, 1, 1, 0xc7c0,
                        payload=raw_qmd(program=program_va) if qmd is None else qmd)
        if remap:
            bind = producer_record("bind", 7, 1)
            producer_record("bind_op", bind, 0, 0, 0, 43, 0x400000, 0x1000, 0)
            producer_record("bind_result", bind, 0)

    if dispatch and not split:
        upload()
    if witness_readback is not None:
        producer_record("buffer_copy", 0x410000, 0x420000, 0x1000,
                        0x111, 0x222, 0, 0, 0x333)
    pushes = [struct.pack("<II", 0x20012000, bind_class)]
    if extra_methods:
        pushes.append(struct.pack(f"<{len(extra_methods)}I", *extra_methods))
    if dispatch:
        select = struct.pack("<II", 0x200120ad, pcas >> 8)
        schedule = struct.pack("<I", 0x800020b0 | action << 16)
        pushes.extend((select, schedule) if split else (select + schedule,))

    events = []
    ring_rows = []
    for i, payload in enumerate(pushes):
        if split and i == len(pushes) - 1:
            upload()
        va = PUSH + i * 0x100
        batch = producer_record("exec", 7, 24, 1)
        producer_record("push", batch, 0, va, len(payload), 0, payload=payload)
        producer_record("exec_result", batch, 0)
        n = 10 + i * 10
        kseq = 40 + i
        events.extend([event(n, kseq, 1, index=1), event(n + 1, kseq, 2, index=1),
                       event(n + 2, kseq, 3, va=va, length=len(payload)),
                       event(n + 3, kseq, 4, index=3), event(n + 4, kseq, 6, index=3),
                       event(n + 8, kseq, 7, index=3), event(n + 9, kseq, 5)])
        ring_rows.append((n + 5, va, len(payload) + 4 * bad_ring, 0, i))
    if late_upload:
        producer_record("shader_data", qmd_va + 4, 5, payload=bytes(8))
    if witness_readback is not None:
        producer_record("mapped_readback", 0xbbb, 0x1000,
                        payload=witness_readback)
    producer_record("end", seq, len(producer_records))
    snapshots = {"producer.bin": producer_records, "exec.bin": snapshot(events),
                 "ring.bin": ring_snapshot(ring_rows)}
    for name, raw in snapshots.items():
        (directory / name).write_bytes(raw)
    (directory / "raw.sha256").write_text(
        "".join(f"{hashlib.sha256(raw).hexdigest()}  {name}\n" for name, raw in snapshots.items())
    )


class ComputeCaptureTest(unittest.TestCase):
    def verify(self, count=1, **fixture):
        with tempfile.TemporaryDirectory() as tmp:
            phase = Path(tmp)
            test_capture(phase, **fixture)
            return verify_phase(phase, count)

    def test_resolves_dispatch_and_keeps_the_three_original_identities(self):
        result = self.verify()
        (launch,) = result["dispatches"]
        self.assertEqual(launch["pcas"], {
            "producer_push": 12, "push_va": PUSH + 0x100, "byte_offset": 4,
            "kernel_exec": 41, "ring_record": 1,
        })
        self.assertEqual(launch["schedule"]["byte_offset"], 8)
        self.assertEqual(launch["qmd"]["sha256"], hashlib.sha256(raw_qmd()).hexdigest())
        self.assertEqual(launch["qmd"]["gem"]["handle"], 42)
        self.assertEqual(launch["program"]["va"], PROGRAM)
        self.assertEqual(launch["root"]["va"], ROOT)
        self.assertEqual(launch["root_cbuf"], 0)
        self.assertEqual(set(result["input_sha256"]), {"producer", "exec", "ring"})

    def test_control_requires_a_real_class_binding_and_no_schedule(self):
        self.assertEqual(self.verify(count=0, dispatch=False)["dispatches"], [])
        with self.assertRaisesRegex(ValueError, "exact dispatch count"):
            self.verify(count=0)
        with self.assertRaisesRegex(ValueError, "exact dispatch count"):
            self.verify(count=0, dispatch=False, bind_class=0xc797)

    def test_rejects_aliased_resources_and_late_captured_bytes(self):
        for alias in [("qmd", "root"), ("qmd", "program"), ("root", "program")]:
            with self.subTest(alias=alias), self.assertRaisesRegex(ValueError, "GEM ranges overlap"):
                self.verify(alias=alias)
        with self.assertRaisesRegex(ValueError, "later captured bytes overlap"):
            self.verify(late_upload=True)

    def test_rejects_queue_flags_sm_and_cross_push_schedule(self):
        for bit in (136, 543, 512, 517):
            with self.subTest(bit=bit), self.assertRaisesRegex(ValueError, "queue or dependent"):
                self.verify(qmd=raw_qmd(extra=1 << bit))
        with self.assertRaisesRegex(ValueError, "expected GA104 SM86"):
            self.verify(sm=80)
        with self.assertRaisesRegex(ValueError, "must share the NVK push"):
            self.verify(split=True)

    def test_rejects_c7c0_virtualization_and_macro_methods_in_both_phases(self):
        for dispatch in (False, True):
            for method in (0x029c, 0x3800, 0x3804, 0x3ffc):
                with self.subTest(dispatch=dispatch, method=method), self.assertRaisesRegex(
                    ValueError, "C7C0 QMD virtualization or MME",
                ):
                    self.verify(count=int(dispatch), dispatch=dispatch,
                                extra_methods=(0x20012000 | (method >> 2), 1))
        # NVK's graphics-subchannel invocation counter macro remains valid.
        self.assertEqual(len(self.verify(extra_methods=(
            0x20010000, 0xc797, 0xa0020e20, 0, 1,
        ))["dispatches"]), 1)

    def test_rejects_a_raw_stream_changed_after_the_phase_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            phase = Path(tmp)
            test_capture(phase)
            (phase / "ring.bin").write_bytes((phase / "ring.bin").read_bytes() + b"\0")
            with self.assertRaisesRegex(ValueError, "phase runner manifest"):
                verify_phase(phase, 1)

    def test_rejects_a_guessed_packet_or_resource_join(self):
        for fields, message in [
            ({"bind_class": 0xc797}, "lacks a C7C0 SET_OBJECT"),
            ({"pcas": QMD + 0x100}, "missing qmd bytes"),
            ({"action": 1}, "unsupported C7C0 scheduling"),
            ({"qmd": raw_qmd(program=PROGRAM + 0x80)}, "QMD program address"),
            ({"qmd": raw_qmd(root=ROOT + 0x100)}, "unique constant-buffer"),
            ({"qmd": raw_qmd(size=128)}, "unique constant-buffer"),
            ({"qmd": raw_qmd(grid=2)}, "expected one 1x1x1"),
            ({"qmd": raw_qmd(threads=2)}, "expected one 1x1x1"),
            ({"qmd": raw_qmd(gprs=9)}, "QMD resources differ"),
            ({"remap": True}, "GEM mapping changed"),
            ({"bad_ring": True}, "missing or ambiguous v7 FIFO join"),
        ]:
            with self.subTest(fields=fields), self.assertRaisesRegex(ValueError, message):
                self.verify(**fields)


if __name__ == "__main__":
    unittest.main()
