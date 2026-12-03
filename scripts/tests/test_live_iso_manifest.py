# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the SexOS 1.0 UEFI Live-ISO manifest generator and verifier."""

from __future__ import annotations

import copy
import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import build_live_iso_manifest as iso  # noqa: E402

CHECKED_IN_MANIFEST = ROOT / "docs" / "perf" / "LIVE_ISO_MANIFEST.json"
CHECKED_IN_MARKDOWN = ROOT / "docs" / "perf" / "LIVE_ISO_PIPELINE.md"


class LiveIsoManifestTests(unittest.TestCase):
    def setUp(self) -> None:
        self.manifest = iso.build_manifest(repo_root=ROOT)

    def _rehash(self, manifest: dict) -> dict:
        manifest["manifest_sha256"] = iso.canonical_manifest_digest(manifest)
        return manifest

    def test_lba_alignment_and_non_overlap_validation(self) -> None:
        """Generated GPT table must be 1 MiB aligned with unique UUIDs and zero overlaps."""
        errors = iso.verify_manifest(self.manifest, repo_root=ROOT, verify_files=True)
        self.assertEqual(errors, [], f"unexpected verification errors: {errors}")

        parts = self.manifest["gpt"]["partitions"]
        self.assertEqual(len(parts), 5)
        self.assertEqual([p["label"] for p in parts], list(iso.REQUIRED_PARTITION_LABELS))

        uuids = [p["uuid"] for p in parts]
        self.assertEqual(len(uuids), len(set(uuids)), "partition UUIDs must be unique")

        prev_end = self.manifest["gpt"]["first_usable_lba"] - 1
        for p in parts:
            self.assertEqual(p["start_lba"] % iso.ALIGNMENT_SECTORS, 0)
            self.assertEqual(p["sector_count"] % iso.ALIGNMENT_SECTORS, 0)
            self.assertEqual(p["end_lba"], p["start_lba"] + p["sector_count"] - 1)
            self.assertGreater(p["start_lba"], prev_end)
            prev_end = p["end_lba"]

        # Unaligned start_lba must be rejected.
        unaligned = copy.deepcopy(self.manifest)
        unaligned["gpt"]["partitions"][0]["start_lba"] += 1
        unaligned["gpt"]["partitions"][0]["end_lba"] += 1
        self._rehash(unaligned)
        errs = iso.verify_manifest(unaligned, repo_root=ROOT, verify_files=False)
        self.assertTrue(
            any("not 1 MiB" in e for e in errs),
            f"expected 1 MiB alignment error, got: {errs}",
        )

    def test_corrupted_overlap_rejection(self) -> None:
        """Overlapping LBA ranges between partitions must be strictly rejected."""
        corrupted = copy.deepcopy(self.manifest)
        slot_a = corrupted["gpt"]["partitions"][1]
        slot_b = corrupted["gpt"]["partitions"][2]
        # Shift Slot B backwards by 1 MiB so it overlaps the tail of Slot A while staying aligned.
        slot_b["start_lba"] = slot_a["end_lba"] + 1 - iso.ALIGNMENT_SECTORS
        slot_b["end_lba"] = slot_b["start_lba"] + slot_b["sector_count"] - 1
        self._rehash(corrupted)

        errs = iso.verify_manifest(corrupted, repo_root=ROOT, verify_files=False)
        self.assertTrue(
            any("Overlapping LBA ranges" in e for e in errs),
            f"expected LBA overlap error, got: {errs}",
        )

    def test_mismatched_ab_slot_size_rejection(self) -> None:
        """Mismatched SEXOS-SLOT-A and SEXOS-SLOT-B sizes must be rejected."""
        mismatched = copy.deepcopy(self.manifest)
        slot_b = mismatched["gpt"]["partitions"][2]
        # Shrink Slot B by 1 GiB (keeps alignment and non-overlap, breaks A/B parity).
        delta_mib = 1024
        delta_sectors = delta_mib * iso.ALIGNMENT_SECTORS
        slot_b["size_mib"] -= delta_mib
        slot_b["sector_count"] -= delta_sectors
        slot_b["size_bytes"] = slot_b["sector_count"] * iso.SECTOR_SIZE_BYTES
        slot_b["end_lba"] = slot_b["start_lba"] + slot_b["sector_count"] - 1
        self._rehash(mismatched)

        errs = iso.verify_manifest(mismatched, repo_root=ROOT, verify_files=False)
        self.assertTrue(
            any("A/B slot parity mismatch" in e for e in errs),
            f"expected A/B slot parity error, got: {errs}",
        )

    def test_deterministic_reproducibility_across_runs(self) -> None:
        """Repeated runs must produce byte-for-byte identical JSON, Markdown, and SHA-256."""
        m1 = iso.build_manifest(repo_root=ROOT)
        m2 = iso.build_manifest(repo_root=ROOT)

        j1 = json.dumps(m1, indent=2, sort_keys=False)
        j2 = json.dumps(m2, indent=2, sort_keys=False)
        self.assertEqual(j1, j2)
        self.assertEqual(m1["manifest_sha256"], m2["manifest_sha256"])

        md1 = iso.render_markdown(m1)
        md2 = iso.render_markdown(m2)
        self.assertEqual(md1, md2)

    def test_banned_term_rejection(self) -> None:
        """Any forbidden UI term (sudo, uid 0, hotwire, inject) must fail verification."""
        for forbidden in ("sudo", "uid 0", "hotwire", "inject"):
            with self.subTest(forbidden=forbidden):
                tainted = copy.deepcopy(self.manifest)
                tainted["uefi_boot_menu"]["entries"][0]["description"] = (
                    f"Use {forbidden} to boot recovery"
                )
                self._rehash(tainted)
                errs = iso.verify_manifest(tainted, repo_root=ROOT, verify_files=False)
                self.assertTrue(
                    any("Banned UI term" in e for e in errs),
                    f"expected banned term rejection for {forbidden!r}, got: {errs}",
                )

    def test_tampered_checksum_rejection(self) -> None:
        """Tampering with manifest fields without updating manifest_sha256 must fail."""
        tampered = copy.deepcopy(self.manifest)
        tampered["uefi_boot_menu"]["timeout_seconds"] = 99
        errs = iso.verify_manifest(tampered, repo_root=ROOT, verify_files=False)
        self.assertTrue(
            any("manifest_sha256 mismatch" in e for e in errs),
            f"expected manifest_sha256 mismatch, got: {errs}",
        )

    def test_checked_in_live_manifest_and_markdown_verification(self) -> None:
        """Checked-in docs/perf/LIVE_ISO_MANIFEST.json and LIVE_ISO_PIPELINE.md must verify cleanly."""
        self.assertTrue(CHECKED_IN_MANIFEST.is_file(), f"missing {CHECKED_IN_MANIFEST}")
        self.assertTrue(CHECKED_IN_MARKDOWN.is_file(), f"missing {CHECKED_IN_MARKDOWN}")

        disk_manifest = json.loads(CHECKED_IN_MANIFEST.read_text(encoding="utf-8"))
        errors = iso.verify_manifest(disk_manifest, repo_root=ROOT, verify_files=True)
        self.assertEqual(errors, [], f"checked-in manifest failed verification: {errors}")

        # Checked-in JSON and Markdown must match freshly generated output byte-for-byte.
        self.assertEqual(disk_manifest, self.manifest)
        disk_md = CHECKED_IN_MARKDOWN.read_text(encoding="utf-8")
        self.assertEqual(disk_md, iso.render_markdown(self.manifest))
        self.assertEqual(iso.find_banned_ui_terms(disk_md), [])

        # Verify CLI --verify-only path returns exit code 0.
        rc = iso.main(["--repo-root", str(ROOT), "--verify-only", str(CHECKED_IN_MANIFEST)])
        self.assertEqual(rc, 0)


if __name__ == "__main__":
    unittest.main()
