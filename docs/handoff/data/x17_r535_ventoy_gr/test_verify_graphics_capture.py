# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
from hashlib import sha256
from pathlib import Path
import struct
import tempfile
import unittest

from nvk_producer.decode import HEADER, KINDS, MAGIC
from test_extract_exec import event, ring_snapshot, snapshot
from verify_graphics_capture import WORKLOAD, verify_pair


TARGET = 0x401000
HOST = 0x402000
VERT = 0x403000
FRAG = 0x404000
PUSH = 0x405000
CLEAR_WORDS = (0x31323334, 0x41424344, 0x51525354)
DRAW_WORDS = (0x61626364, 0x71727374, 0x81828384)


def packet(method, args, *, mode=1, subc=0):
    assert mode != 4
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

    bind = record("bind", 7, 2)
    record("bind_op", bind, 0, 0, 0, 21, TARGET, 4096, 0)
    record("bind_op", bind, 1, 0, 0, 22, HOST, 0x5000, 0)
    record("bind_result", bind, 0)
    record("channel", 7, 24, 0xf, 0xc797, 0xc7c0)
    record("mme", 2, 3, 0xc797, payload=struct.pack("<3I", *CLEAR_WORDS))
    record("mme", 10, 15, 0xc797, payload=struct.pack("<3I", *DRAW_WORDS))

    upload = packet(0, [0xc797])
    if "copy_class" in fault:
        upload += packet(0, [fault["copy_class"]], subc=4)
    for macro, start, words in [(2, 3, CLEAR_WORDS), (10, 15, DRAW_WORDS)]:
        upload += packet(0x011c, [macro, start])
        upload += packet(0x0114, [start, *words[:-1], words[-1] ^ fault.get("macro_word", 0)], mode=5)
    if fault.get("rewrite"):
        upload += packet(0x0114, [3]) + packet(0x0118, [0x11111111])
    if fault.get("split_clear"):
        upload += packet(0x3814, [1])
    if draw:
        for va, stage in [(VERT, 0), (FRAG, 4)]:
            record("header", va, stage, payload=bytes(128))
            record("program", va + 128, stage, va, fault.get("sm", 86), 8, payload=bytes(64))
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
    copy = b"" if fault.get("omit_wait") else packet(0x0110, [0])
    copy += packet(0x0400, [0, fault.get("source", TARGET), 0, fault.get("dest", HOST),
                            64, 16, 16, fault.get("lines", 4)], subc=4)
    copy += packet(0x0728, [0x1000, 64, 4, 1, 0], subc=4)
    copy += packet(0x0744, [0, 0], subc=4)
    copy += packet(0x0300, [0x306], subc=4)

    events, ring = [], []
    for index, payload in enumerate((upload, prepare, copy)):
        va = PUSH + index * 0x400
        batch = record("exec", 7, 24, 1)
        record("push", batch, 0, va, len(payload), 0, payload=payload)
        record("exec_result", batch, 0)
        n, kernel = 10 + index * 10, 60 + index
        events.extend((
            event(n, kernel, 1, index=1), event(n + 1, kernel, 2, index=1),
            event(n + 2, kernel, 3, va=va, length=len(payload)), event(n + 3, kernel, 4, index=3),
            event(n + 4, kernel, 6, index=3), event(n + 8, kernel, 7, index=3), event(n + 9, kernel, 5),
        ))
        ring.append((n + 5, va, len(payload) + (4 if fault.get("ring") and index == 1 else 0), 0, index))
    record("end", seq, len(producer))

    def write_receipt(name, blobs):
        for filename, data in blobs.items():
            (directory / filename).write_bytes(data)
        (directory / name).write_text("".join(
            f"{sha256(data).hexdigest()}  {filename}\n" for filename, data in blobs.items()
        ))

    write_receipt("raw.sha256", {
        "producer.bin": producer, "exec.bin": snapshot(events), "ring.bin": ring_snapshot(ring),
    })
    initial = bytes((0xa7 ^ (i * 73)) & 0xff for i in range(4096))
    pixels = bytes.fromhex("ff0000ff" if draw else "0000ffff") * 16
    readback = bytearray(pixels + initial[64:])
    if "bad_readback" in fault:
        readback[fault["bad_readback"]] ^= 1
    write_receipt("workload.sha256", {"initial.bin": initial, "readback.bin": readback,
                                     "pixels.bin": pixels})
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
        self.assertEqual(report["draw"]["copy_candidate"]["preceding_wait"]["kernel_exec"], 62)
        self.assertIsNone(report["draw"]["copy_candidate"]["observed_copy_class"])
        explicit = self.verify(copy_class=0xc7b5)["draw"]["copy_candidate"]
        self.assertEqual(explicit["observed_copy_class"], 0xc7b5)
        redirected = self.verify(dest=HOST + 1024)["draw"]["copy_candidate"]
        self.assertFalse(redirected["host_readback_identity_verified"])
        for kind, color in [("control", "0000ffff"), ("draw", "ff0000ff")]:
            self.assertEqual(report[kind]["workload_output_sha256"]["pixels.bin"],
                             sha256(bytes.fromhex(color) * 16).hexdigest())

    def test_rejects_wrong_render_method_and_resource_evidence(self):
        for bad, reason in [
            ({"blue": 0}, "not the blue"), ({"clear": [0x3c, 2]}, "macro arguments differ"),
            ({"omit_draw": True}, "copy lacks ordered wait"),
            ({"draw_args": [0, 4, 1, 0, 0]}, "macro arguments differ"),
            ({"macro_word": 1}, "MME words differ"), ({"rewrite": True}, "MME words differ"),
            ({"split_clear": True}, "split or ambiguous"), ({"layout": 1}, "optimal-tiled"),
            ({"sm": 80}, "lacks matching GA104"), ({"omit_wait": True}, "ordered wait"),
            ({"lines": 5}, "rectangle or pitch"), ({"source": TARGET + 4096}, "expected clear, draw count or copy"),
            ({"dest": TARGET}, "destination aliases"),
            ({"copy_class": 0xc797}, "conflicting copy class bind"), ({"ring": True}, "missing or ambiguous v7 FIFO"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)

    def test_rejects_wrong_pixel_guard_and_compiled_input(self):
        for bad, reason in [
            ({"bad_readback": 0}, "expected pixels or host buffer guards"),
            ({"bad_readback": 4095}, "expected pixels or host buffer guards"),
            ({"shader": "fragment"}, "SPIR-V differs"),
        ]:
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, reason):
                self.verify(**bad)


if __name__ == "__main__":
    unittest.main()
