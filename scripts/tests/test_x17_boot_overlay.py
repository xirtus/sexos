#!/usr/bin/env python3
"""Focused FAT-image checks for x17 GPU, Display, and Spindle overlays."""

from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import x17_boot_overlay as overlay


def dyn_elf(marker):
    data = bytearray(64)
    data[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<HH", data, 16, 3, 62)
    data[32:40] = marker.to_bytes(8, "little")
    return bytes(data)


@unittest.skipUnless(shutil.which("mkfs.fat") and shutil.which("mcopy") and shutil.which("mmd"),
                     "mtools and mkfs.fat are required")
class OverlayTest(unittest.TestCase):
    def test_display_gpu_and_spindle_replace_only_their_modules(self):
        with tempfile.TemporaryDirectory(prefix="x17-overlay-test-") as temp:
            root = Path(temp)
            base = root / "parent.img"
            with base.open("wb") as stream:
                stream.truncate(4 * 1024 * 1024)
            subprocess.run(["mkfs.fat", "-F", "12", str(base)], check=True,
                           capture_output=True, text=True)
            subprocess.run(["mmd", "-i", str(base), "::/servers", "::/apps"], check=True,
                           capture_output=True, text=True)
            files = {
                overlay.GPU: dyn_elf(1),
                overlay.DISPLAY: dyn_elf(2),
                overlay.SHELL: dyn_elf(3),
                overlay.BELL: dyn_elf(4),
                overlay.SPINDLE: b"old spindle",
                overlay.KERNEL: b"unchanged kernel",
                "keep.dat": b"unchanged payload",
            }
            for name, content in files.items():
                source = root / name.replace("/", "-")
                source.write_bytes(content)
                overlay.mcopy("-o", "-i", str(base), str(source), f"::/{name}")

            replacements = {}
            for name, content in {
                overlay.GPU: dyn_elf(11),
                overlay.DISPLAY: dyn_elf(12),
                overlay.SHELL: dyn_elf(13),
                overlay.BELL: dyn_elf(14),
                overlay.SPINDLE: b"new spindle",
            }.items():
                source = root / ("new-" + name.replace("/", "-"))
                source.write_bytes(content)
                replacements[name] = source
            candidate = root / "candidate.img"
            receipt = overlay.compose(base, overlay.sha256(base), candidate, replacements)
            self.assertEqual(set(receipt["modules"]), set(replacements))
            self.assertEqual(receipt["unchanged_files"], 2)
            self.assertEqual(receipt["parent_sha256"], overlay.sha256(base))
            self.assertEqual(receipt["image_sha256"], overlay.sha256(candidate))
            self.assertEqual(candidate.stat().st_size, base.stat().st_size)
            overlay.verify(base, candidate, receipt)

            changed = root / "changed-keep"
            changed.write_bytes(b"not authorized")
            overlay.mcopy("-o", "-i", str(candidate), str(changed), "::/keep.dat")
            with self.assertRaisesRegex(ValueError, "outside the recorded replacements"):
                overlay.verify(base, candidate, {**receipt,
                    "image_sha256": overlay.sha256(candidate)})

    def test_display_replacement_must_be_rebased_elf(self):
        with tempfile.TemporaryDirectory(prefix="x17-overlay-bad-display-") as temp:
            root = Path(temp)
            gpu = root / "gpu.elf"
            display = root / "display.elf"
            gpu.write_bytes(dyn_elf(1))
            display.write_bytes(b"not an ELF")
            with self.assertRaisesRegex(ValueError, "Display ELF must be x86-64 ET_DYN"):
                overlay.compose(root / "unused.img", "0" * 64, root / "out.img",
                                {overlay.GPU: gpu, overlay.DISPLAY: display})


if __name__ == "__main__":
    unittest.main()
