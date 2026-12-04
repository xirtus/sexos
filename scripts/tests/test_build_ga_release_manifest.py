#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/build_ga_release_manifest.py."""

from __future__ import annotations

import copy
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = REPO_ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import build_ga_release_manifest as ga  # noqa: E402

CHECKED_IN_MANIFEST = REPO_ROOT / "docs" / "perf" / "SEXOS_1_0_GA_MANIFEST.json"


def _create_synthetic_repo(tmp_dir: Path) -> Path:
    """Create a minimal self-contained repository fixture with all core artifacts and count sources."""
    repo = tmp_dir / "repo"
    repo.mkdir(parents=True, exist_ok=True)

    # Copy the 10 core GA artifacts from the real repo so structure is realistic.
    for rel_path in ga.REQUIRED_ARTIFACT_PATHS:
        src = REPO_ROOT / rel_path
        dst = repo / rel_path
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)

    # Copy live-count source files.
    for rel_src in (
        "scripts/run_formal_proofs.py",
        ".github/workflows/assurance.yml",
        "fuzz/Cargo.toml",
        "docs/perf/trends.json",
    ):
        src = REPO_ROOT / rel_src
        dst = repo / rel_src
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)

    # Create a small deterministic fuzz/seeds directory with 3 seeded targets.
    for idx in range(3):
        seed_dir = repo / "fuzz" / "seeds" / f"fuzz_target_{idx}"
        seed_dir.mkdir(parents=True, exist_ok=True)
        (seed_dir / "seed_0.bin").write_bytes(b"SEXOS-SEED")

    return repo


class TestBuildGaReleaseManifest(unittest.TestCase):
    def test_deterministic_reproducibility(self) -> None:
        m1 = ga.build_manifest(REPO_ROOT)
        m2 = ga.build_manifest(REPO_ROOT)
        s1 = json.dumps(m1, indent=2, sort_keys=False)
        s2 = json.dumps(m2, indent=2, sort_keys=False)
        self.assertEqual(s1, s2)
        self.assertEqual(m1["manifest_sha256"], m2["manifest_sha256"])
        self.assertTrue(ga.SHA256_HEX_RE.match(m1["manifest_sha256"]))

    def test_checked_in_manifest_verify_pass(self) -> None:
        self.assertTrue(
            CHECKED_IN_MANIFEST.is_file(),
            f"Checked-in manifest missing: {CHECKED_IN_MANIFEST}",
        )
        loaded = json.loads(CHECKED_IN_MANIFEST.read_text(encoding="utf-8"))
        errors = ga.verify_manifest(
            loaded, repo_root=REPO_ROOT, verify_files=True, verify_counts=True
        )
        self.assertEqual(errors, [], f"Unexpected verification errors: {errors}")

        rebuilt = ga.build_manifest(REPO_ROOT)
        self.assertEqual(loaded["manifest_sha256"], rebuilt["manifest_sha256"])

    def test_cli_verify_only_pass(self) -> None:
        rc = ga.main(
            [
                "--repo-root",
                str(REPO_ROOT),
                "--verify-only",
                str(CHECKED_IN_MANIFEST),
            ]
        )
        self.assertEqual(rc, 0)

    def test_all_ten_core_artifacts_present_with_valid_sha256(self) -> None:
        manifest = ga.build_manifest(REPO_ROOT)
        self.assertEqual(manifest["artifact_count"], 10)
        paths = [a["path"] for a in manifest["artifacts"]]
        self.assertEqual(tuple(paths), ga.REQUIRED_ARTIFACT_PATHS)
        for entry in manifest["artifacts"]:
            self.assertTrue(
                ga.SHA256_HEX_RE.match(entry["sha256"]),
                f"Invalid sha256 for {entry['path']}: {entry['sha256']}",
            )
            self.assertGreater(entry["size_bytes"], 0)

    def test_live_counts_positive_and_consistent(self) -> None:
        manifest = ga.build_manifest(REPO_ROOT)
        counts = manifest["live_counts"]
        self.assertGreaterEqual(counts["budgeted_binaries"], 30)
        self.assertGreaterEqual(counts["formal_proof_suites"], 11)
        self.assertGreaterEqual(counts["ci_fuzz_bins"], 80)
        self.assertGreaterEqual(counts["fuzz_cargo_bins"], 100)
        self.assertGreaterEqual(counts["seeded_fuzz_targets"], 100)
        self.assertGreaterEqual(counts["wave_count"], 39)
        self.assertIsInstance(counts["latest_wave_id"], str)
        self.assertTrue(counts["latest_wave_id"])

    def test_detects_tampered_artifact_sha256_in_manifest(self) -> None:
        manifest = copy.deepcopy(ga.build_manifest(REPO_ROOT))
        # Flip the first hex character of the first artifact's sha256 and recompute manifest_sha256
        # to prove on-disk verification still catches the tampering.
        orig = manifest["artifacts"][0]["sha256"]
        flipped = ("0" if orig[0] != "0" else "1") + orig[1:]
        manifest["artifacts"][0]["sha256"] = flipped
        manifest["manifest_sha256"] = ga.compute_manifest_sha256(manifest)

        errors = ga.verify_manifest(manifest, repo_root=REPO_ROOT, verify_files=True)
        self.assertTrue(
            any("SHA-256 tampering detected" in err for err in errors),
            f"Expected tampering error, got: {errors}",
        )

    def test_detects_tampered_artifact_on_disk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _create_synthetic_repo(Path(tmp))
            out_path = repo / "docs" / "perf" / "SEXOS_1_0_GA_MANIFEST.json"
            self.assertEqual(
                ga.main(
                    [
                        "--repo-root",
                        str(repo),
                        "--json-out",
                        str(out_path),
                        "--verify",
                    ]
                ),
                0,
            )

            # Tamper with a single byte of docs/MIGRATION_GUIDE.md on disk.
            target = repo / "docs" / "MIGRATION_GUIDE.md"
            target.write_bytes(target.read_bytes() + b"\n")

            loaded = json.loads(out_path.read_text(encoding="utf-8"))
            errors = ga.verify_manifest(loaded, repo_root=repo, verify_files=True)
            self.assertTrue(
                any("SHA-256 tampering detected for docs/MIGRATION_GUIDE.md" in e for e in errors),
                f"Expected on-disk tampering error, got: {errors}",
            )
            self.assertEqual(
                ga.main(["--repo-root", str(repo), "--verify-only", str(out_path)]),
                1,
            )

    def test_detects_tampered_manifest_sha256(self) -> None:
        manifest = copy.deepcopy(ga.build_manifest(REPO_ROOT))
        manifest["manifest_sha256"] = "0" * 64
        errors = ga.verify_manifest(manifest, repo_root=REPO_ROOT, verify_files=True)
        self.assertTrue(
            any("manifest_sha256 mismatch" in err for err in errors),
            f"Expected manifest_sha256 mismatch, got: {errors}",
        )

    def test_detects_missing_artifact_on_disk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _create_synthetic_repo(Path(tmp))
            out_path = repo / "docs" / "perf" / "SEXOS_1_0_GA_MANIFEST.json"
            self.assertEqual(
                ga.main(
                    [
                        "--repo-root",
                        str(repo),
                        "--json-out",
                        str(out_path),
                        "--verify",
                    ]
                ),
                0,
            )

            (repo / "aarch64-sex.json").unlink()
            loaded = json.loads(out_path.read_text(encoding="utf-8"))
            errors = ga.verify_manifest(loaded, repo_root=repo, verify_files=True)
            self.assertTrue(
                any("Missing artifact on disk: aarch64-sex.json" in e for e in errors),
                f"Expected missing artifact error, got: {errors}",
            )
            self.assertEqual(
                ga.main(["--repo-root", str(repo), "--verify-only", str(out_path)]),
                1,
            )

    def test_detects_missing_artifact_during_build(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = _create_synthetic_repo(Path(tmp))
            (repo / "x86_64-sex.json").unlink()
            with self.assertRaises(FileNotFoundError):
                ga.build_manifest(repo)
            self.assertEqual(
                ga.main(["--repo-root", str(repo), "--verify"]),
                1,
            )

    def test_detects_live_counts_drift(self) -> None:
        manifest = copy.deepcopy(ga.build_manifest(REPO_ROOT))
        manifest["live_counts"]["formal_proof_suites"] += 1
        manifest["manifest_sha256"] = ga.compute_manifest_sha256(manifest)
        errors = ga.verify_manifest(
            manifest, repo_root=REPO_ROOT, verify_files=True, verify_counts=True
        )
        self.assertTrue(
            any("live_counts.formal_proof_suites mismatch" in e for e in errors),
            f"Expected live_counts mismatch error, got: {errors}",
        )

    def test_canonical_terminology_audit_and_banned_term_rejection(self) -> None:
        raw_manifest = CHECKED_IN_MANIFEST.read_text(encoding="utf-8")
        for term in ga.CANONICAL_UI_TERMS:
            self.assertIn(term, raw_manifest)
        self.assertEqual(ga.find_banned_ui_terms(raw_manifest), [])

        # Confirm verify_manifest rejects banned UI terms if introduced.
        mutated = copy.deepcopy(ga.build_manifest(REPO_ROOT))
        mutated["canonical_ui_lifecycle"]["summary"] = (
            "Avoid sudo or hotwire; use graft, prune, hotswap, Reboot."
        )
        mutated["manifest_sha256"] = ga.compute_manifest_sha256(mutated)
        errors = ga.verify_manifest(mutated, repo_root=REPO_ROOT, verify_files=True)
        self.assertTrue(
            any("Banned UI terms found in manifest" in e for e in errors),
            f"Expected banned UI term rejection, got: {errors}",
        )


if __name__ == "__main__":
    unittest.main()
