#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/competitive_matrix.py and docs/perf/COMPETITIVE_MATRIX.md."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(REPO_ROOT / "scripts"))

import competitive_matrix as cm  # noqa: E402


class CompetitiveMatrixTests(unittest.TestCase):
    def test_live_repo_metrics_extraction(self) -> None:
        m = cm.extract_repo_metrics(REPO_ROOT)
        self.assertGreater(m.kernel_non_blank_lines, 0)
        self.assertEqual(m.kernel_budget_lines, 24700)
        self.assertEqual(m.kernel_headroom_lines, m.kernel_budget_lines - m.kernel_non_blank_lines)
        self.assertGreaterEqual(m.climax_min_pct, 100.0)
        self.assertGreaterEqual(m.climax_max_pct, 300.0)
        self.assertAlmostEqual(m.alpha_over_1080p_ms, 0.51, places=2)
        self.assertAlmostEqual(m.sex_vt_160x48_ms, 1.52, places=2)
        self.assertLess(m.vellum_pdf_1080p_ms, 50.0)
        self.assertGreater(m.swar_elf_scan_mb_s, 6000.0)
        self.assertGreaterEqual(m.ci_fuzz_bin_count, 25)
        self.assertGreaterEqual(m.total_fuzz_targets, 51)
        self.assertEqual(m.seeded_fuzz_targets, m.total_fuzz_targets)
        self.assertGreaterEqual(m.gate_suite_count, 15)
        self.assertTrue(all(m.verified_paths.values()), f"Missing paths: {m.verified_paths}")

    def test_matrix_has_16_complete_dimensions(self) -> None:
        report = cm.generate_report(REPO_ROOT)
        self.assertEqual(len(report.dimensions), 16)
        numbers = [d.number for d in report.dimensions]
        self.assertEqual(numbers, list(range(1, 17)))
        for d in report.dimensions:
            self.assertTrue(d.category.strip())
            self.assertTrue(d.dimension.strip())
            self.assertTrue(d.sexos_kaleidoscope.strip())
            self.assertTrue(d.linux.strip())
            self.assertTrue(d.macos.strip())
            self.assertTrue(d.omarchy.strip())
            self.assertTrue(d.chrome.strip())
            self.assertTrue(d.evidence.strip())

    def test_markdown_contains_all_targets_and_key_metrics(self) -> None:
        report = cm.generate_report(REPO_ROOT)
        md = cm.render_markdown(report)
        for token in (
            "SexOS + Kaleidoscope",
            "Linux",
            "macOS",
            "Omarchy",
            "Chrome",
            "PKU",
            "0.51 ms",
            "1.52 ms",
            "6.25 GB/s",
            "Collar",
            "X9",
            "SharedFontPool",
            "CI fuzz bins",
            "unified gate suites",
            "Vellum",
            "YouTube / MSE",
        ):
            self.assertIn(token, md, f"Expected token {token!r} in rendered Markdown")

    def test_cli_writes_markdown_json_and_passes_check(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            md_out = tmp_path / "matrix.md"
            json_out = tmp_path / "matrix.json"
            rc = cm.main(
                [
                    "--repo-root",
                    str(REPO_ROOT),
                    "--markdown-out",
                    str(md_out),
                    "--json-out",
                    str(json_out),
                    "--check",
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(md_out.is_file())
            self.assertTrue(json_out.is_file())

            payload = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertEqual(payload["schema_version"], 1)
            self.assertEqual(payload["dimension_count"], 16)
            self.assertEqual(len(payload["dimensions"]), 16)
            self.assertGreaterEqual(payload["metrics"]["ci_fuzz_bin_count"], 25)

    def test_synthetic_repo_check_fails_when_paths_missing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            rc = cm.main(["--repo-root", tmp, "--check"])
            self.assertEqual(rc, 1)

    def test_checked_in_competitive_matrix_doc_is_present_and_current(self) -> None:
        doc_path = REPO_ROOT / "docs" / "perf" / "COMPETITIVE_MATRIX.md"
        self.assertTrue(doc_path.is_file(), "docs/perf/COMPETITIVE_MATRIX.md must exist")
        text = doc_path.read_text(encoding="utf-8")
        self.assertIn("## 16-Dimension Competitive Matrix", text)
        self.assertIn("CI fuzz bins", text)
        self.assertIn("unified gate suites", text)

    def test_live_kernel_green_and_fonts_green_rendering(self) -> None:
        report = cm.generate_report(REPO_ROOT)
        m = report.metrics
        self.assertEqual(m.kernel_status, "GREEN")
        self.assertLessEqual(m.kernel_non_blank_lines, 24700)
        self.assertGreater(m.kernel_headroom_lines, 0)

        self.assertEqual(m.shared_font_pool_status, "GREEN")
        self.assertGreaterEqual(m.shared_font_pool_clients, 28)
        self.assertEqual(m.shared_font_pool_app_count, m.shared_font_pool_clients)
        self.assertEqual(m.shared_font_direct_embeds, 0)
        self.assertEqual(m.shared_font_static_consumers, 0)
        self.assertGreater(m.shared_font_pool_savings_mib, 200.0)

        self.assertGreaterEqual(m.gate_suite_count, 17)
        self.assertGreaterEqual(m.ci_fuzz_bin_count, 51)
        self.assertGreaterEqual(m.formal_invariant_suite_count, 8)

        md = cm.render_markdown(report)
        self.assertIn("Kernel=GREEN", md)
        self.assertIn("Fonts=GREEN", md)
        self.assertIn(f"{m.shared_font_pool_clients} shared-pool clients", md)
        self.assertIn("`0` direct embeds", md)
        self.assertIn("`0` static `sex-font`", md)
        self.assertNotIn("targeting **~236.45 MiB**", md)
        self.assertIn(f"{m.gate_suite_count} unified gate suites", md)
        self.assertIn(f"{m.formal_invariant_suite_count} formal invariant proof suites", md)


if __name__ == "__main__":
    unittest.main()
