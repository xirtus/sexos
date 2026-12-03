#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/wave_readiness_audit.py."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import wave_readiness_audit as wra  # noqa: E402


SAMPLE_SCOREBOARD_PENDING = """# SexOS vs Linux — Standing KVM Performance Scoreboard (v2)

## Headline 8-Metric Scoreboard (SexOS vs Ubuntu Linux)

| # | Metric | Unit | Better | SexOS (KVM Med-of-3) | Linux (KVM Med-of-3) | KVM Ratio | Verified TCG Baseline | Status |
| :-: | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| 1 | Null syscall (1 core) | `cycles/call` | Lower | *pending KVM run* | *pending KVM run* | *pending KVM run* | 2 cycles/call | *pending KVM run* |
| 2 | IPC round-trip (1 core) | `cycles/trip` | Lower | *pending KVM run* | *pending KVM run* | *pending KVM run* | — | *pending KVM run* |

## Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)

| Component | Metric | Unit | Better | Measured (Wave 1/2) | Budget | Status | Speedup / Notes |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| `sexdisplay` | 1080p SIMD alpha-over frame time | `ms` | Lower | **0.51** ms | <= 4.0 ms | PASS | 2.56x |
| `sex-vt` | sex-vt 160x48 full-frame render | `ms` | Lower | **1.52** ms | <= 8.0 ms | PASS | fast |
"""

SAMPLE_SCOREBOARD_GREEN = """# SexOS vs Linux — Standing KVM Performance Scoreboard (v2)

## Headline 8-Metric Scoreboard (SexOS vs Ubuntu Linux)

| # | Metric | Unit | Better | SexOS (KVM Med-of-3) | Linux (KVM Med-of-3) | KVM Ratio | Verified TCG Baseline | Status |
| :-: | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| 1 | Null syscall (1 core) | `cycles/call` | Lower | 140 | 180 | 0.78x | 2 cycles/call | **FASTER** |

## Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)

| Component | Metric | Unit | Better | Measured (Wave 1/2) | Budget | Status | Speedup / Notes |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| `sexdisplay` | 1080p SIMD alpha-over frame time | `ms` | Lower | **0.51** ms | <= 4.0 ms | PASS | 2.56x |
"""

SAMPLE_SCOREBOARD_FAIL = """# SexOS vs Linux — Standing KVM Performance Scoreboard (v2)

## Headline 8-Metric Scoreboard (SexOS vs Ubuntu Linux)

| # | Metric | Unit | Better | SexOS (KVM Med-of-3) | Linux (KVM Med-of-3) | KVM Ratio | Verified TCG Baseline | Status |
| :-: | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| 1 | Null syscall (1 core) | `cycles/call` | Lower | 300 | 180 | 1.67x | 2 cycles/call | REGRESSION |

## Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)

| Component | Metric | Unit | Better | Measured (Wave 1/2) | Budget | Status | Speedup / Notes |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| `sexdisplay` | 1080p SIMD alpha-over frame time | `ms` | Lower | **9.50** ms | <= 4.0 ms | OVER_BUDGET | slow |
"""


def _write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def _make_synthetic_repo(root: Path, *, kernel_lines: int = 50, kernel_budget: int = 100, scoreboard: str = SAMPLE_SCOREBOARD_GREEN) -> None:
    # 1. Kernel guardrails + kernel/src
    _write(
        root / "scripts/tests/test_kernel_design_guardrails.py",
        f"KERNEL_LINE_BUDGET = {kernel_budget:,}".replace(",", "_") + "\n",
    )
    rs_body = "\n".join(f"fn f{i}() {{}}" for i in range(kernel_lines)) + "\n\n"
    _write(root / "kernel/src/main.rs", rs_body)

    # 2. Scoreboard
    _write(root / "docs/perf/SCOREBOARD.md", scoreboard)

    # 3. Binary budgets
    budgets = {
        "schema_version": 1,
        "default_regression_threshold_pct": 5.0,
        "binaries": {
            "sex-kernel": {
                "category": "kernel",
                "paths": ["target/release/sex-kernel"],
                "max_text_bytes": 1024,
                "max_total_bytes": 4096,
                "baseline_total_bytes": 2048,
            },
            "sexdisplay": {
                "category": "server",
                "paths": ["target/release/sexdisplay"],
                "max_total_bytes": 8192,
            },
            "jot": {
                "category": "app",
                "paths": ["target/release/jot"],
                "max_total_bytes": 8192,
            },
        },
    }
    _write(root / "docs/perf/binary_budgets.json", json.dumps(budgets, indent=2))
    _write(root / "target/release/sex-kernel", "stub-elf")

    # 4. Fuzz inventory
    _write(
        root / "fuzz/Cargo.toml",
        '[package]\nname = "sexos-fuzz"\nversion = "0.1.0"\n\n'
        '[[bin]]\nname = "fuzz_alpha"\npath = "fuzz_targets/fuzz_alpha.rs"\n\n'
        '[[bin]]\nname = "fuzz_beta"\npath = "fuzz_targets/fuzz_beta.rs"\n',
    )
    _write(root / "fuzz/fuzz_targets/fuzz_alpha.rs", "fn main() {}\n")
    _write(root / "fuzz/fuzz_targets/fuzz_beta.rs", "fn main() {}\n")
    _write(root / "fuzz/seeds/fuzz_alpha/seed1.bin", "hello")
    _write(root / "fuzz/seeds/fuzz_beta/seed1.bin", "world!")

    # 5. Handoff ledger
    _write(
        root / "docs/handoff/ledger/2026-12-02-l1-kernel.md",
        "# 2026-12-02 Wave 1 Lane 1 — Kernel\n\n- **Branch**: `next-wave/l1`\n",
    )
    _write(
        root / "docs/handoff/ledger/2026-12-02-w2-l9-perf.md",
        "# 2026-12-02 Wave 2 Lane 9 — Perf Budgets\n\n- **Branch**: `next-wave/w2-l9`\n",
    )
    _write(
        root / "docs/handoff/ledger/2026-12-02-w3-l9-readiness.md",
        "# 2026-12-02 Wave 3 Lane 9 — Readiness\n\n- **Branch**: `next-wave/w3-l9`\n",
    )

    # 6. Core test files (synthetic passing tests)
    pass_test = "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n"
    for mod in wra.CORE_TEST_MODULES:
        if mod == "scripts/tests/test_kernel_design_guardrails.py":
            _write(
                root / mod,
                f"import unittest\nKERNEL_LINE_BUDGET = {kernel_budget}\n"
                "class T(unittest.TestCase):\n    def test_ok(self): self.assertTrue(True)\n",
            )
        else:
            _write(root / mod, pass_test)


class RollupStatusTests(unittest.TestCase):
    def test_rollup_rules(self):
        self.assertEqual(wra.rollup_status(["green", "green", "skipped"]), "green")
        self.assertEqual(wra.rollup_status(["green", "warn", "skipped"]), "warn")
        self.assertEqual(wra.rollup_status(["green", "warn", "fail"]), "fail")
        self.assertEqual(wra.rollup_status(["fail"]), "fail")
        self.assertEqual(wra.rollup_status(["skipped"]), "warn")
        self.assertEqual(wra.rollup_status([]), "warn")


class KernelBudgetAuditTests(unittest.TestCase):
    def test_green_warn_and_fail_thresholds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root, kernel_lines=80, kernel_budget=100)
            res = wra.audit_kernel_lines(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["non_blank_lines"], 80)
            self.assertEqual(res["budget"], 100)
            self.assertEqual(res["headroom_lines"], 20)
            self.assertEqual(res["rust_file_count"], 1)

            # Tight headroom (>=95% -> warn)
            _make_synthetic_repo(root, kernel_lines=96, kernel_budget=100)
            res_warn = wra.audit_kernel_lines(root)
            self.assertEqual(res_warn["status"], "warn")
            self.assertEqual(res_warn["headroom_lines"], 4)

            # Over budget -> fail
            _make_synthetic_repo(root, kernel_lines=105, kernel_budget=100)
            res_fail = wra.audit_kernel_lines(root)
            self.assertEqual(res_fail["status"], "fail")
            self.assertEqual(res_fail["headroom_lines"], -5)

    def test_missing_kernel_dir_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            res = wra.audit_kernel_lines(Path(tmp))
            self.assertEqual(res["status"], "fail")
            self.assertIsNone(res["budget"])


class ScoreboardAuditTests(unittest.TestCase):
    def test_pending_green_and_fail_scoreboards(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write(root / "docs/perf/SCOREBOARD.md", SAMPLE_SCOREBOARD_PENDING)
            pending = wra.audit_scoreboard(root)
            self.assertEqual(pending["status"], "warn")
            self.assertEqual(pending["kvm_headline"]["total"], 2)
            self.assertEqual(pending["kvm_headline"]["pending"], 2)
            self.assertEqual(pending["kvm_headline"]["tcg_baselines"], 1)
            self.assertEqual(pending["desktop_ui"]["passed"], 2)
            self.assertEqual(pending["desktop_ui"]["failed"], 0)

            _write(root / "docs/perf/SCOREBOARD.md", SAMPLE_SCOREBOARD_GREEN)
            green = wra.audit_scoreboard(root)
            self.assertEqual(green["status"], "green")
            self.assertEqual(green["kvm_headline"]["measured"], 1)
            self.assertEqual(green["desktop_ui"]["passed"], 1)

            _write(root / "docs/perf/SCOREBOARD.md", SAMPLE_SCOREBOARD_FAIL)
            failed = wra.audit_scoreboard(root)
            self.assertEqual(failed["status"], "fail")
            self.assertEqual(failed["kvm_headline"]["regressions"], 1)
            self.assertEqual(failed["desktop_ui"]["failed"], 1)


class BinaryBudgetsAuditTests(unittest.TestCase):
    def test_coverage_and_warn_fail_cases(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root)
            res = wra.audit_binary_budgets(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["total_binaries"], 3)
            self.assertEqual(res["by_category"], {"app": 1, "kernel": 1, "server": 1})
            self.assertEqual(res["with_baseline_count"], 1)
            self.assertEqual(res["built_on_disk_count"], 1)

            # Missing category -> warn
            _write(
                root / "docs/perf/binary_budgets.json",
                json.dumps({"schema_version": 1, "binaries": {"sex-kernel": {"category": "kernel", "baseline_total_bytes": 100}}}),
            )
            res_warn = wra.audit_binary_budgets(root)
            self.assertEqual(res_warn["status"], "warn")
            self.assertIn("server", res_warn["missing_categories"])

            # Invalid JSON -> fail
            _write(root / "docs/perf/binary_budgets.json", "{not-json")
            res_fail = wra.audit_binary_budgets(root)
            self.assertEqual(res_fail["status"], "fail")


class FuzzInventoryAuditTests(unittest.TestCase):
    def test_seeded_unseeded_orphan_and_missing_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root)
            _write(root / "fuzz/seeds/orphan_dir/s.bin", "x")
            res = wra.audit_fuzz_inventory(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["target_count"], 2)
            self.assertEqual(res["seeded_target_count"], 2)
            self.assertEqual(res["total_seed_files"], 2)
            self.assertEqual(res["total_seed_bytes"], 11)
            self.assertEqual(res["orphan_seed_dirs"], ["orphan_dir"])

            # Remove seed -> warn
            (root / "fuzz/seeds/fuzz_beta/seed1.bin").unlink()
            res_warn = wra.audit_fuzz_inventory(root)
            self.assertEqual(res_warn["status"], "warn")
            self.assertEqual(res_warn["unseeded_targets"], ["fuzz_beta"])

            # Remove target source -> fail
            (root / "fuzz/fuzz_targets/fuzz_alpha.rs").unlink()
            res_fail = wra.audit_fuzz_inventory(root)
            self.assertEqual(res_fail["status"], "fail")
            self.assertEqual(res_fail["missing_source_targets"], ["fuzz_alpha"])


class HandoffLedgerAuditTests(unittest.TestCase):
    def test_wave_classification_and_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root)
            res = wra.audit_handoff_ledger(root)
            self.assertEqual(res["status"], "green")
            self.assertEqual(res["recent_count"], 3)
            self.assertEqual(res["waves"], {"wave1": 1, "wave2": 1, "wave3": 1})
            self.assertEqual(res["milestones"][0]["branch"], "`next-wave/l1`")

            # Prefix with no matches -> warn
            res_warn = wra.audit_handoff_ledger(root, ledger_prefix="2099-01-01-")
            self.assertEqual(res_warn["status"], "warn")
            self.assertEqual(res_warn["recent_count"], 0)


class CoreTestsAndCLITests(unittest.TestCase):
    def test_core_tests_skipped_pass_and_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root)

            skipped = wra.audit_core_tests(root, run_tests=False)
            self.assertEqual(skipped["status"], "skipped")
            self.assertFalse(skipped["executed"])

            passed = wra.audit_core_tests(root, run_tests=True)
            self.assertEqual(passed["status"], "green")
            self.assertEqual(passed["suites_passed"], len(wra.CORE_TEST_MODULES))
            self.assertEqual(passed["total_tests_run"], len(wra.CORE_TEST_MODULES))

            # Break one test -> fail
            _write(
                root / "scripts/tests/test_scoreboard.py",
                "import unittest\nclass T(unittest.TestCase):\n    def test_bad(self): self.fail('boom')\n",
            )
            failed = wra.audit_core_tests(root, run_tests=True)
            self.assertEqual(failed["status"], "fail")
            self.assertEqual(failed["suites_failed"], 1)

    def test_json_schema_markdown_and_cli_exit_codes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _make_synthetic_repo(root, kernel_lines=50, kernel_budget=100, scoreboard=SAMPLE_SCOREBOARD_GREEN)
            json_out = root / "out/readiness.json"
            md_out = root / "out/RELEASE_READINESS.md"

            rc = wra.main(
                [
                    "--root",
                    str(root),
                    "--run-tests",
                    "--json-out",
                    str(json_out),
                    "--markdown-out",
                    str(md_out),
                    "--strict",
                ]
            )
            self.assertEqual(rc, 0)
            payload = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(payload["schema_version"], 1)
            self.assertEqual(payload["overall_status"], "green")
            self.assertEqual(
                set(payload["sections"].keys()),
                {
                    "kernel_line_budget",
                    "scoreboard",
                    "binary_budgets",
                    "fuzz_inventory",
                    "handoff_ledger",
                    "core_tests",
                },
            )
            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("# SexOS Unified Release Readiness Dashboard", md_text)
            self.assertIn("Overall Status: **GREEN**", md_text)
            self.assertIn("## 1. Kernel Line Budget", md_text)
            self.assertIn("## 6. Core Guardrail & Recovery Tests", md_text)

            # Switch scoreboard to pending -> warn -> exit 0 without --strict, 1 with --strict
            _write(root / "docs/perf/SCOREBOARD.md", SAMPLE_SCOREBOARD_PENDING)
            self.assertEqual(wra.main(["--root", str(root), "--json-out", str(json_out)]), 0)
            self.assertEqual(wra.main(["--root", str(root), "--json-out", str(json_out), "--strict"]), 1)

            # Switch scoreboard to fail -> exit 1 even without --strict
            _write(root / "docs/perf/SCOREBOARD.md", SAMPLE_SCOREBOARD_FAIL)
            self.assertEqual(wra.main(["--root", str(root), "--json-out", str(json_out)]), 1)


if __name__ == "__main__":
    unittest.main()
