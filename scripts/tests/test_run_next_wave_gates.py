#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/run_next_wave_gates.py."""
from __future__ import annotations

import io
import json
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import run_next_wave_gates as gates  # noqa: E402


class TestSuiteDiscoveryAndFiltering(unittest.TestCase):
    def test_discover_live_repo_suites_all_exist(self) -> None:
        discovered = gates.discover_suites(ROOT)
        self.assertEqual(len(discovered), 20, "Expected 20 registered core gate suites")
        self.assertEqual(len(discovered), len(gates.DEFAULT_SUITES))
        missing = [suite.suite_id for suite, exists in discovered if not exists]
        self.assertEqual(missing, [], f"Registered suites missing on disk: {missing}")

        ids = [suite.suite_id for suite, _ in discovered]
        self.assertEqual(len(ids), len(set(ids)), "Suite IDs must be unique")
        self.assertIn("self-wait-source", ids)
        self.assertIn("kernel-guardrails", ids)
        self.assertIn("scoreboard", ids)
        self.assertIn("binary-budget", ids)
        self.assertIn("x17-proof", ids)
        self.assertIn("crash-recovery", ids)
        self.assertIn("readiness-audit", ids)
        self.assertIn("ui-naming", ids)
        self.assertIn("trend-tracker", ids)
        self.assertIn("license-bridge", ids)
        self.assertIn("resource-efficiency", ids)
        self.assertIn("competitive-matrix", ids)
        self.assertIn("arch-invariants", ids)
        self.assertIn("rc-release-gate", ids)
        self.assertIn("kaleidoscope-conquest", ids)
        self.assertIn("ga-1-0-signoff", ids)
        self.assertIn("gate-runner-self", ids)

        eff_suite = next(s for s, _ in discovered if s.suite_id == "resource-efficiency")
        self.assertFalse(eff_suite.slow)
        self.assertEqual(eff_suite.category, "efficiency")
        self.assertEqual(eff_suite.path, "scripts/tests/test_resource_efficiency_audit.py")

        matrix_suite = next(s for s, _ in discovered if s.suite_id == "competitive-matrix")
        self.assertFalse(matrix_suite.slow)
        self.assertEqual(matrix_suite.category, "matrix")
        self.assertEqual(matrix_suite.path, "scripts/tests/test_competitive_matrix.py")

        arch_suite = next(s for s, _ in discovered if s.suite_id == "arch-invariants")
        self.assertFalse(arch_suite.slow)
        self.assertEqual(arch_suite.category, "invariants")
        self.assertEqual(arch_suite.path, "scripts/tests/test_wave22_architecture_invariants.py")

        rc_suite = next(s for s, _ in discovered if s.suite_id == "rc-release-gate")
        self.assertFalse(rc_suite.slow)
        self.assertEqual(rc_suite.category, "release")
        self.assertEqual(rc_suite.path, "scripts/tests/test_wave29_rc_gate.py")

        conquest_suite = next(s for s, _ in discovered if s.suite_id == "kaleidoscope-conquest")
        self.assertFalse(conquest_suite.slow)
        self.assertEqual(conquest_suite.category, "browser")
        self.assertEqual(conquest_suite.path, "scripts/tests/test_kaleidoscope_conquest_gate.py")

        ga_suite = next(s for s, _ in discovered if s.suite_id == "ga-1-0-signoff")
        self.assertFalse(ga_suite.slow)
        self.assertEqual(ga_suite.category, "release")
        self.assertEqual(ga_suite.path, "scripts/tests/test_wave39_ga_gate.py")

        self_suite = next(s for s, _ in discovered if s.suite_id == "gate-runner-self")
        self.assertFalse(self_suite.slow)
        self.assertEqual(self_suite.path, "scripts/tests/test_run_next_wave_gates.py")

    def test_discover_missing_suite_in_empty_root(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            discovered = gates.discover_suites(Path(tmp))
            self.assertTrue(all(not exists for _, exists in discovered))

    def test_filter_fast_skips_slow_suites(self) -> None:
        to_run, skipped = gates.filter_suites(gates.DEFAULT_SUITES, fast=True)
        skipped_ids = {s.suite_id for s, _ in skipped}
        run_ids = {s.suite_id for s in to_run}

        self.assertIn("self-wait-source", skipped_ids)
        self.assertNotIn("self-wait-source", run_ids)
        self.assertIn("resource-efficiency", run_ids)
        self.assertIn("competitive-matrix", run_ids)
        self.assertIn("arch-invariants", run_ids)
        self.assertIn("rc-release-gate", run_ids)
        self.assertIn("kaleidoscope-conquest", run_ids)
        self.assertIn("ga-1-0-signoff", run_ids)
        self.assertIn("gate-runner-self", run_ids)
        self.assertEqual(len(to_run), 18)
        self.assertEqual(len(skipped), 2)
        self.assertTrue(all(not s.slow for s in to_run))
        self.assertTrue(all(s.slow for s, _ in skipped))
        for _, reason in skipped:
            self.assertIn("--fast", reason)

    def test_filter_full_includes_slow_suites(self) -> None:
        to_run, skipped = gates.filter_suites(gates.DEFAULT_SUITES, fast=False)
        self.assertEqual(len(to_run), len(gates.DEFAULT_SUITES))
        self.assertEqual(skipped, [])

    def test_filter_by_suite_id_category_and_filename(self) -> None:
        # Comma-separated IDs
        to_run, skipped = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["scoreboard,binary-budget"],
        )
        self.assertEqual([s.suite_id for s in to_run], ["scoreboard", "binary-budget"])
        self.assertEqual(skipped, [])

        # Category selector
        to_run_cat, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["guardrail"],
        )
        self.assertEqual(
            [s.suite_id for s in to_run_cat],
            ["kernel-guardrails", "dependency-identity"],
        )

        # Efficiency category selector
        to_run_eff, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["efficiency"],
        )
        self.assertEqual([s.suite_id for s in to_run_eff], ["resource-efficiency"])

        # Matrix category selector
        to_run_matrix, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["matrix"],
        )
        self.assertEqual([s.suite_id for s in to_run_matrix], ["competitive-matrix"])

        # Invariants category selector
        to_run_inv, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["invariants"],
        )
        self.assertEqual([s.suite_id for s in to_run_inv], ["arch-invariants"])

        # Release category selector
        to_run_rel, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["release"],
        )
        self.assertEqual([s.suite_id for s in to_run_rel], ["rc-release-gate", "ga-1-0-signoff"])

        # Browser category selector
        to_run_browser, _ = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=False,
            selected_suites=["browser"],
        )
        self.assertEqual([s.suite_id for s in to_run_browser], ["kaleidoscope-conquest"])

        # Filename selector combined with --fast
        to_run_file, skipped_file = gates.filter_suites(
            gates.DEFAULT_SUITES,
            fast=True,
            selected_suites=["test_self_wait_source.py", "ui-naming"],
        )
        self.assertEqual([s.suite_id for s in to_run_file], ["ui-naming"])
        self.assertEqual([s.suite_id for s, _ in skipped_file], ["self-wait-source"])

    def test_filter_unknown_suite_raises_value_error(self) -> None:
        with self.assertRaises(ValueError) as ctx:
            gates.filter_suites(gates.DEFAULT_SUITES, selected_suites=["nonexistent-suite"])
        self.assertIn("nonexistent-suite", str(ctx.exception))


class TestUnittestParsingAndAggregation(unittest.TestCase):
    def test_parse_unittest_summary_variants(self) -> None:
        ok_out = "......\n----------------------------------------------------------------------\nRan 6 tests in 0.012s\n\nOK\n"
        self.assertEqual(
            gates.parse_unittest_summary(ok_out),
            {"test_count": 6, "failures": 0, "errors": 0, "skipped_tests": 0},
        )

        skip_out = "..s\nRan 3 tests in 0.004s\n\nOK (skipped=1)\n"
        self.assertEqual(
            gates.parse_unittest_summary(skip_out),
            {"test_count": 3, "failures": 0, "errors": 0, "skipped_tests": 1},
        )

        fail_out = "F.E\nRan 10 tests in 0.250s\n\nFAILED (failures=2, errors=1, skipped=1)\n"
        self.assertEqual(
            gates.parse_unittest_summary(fail_out),
            {"test_count": 10, "failures": 2, "errors": 1, "skipped_tests": 1},
        )

    def test_aggregate_report_pass_and_fail(self) -> None:
        pass_res = gates.SuiteExecutionResult(
            suite_id="alpha",
            name="Alpha",
            category="guardrail",
            path="scripts/tests/test_alpha.py",
            slow=False,
            status="pass",
            returncode=0,
            test_count=5,
            failures=0,
            errors=0,
            skipped_tests=0,
            duration_ms=42.5,
        )
        skip_res = gates.SuiteExecutionResult(
            suite_id="slow-one",
            name="Slow One",
            category="proof",
            path="scripts/tests/test_slow.py",
            slow=True,
            status="skipped",
            returncode=None,
            test_count=0,
            failures=0,
            errors=0,
            skipped_tests=0,
            duration_ms=0.0,
            reason="slow suite skipped under --fast",
        )
        fail_res = gates.SuiteExecutionResult(
            suite_id="beta",
            name="Beta",
            category="perf",
            path="scripts/tests/test_beta.py",
            slow=False,
            status="fail",
            returncode=1,
            test_count=4,
            failures=1,
            errors=0,
            skipped_tests=0,
            duration_ms=88.25,
            reason="exited with code 1",
            output_tail=["AssertionError: expected 1 == 2"],
        )

        pass_report = gates.aggregate_report(
            [pass_res, skip_res],
            root=Path("/tmp/repo"),
            fast=True,
            generated_at="2026-12-03T00:00:00Z",
            git_meta={"head": "abc1234", "branch": "test-branch"},
        )
        self.assertEqual(pass_report["schema_version"], 1)
        self.assertEqual(pass_report["mode"], "fast")
        self.assertEqual(pass_report["overall_status"], "pass")
        self.assertEqual(pass_report["summary"]["passed_suites"], 1)
        self.assertEqual(pass_report["summary"]["skipped_suites"], 1)
        self.assertEqual(pass_report["summary"]["failed_suites"], 0)
        self.assertEqual(pass_report["summary"]["passed_tests"], 5)
        self.assertEqual(pass_report["summary"]["total_tests"], 5)

        fail_report = gates.aggregate_report(
            [pass_res, fail_res],
            root=Path("/tmp/repo"),
            fast=False,
            generated_at="2026-12-03T00:00:00Z",
            git_meta={"head": "abc1234", "branch": "test-branch"},
        )
        self.assertEqual(fail_report["mode"], "full")
        self.assertEqual(fail_report["overall_status"], "fail")
        self.assertEqual(fail_report["summary"]["executed_suites"], 2)
        self.assertEqual(fail_report["summary"]["passed_suites"], 1)
        self.assertEqual(fail_report["summary"]["failed_suites"], 1)
        self.assertEqual(fail_report["summary"]["total_tests"], 9)
        self.assertEqual(fail_report["summary"]["passed_tests"], 8)
        self.assertEqual(fail_report["summary"]["failed_tests"], 1)
        self.assertAlmostEqual(fail_report["summary"]["duration_ms"], 130.75, places=2)


class TestExecutionAndRendering(unittest.TestCase):
    def _make_synthetic_repo(self, tmp: Path) -> TupleSuites:
        tests_dir = tmp / "scripts" / "tests"
        tests_dir.mkdir(parents=True, exist_ok=True)
        (tests_dir / "test_ok.py").write_text(
            "import unittest\n"
            "class OkTest(unittest.TestCase):\n"
            "    def test_one(self): self.assertEqual(1 + 1, 2)\n"
            "    def test_two(self): self.assertTrue(True)\n",
            encoding="utf-8",
        )
        (tests_dir / "test_bad.py").write_text(
            "import unittest\n"
            "class BadTest(unittest.TestCase):\n"
            "    def test_fail(self): self.assertEqual(1, 2)\n",
            encoding="utf-8",
        )
        (tests_dir / "test_slow.py").write_text(
            "import unittest\n"
            "class SlowTest(unittest.TestCase):\n"
            "    def test_slow(self): self.assertTrue(True)\n",
            encoding="utf-8",
        )
        return (
            gates.GateSuite("ok-suite", "OK Suite", "guardrail", "scripts/tests/test_ok.py", slow=False),
            gates.GateSuite("bad-suite", "Bad Suite", "perf", "scripts/tests/test_bad.py", slow=False),
            gates.GateSuite("slow-suite", "Slow Suite", "proof", "scripts/tests/test_slow.py", slow=True),
        )

    def test_execute_gates_with_real_unittest_and_fail_fast(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            registry = self._make_synthetic_repo(tmp)

            # Fast mode with ok + bad + slow
            report = gates.execute_gates(tmp, registry=registry, fast=True)
            self.assertEqual(report["overall_status"], "fail")
            self.assertEqual(report["summary"]["passed_suites"], 1)
            self.assertEqual(report["summary"]["failed_suites"], 1)
            self.assertEqual(report["summary"]["skipped_suites"], 1)
            self.assertEqual(report["summary"]["total_tests"], 3)
            self.assertEqual(report["summary"]["passed_tests"], 2)
            self.assertEqual(report["summary"]["failed_tests"], 1)

            # Fail-fast stops before slow-suite when full mode runs bad-suite first
            ff_report = gates.execute_gates(
                tmp,
                registry=(registry[1], registry[0], registry[2]),
                fast=False,
                fail_fast=True,
            )
            statuses = {s["id"]: s["status"] for s in ff_report["suites"]}
            self.assertEqual(statuses["bad-suite"], "fail")
            self.assertEqual(statuses["ok-suite"], "skipped")
            self.assertEqual(statuses["slow-suite"], "skipped")

    def test_timeout_handling(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            suite_file = tmp / "scripts/tests/test_hang.py"
            suite_file.parent.mkdir(parents=True, exist_ok=True)
            suite_file.write_text("import unittest\n", encoding="utf-8")
            suite = gates.GateSuite("hang", "Hang", "proof", "scripts/tests/test_hang.py")

            def _timeout_runner(*args, **kwargs):
                raise subprocess.TimeoutExpired(cmd=args[0], timeout=0.5, output="", stderr="stuck")

            res = gates.run_single_suite(suite, tmp, timeout_s=0.5, runner=_timeout_runner)
            self.assertEqual(res.status, "fail")
            self.assertEqual(res.returncode, 124)
            self.assertIn("timed out", res.reason)
            self.assertEqual(res.errors, 1)

    def test_markdown_rendering_includes_table_and_failures(self) -> None:
        report = gates.aggregate_report(
            [
                gates.SuiteExecutionResult(
                    suite_id="scoreboard",
                    name="Scoreboard",
                    category="perf",
                    path="scripts/tests/test_scoreboard.py",
                    slow=False,
                    status="pass",
                    returncode=0,
                    test_count=17,
                    failures=0,
                    errors=0,
                    skipped_tests=0,
                    duration_ms=65.4,
                ),
                gates.SuiteExecutionResult(
                    suite_id="broken",
                    name="Broken",
                    category="guardrail",
                    path="scripts/tests/test_broken.py",
                    slow=False,
                    status="fail",
                    returncode=1,
                    test_count=2,
                    failures=1,
                    errors=0,
                    skipped_tests=0,
                    duration_ms=12.3,
                    reason="exited with code 1",
                    output_tail=["FAIL: test_budget", "AssertionError: 25000 > 24700"],
                ),
            ],
            root=Path("/tmp/repo"),
            fast=True,
            generated_at="2026-12-03T00:00:00Z",
            git_meta={"head": "8bfa5ef7c", "branch": "next-wave/w5-l9-gate-runner"},
        )
        md = gates.render_markdown(report)
        self.assertIn("# SexOS Next-Wave Unified Gate Report", md)
        self.assertIn("**Overall Gate:** **FAIL**", md)
        self.assertIn("| `scoreboard` | perf | **PASS** | 17 | 65.4 |", md)
        self.assertIn("| `broken` | guardrail | **FAIL** | 2 | 12.3 | exited with code 1 |", md)
        self.assertIn("## Failures", md)
        self.assertIn("AssertionError: 25000 > 24700", md)

    def test_cli_json_and_markdown_outputs_and_list(self) -> None:
        # --list
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = gates.main(["--root", str(ROOT), "--list"])
        self.assertEqual(rc, 0)
        self.assertIn("kernel-guardrails", buf.getvalue())
        self.assertIn("self-wait-source", buf.getvalue())

        # Invalid --suite returns exit code 2
        err_buf = io.StringIO()
        with redirect_stderr(err_buf):
            rc_err = gates.main(["--root", str(ROOT), "--suite", "does-not-exist"])
        self.assertEqual(rc_err, 2)
        self.assertIn("Unknown suite selector", err_buf.getvalue())

        # End-to-end single fast suite emitting JSON and Markdown
        with tempfile.TemporaryDirectory() as tmp_str:
            json_out = Path(tmp_str) / "gates.json"
            md_out = Path(tmp_str) / "GATES.md"
            out_buf = io.StringIO()
            with redirect_stdout(out_buf):
                rc_run = gates.main(
                    [
                        "--root",
                        str(ROOT),
                        "--fast",
                        "--suite",
                        "binary-budget",
                        "--json-out",
                        str(json_out),
                        "--markdown-out",
                        str(md_out),
                    ]
                )
            self.assertEqual(rc_run, 0)
            self.assertTrue(json_out.is_file())
            self.assertTrue(md_out.is_file())

            payload = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(payload["schema_version"], 1)
            self.assertEqual(payload["overall_status"], "pass")
            self.assertEqual(payload["mode"], "fast")
            self.assertEqual(payload["summary"]["passed_suites"], 1)
            self.assertEqual(payload["summary"]["total_suites"], 1)
            self.assertGreater(payload["summary"]["total_tests"], 0)
            self.assertEqual(len(payload["suites"]), 1)
            self.assertEqual(payload["suites"][0]["id"], "binary-budget")

            md_text = md_out.read_text(encoding="utf-8")
            self.assertIn("**Overall Gate:** **PASS**", md_text)
            self.assertIn("| `binary-budget` |", md_text)


class TestExecutiveSummary(unittest.TestCase):
    def test_parse_live_docs_and_render_executive_summary(self) -> None:
        inputs = gates.load_exec_summary_inputs(ROOT)
        self.assertTrue(inputs["sources"]["trends_json"])
        self.assertTrue(inputs["sources"]["scoreboard_md"])
        self.assertTrue(inputs["sources"]["readiness_md"])

        scoreboard = inputs["scoreboard"]
        self.assertIsNotNone(scoreboard["desktop_ui_budgets"])
        self.assertIn("5/5", scoreboard["desktop_ui_budgets"])
        self.assertEqual(scoreboard["climax_compute_tcg"], "113.0%")
        self.assertEqual(scoreboard["climax_cache_tcg"], "155.2%")
        self.assertGreaterEqual(len(scoreboard["desktop_ui_rows"]), 5)

        readiness = inputs["readiness"]
        self.assertIn(readiness["overall_status"], ("GREEN", "WARN", "FAIL"))
        self.assertGreaterEqual(len(readiness["areas"]), 6)

        sample_report = gates.aggregate_report(
            [
                gates.SuiteExecutionResult(
                    suite_id="gate-runner-self",
                    name="Unified Gate Runner Self-Tests",
                    category="assurance",
                    path="scripts/tests/test_run_next_wave_gates.py",
                    slow=False,
                    status="pass",
                    returncode=0,
                    test_count=15,
                    failures=0,
                    errors=0,
                    skipped_tests=0,
                    duration_ms=110.0,
                )
            ],
            root=ROOT,
            fast=True,
            generated_at="2026-12-03T04:40:00Z",
            git_meta={"head": "f2fd36084", "branch": "next-wave/w6-l9-exec-summary"},
        )
        md = gates.render_executive_summary(sample_report, inputs)
        self.assertIn("# SexOS Multi-Wave Executive Summary", md)
        self.assertIn("Key Improvements", md)
        self.assertIn("Kernel Budget", md)
        self.assertIn("SIMD Display", md)
        self.assertIn("SWAR Loader", md)
        self.assertIn("Fuzz Coverage", md)
        self.assertIn("Automated Tests", md)
        self.assertIn("Wave-by-Wave Trajectory", md)
        self.assertIn("Gate Runner Snapshot", md)
        self.assertIn("**PASS**", md)

    def test_exec_summary_handles_missing_docs_gracefully(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            inputs = gates.load_exec_summary_inputs(tmp)
            self.assertFalse(inputs["sources"]["trends_json"])
            self.assertFalse(inputs["sources"]["scoreboard_md"])
            self.assertFalse(inputs["sources"]["readiness_md"])

            report = gates.aggregate_report(
                [],
                root=tmp,
                fast=True,
                generated_at="2026-12-03T00:00:00Z",
                git_meta={"head": "0000000", "branch": "empty"},
            )
            md = gates.render_executive_summary(report, inputs)
            self.assertIn("# SexOS Multi-Wave Executive Summary", md)
            self.assertIn("not available", md)

    def test_cli_exec_summary_flag_writes_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            exec_out = Path(tmp_str) / "EXECUTIVE_SUMMARY.md"
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = gates.main(
                    [
                        "--root",
                        str(ROOT),
                        "--fast",
                        "--suite",
                        "binary-budget",
                        "--exec-summary",
                        str(exec_out),
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertTrue(exec_out.is_file())
            text = exec_out.read_text(encoding="utf-8")
            self.assertIn("# SexOS Multi-Wave Executive Summary", text)
            self.assertIn("Baseline (origin/master)", text)
            self.assertIn("2.59x faster", text)
            self.assertIn("6.37x faster", text)
            self.assertIn("**PASS**", text)


TupleSuites = tuple[gates.GateSuite, gates.GateSuite, gates.GateSuite]


if __name__ == "__main__":
    unittest.main()
