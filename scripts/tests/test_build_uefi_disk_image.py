#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the reproducible UEFI GPT + FAT32 ESP Disk Image Builder & Verifier."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
SCRIPTS_DIR = TESTS_DIR.parent
REPO_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

from build_live_iso_manifest import (  # noqa: E402
    ALIGNMENT_SECTORS,
    CANONICAL_UI_TERMS,
    REQUIRED_BOOT_MENU_TITLES,
    REQUIRED_PARTITION_LABELS,
    SECTOR_SIZE_BYTES,
    find_banned_ui_terms,
)
from build_uefi_disk_image import (  # noqa: E402
    EXPECTED_PARTITION_TYPE_GUIDS,
    FAT32_MIN_CLUSTERS,
    build_uefi_disk_image,
    main as cli_main,
    verify_uefi_disk_image,
)

MANIFEST_PATH = REPO_ROOT / "docs" / "perf" / "LIVE_ISO_MANIFEST.json"


class TestBuildUefiDiskImage(unittest.TestCase):
    def _build_compact(self, tmpdir: Path, name: str = "test.img", mib: int = 64):
        out = tmpdir / name
        info = build_uefi_disk_image(
            manifest_path=MANIFEST_PATH,
            output_path=out,
            repo_root=REPO_ROOT,
            compact_test_mib=mib,
        )
        return out, info

    def test_compact_build_and_verify_pass(self):
        """Full compact build + independent binary verification passes all GPT & FAT32 checks."""
        with tempfile.TemporaryDirectory() as td:
            img_path, build_info = self._build_compact(Path(td), mib=64)
            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)

            self.assertTrue(report["ok"], f"Verification failed: {report['errors']}")
            self.assertEqual(report["errors"], [])
            self.assertEqual(build_info["image_size_mib"], 64)
            self.assertEqual(report["mbr"]["partition_type"], "0xee")
            self.assertEqual(report["mbr"]["boot_signature"], "55aa")

            # Alternating Primary / Backup LBA pointers.
            last_lba = report["total_sectors"] - 1
            self.assertEqual(report["primary_gpt"]["my_lba"], 1)
            self.assertEqual(report["primary_gpt"]["alternate_lba"], last_lba)
            self.assertEqual(report["backup_gpt"]["my_lba"], last_lba)
            self.assertEqual(report["backup_gpt"]["alternate_lba"], 1)
            self.assertTrue(report["primary_gpt"]["crc_valid"])
            self.assertTrue(report["backup_gpt"]["crc_valid"])

            # All 5 partitions in order, 1 MiB aligned, exact Type GUIDs, A/B slot parity.
            parts = report["partitions"]
            self.assertEqual(tuple(p["label"] for p in parts), REQUIRED_PARTITION_LABELS)
            by_label = {p["label"]: p for p in parts}
            for label, part in by_label.items():
                self.assertEqual(part["type_guid"], EXPECTED_PARTITION_TYPE_GUIDS[label])
                self.assertEqual(part["start_lba"] % ALIGNMENT_SECTORS, 0)
                self.assertEqual(part["sector_count"] % ALIGNMENT_SECTORS, 0)
            self.assertEqual(
                by_label["SEXOS-SLOT-A"]["sector_count"],
                by_label["SEXOS-SLOT-B"]["sector_count"],
            )
            self.assertGreaterEqual(report["fat32"]["total_clusters"], FAT32_MIN_CLUSTERS)

    def test_bit_for_bit_reproducibility(self):
        """Two independent builds produce byte-identical images with identical SHA-256."""
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            _, info_a = self._build_compact(td_path, name="run_a.img", mib=64)
            _, info_b = self._build_compact(td_path, name="run_b.img", mib=64)

            self.assertEqual(info_a["image_size_bytes"], info_b["image_size_bytes"])
            self.assertEqual(info_a["image_sha256"], info_b["image_sha256"])
            self.assertEqual(info_a["primary_header_crc32"], info_b["primary_header_crc32"])
            self.assertEqual(info_a["backup_header_crc32"], info_b["backup_header_crc32"])
            self.assertEqual(info_a["partition_array_crc32"], info_b["partition_array_crc32"])

    def test_corrupted_primary_gpt_crc32_detected(self):
        """Flipping a byte in the Primary GPT Header (LBA 1) is caught by CRC-32 check."""
        with tempfile.TemporaryDirectory() as td:
            img_path, _ = self._build_compact(Path(td), mib=64)
            with img_path.open("r+b") as fh:
                fh.seek(1 * SECTOR_SIZE_BYTES + 20)  # Reserved field inside 92-byte header
                orig = fh.read(1)
                fh.seek(1 * SECTOR_SIZE_BYTES + 20)
                fh.write(bytes([orig[0] ^ 0xFF]))

            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertFalse(report["ok"])
            self.assertFalse(report["primary_gpt"]["crc_valid"])
            self.assertTrue(
                any("Primary GPT header CRC-32 mismatch" in err for err in report["errors"]),
                f"Expected Primary GPT CRC error, got: {report['errors']}",
            )

    def test_corrupted_backup_gpt_header_detected(self):
        """Flipping a byte in the Backup GPT Header (Last LBA) is caught by CRC-32 check."""
        with tempfile.TemporaryDirectory() as td:
            img_path, _ = self._build_compact(Path(td), mib=64)
            last_lba = (img_path.stat().st_size // SECTOR_SIZE_BYTES) - 1
            with img_path.open("r+b") as fh:
                fh.seek(last_lba * SECTOR_SIZE_BYTES + 20)
                orig = fh.read(1)
                fh.seek(last_lba * SECTOR_SIZE_BYTES + 20)
                fh.write(bytes([orig[0] ^ 0xAA]))

            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertFalse(report["ok"])
            self.assertFalse(report["backup_gpt"]["crc_valid"])
            self.assertTrue(
                any("Backup GPT header CRC-32 mismatch" in err for err in report["errors"]),
                f"Expected Backup GPT CRC error, got: {report['errors']}",
            )

    def test_corrupted_partition_array_crc32_detected(self):
        """Corrupting a byte in the Primary Partition Entry Array is caught by array CRC-32."""
        with tempfile.TemporaryDirectory() as td:
            img_path, _ = self._build_compact(Path(td), mib=64)
            with img_path.open("r+b") as fh:
                fh.seek(2 * SECTOR_SIZE_BYTES + 60)  # Inside first partition UTF-16LE name
                orig = fh.read(1)
                fh.seek(2 * SECTOR_SIZE_BYTES + 60)
                fh.write(bytes([orig[0] ^ 0x01]))

            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertFalse(report["ok"])
            self.assertTrue(
                any("Primary GPT partition array CRC-32 mismatch" in err for err in report["errors"]),
                f"Expected partition array CRC error, got: {report['errors']}",
            )

    def test_corrupted_protective_mbr_detected(self):
        """Corrupting Protective MBR partition type (0xEE -> 0x83) is detected."""
        with tempfile.TemporaryDirectory() as td:
            img_path, _ = self._build_compact(Path(td), mib=64)
            with img_path.open("r+b") as fh:
                fh.seek(446 + 4)  # OSType byte in MBR partition entry 1
                fh.write(b"\x83")

            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertFalse(report["ok"])
            self.assertTrue(
                any("Protective MBR partition 1 type" in err for err in report["errors"]),
                f"Expected Protective MBR error, got: {report['errors']}",
            )

    def test_fat32_limine_cfg_readback_and_canonical_terminology(self):
        """Reading back /EFI/BOOT/LIMINE.CFG confirms all 5 boot entries & canonical UI terms."""
        with tempfile.TemporaryDirectory() as td:
            img_path, _ = self._build_compact(Path(td), mib=64)
            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertTrue(report["ok"], f"Verification failed: {report['errors']}")

            cfg_text = report.get("limine_cfg_text", "")
            self.assertIn("# SexOS boot menu", cfg_text)
            for title in REQUIRED_BOOT_MENU_TITLES:
                self.assertIn(f":{title}", cfg_text)
            for term in CANONICAL_UI_TERMS:
                self.assertIn(term, cfg_text)
            self.assertEqual(find_banned_ui_terms(cfg_text), [])

    def test_fat32_bootx64_and_manifest_jsn_readback(self):
        """Reading back BOOTX64.EFI and MANIFEST.JSN from FAT32 ESP matches exact digests."""
        with tempfile.TemporaryDirectory() as td:
            img_path, build_info = self._build_compact(Path(td), mib=64)
            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertTrue(report["ok"], f"Verification failed: {report['errors']}")

            self.assertIn("/EFI/BOOT/BOOTX64.EFI", report["esp_files"])
            self.assertIn("/EFI/BOOT/LIMINE.CFG", report["esp_files"])
            self.assertIn("/EFI/BOOT/MANIFEST.JSN", report["esp_files"])
            self.assertEqual(
                report["esp_files"]["/EFI/BOOT/BOOTX64.EFI"],
                build_info["fat32"]["files"]["/EFI/BOOT/BOOTX64.EFI"],
            )
            self.assertEqual(
                report["esp_files"]["/EFI/BOOT/MANIFEST.JSN"],
                build_info["fat32"]["files"]["/EFI/BOOT/MANIFEST.JSN"],
            )

    def test_fat32_fat_divergence_detected(self):
        """Corrupting FAT2 so it diverges from FAT1 is caught by FAT32 verification."""
        with tempfile.TemporaryDirectory() as td:
            img_path, build_info = self._build_compact(Path(td), mib=64)
            esp = next(p for p in build_info["gpt"]["partitions"] if p["label"] == "SEXOS-ESP")
            fat_info = build_info["fat32"]
            fat2_offset = (
                esp["start_lba"] + fat_info["reserved_sectors"] + fat_info["fat_size_sectors"]
            ) * SECTOR_SIZE_BYTES
            with img_path.open("r+b") as fh:
                fh.seek(fat2_offset + 8)
                orig = fh.read(1)
                fh.seek(fat2_offset + 8)
                fh.write(bytes([orig[0] ^ 0x55]))

            report = verify_uefi_disk_image(img_path, repo_root=REPO_ROOT)
            self.assertFalse(report["ok"])
            self.assertTrue(
                any("FAT1 and FAT2 tables diverge" in err for err in report["errors"]),
                f"Expected FAT divergence error, got: {report['errors']}",
            )

    def test_cli_end_to_end_with_report(self):
        """CLI `--compact-test-mib 64 --verify --report-out` succeeds and writes report."""
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            img_path = td_path / "cli_test.img"
            report_path = td_path / "report.md"
            rc = cli_main(
                [
                    "--manifest",
                    str(MANIFEST_PATH),
                    "--compact-test-mib",
                    "64",
                    "--output",
                    str(img_path),
                    "--verify",
                    "--report-out",
                    str(report_path),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(report_path.is_file())
            md = report_path.read_text(encoding="utf-8")
            self.assertIn("Verification Status:** `PASS`", md)
            self.assertIn("SEXOS-ESP", md)
            self.assertIn("/EFI/BOOT/BOOTX64.EFI", md)


if __name__ == "__main__":
    unittest.main()
