#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Wave 39 SexOS 1.0 GA Release Sign-Off Gate Suite.

Fast (<1s) unittest suite enforcing SexOS 1.0 General Availability (GA)
Release Sign-Off invariants on the live repository:
  1. Live `EFFICIENCY_REPORT` audit (`scripts/resource_efficiency_audit.py`) is
     3/3 ALL-GREEN with >= 30 `SharedFontPool` clients, 0 direct font embeds,
     0 `sex-font` consumers, 0 server monoliths > 5,000 lines, and
     `Kernel=GREEN` within budget.
  2. `aarch64-sex.json` target specification exists and is valid JSON with
     `arch == "aarch64"` and `panic-strategy == "abort"`.
  3. All 4 `crates/sex-arch-aarch64/src/{paging_mmu,gicv3_timer,virtio_mmio,dtb_boot}.rs`
     HAL modules plus `crates/sex-arch-aarch64/src/lib.rs` exist on disk,
     are wired in `lib.rs`, and strictly enforce `#![forbid(unsafe_code)]` with
     zero `unsafe` constructs.
  4. Release engineering scripts (`scripts/build_uefi_disk_image.py`,
     `scripts/verify_boot_telemetry.py`, `scripts/qemu_boot_matrix.py`,
     `scripts/record_elf_baselines.py`) all exist on disk and are non-empty.
  5. CI fuzzing assurance (`.github/workflows/assurance.yml` + `fuzz/`) has
     >= 83 CI fuzz bins and 100% seeded targets (`seeded == total`).
  6. Formal proof runner (`scripts/run_formal_proofs.py`) registers >= 11
     formal proof suites with unique IDs and existing non-empty proof sources
     (tolerant of 11 before Wave 39 L2 merges and 12+ after).
"""
from __future__ import annotations

import json
import re
import sys
import unittest
from pathlib import Path
from typing import Any, Dict, List, Tuple

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import competitive_matrix as cm  # noqa: E402
import resource_efficiency_audit as efficiency_audit  # noqa: E402
import run_formal_proofs as formal_proofs  # noqa: E402

MIN_SHARED_FONT_POOL_CLIENTS = 30
MIN_CI_FUZZ_BIN_COUNT = 83
MIN_FORMAL_PROOF_SUITES = 11

AARCH64_TARGET_SPEC = "aarch64-sex.json"
AARCH64_HAL_LIB = "crates/sex-arch-aarch64/src/lib.rs"
AARCH64_HAL_MODULES: Tuple[str, ...] = (
    "paging_mmu",
    "gicv3_timer",
    "virtio_mmio",
    "dtb_boot",
)
AARCH64_HAL_FILES: Tuple[str, ...] = (
    AARCH64_HAL_LIB,
    "crates/sex-arch-aarch64/src/paging_mmu.rs",
    "crates/sex-arch-aarch64/src/gicv3_timer.rs",
    "crates/sex-arch-aarch64/src/virtio_mmio.rs",
    "crates/sex-arch-aarch64/src/dtb_boot.rs",
)

RELEASE_ENGINEERING_SCRIPTS: Tuple[str, ...] = (
    "scripts/build_uefi_disk_image.py",
    "scripts/verify_boot_telemetry.py",
    "scripts/qemu_boot_matrix.py",
    "scripts/record_elf_baselines.py",
)

FORBID_UNSAFE_RE = re.compile(r"^\s*#!\[forbid\(\s*unsafe_code\s*\)\]", re.M)
UNSAFE_CONSTRUCT_RE = re.compile(r"\bunsafe\s*(?:\{|fn\b|impl\b|trait\b)")


def check_forbid_unsafe_code(source_text: str) -> Tuple[bool, List[str]]:
    """Verify `#![forbid(unsafe_code)]` is present as real code and no `unsafe` constructs appear."""
    code_lines = [
        line for line in source_text.splitlines() if not line.lstrip().startswith("//")
    ]
    code_only = "\n".join(code_lines)

    errors: List[str] = []
    if not FORBID_UNSAFE_RE.search(code_only):
        errors.append("missing `#![forbid(unsafe_code)]` crate/module attribute")

    match = UNSAFE_CONSTRUCT_RE.search(code_only)
    if match:
        errors.append(f"found forbidden unsafe construct: {match.group(0)!r}")

    return (len(errors) == 0, errors)


def validate_aarch64_target_spec(raw_text: str) -> Tuple[bool, List[str], Dict[str, Any]]:
    """Validate an `aarch64-sex.json` rustc target specification."""
    try:
        data = json.loads(raw_text)
    except json.JSONDecodeError as exc:
        return (False, [f"invalid JSON: {exc}"], {})

    if not isinstance(data, dict):
        return (False, [f"expected JSON object, got {type(data).__name__}"], {})

    errors: List[str] = []
    if data.get("arch") != "aarch64":
        errors.append(f"expected arch == 'aarch64', got {data.get('arch')!r}")
    if data.get("panic-strategy") != "abort":
        errors.append(
            f"expected panic-strategy == 'abort', got {data.get('panic-strategy')!r}"
        )

    return (len(errors) == 0, errors, data)


class TestWave39GaReleaseGate(unittest.TestCase):
    def test_efficiency_report_live_audit_all_green(self) -> None:
        """Live EFFICIENCY_REPORT audit must be 3/3 ALL-GREEN with >=30 SharedFontPool clients, 0 direct embeds, 0 sex-font consumers, 0 monoliths, and Kernel=GREEN."""
        report = efficiency_audit.run_audit(ROOT)
        self.assertEqual(
            report["overall_status"],
            "green",
            f"Expected EFFICIENCY_REPORT overall_status == 'green', got {report['overall_status']!r}",
        )

        monoliths = report["sections"]["server_monoliths"]
        self.assertEqual(monoliths["status"], "green", "Monoliths section must be GREEN")
        self.assertEqual(
            monoliths["totals"]["monolith_count"],
            0,
            f"Expected 0 monoliths > 5,000 lines, got {monoliths['totals']['monolith_count']}",
        )
        self.assertEqual(
            monoliths["totals"]["watchlist_count"],
            0,
            f"Expected 0 server watchlist files, got {monoliths['totals']['watchlist_count']}",
        )

        kernel_zc = report["sections"]["kernel_and_zero_copy"]
        self.assertEqual(kernel_zc["status"], "green", "Kernel section must be GREEN")
        self.assertEqual(
            kernel_zc["kernel"]["status"],
            "green",
            f"Kernel status must be GREEN, got {kernel_zc['kernel']['status']!r}",
        )
        self.assertLessEqual(
            kernel_zc["kernel"]["non_blank_lines"],
            kernel_zc["kernel"]["budget"],
            "Kernel non-blank lines exceeded guardrail budget",
        )

        fonts = report["sections"]["static_font_assets"]
        self.assertEqual(fonts["status"], "green", "Fonts section must be GREEN")
        self.assertGreaterEqual(
            len(fonts["shared_font_pool_clients"]),
            MIN_SHARED_FONT_POOL_CLIENTS,
            f"Expected >= {MIN_SHARED_FONT_POOL_CLIENTS} SharedFontPool clients, "
            f"got {len(fonts['shared_font_pool_clients'])}",
        )
        self.assertEqual(
            len(fonts["direct_font_embeds"]),
            0,
            f"Expected 0 direct font embeds, found: {fonts['direct_font_embeds']}",
        )
        self.assertEqual(
            len(fonts["sex_font_consumers"]),
            0,
            f"Expected 0 sex-font consumers, found: {fonts['sex_font_consumers']}",
        )

    def test_aarch64_target_spec_valid(self) -> None:
        """aarch64-sex.json must exist and be valid JSON with arch=='aarch64' and panic-strategy=='abort'."""
        spec_path = ROOT / AARCH64_TARGET_SPEC
        self.assertTrue(spec_path.is_file(), f"Missing target spec: {AARCH64_TARGET_SPEC}")

        ok, errors, data = validate_aarch64_target_spec(spec_path.read_text(encoding="utf-8"))
        self.assertTrue(ok, f"Invalid {AARCH64_TARGET_SPEC}: {errors}")
        self.assertEqual(data.get("arch"), "aarch64")
        self.assertEqual(data.get("panic-strategy"), "abort")

    def test_aarch64_hal_modules_exist_wired_and_forbid_unsafe(self) -> None:
        """All 4 sex-arch-aarch64 HAL modules + lib.rs must exist, be wired, and enforce #![forbid(unsafe_code)]."""
        self.assertEqual(len(AARCH64_HAL_FILES), 5)

        lib_path = ROOT / AARCH64_HAL_LIB
        self.assertTrue(lib_path.is_file(), f"Missing {AARCH64_HAL_LIB}")
        lib_text = lib_path.read_text(encoding="utf-8")

        for mod_name in AARCH64_HAL_MODULES:
            mod_decl_re = re.compile(
                rf"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+{re.escape(mod_name)}\s*;", re.M
            )
            self.assertRegex(
                lib_text,
                mod_decl_re,
                f"Module {mod_name!r} is not declared in {AARCH64_HAL_LIB}",
            )

        failures: List[str] = []
        for rel in AARCH64_HAL_FILES:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"Missing aarch64 HAL file: {rel}")
            self.assertGreater(path.stat().st_size, 0, f"Empty aarch64 HAL file: {rel}")
            ok, errs = check_forbid_unsafe_code(path.read_text(encoding="utf-8"))
            if not ok:
                failures.extend(f"{rel}: {err}" for err in errs)

        self.assertEqual(
            failures,
            [],
            "sex-arch-aarch64 unsafe-code violations:\n" + "\n".join(failures),
        )

    def test_release_engineering_scripts_exist(self) -> None:
        """All 4 SexOS 1.0 GA release engineering scripts must exist on disk and be non-empty."""
        self.assertEqual(len(RELEASE_ENGINEERING_SCRIPTS), 4)
        for rel in RELEASE_ENGINEERING_SCRIPTS:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"Missing release engineering script: {rel}")
            self.assertGreater(path.stat().st_size, 0, f"Empty release engineering script: {rel}")

    def test_ci_fuzzing_assurance_bins_and_full_seed_coverage(self) -> None:
        """CI fuzzing assurance must have >= 83 CI fuzz bins and 100% seeded targets."""
        assurance_yml = ROOT / ".github" / "workflows" / "assurance.yml"
        self.assertTrue(assurance_yml.is_file(), "Missing .github/workflows/assurance.yml")

        ci_bins = cm._parse_ci_fuzz_bins(assurance_yml.read_text(encoding="utf-8"))
        self.assertGreaterEqual(
            len(ci_bins),
            MIN_CI_FUZZ_BIN_COUNT,
            f"Expected >= {MIN_CI_FUZZ_BIN_COUNT} CI fuzz bins, got {len(ci_bins)}",
        )

        total_fuzz_targets, seeded_fuzz_targets, total_seeds = cm._scan_fuzz_corpus(ROOT)
        self.assertGreaterEqual(
            total_fuzz_targets,
            MIN_CI_FUZZ_BIN_COUNT,
            f"Expected >= {MIN_CI_FUZZ_BIN_COUNT} total fuzz targets, got {total_fuzz_targets}",
        )
        self.assertEqual(
            seeded_fuzz_targets,
            total_fuzz_targets,
            f"Expected 100% seeded fuzz targets ({seeded_fuzz_targets}/{total_fuzz_targets})",
        )
        self.assertGreater(total_seeds, 0, "Expected non-empty fuzz seed corpus")

    def test_formal_proof_runner_registers_at_least_11_suites(self) -> None:
        """Formal proof runner must register >= 11 formal proof suites with unique IDs and existing sources."""
        suites = formal_proofs.FORMAL_SUITES
        self.assertGreaterEqual(
            len(suites),
            MIN_FORMAL_PROOF_SUITES,
            f"Expected >= {MIN_FORMAL_PROOF_SUITES} registered formal proof suites, got {len(suites)}",
        )

        suite_ids = [s.suite_id for s in suites]
        self.assertEqual(
            len(suite_ids),
            len(set(suite_ids)),
            f"Duplicate formal proof suite IDs detected: {suite_ids}",
        )

        for suite in suites:
            self.assertIn(
                suite.runner,
                ("rustc", "cargo"),
                f"Formal suite {suite.suite_id!r} has invalid runner {suite.runner!r}",
            )
            src_path = ROOT / suite.source_path
            self.assertTrue(
                src_path.is_file(),
                f"Formal suite {suite.suite_id!r} missing source file: {suite.source_path}",
            )
            self.assertGreater(
                src_path.stat().st_size,
                0,
                f"Formal suite {suite.suite_id!r} has empty source file: {suite.source_path}",
            )

    def test_helper_validators_reject_regressions(self) -> None:
        """Self-check: target-spec and unsafe-code validators catch regressions."""
        ok_spec, errs_spec, _ = validate_aarch64_target_spec(
            json.dumps({"arch": "aarch64", "panic-strategy": "abort"})
        )
        self.assertTrue(ok_spec)
        self.assertEqual(errs_spec, [])

        ok_bad_json, errs_bad_json, _ = validate_aarch64_target_spec("{not-json")
        self.assertFalse(ok_bad_json)
        self.assertTrue(any("invalid JSON" in e for e in errs_bad_json))

        ok_wrong_arch, errs_wrong_arch, _ = validate_aarch64_target_spec(
            json.dumps({"arch": "x86_64", "panic-strategy": "unwind"})
        )
        self.assertFalse(ok_wrong_arch)
        self.assertEqual(len(errs_wrong_arch), 2)

        ok_clean, errs_clean = check_forbid_unsafe_code(
            "// #![forbid(unsafe_code)] in comment\n#![forbid(unsafe_code)]\npub fn safe() -> u32 { 1 }\n"
        )
        self.assertTrue(ok_clean)
        self.assertEqual(errs_clean, [])

        ok_comment_only, errs_comment_only = check_forbid_unsafe_code(
            "//! #![forbid(unsafe_code)]\npub fn missing_attr() -> u32 { 1 }\n"
        )
        self.assertFalse(ok_comment_only)
        self.assertTrue(any("forbid(unsafe_code)" in e for e in errs_comment_only))

        ok_unsafe, errs_unsafe = check_forbid_unsafe_code(
            "#![forbid(unsafe_code)]\npub fn bad() { unsafe { core::hint::unreachable_unchecked() } }\n"
        )
        self.assertFalse(ok_unsafe)
        self.assertTrue(any("unsafe" in e for e in errs_unsafe))


if __name__ == "__main__":
    unittest.main()
