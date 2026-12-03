#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/perf_trend_tracker.py."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = SCRIPT_DIR.parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import perf_trend_tracker as tracker


def _make_sample_snapshot(
    wave_id: str,
    label: str,
    git_rev: str,
    *,
    kernel_lines: int = 24500,
    kernel_budget: int = 24700,
    alpha_ms: float | None = 0.51,
    blur_ms: float | None = 4.29,
    vt_ms: float | None = 1.52,
    pdf_ms: float | None = 20.0,
    swar_mb_s: float | None = 6253.2,
    fuzz_targets: int = 40,
    fuzz_seeds: int = 90,
    ledgers: int = 360,
    recent_ledgers: int = 10,
    test_files: int = 168,
    test_methods: int = 1530,
    kvm_metrics: dict[str, float] | None = None,
) -> dict:
    kvm_dict = dict(kvm_metrics or {})
    return {
        "wave_id": wave_id,
        "label": label,
        "git_rev": git_rev,
        "git_branch": "next-wave/integrated",
        "timestamp": "2026-12-03T04:00:00Z",
        "commit_subject": f"snapshot {wave_id}",
        "kernel": {
            "non_blank_lines": kernel_lines,
            "budget": kernel_budget,
            "headroom_lines": kernel_budget - kernel_lines,
            "utilization_pct": round((kernel_lines / kernel_budget) * 100.0, 2),
            "rust_file_count": 130,
        },
        "desktop_ui": {
            "sexdisplay_alpha_over_1080p_ms": alpha_ms,
            "sexdisplay_glass_blur_1080p_ms": blur_ms,
            "sex_vt_full_frame_160x48_ms": vt_ms,
            "vellum_pdf_1080p_render_ms": pdf_ms,
            "swar_elf_scan_mb_s": swar_mb_s,
        },
        "fuzz": {
            "target_count": fuzz_targets,
            "seeded_target_count": fuzz_targets,
            "total_seed_files": fuzz_seeds,
        },
        "handoff": {
            "total_ledger_files": ledgers,
            "recent_wave_ledgers": recent_ledgers,
        },
        "tests": {
            "test_file_count": test_files,
            "test_method_count": test_methods,
        },
        "kvm": {
            "headline_measured": len(kvm_dict),
            "headline_total": 15,
            "tcg_baselines": 8,
            "metrics": kvm_dict,
        },
    }


class SparklineTests(unittest.TestCase):
    def test_ascending_and_descending_ascii(self) -> None:
        up = tracker.render_sparkline([10, 20, 30, 40])
        down = tracker.render_sparkline([40, 30, 20, 10])
        self.assertEqual(len(up), 4)
        self.assertEqual(up[0], tracker.SPARK_CHARS[0])
        self.assertEqual(up[-1], tracker.SPARK_CHARS[-1])
        self.assertEqual(down, up[::-1])
        self.assertTrue(all(ord(c) < 128 for c in up))

    def test_flat_single_and_missing(self) -> None:
        self.assertEqual(tracker.render_sparkline([]), "-")
        self.assertEqual(tracker.render_sparkline([None, None]), "-")
        flat = tracker.render_sparkline([5.0, 5.0, 5.0])
        self.assertEqual(len(set(flat)), 1)
        with_missing = tracker.render_sparkline([None, 1.0, 2.0, 4.0])
        self.assertEqual(with_missing[0], tracker.SPARK_MISSING)
        self.assertEqual(with_missing[1], tracker.SPARK_CHARS[0])
        self.assertEqual(with_missing[-1], tracker.SPARK_CHARS[-1])
        self.assertTrue(all(ord(c) < 128 for c in with_missing))


class DeltaFormattingTests(unittest.TestCase):
    def test_higher_is_better(self) -> None:
        self.assertEqual(
            tracker.format_delta(100, 125, better="higher", precision=0),
            "+25 (+25.0%) [better]",
        )
        self.assertEqual(
            tracker.format_delta(100, 80, better="higher", precision=0),
            "-20 (-20.0%) [worse]",
        )

    def test_lower_is_better(self) -> None:
        self.assertEqual(
            tracker.format_delta(1.32, 0.51, unit="ms", better="lower", precision=2),
            "-0.81 ms (-61.4%) [better]",
        )
        self.assertEqual(
            tracker.format_delta(24584, 24654, unit="lines", better="lower", precision=0),
            "+70 lines (+0.3%) [worse]",
        )

    def test_zero_and_missing(self) -> None:
        self.assertEqual(tracker.format_delta(None, 10), "—")
        self.assertEqual(tracker.format_delta(10, None), "—")
        self.assertEqual(tracker.format_delta(4.29, 4.29, unit="ms", precision=2), "0.00 ms (0.0%)")


class UpsertAndPersistenceTests(unittest.TestCase):
    def test_append_update_skip_and_order_preservation(self) -> None:
        trends = {"schema_version": 1, "updated_at": "2026-12-03T00:00:00Z", "waves": []}
        w1 = _make_sample_snapshot("wave1", "Wave 1", "aaa1111", kernel_lines=24513)
        w2 = _make_sample_snapshot("wave2", "Wave 2", "bbb2222", kernel_lines=24584)
        trends, act1 = tracker.upsert_snapshot(trends, w1)
        trends, act2 = tracker.upsert_snapshot(trends, w2)
        self.assertEqual(act1, "appended")
        self.assertEqual(act2, "appended")
        self.assertEqual([w["wave_id"] for w in trends["waves"]], ["wave1", "wave2"])

        # Update wave1 in-place without reordering or duplicating
        w1_updated = _make_sample_snapshot("wave1", "Wave 1 Updated", "aaa1112", kernel_lines=24500)
        trends, act3 = tracker.upsert_snapshot(trends, w1_updated, replace_existing=True)
        self.assertEqual(act3, "updated")
        self.assertEqual(len(trends["waves"]), 2)
        self.assertEqual([w["wave_id"] for w in trends["waves"]], ["wave1", "wave2"])
        self.assertEqual(trends["waves"][0]["kernel"]["non_blank_lines"], 24500)

        # Skip when replace_existing=False
        w1_skip = _make_sample_snapshot("wave1", "Should Skip", "aaa9999", kernel_lines=20000)
        trends, act4 = tracker.upsert_snapshot(trends, w1_skip, replace_existing=False)
        self.assertEqual(act4, "skipped")
        self.assertEqual(trends["waves"][0]["kernel"]["non_blank_lines"], 24500)

    def test_empty_wave_id_raises(self) -> None:
        trends = {"schema_version": 1, "updated_at": "2026-12-03T00:00:00Z", "waves": []}
        with self.assertRaises(ValueError):
            tracker.upsert_snapshot(trends, {"wave_id": "   "})


class LiveCollectionAndCLITests(unittest.TestCase):
    def _build_synthetic_repo(self, root: Path) -> None:
        (root / "kernel/src").mkdir(parents=True)
        (root / "kernel/src/main.rs").write_text("fn main() {\n    // line 2\n\n    loop {}\n}\n", encoding="utf-8")
        (root / "scripts/tests").mkdir(parents=True)
        (root / "scripts/tests/test_kernel_design_guardrails.py").write_text(
            "KERNEL_LINE_BUDGET = 100\ndef test_budget():\n    pass\n",
            encoding="utf-8",
        )
        (root / "scripts/tests/test_extra.py").write_text(
            "def test_one():\n    pass\ndef test_two():\n    pass\n",
            encoding="utf-8",
        )
        (root / "fuzz/seeds/f_alpha").mkdir(parents=True)
        (root / "fuzz/Cargo.toml").write_text(
            '[package]\nname = "fuzz"\n[[bin]]\nname = "f_alpha"\npath = "fuzz_targets/f_alpha.rs"\n',
            encoding="utf-8",
        )
        (root / "fuzz/seeds/f_alpha/seed1.bin").write_bytes(b"abc")
        (root / "fuzz/seeds/f_alpha/seed2.bin").write_bytes(b"def")

        (root / "docs/handoff/ledger").mkdir(parents=True)
        (root / "docs/handoff/ledger/2026-12-02-w4-l9-trends.md").write_text("# Ledger\n", encoding="utf-8")
        (root / "docs/handoff/ledger/2026-11-01-old.md").write_text("# Old\n", encoding="utf-8")

        (root / "docs/perf").mkdir(parents=True)
        (root / "docs/perf/SCOREBOARD.md").write_text(
            "\n".join(
                [
                    "## Headline 8-Metric Scoreboard (SexOS vs Ubuntu Linux)",
                    "",
                    "| # | Metric | Unit | Better | SexOS (KVM Med-of-3) | Linux (KVM Med-of-3) | KVM Ratio | Verified TCG Baseline | Status |",
                    "| :-: | :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |",
                    "| 1 | Null syscall (1 core) | `cycles/call` | Lower | *pending KVM run* | *pending KVM run* | *pending KVM run* | 2 cycles/call | *pending KVM run* |",
                    "",
                    "## Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)",
                    "",
                    "| Component | Metric | Unit | Better | Measured (Wave 1/2) | Budget | Status | Speedup / Notes |",
                    "| :--- | :--- | :---: | :---: | :---: | :---: | :---: | :--- |",
                    "| `sexdisplay` | 1080p SIMD alpha-over frame time | `ms` | Lower | **0.49** ms | <= 4.0 ms | PASS | ok |",
                    "| `sexdisplay` | 1080p SIMD glass-blur frame time | `ms` | Lower | **4.10** ms | <= 8.0 ms | PASS | ok |",
                    "| `sex-vt` | sex-vt 160x48 full-frame render | `ms` | Lower | **1.40** ms | <= 8.0 ms | PASS | ok |",
                    "| `vellum (apps/pdf)` | Vellum 1080p PDF page render | `ms` | Lower | **18.50** ms | <= 50.0 ms | PASS | ok |",
                    "| `sex-pdx` | SWAR ELF opcode scan throughput | `MB/s` | Higher | **6,500.0** MB/s | >= 2,000 MB/s | PASS | ok |",
                ]
            )
            + "\n",
            encoding="utf-8",
        )

    def test_collect_live_and_scoreboard_json_ingestion(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._build_synthetic_repo(root)

            sb_json = root / "scoreboard.json"
            sb_json.write_text(
                json.dumps(
                    {
                        "headline": [
                            {"id": "null_syscall_1c", "sexos_kvm": 142.5, "tcg_baseline": 2},
                            {"id": "ipc_roundtrip_1c", "sexos_kvm": 980.0, "tcg_baseline": 55},
                        ]
                    }
                ),
                encoding="utf-8",
            )

            snap = tracker.collect_live_snapshot(
                root=root,
                wave_id="wave4",
                label="Wave 4",
                scoreboard_json=sb_json,
            )
            self.assertEqual(snap["kernel"]["non_blank_lines"], 4)
            self.assertEqual(snap["kernel"]["budget"], 100)
            self.assertEqual(snap["kernel"]["headroom_lines"], 96)
            self.assertEqual(snap["desktop_ui"]["sexdisplay_alpha_over_1080p_ms"], 0.49)
            self.assertEqual(snap["desktop_ui"]["swar_elf_scan_mb_s"], 6500.0)
            self.assertEqual(snap["fuzz"]["target_count"], 1)
            self.assertEqual(snap["fuzz"]["total_seed_files"], 2)
            self.assertEqual(snap["handoff"]["total_ledger_files"], 2)
            self.assertEqual(snap["handoff"]["recent_wave_ledgers"], 1)
            self.assertEqual(snap["tests"]["test_file_count"], 2)
            self.assertEqual(snap["tests"]["test_method_count"], 3)
            self.assertEqual(snap["kvm"]["headline_measured"], 2)
            self.assertEqual(snap["kvm"]["metrics"]["null_syscall_1c"], 142.5)

    def test_cli_record_and_render_end_to_end(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            self._build_synthetic_repo(root)
            trends_json = root / "docs/perf/trends.json"
            trends_md = root / "docs/perf/TRENDS.md"

            rc1 = tracker.main(
                [
                    "--root",
                    str(root),
                    "--trends-json",
                    str(trends_json),
                    "--markdown-out",
                    str(trends_md),
                    "record",
                    "--wave-id",
                    "wave4",
                    "--label",
                    "Wave 4",
                ]
            )
            self.assertEqual(rc1, 0)
            self.assertTrue(trends_json.is_file())
            self.assertTrue(trends_md.is_file())

            # Re-recording with --no-overwrite should succeed without duplicating
            rc2 = tracker.main(
                [
                    "--root",
                    str(root),
                    "--trends-json",
                    str(trends_json),
                    "--markdown-out",
                    str(trends_md),
                    "record",
                    "--wave-id",
                    "wave4",
                    "--no-overwrite",
                ]
            )
            self.assertEqual(rc2, 0)
            data = json.loads(trends_json.read_text(encoding="utf-8"))
            self.assertEqual(len(data["waves"]), 1)

            # Standalone render subcommand
            trends_md.unlink()
            rc3 = tracker.main(
                [
                    "--root",
                    str(root),
                    "--trends-json",
                    str(trends_json),
                    "--markdown-out",
                    str(trends_md),
                    "render",
                ]
            )
            self.assertEqual(rc3, 0)
            self.assertIn("# SexOS Multi-Wave Performance & Engineering Trends", trends_md.read_text(encoding="utf-8"))


class MarkdownRenderingTests(unittest.TestCase):
    def test_renders_all_sections_and_kvm_table_when_present(self) -> None:
        trends = {
            "schema_version": 1,
            "updated_at": "2026-12-03T04:15:00Z",
            "waves": [
                _make_sample_snapshot(
                    "baseline",
                    "Baseline",
                    "236e25a3a",
                    kernel_lines=24248,
                    alpha_ms=1.32,
                    blur_ms=8.02,
                    vt_ms=None,
                    pdf_ms=None,
                    swar_mb_s=982.3,
                    fuzz_targets=27,
                    fuzz_seeds=69,
                    ledgers=349,
                    recent_ledgers=0,
                    test_files=165,
                    test_methods=1507,
                    kvm_metrics={"null_syscall_1c": 160.0},
                ),
                _make_sample_snapshot(
                    "wave1",
                    "Wave 1",
                    "777a42af3",
                    kernel_lines=24513,
                    alpha_ms=0.51,
                    blur_ms=4.29,
                    vt_ms=1.52,
                    pdf_ms=20.0,
                    swar_mb_s=6253.2,
                    fuzz_targets=38,
                    fuzz_seeds=83,
                    ledgers=359,
                    recent_ledgers=10,
                    test_files=167,
                    test_methods=1527,
                    kvm_metrics={"null_syscall_1c": 140.0},
                ),
            ],
        }
        md = tracker.render_markdown_report(trends)
        self.assertIn("## Executive Summary", md)
        self.assertIn("## 1. Kernel Line Budget & Headroom", md)
        self.assertIn("## 2. Desktop UI & Interactive Responsiveness", md)
        self.assertIn("## 3. Fuzz Target & Seed Corpus Growth", md)
        self.assertIn("## 4. Handoff Ledger & Automated Test Counts", md)
        self.assertIn("## 5. Core OS-vs-Linux KVM Scoreboard Trend", md)
        self.assertIn("Null syscall (1 core)", md)
        self.assertIn("-20.0 cycles/call (-12.5%) [better]", md)
        self.assertIn("-0.81 ms (-61.4%) [better]", md)

    def test_repo_seeded_trends_files_are_valid(self) -> None:
        trends_path = REPO_ROOT / "docs/perf/trends.json"
        md_path = REPO_ROOT / "docs/perf/TRENDS.md"
        self.assertTrue(trends_path.is_file(), "docs/perf/trends.json must exist")
        self.assertTrue(md_path.is_file(), "docs/perf/TRENDS.md must exist")

        data = json.loads(trends_path.read_text(encoding="utf-8"))
        self.assertEqual(data.get("schema_version"), 1)
        wave_ids = [w["wave_id"] for w in data.get("waves", [])]
        for required in ("baseline", "wave1", "wave2", "wave3"):
            self.assertIn(required, wave_ids)

        md_text = md_path.read_text(encoding="utf-8")
        self.assertIn("Baseline (origin/master)", md_text)
        self.assertIn("236e25a3a", md_text)
        self.assertIn("777a42af3", md_text)
        self.assertIn("88cc61856", md_text)
        self.assertIn("c8885106e", md_text)


if __name__ == "__main__":
    unittest.main()
