# SPDX-License-Identifier: GPL-2.0-or-later OR MIT
import hashlib
import json
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from decode_commands import MAX_PUSH_BYTES, decode_push, decode_qmd


class DecodeCommandsTests(unittest.TestCase):
    def test_modern_c56f_methods(self):
        data = struct.pack("<10I", 0, 0x200220AD, 0x12345678, 0,
                           0x6002206D, 0xFFFFFFFF, 7,
                           0xA0024001, 9, 10)
        decoded = decode_push(data)
        self.assertTrue(decoded["complete"])
        nop, inc, non_inc, one_inc = decoded["packets"]
        self.assertEqual(nop["mode"], "NOP")
        self.assertEqual((inc["subchannel"], inc["method"], inc["last_method"]),
                         (1, 0x2B4, 0x2B8))
        self.assertEqual(non_inc["method"], non_inc["last_method"])
        self.assertEqual(one_inc["offset"], 28)
        self.assertEqual(one_inc["last_method"], 8)
        immediate, = decode_push(struct.pack("<I", 0x800320B0))["packets"]
        self.assertEqual(immediate["arguments"], [3])
        self.assertEqual(immediate["method"], 0x2C0)

    def test_uninterpreted_bytes_are_preserved_by_cli(self):
        data = struct.pack("<3I", 0, 0x40000001, 0x800320B0)
        with tempfile.TemporaryDirectory() as directory:
            chunk = Path(directory) / "push.bin"
            chunk.write_bytes(data)
            run = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("decode_commands.py")),
                 "push", str(chunk)],
                capture_output=True, check=False,
            )
        receipt = json.loads(run.stdout)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(bytes.fromhex(receipt["raw_hex"]), data)
        self.assertEqual(receipt["sha256"], hashlib.sha256(data).hexdigest())
        self.assertEqual(receipt["undecoded"]["offset"], 4)
        self.assertEqual(len(receipt["packets"]), 1)

    def test_push_bounds(self):
        for data in (b"", b"x", bytes(MAX_PUSH_BYTES + 4)):
            with self.subTest(size=len(data)), self.assertRaises(ValueError):
                decode_push(data)
        truncated = decode_push(struct.pack("<2I", 0x20020000, 0xC797))
        self.assertEqual(truncated["undecoded"]["reason"], "truncated payload")
        overflow = decode_push(struct.pack("<3I", 0x20020FFF, 0, 0))
        self.assertEqual(overflow["undecoded"]["reason"], "method range exceeds address field")

    def test_qmd_version_program_and_constant_slots(self):
        raw = ((3 << 580) | (0xDEADBEEF << 1536) | (0x17 << 1568)
               | (1 << 647) | (0xDAD << (1024 + 7 * 64))
               | (0x12 << (1075 + 7 * 64))).to_bytes(256, "little")
        receipt = decode_qmd(raw)
        self.assertEqual(receipt["version"], [3, 0])
        self.assertEqual(receipt["fields"]["PROGRAM_ADDRESS_LOWER"], 0xDEADBEEF)
        self.assertEqual(receipt["fields"]["PROGRAM_ADDRESS_UPPER"], 0x17)
        self.assertEqual(len(receipt["constant_buffers"]), 8)
        self.assertEqual(receipt["constant_buffers"][0]["CONSTANT_BUFFER_VALID"], 0)
        last_slot = receipt["constant_buffers"][7]
        self.assertEqual(last_slot["CONSTANT_BUFFER_VALID"], 1)
        self.assertEqual(last_slot["CONSTANT_BUFFER_ADDR_LOWER"], 0xDAD)
        self.assertEqual(last_slot["CONSTANT_BUFFER_SIZE_SHIFTED4"], 0x12)
        self.assertFalse(decode_qmd(bytes(256))["complete"])
        with self.assertRaises(ValueError):
            decode_qmd(raw[:-1])


if __name__ == "__main__":
    unittest.main()
