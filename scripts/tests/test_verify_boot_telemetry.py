#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/verify_boot_telemetry.py."""

from __future__ import annotations

import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from verify_boot_telemetry import (
    CANONICAL_13_ORGAN_SPEC,
    COLD_BOOT_BUDGET_MS,
    canonical_13_organ_log,
    main,
    render_ascii_gantt,
    render_markdown_report,
    verify_boot_telemetry,
)


class TestVerifyBootTelemetry(unittest.TestCase):
    """Comprehensive verification tests for the SexOS boot telemetry verifier."""

    def test_nominal_13_organ_850ms_parallel_boot_pass(self) -> None:
        raw = (
            "[boot.self_wait.sealed] tasks=31 capacity=64 max_ticks=64 runtime_registration=0\n"
            "[sexnet.wait.authority] invalid_intervals=3 spare_arguments=4 ok=1\n"
            + canonical_13_organ_log()
            + "[scheduler.self_wait.park] task=13 ticks=2 deadline=102 count=1\n"
            "[scheduler.self_wait.expired] task=13 deadline=102 now=103 count=1\n"
        )
        report = verify_boot_telemetry(raw)
        self.assertTrue(report.ok, report.errors)
        self.assertEqual(len(report.organs), 13)
        self.assertEqual(len(report.waves), 5)
        self.assertEqual(report.max_parallelism, 7)
        self.assertEqual(report.total_boot_ms, 850)
        self.assertEqual(report.critical_path_ms, 850)
        self.assertEqual(
            report.critical_path,
            ["kernel", "collar", "sexdrive", "sexfiles", "silk-shell"],
        )
        self.assertEqual(report.serial_sum_ms, 2105)
        self.assertAlmostEqual(report.speedup_ratio, 2105 / 850, places=4)
        self.assertAlmostEqual(
            report.speedup_pct, ((2105 - 850) / 2105) * 100.0, places=2
        )
        self.assertTrue(report.budget_ok)
        self.assertEqual(report.headroom_ms, COLD_BOOT_BUDGET_MS - 850)
        self.assertEqual(report.cycles, [])
        self.assertEqual(report.dependency_violations, [])
        self.assertEqual(report.stall_markers, [])

    def test_json_envelope_and_ndjson_records_pass(self) -> None:
        records = [
            {
                "organ": name,
                "start_ms": start,
                "ready_ms": ready,
                "deps": list(deps),
            }
            for name, start, ready, deps in CANONICAL_13_ORGAN_SPEC
        ]
        # 1. JSON array
        rep_arr = verify_boot_telemetry(json.dumps(records))
        self.assertTrue(rep_arr.ok, rep_arr.errors)
        self.assertEqual(rep_arr.total_boot_ms, 850)
        self.assertEqual(len(rep_arr.organs), 13)

        # 2. JSON envelope object
        rep_env = verify_boot_telemetry(json.dumps({"organs": records}))
        self.assertTrue(rep_env.ok, rep_env.errors)
        self.assertEqual(rep_env.critical_path_ms, 850)

        # 3. NDJSON (one JSON object per line)
        ndjson = "\n".join(json.dumps(r) for r in records) + "\n"
        rep_nd = verify_boot_telemetry(ndjson)
        self.assertTrue(rep_nd.ok, rep_nd.errors)
        self.assertEqual(rep_nd.serial_sum_ms, 2105)

    def test_budget_overrun_above_1500ms_fail(self) -> None:
        # Push silk-shell ready_ms to 1620 ms (overrun by 120 ms).
        overrun_log = canonical_13_organ_log().replace(
            "organ=silk-shell start_ms=640 ready_ms=850",
            "organ=silk-shell start_ms=640 ready_ms=1620",
        )
        report = verify_boot_telemetry(overrun_log)
        self.assertFalse(report.ok)
        self.assertFalse(report.budget_ok)
        self.assertEqual(report.total_boot_ms, 1620)
        self.assertEqual(report.headroom_ms, -120)
        self.assertTrue(
            any("budget exceeded" in err for err in report.errors),
            report.errors,
        )

        # Exact 1,500 ms boundary also fails strict `< 1,500 ms` budget.
        boundary_log = canonical_13_organ_log().replace(
            "organ=silk-shell start_ms=640 ready_ms=850",
            "organ=silk-shell start_ms=640 ready_ms=1500",
        )
        boundary_report = verify_boot_telemetry(boundary_log)
        self.assertFalse(boundary_report.ok)
        self.assertFalse(boundary_report.budget_ok)

    def test_dependency_cycle_detection_two_node_three_node_and_self_dep(self) -> None:
        # 2-node cycle behind valid prefix: kernel -> collar -> sexnet <-> cufflinks
        two_cycle = "\n".join(
            [
                "[boot] organ=kernel start_ms=0 ready_ms=220 deps=none",
                "[boot] organ=collar start_ms=220 ready_ms=300 deps=kernel",
                "[boot] organ=sexnet start_ms=300 ready_ms=560 deps=collar,cufflinks",
                "[boot] organ=cufflinks start_ms=560 ready_ms=700 deps=collar,sexnet",
            ]
        )
        rep2 = verify_boot_telemetry(two_cycle)
        self.assertFalse(rep2.ok)
        self.assertTrue(len(rep2.cycles) >= 1)
        flat2 = set(rep2.cycles[0])
        self.assertEqual(flat2, {"sexnet", "cufflinks"})
        self.assertTrue(any("cycle detected" in e for e in rep2.errors))

        # 3-node cycle: a -> b -> c -> a
        three_cycle = "\n".join(
            [
                "[boot] organ=a start_ms=0 ready_ms=50 deps=b",
                "[boot] organ=b start_ms=50 ready_ms=100 deps=c",
                "[boot] organ=c start_ms=100 ready_ms=150 deps=a",
            ]
        )
        rep3 = verify_boot_telemetry(three_cycle)
        self.assertFalse(rep3.ok)
        self.assertEqual(len(rep3.cycles), 1)
        self.assertEqual(set(rep3.cycles[0]), {"a", "b", "c"})
        self.assertEqual(rep3.cycles[0][0], rep3.cycles[0][-1])

        # Self-dependency: collar -> collar
        self_dep = "\n".join(
            [
                "[boot] organ=kernel start_ms=0 ready_ms=100 deps=none",
                "[boot] organ=collar start_ms=100 ready_ms=180 deps=kernel,collar",
            ]
        )
        rep_self = verify_boot_telemetry(self_dep)
        self.assertFalse(rep_self.ok)
        self.assertEqual(rep_self.cycles, [["collar", "collar"]])

    def test_premature_start_before_dependency_ready_fail(self) -> None:
        # silk-shell starts at 600 ms, 40 ms before sexfiles is ready at 640 ms.
        early_log = canonical_13_organ_log().replace(
            "organ=silk-shell start_ms=640 ready_ms=850",
            "organ=silk-shell start_ms=600 ready_ms=810",
        )
        report = verify_boot_telemetry(early_log)
        self.assertFalse(report.ok)
        self.assertEqual(len(report.dependency_violations), 1)
        v = report.dependency_violations[0]
        self.assertEqual(v.organ, "silk-shell")
        self.assertEqual(v.dep, "sexfiles")
        self.assertEqual(v.organ_start_ms, 600)
        self.assertEqual(v.dep_ready_ms, 640)
        self.assertEqual(v.early_by_ms, 40)
        self.assertTrue(
            any("dependency violation" in e and "early by 40 ms" in e for e in report.errors)
        )

    def test_self_wait_and_deadlock_stall_markers_fail(self) -> None:
        base = canonical_13_organ_log()
        stall_lines = [
            "[boot] SELF_WAIT organ=sexnet ticks=64 timeout",
            "[scheduler] SELF_WAIT_STALL task=13 stuck in wait_for_message",
            "BOOT_SELF_WAIT_AUTHORITY violation detected",
            "[boot.deadlock] collar waiting on sexfiles circular lock",
            "KERNEL PANIC: watchdog timeout during cold boot",
        ]
        for marker_line in stall_lines:
            with self.subTest(marker=marker_line):
                report = verify_boot_telemetry(base + marker_line + "\n")
                self.assertFalse(report.ok)
                self.assertGreaterEqual(len(report.stall_markers), 1)
                self.assertTrue(
                    any("stall/deadlock marker" in e for e in report.errors),
                    report.errors,
                )

    def test_missing_dependency_inverted_timestamps_and_duplicate_organ_fail(self) -> None:
        # Missing dependency
        missing_dep_log = (
            "[boot] organ=kernel start_ms=0 ready_ms=100 deps=none\n"
            "[boot] organ=collar start_ms=100 ready_ms=180 deps=kernel,ghost_organ\n"
        )
        rep_missing = verify_boot_telemetry(missing_dep_log)
        self.assertFalse(rep_missing.ok)
        self.assertEqual(rep_missing.missing_deps, [("collar", "ghost_organ")])

        # Inverted timestamps (ready_ms < start_ms)
        inverted_log = (
            "[boot] organ=kernel start_ms=200 ready_ms=100 deps=none\n"
        )
        rep_inv = verify_boot_telemetry(inverted_log)
        self.assertFalse(rep_inv.ok)
        self.assertTrue(any("ready_ms (100) < start_ms (200)" in e for e in rep_inv.errors))

        # Duplicate organ record
        dup_log = (
            "[boot] organ=kernel start_ms=0 ready_ms=100 deps=none\n"
            "[boot] organ=kernel start_ms=0 ready_ms=110 deps=none\n"
        )
        rep_dup = verify_boot_telemetry(dup_log)
        self.assertFalse(rep_dup.ok)
        self.assertTrue(any("duplicate organ" in e for e in rep_dup.errors))

        # Empty telemetry
        rep_empty = verify_boot_telemetry("   \n\n")
        self.assertFalse(rep_empty.ok)

    def test_markdown_timeline_and_ascii_gantt_rendering(self) -> None:
        report = verify_boot_telemetry(canonical_13_organ_log())
        self.assertTrue(report.ok)

        md = render_markdown_report(report, gantt_width=50)
        self.assertIn("# SexOS Parallel Boot Telemetry Report — **PASS**", md)
        self.assertIn("`850 ms`", md)
        self.assertIn("`2105 ms`", md)
        self.assertIn("`2.48x`", md)
        self.assertIn(
            "`kernel -> collar -> sexdrive -> sexfiles -> silk-shell`", md
        )
        self.assertIn("## Boot Timeline", md)
        self.assertIn("## ASCII Gantt Chart", md)
        self.assertIn("```text", md)

        gantt = render_ascii_gantt(report, width=50)
        for name, _, _, _ in CANONICAL_13_ORGAN_SPEC:
            self.assertIn(name, md)
            self.assertIn(name, gantt)
        self.assertIn("#", gantt)  # critical path bar
        self.assertIn("=", gantt)  # non-critical parallel bar
        self.assertIn("[CRIT]", gantt)
        self.assertIn("budget (1500 ms)", gantt)

    def test_markdown_failure_report_renders_diagnostics(self) -> None:
        bad_log = canonical_13_organ_log().replace(
            "organ=silk-shell start_ms=640 ready_ms=850",
            "organ=silk-shell start_ms=600 ready_ms=1600",
        ) + "[boot] SELF_WAIT stall on sexnet\n"
        report = verify_boot_telemetry(bad_log)
        self.assertFalse(report.ok)
        md = render_markdown_report(report)
        self.assertIn("# SexOS Parallel Boot Telemetry Report — **FAIL**", md)
        self.assertIn("## Diagnostics / Failures", md)
        self.assertIn("dependency violation", md)
        self.assertIn("budget exceeded", md)
        self.assertIn("SELF_WAIT", md)

    def test_cli_canonical_demo_json_and_failure_exit_codes(self) -> None:
        # --canonical-demo -> exit 0, valid JSON
        buf = io.StringIO()
        with patch.object(sys, "stdout", buf):
            rc = main(["--canonical-demo", "--format", "json"])
        self.assertEqual(rc, 0)
        payload = json.loads(buf.getvalue())
        self.assertTrue(payload["ok"])
        self.assertEqual(payload["organ_count"], 13)
        self.assertEqual(payload["total_boot_ms"], 850)

        # Failing file -> exit 1
        with tempfile.TemporaryDirectory() as tmpdir:
            log_path = Path(tmpdir) / "overrun.log"
            log_path.write_text(
                canonical_13_organ_log().replace(
                    "organ=silk-shell start_ms=640 ready_ms=850",
                    "organ=silk-shell start_ms=640 ready_ms=1750",
                ),
                encoding="utf-8",
            )
            out_buf = io.StringIO()
            with patch.object(sys, "stdout", out_buf):
                rc_fail = main([str(log_path)])
            self.assertEqual(rc_fail, 1)
            self.assertIn("**FAIL**", out_buf.getvalue())


if __name__ == "__main__":
    unittest.main()
