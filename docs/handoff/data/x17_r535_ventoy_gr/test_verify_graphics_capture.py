# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
from hashlib import sha256
from pathlib import Path
import struct
import tempfile
import unittest

from nvk_producer.decode import HEADER, KINDS, MAGIC
from test_extract_exec import RING_HEADER, RING_RECORD, event, ring_snapshot, snapshot
from verify_graphics_capture import MME_REFERENCE, READBACK_WITNESS, WORKLOAD, verify_pair


TARGET = 0x401000
HOST = 0x402000
VERT = 0x403000
FRAG = 0x404000
PUSH = 0x405000
CLEAR_WORDS = tuple(int(word, 16) for word in MME_REFERENCE["2"]["words"])
DRAW_WORDS = tuple(int(word, 16) for word in MME_REFERENCE["10"]["words"])


def packet(method, args, *, mode=1, subc=0):
    if mode == 4:
        assert len(args) == 1 and 0 <= args[0] <= 0x1fff
        return struct.pack("<I", mode << 29 | args[0] << 16 | subc << 13 | method >> 2)
    return struct.pack(f"<{len(args) + 1}I", mode << 29 | len(args) << 16 | subc << 13 | method >> 2, *args)


def phase(directory, draw, **fault):
    directory.mkdir()
    producer = bytearray(MAGIC)
    seq = 0

    def record(name, *fields, payload=b""):
        nonlocal seq
        seq += 1
        producer.extend(HEADER.pack(KINDS.index(name), seq, len(payload), *fields,
                                    *([0] * (8 - len(fields)))))
        producer.extend(payload)
        return seq

    bind = record("bind", 7, 2, fault.get("host_waits", 0), fault.get("host_signals", 0),
                  int(fault.get("async_host", False)))
    record("bind_op", bind, 0, 0, 0, 21, TARGET, fault.get("target_bytes", 4096), 0)
    record("bind_op", bind, 1, 0, fault.get("host_map_flags", 0), 22, HOST, 0x5000,
           fault.get("host_bo_offset", 0))
    record("bind_result", bind, 0)
    if fault.get("short_host_mapping"):
        bind = record("bind", 7, 2)
        record("bind_op", bind, 0, 1, 0, 0, HOST, 4096, 0)
        record("bind_op", bind, 1, 0, 0, 22, HOST, 4095, 0)
        record("bind_result", bind, 0)
    if fault.get("replace_host_mapping"):
        bind = record("bind", 7, 1)
        record("bind_op", bind, 0, 0, 0, 43, HOST, 4096, 0)
        record("bind_result", bind, 0)
    if fault.get("partial_host_unbind"):
        bind = record("bind", 7, 2)
        record("bind_op", bind, 0, 1, 0, 0, HOST + 2048, 2048, 0)
        record("bind_op", bind, 1, 0, 0, 22, HOST, 4096, 0)
        record("bind_result", bind, 0)
    if fault.get("shader_alias"):
        bind = record("bind", 7, 1)
        record("bind_op", bind, 0, 0, 0, 22, FRAG, 4096, VERT - HOST)
        record("bind_result", bind, 0)
    raw_before = bytes((i * 37 + 11) & 0xff for i in range(4096))
    raw_after = bytearray(raw_before)
    raw_pixel = bytes.fromhex("ff0000ff" if draw else "0000ffff")
    for start in (0, 0x10, 0x40, 0x50):
        raw_after[start:start + 16] = raw_pixel * 4
    if "raw_bad_pixel" in fault:
        raw_after[0x50 + 2] ^= 1
    if "raw_bad_guard" in fault:
        raw_after[fault["raw_bad_guard"]] ^= 1
    record("target_owner", TARGET, fault.get("raw_bo", 21), 0, 4096, 1, 0x1234)
    if not fault.get("raw_missing_pre"):
        record("target_raw", TARGET, 0, 21, 0, 4096, payload=raw_before)
    if fault.get("raw_unavailable"):
        record("target_raw_unavailable", TARGET, 0, 21, 0, 4096, 1)
    record("channel", 7, 24, 0xf, 0xc797, 0xc7c0)
    clear_words = CLEAR_WORDS
    if fault.get("coherent_macro_corruption"):
        clear_words = (clear_words[0] ^ 1, *clear_words[1:])
    macro_rows = [(2, 3, clear_words), (10, 64, DRAW_WORDS)]

    def record_macro(macro, start, words):
        data = struct.pack(f"<{len(words)}I", *words)
        record("mme", macro, start, 0xc797,
               payload=data[:4] if fault.get("mme_prefix") else data)

    if not fault.get("late_mme"):
        for row in macro_rows:
            record_macro(*row)
    upload = packet(0, [0xc797])
    if fault.get("non_inc_rebind"):
        upload += packet(0, [0xc7c0, 0xc7c0], mode=3)
    if "copy_class" in fault:
        upload += packet(0, [fault["copy_class"]], subc=4)
    for macro, start, words in macro_rows:
        upload += packet(0x011c, [macro, start])
        upload += packet(0x0114, [start, *words[:-1], words[-1] ^ fault.get("macro_word", 0)], mode=5)
    if fault.get("rewrite"):
        upload += packet(0x0114, [3]) + packet(0x0118, [0x11111111])
    if fault.get("split_clear"):
        upload += packet(0x3814, [1])
    if draw:
        for va, stage in [(VERT, 0), (FRAG, 4)]:
            record("header", va, stage, payload=bytes(128))
            record("program", va + 128, stage, va, fault.get("sm", 86), 8,
                   payload=bytes([stage + 1]) * 64)
    record("target", TARGET, 0, 0xd5, 4, 4, 64, 1, fault.get("layout", 0))
    prepare = (
        packet(0x0800, [0, TARGET, 16, 4, 0xd5, 0, 1, 512 // 4, 0])
        + packet(0x19e0, [0]) + packet(0x0ff4, [4 << 16, 4 << 16])
        + packet(0x341c, [0]) + packet(0x10f8, [0x10])
        + packet(0xd6c, [4 << 16, 4 << 16])
        + packet(0xd80, [0, 0, fault.get("blue", 0x3f800000), 0x3f800000])
        + packet(0x3810, fault.get("clear", [0x3c, 1]), mode=5)
    )
    if draw and not fault.get("omit_draw"):
        prepare += packet(0x340c, [4])
        for base, shader_kind, va in [(0x2040, 1, VERT), (0x2140, 5, FRAG)]:
            prepare += packet(base, [1 | shader_kind << 4])
            prepare += packet(base + 0x14, [0, va])
            prepare += packet(base + 0x0c, [8])
        prepare += packet(0x3850, fault.get("draw_args", [0, 3, 1, 0, 0]), mode=5)
    prepare += bytes(fault.get("pad_nops", 0) * 4)
    copy = b"" if fault.get("omit_wait") else packet(0x0110, [0])
    copy += packet(0x0400, [0, fault.get("source", TARGET), 0, fault.get("dest", HOST),
                            64, 16, 16, fault.get("lines", 4)], subc=4)
    copy += packet(0x0728, [0x1000, 64, 4, 1, 0], subc=4)
    copy += packet(0x0744, [0, 0], subc=4)
    if fault.get("packed_launch"):
        copy += packet(0x02fc, [0, 0x306], subc=4)
    else:
        copy += packet(0x0300, [0x306], mode=4, subc=4)

    def late_host_bind(action):
        if action:
            batch = record("bind", 7, 1)
            if action == "unmap":
                record("bind_op", batch, 0, 1, 0, 0, HOST, 0x5000, 0)
            else:
                record("bind_op", batch, 0, 0, 0, 43, HOST, 4096, 0)
            record("bind_result", batch, 0)

    events, ring = [], []
    for index, payload in enumerate((upload, prepare, copy)):
        va = PUSH + index * 0x400
        pending = None
        if index == 2 and fault.get("pending_host_rebind"):
            pending = record("bind", 7, 1)
            record("bind_op", pending, 0, 0, 0, 43, HOST, 4096, 0)
        batch = record("exec", 7, 24, 1)
        record("push", batch, 0, va, len(payload), 0, payload=payload)
        if index == 2:
            late_host_bind(fault.get("before_copy_result"))
        record("exec_result", batch, 0)
        if index == 2:
            late_host_bind(fault.get("after_copy_result"))
        if pending is not None:
            record("bind_result", pending, 0)
        if index == 0 and fault.get("late_mme"):
            for row in macro_rows:
                record_macro(*row)
        if index == 1 and fault.get("late_shader_write"):
            record("shader_data", FRAG + 132, 4, payload=b"late")
        n, kernel = 10 + index * 10, 60 + index
        events.extend((
            event(n, kernel, 1, index=1), event(n + 1, kernel, 2, index=1),
            event(n + 2, kernel, 3, va=va, length=len(payload)), event(n + 3, kernel, 4, index=3),
            event(n + 4, kernel, 6, index=3), event(n + 8, kernel, 7, index=3), event(n + 9, kernel, 5),
        ))
        ring.append((n + 5, va, len(payload) + (4 if fault.get("ring") and index == 1 else 0), 0, index))
    if not fault.get("raw_missing_post"):
        record("target_raw", TARGET, 1, 21, 0, 4096, payload=raw_after)
    record("end", seq, len(producer))

    def write_receipt(name, blobs):
        for filename, data in blobs.items():
            (directory / filename).write_bytes(data)
        (directory / name).write_text("".join(
            f"{sha256(data).hexdigest()}  {filename}\n" for filename, data in blobs.items()
        ))

    raw_exec = bytearray(snapshot(events))
    raw_ring = bytearray(ring_snapshot(ring))
    if "exec_epoch" in fault:
        struct.pack_into("<I", raw_exec, 12, fault["exec_epoch"])
    if "ring_epoch" in fault:
        struct.pack_into("<I", raw_ring, 12, fault["ring_epoch"])
        for i in range(len(ring)):
            struct.pack_into("<I", raw_ring, RING_HEADER.size + i * RING_RECORD.size + 16, fault["ring_epoch"])
    write_receipt("raw.sha256", {
        "producer.bin": producer, "exec.bin": raw_exec, "ring.bin": raw_ring,
    })
    initial = bytes((0xa7 ^ (i * 73)) & 0xff for i in range(4096))
    pixels = bytes.fromhex("ff0000ff" if draw else "0000ffff") * 16
    readback = bytearray(pixels + initial[64:])
    if "bad_readback" in fault:
        readback[fault["bad_readback"]] ^= 1
    witness = READBACK_WITNESS.pack(
        fault.get("bad_magic", b"NVKRDB1\0"), fault.get("witness_va", HOST),
        fault.get("witness_offset", 0), fault.get("witness_bytes", 4096),
    ) + readback
    if fault.get("short_witness"):
        witness = witness[:-1]
    if fault.get("bad_witness_page"):
        witness = witness[:-1] + bytes([witness[-1] ^ 1])
    outputs = {"initial.bin": initial, "readback.bin": readback, "pixels.bin": pixels,
               "readback-witness.bin": witness}
    if fault.get("omit_witness"):
        del outputs["readback-witness.bin"]
    write_receipt("workload.sha256", outputs)
    for label in ("vertex", "fragment"):
        data = (WORKLOAD / f"offscreen_triangle.{label[:4]}.spv").read_bytes()
        if fault.get("shader") == label:
            data = b"changed"
        (directory / f"{label}_used.spv").write_bytes(data)
    (directory / "workload.exit").write_text("0\n")


class GraphicsCaptureTest(unittest.TestCase):
    def verify(self, **bad_draw):
        with tempfile.TemporaryDirectory() as tmp:
            control, draw = Path(tmp) / "control", Path(tmp) / "draw"
            phase(control, False)
            phase(draw, True, **bad_draw)
            return verify_pair(control, draw)

    def test_joins_three_streams_and_distinct_workload_page_hashes(self):
        report = self.verify()
        self.assertIsNone(report["control"]["draw"])
        self.assertEqual(report["control"]["clear"]["mme"]["id"], 2)
        self.assertEqual(report["draw"]["draw"]["mme"]["id"], 10)
        self.assertEqual(report["draw"]["draw"]["kernel_exec"], 61)
        self.assertEqual(report["draw"]["draw"]["shaders"]["vertex"]["header"]["va"], VERT)
        self.assertEqual(report["draw"]["copy_candidate"]["source_va"], TARGET)
        self.assertEqual(report["draw"]["copy_candidate"]["destination_gem"]["handle"], 22)
        self.assertEqual(report["draw"]["raw_target"]["gem"]["handle"], 21)
        self.assertEqual(report["draw"]["raw_target"]["tail_unchanged_bytes"], 3584)
        self.assertEqual(report["draw"]["copy_candidate"]["preceding_wait"]["kernel_exec"], 62)
        self.assertIsNone(report["draw"]["copy_candidate"]["observed_copy_class"])
        explicit = self.verify(copy_class=0xc7b5)["draw"]["copy_candidate"]
        self.assertEqual(explicit["observed_copy_class"], 0xc7b5)
        binding = report["draw"]["host_readback_binding"]
        self.assertEqual(binding["device_va"], HOST)
        self.assertEqual(binding["bytes"], 4096)
        self.assertEqual(binding["gem"]["handle"], 22)
        self.assertEqual(binding["gem"]["offset"], 0)
        self.assertEqual(binding["witness_sha256"],
                         report["draw"]["workload_output_sha256"]["readback-witness.bin"])
        for kind, color in [("control", "0000ffff"), ("draw", "ff0000ff")]:
            self.assertEqual(report[kind]["workload_output_sha256"]["pixels.bin"],
                             sha256(bytes.fromhex(color) * 16).hexdigest())

    def test_rejects_wrong_render_method_and_resource_evidence(self):
        for bad, reason in [
            ({"blue": 0}, "not the blue"), ({"clear": [0x3c, 2]}, "macro arguments differ"),
            ({"omit_draw": True}, "copy lacks ordered wait"),
            ({"draw_args": [0, 4, 1, 0, 0]}, "macro arguments differ"),
            ({"macro_word": 1}, "MME upload packet"), ({"rewrite": True}, "MME words differ"),
            ({"mme_prefix": True, "macro_word": 1}, "MME upload packet"),
            ({"late_mme": True}, "MME upload packet"),
            ({"coherent_macro_corruption": True}, "pinned Mesa 25.0.3 builder"),
            ({"split_clear": True}, "split or ambiguous"), ({"layout": 1}, "optimal-tiled"),
            ({"sm": 80}, "lacks matching GA104"), ({"omit_wait": True}, "ordered wait"),
            ({"lines": 5}, "rectangle or pitch"), ({"source": TARGET + 4096}, "expected clear, draw count or copy"),
            ({"dest": TARGET}, "destination aliases"),
            ({"copy_class": 0xc797}, "conflicting copy class bind"),
            ({"non_inc_rebind": True}, "SET_OBJECT lacks the single INC"),
            ({"packed_launch": True}, "copy launch lacks the single immediate"),
            ({"shader_alias": True}, "C797 shader GEM ranges overlap"),
            ({"late_shader_write": True}, "later captured bytes overlap selected C797 shader"),
            ({"target_bytes": 1}, "has no single active GEM mapping"),
            ({"target_bytes": 511}, "has no single active GEM mapping"), ({"ring": True}, "missing or ambiguous v7 FIFO"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)

    def test_rejects_kernel_snapshot_reuse_even_when_the_other_stream_differs(self):
        for distinct, duplicate in [({"ring_epoch": 12}, "exec"), ({"exec_epoch": 8}, "ring")]:
            with self.subTest(duplicate=duplicate), tempfile.TemporaryDirectory() as tmp:
                control, draw = Path(tmp) / "control", Path(tmp) / "draw"
                phase(control, False, pad_nops=22, **distinct)
                phase(draw, True)
                self.assertEqual((control / f"{duplicate}.bin").read_bytes(),
                                 (draw / f"{duplicate}.bin").read_bytes())
                with self.assertRaisesRegex(ValueError, f"reuse the same {duplicate} snapshot"):
                    verify_pair(control, draw)

    def test_rejects_detached_or_malformed_host_readback_witness(self):
        for bad, reason in [
            ({"dest": HOST + 1024}, "differs from the workload readback VA"),
            ({"witness_va": HOST + 1024}, "differs from the workload readback VA"),
            ({"host_bo_offset": 4096}, "differs from the workload readback VA or GEM offset"),
            ({"short_host_mapping": True}, "has no single active GEM mapping"),
            ({"replace_host_mapping": True}, "lacks a sole unchanged synchronous"),
            ({"partial_host_unbind": True}, "lacks a sole unchanged synchronous"),
            ({"async_host": True}, "lacks a sole unchanged synchronous"),
            ({"pending_host_rebind": True}, "lacks a sole unchanged synchronous"),
            ({"before_copy_result": "replace"}, "lacks a sole unchanged synchronous"),
            ({"after_copy_result": "replace"}, "lacks a sole unchanged synchronous"),
            ({"before_copy_result": "unmap"}, "lacks a sole unchanged synchronous"),
            ({"host_map_flags": 1 << 8}, "lacks a sole unchanged synchronous"),
            ({"host_waits": 1}, "lacks a sole unchanged synchronous"),
            ({"host_signals": 1}, "lacks a sole unchanged synchronous"),
            ({"witness_va": 0}, "invalid graphics readback address"),
            ({"witness_offset": 4096}, "invalid graphics readback address"),
            ({"witness_bytes": 64}, "invalid graphics readback address"),
            ({"bad_magic": b"NOTRDB1\0"}, "invalid graphics readback address"),
            ({"short_witness": True}, "witness has the wrong length"),
            ({"bad_witness_page": True}, "witness bytes differ"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)
        with self.assertRaises(FileNotFoundError):
            self.verify(omit_witness=True)

    def test_accepts_exact_terminal_readback_unmap(self):
        self.verify(after_copy_result="unmap")

    def test_rejects_wrong_pixel_guard_and_compiled_input(self):
        for bad, reason in [
            ({"bad_readback": 0}, "expected pixels or host buffer guards"),
            ({"bad_readback": 4095}, "expected pixels or host buffer guards"),
            ({"shader": "fragment"}, "SPIR-V differs"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)

    def test_raw_tiled_target_requires_owned_before_after_page(self):
        for bad, reason in [
            ({"raw_bo": 22}, "raw target owner differs"),
            ({"raw_missing_pre": True}, "raw C797 target BO is unavailable"),
            ({"raw_missing_post": True}, "raw C797 target BO is unavailable"),
            ({"raw_unavailable": True}, "raw C797 target BO is unavailable"),
            ({"raw_bad_pixel": True}, "raw tiled C797 pixels differ"),
            ({"raw_bad_guard": 512}, "C797 wrote beyond"),
            ({"raw_bad_guard": 4095}, "C797 wrote beyond"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)


if __name__ == "__main__":
    unittest.main()
