#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for the SexOS-vs-Linux KVM Scoreboard and median aggregation."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import bench_median
import sexos_vs_linux_scoreboard as sb


class ParsingTests(unittest.TestCase):
    def test_parse_bench_serial_cycles_and_metrics(self):
        log = """
[boot] starting
[bench] name=null_syscall ops=20000 cycles=142 per=call
[bench] name=ipc_roundtrip ops=2000 cycles=1850 per=trip
[bench] name=file_create ops=500 cycles=4200 per=op
[bench] name=file_stat ops=500 cycles=610 per=call
[bench] name=file_read_4k ops=256 cycles=3100 per=read
[bench] name=loopback_tcp ops=64 cycles=980000 per=MiB
[bench.metric] name=loopback_tcp_mib_s value=2450.125 unit=MiB/s
[bench.metric] name=idle_wakeups_per_s value=12.500 unit=wakeups/s
[bench.metric] name=boot_to_init_ms value=412.750 unit=ms
[bench.done]
"""
        parsed = sb.parse_bench_serial(log)
        self.assertEqual(parsed["null_syscall"], 142)
        self.assertEqual(parsed["ipc_roundtrip"], 1850)
        self.assertEqual(parsed["file_create"], 4200)
        self.assertEqual(parsed["file_stat"], 610)
        self.assertEqual(parsed["file_read_4k"], 3100)
        self.assertEqual(parsed["loopback_tcp"], 980000)
        self.assertAlmostEqual(parsed["loopback_tcp_mib_s"], 2450.125)
        self.assertAlmostEqual(parsed["idle_wakeups_per_s"], 12.5)
        self.assertAlmostEqual(parsed["boot_to_init_ms"], 412.75)

    def test_parse_idle_wakeups_from_sched_active_skips_first_window(self):
        log = """
[sched.active] tick=100 second_distinct=8 window_peak=3 switches=240 domains=0xff
[sched.active] tick=200 second_distinct=2 window_peak=1 switches=10 domains=0x03
[sched.active] tick=300 second_distinct=2 window_peak=1 switches=14 domains=0x03
"""
        self.assertAlmostEqual(sb.parse_idle_wakeups_serial(log), 12.0)

    def test_parse_idle_wakeups_prefers_explicit_metric(self):
        log = "[bench.metric] name=idle_wakeups_per_s value=7.250 unit=wakeups/s\n"
        self.assertAlmostEqual(sb.parse_idle_wakeups_serial(log), 7.25)

    def test_parse_boot_times_and_virtio_net_json(self):
        boot_json = {"median_ms": {"kernel_entry": 120, "desktop_ready": 845.5}}
        self.assertAlmostEqual(sb.parse_boot_times_json(boot_json), 845.5)
        self.assertIsNone(sb.parse_boot_times_json({}))

        net_json_kib = {"throughput": {"kib_per_s": 512000.0}}
        self.assertAlmostEqual(sb.parse_virtio_net_json(net_json_kib), 500.0)
        net_json_mib = {"throughput_mib_s": 1234.5678}
        self.assertAlmostEqual(sb.parse_virtio_net_json(net_json_mib), 1234.568)

    def test_parse_climax_summary_geometric_mean(self):
        ratios = sb.parse_climax_summary(sb.CLIMAX_SUBSYSTEMS_BASELINE)
        self.assertAlmostEqual(ratios["climax_compute_ratio"], 113.0, places=1)
        self.assertAlmostEqual(ratios["climax_cache_ratio"], 155.2, places=1)


class MedianAggregationTests(unittest.TestCase):
    def test_aggregate_samples_int_and_float(self):
        int_agg = bench_median.aggregate_samples([300, 100, 200])
        self.assertEqual(int_agg, {"runs": 3, "median": 200, "min": 100, "max": 300})
        self.assertIsInstance(int_agg["median"], int)

        flt_agg = bench_median.aggregate_samples([10.5, 20.5, 15.25])
        self.assertEqual(flt_agg, {"runs": 3, "median": 15.25, "min": 10.5, "max": 20.5})

        with self.assertRaises(ValueError):
            bench_median.aggregate_samples([])

    def test_bench_median_directory_and_cli(self):
        with tempfile.TemporaryDirectory(prefix="sexos-med-") as tmp:
            root = Path(tmp)
            samples = [
                ("1core-pku-1", {"accel": "kvm", "null_syscall": 150, "ipc_roundtrip": 2100, "loopback_tcp_mib_s": 1800.0}),
                ("1core-pku-2", {"accel": "kvm", "null_syscall": 140, "ipc_roundtrip": 1900, "loopback_tcp_mib_s": 2100.5}),
                ("1core-pku-3", {"accel": "kvm", "null_syscall": 160, "ipc_roundtrip": 2000, "loopback_tcp_mib_s": 1950.25}),
            ]
            for name, payload in samples:
                d = root / name
                d.mkdir()
                (d / "bench.json").write_text(json.dumps(payload))

            res = bench_median.medians(root)
            self.assertIn("1core-pku", res)
            row = res["1core-pku"]
            self.assertEqual(row["runs"], 3)
            self.assertEqual(row["null_syscall"], 150)
            self.assertEqual(row["ipc_roundtrip"], 2000)
            self.assertAlmostEqual(row["loopback_tcp_mib_s"], 1950.25)
            self.assertEqual(row["spread"]["null_syscall"], [140, 160])

            # Verify CLI backward-compatible output and medians.json creation
            rc = bench_median.main([str(root)])
            self.assertEqual(rc, 0)
            written = json.loads((root / "medians.json").read_text())
            self.assertEqual(written["1core-pku"]["null_syscall"], 150)


class RegressionDetectionTests(unittest.TestCase):
    def test_lower_and_higher_is_better_regressions(self):
        baseline = {
            "null_syscall_1c": {"sexos": {"median": 100}},
            "ipc_roundtrip_1c": {"sexos": {"median": 1000}},
            "loopback_tcp_throughput": {"sexos": {"median": 2000.0}},
            "boot_to_desktop": {"sexos": {"median": 1000.0}},
        }
        current = {
            "null_syscall_1c": {"sexos": {"median": 115}},         # +15% worse -> REGRESSION
            "ipc_roundtrip_1c": {"sexos": {"median": 850}},        # -15% better -> IMPROVED
            "loopback_tcp_throughput": {"sexos": {"median": 1700.0}},  # -15% worse -> REGRESSION
            "boot_to_desktop": {"sexos": {"median": 1050.0}},      # +5% within 10% -> OK
        }
        passed, findings = sb.detect_regressions(current, baseline, threshold_pct=10.0)
        self.assertFalse(passed)
        by_id = {f["metric"]: f for f in findings}
        self.assertEqual(by_id["null_syscall_1c"]["status"], "REGRESSION")
        self.assertAlmostEqual(by_id["null_syscall_1c"]["delta_pct"], 15.0)
        self.assertEqual(by_id["ipc_roundtrip_1c"]["status"], "IMPROVED")
        self.assertEqual(by_id["loopback_tcp_throughput"]["status"], "REGRESSION")
        self.assertAlmostEqual(by_id["loopback_tcp_throughput"]["delta_pct"], 15.0)
        self.assertEqual(by_id["boot_to_desktop"]["status"], "OK")
        self.assertEqual(by_id["file_create_1c"]["status"], "PENDING")

    def test_all_ok_passes(self):
        baseline = {"null_syscall_1c": {"sexos": {"median": 100}}}
        current = {"null_syscall_1c": {"sexos": {"median": 105}}}
        passed, _ = sb.detect_regressions(current, baseline, threshold_pct=10.0)
        self.assertTrue(passed)


class ScoreboardRenderingAndCLITests(unittest.TestCase):
    def test_compute_ratio_text(self):
        lower = sb.METRIC_BY_ID["null_syscall_1c"]
        higher = sb.METRIC_BY_ID["loopback_tcp_throughput"]
        ratio_only = sb.METRIC_BY_ID["climax_compute_ratio"]
        self.assertEqual(sb.compute_ratio_text(lower, 100, 200), "2.00x faster")
        self.assertEqual(sb.compute_ratio_text(lower, 200, 100), "2.00x slower")
        self.assertEqual(sb.compute_ratio_text(higher, 3000, 1500), "2.00x higher")
        self.assertEqual(sb.compute_ratio_text(higher, 750, 1500), "2.00x lower")
        self.assertEqual(sb.compute_ratio_text(ratio_only, 113.0, 100.0), "113.0%")
        self.assertEqual(sb.compute_ratio_text(lower, None, 100), sb.PENDING_MARKER)

    def test_render_markdown_seed_baseline_has_all_8_groups_and_pending(self):
        doc = sb.build_scoreboard()
        md = sb.render_markdown(doc)
        self.assertIn("Standing KVM Performance Scoreboard", md)
        self.assertIn("pending KVM run", md)
        self.assertIn("0/15", md)
        for spec in sb.HEADLINE_METRICS:
            self.assertIn(spec.label, md)
        # Verified baseline values from docs/PERFORMANCE_REPORT_2026_11_14.md & CLIMAX doc
        self.assertIn("6,244.9 ms", md)
        self.assertIn("1,368.4 ms", md)
        self.assertIn("113.0%", md)
        self.assertIn("155.2%", md)

    def test_cli_end_to_end_kvm_ingestion_and_regression_gate(self):
        with tempfile.TemporaryDirectory(prefix="sexos-sb-") as tmp:
            root = Path(tmp)
            sexos_dir = root / "sexos"
            linux_dir = root / "linux"
            for run in (1, 2, 3):
                for cfg, null_c, ipc_c, fcreate_c, fstat_c, fread_c in (
                    ("1core-pku", 130 + run * 10, 1200 + run * 50, 3000 + run * 100, 200 + run * 10, 4000 + run * 100),
                    ("4core-pku", 140 + run * 10, 1600 + run * 50, 3200 + run * 100, 210 + run * 10, 4200 + run * 100),
                ):
                    d = sexos_dir / f"{cfg}-{run}"
                    d.mkdir(parents=True)
                    (d / "bench.json").write_text(json.dumps({
                        "null_syscall": null_c,
                        "ipc_roundtrip": ipc_c,
                        "file_create": fcreate_c,
                        "file_stat": fstat_c,
                        "file_read_4k": fread_c,
                        "loopback_tcp_mib_s": 2000.0 + run * 100.0,
                        "idle_wakeups_per_s": 10.0 + run,
                    }))
                for cfg, null_c, ipc_c, fcreate_c, fstat_c, fread_c in (
                    ("1core", 300 + run * 10, 3500 + run * 50, 2500 + run * 100, 400 + run * 10, 2000 + run * 100),
                    ("4core", 310 + run * 10, 4200 + run * 50, 2600 + run * 100, 420 + run * 10, 2100 + run * 100),
                ):
                    d = linux_dir / f"{cfg}-{run}"
                    d.mkdir(parents=True)
                    (d / "bench.json").write_text(json.dumps({
                        "null_syscall": null_c,
                        "ipc_roundtrip": ipc_c,
                        "file_create": fcreate_c,
                        "file_stat": fstat_c,
                        "file_read_4k": fread_c,
                        "loopback_tcp_mib_s": 3000.0 + run * 100.0,
                        "idle_wakeups_per_s": 25.0 + run,
                        "boot_to_init_ms": 500.0 + run * 10.0,
                        "proc_spawn_ms": 1.2 + run * 0.1,
                    }))

            (sexos_dir / "boot-times.json").write_text(json.dumps({"median_ms": {"desktop_ready": 620.0}}))

            json_out = root / "scoreboard.json"
            md_out = root / "SCOREBOARD.md"
            rc = sb.main([
                "--sexos-dir", str(sexos_dir),
                "--linux-dir", str(linux_dir),
                "--json-out", str(json_out),
                "--markdown-out", str(md_out),
            ])
            self.assertEqual(rc, 0)
            data = json.loads(json_out.read_text())
            self.assertEqual(data["metrics"]["null_syscall_1c"]["sexos"]["median"], 150)
            self.assertEqual(data["metrics"]["null_syscall_1c"]["linux"]["median"], 320)
            self.assertEqual(data["metrics"]["null_syscall_1c"]["kvm_status"], "measured")
            self.assertEqual(data["metrics"]["ipc_roundtrip_4c"]["sexos"]["median"], 1700)
            self.assertEqual(data["metrics"]["boot_to_desktop"]["sexos"]["median"], 620.0)

            md = md_out.read_text()
            self.assertIn("2.13x faster", md)
            self.assertIn("Measured (KVM)", md)

            # Comparing against itself passes --fail-on-regression
            rc_ok = sb.main([
                "--input-json", str(json_out),
                "--compare-baseline", str(json_out),
                "--fail-on-regression",
            ])
            self.assertEqual(rc_ok, 0)

            # Injecting a 25% regression fails --fail-on-regression
            regressed = json.loads(json_out.read_text())
            regressed["metrics"]["null_syscall_1c"]["sexos"]["median"] = 200
            reg_path = root / "regressed.json"
            reg_path.write_text(json.dumps(regressed))
            rc_fail = sb.main([
                "--input-json", str(reg_path),
                "--compare-baseline", str(json_out),
                "--threshold-pct", "10",
                "--fail-on-regression",
            ])
            self.assertEqual(rc_fail, 1)

    def test_dry_run_kvm_plan(self):
        plan = sb.build_kvm_command_plan(
            iso=Path("sexos.iso"),
            source_disk=Path("disk.img"),
            linux_kernel=Path("/boot/vmlinuz"),
            work_dir=Path("/tmp/work"),
            runs=3,
        )
        # 3 runs * (sexos 1c + sexos 4c + linux 1c + linux 4c) = 12 commands
        self.assertEqual(len(plan), 12)
        linux_steps = [p for p in plan if p["label"].startswith("linux-")]
        self.assertEqual(len(linux_steps), 6)
        for step in linux_steps:
            self.assertEqual(step["env"]["BENCH_ACCEL"], "kvm")
            self.assertEqual(step["env"]["BENCH_CPU"], "host")


class LinuxHarnessContractTests(unittest.TestCase):
    def test_linux_run_sh_syntax_and_bench_c_markers(self):
        run_sh = ROOT / "tools/bench/linux/run.sh"
        bench_c = (ROOT / "tools/bench/linux/bench.c").read_text()
        subprocess.run(["bash", "-n", str(run_sh)], check=True)
        for marker in (
            '"null_syscall"',
            '"ipc_roundtrip"',
            '"file_create"',
            '"file_stat"',
            '"file_read_4k"',
            '"proc_spawn"',
            '"boot_to_init"',
            '"boot_to_init_ms"',
            '"loopback_tcp"',
            '"loopback_tcp_mib_s"',
            '"idle_wakeups_per_s"',
        ):
            self.assertIn(marker, bench_c)


class DesktopUIScoreboardV2Tests(unittest.TestCase):
    def test_seeded_wave1_desktop_metrics_and_markdown(self):
        doc = sb.build_scoreboard()
        self.assertEqual(doc["metadata"]["schema_version"], 2)
        desktop = doc["desktop_metrics"]
        self.assertEqual(len(desktop), len(sb.DESKTOP_METRICS))
        self.assertAlmostEqual(desktop["sexdisplay_alpha_over_1080p_ms"]["value"], 0.51)
        self.assertAlmostEqual(desktop["sexdisplay_glass_blur_1080p_ms"]["value"], 4.29)
        self.assertAlmostEqual(desktop["sex_vt_full_frame_160x48_ms"]["value"], 1.52)
        self.assertAlmostEqual(desktop["vellum_pdf_1080p_render_ms"]["value"], 20.0)
        self.assertAlmostEqual(desktop["swar_elf_scan_mb_s"]["value"], 6253.2)
        for spec in sb.DESKTOP_METRICS:
            self.assertEqual(desktop[spec.id]["budget_status"], "PASS")

        md = sb.render_markdown(doc)
        self.assertIn("Desktop UI & Interactive Responsiveness Metrics (Wave 1/2)", md)
        self.assertIn("5/5` within Wave 2 budget", md)
        self.assertIn("0.51", md)
        self.assertIn("4.29", md)
        self.assertIn("1.52", md)
        self.assertIn("6,253.2", md)

    def test_desktop_budget_and_regression_detection(self):
        alpha = sb.DESKTOP_METRIC_BY_ID["sexdisplay_alpha_over_1080p_ms"]
        swar = sb.DESKTOP_METRIC_BY_ID["swar_elf_scan_mb_s"]
        self.assertEqual(sb.evaluate_desktop_budget(alpha, 3.9), "PASS")
        self.assertEqual(sb.evaluate_desktop_budget(alpha, 4.5), "OVER_BUDGET")
        self.assertEqual(sb.evaluate_desktop_budget(swar, 2500.0), "PASS")
        self.assertEqual(sb.evaluate_desktop_budget(swar, 1500.0), "OVER_BUDGET")

        base = sb.build_scoreboard()["desktop_metrics"]
        cur = sb.build_scoreboard(desktop_overrides={
            "sex_vt_full_frame_160x48_ms": 2.00,   # +31.6% slower -> REGRESSION
            "swar_elf_scan_mb_s": 5000.0,          # -20.0% slower -> REGRESSION
            "sexdisplay_alpha_over_1080p_ms": 0.40,  # -21.6% faster -> IMPROVED
        })["desktop_metrics"]

        passed, findings = sb.detect_desktop_regressions(cur, base, threshold_pct=10.0)
        self.assertFalse(passed)
        by_id = {f["metric"]: f for f in findings}
        self.assertEqual(by_id["sex_vt_full_frame_160x48_ms"]["status"], "REGRESSION")
        self.assertEqual(by_id["swar_elf_scan_mb_s"]["status"], "REGRESSION")
        self.assertEqual(by_id["sexdisplay_alpha_over_1080p_ms"]["status"], "IMPROVED")
        self.assertEqual(by_id["vellum_pdf_1080p_render_ms"]["status"], "OK")

    def test_cli_desktop_json_override_and_regression_gate(self):
        with tempfile.TemporaryDirectory(prefix="sexos-sb-v2-") as tmp:
            root = Path(tmp)
            base_json = root / "base.json"
            cur_json = root / "cur.json"
            override_json = root / "desktop.json"
            md_out = root / "SCOREBOARD.md"

            rc0 = sb.main(["--seed-baseline", "--json-out", str(base_json)])
            self.assertEqual(rc0, 0)

            override_json.write_text(json.dumps({
                "sexdisplay_glass_blur_1080p_ms": 9.5,  # > 8.0 ms budget and > +10% regression
            }))
            rc1 = sb.main([
                "--desktop-json", str(override_json),
                "--json-out", str(cur_json),
                "--markdown-out", str(md_out),
                "--compare-baseline", str(base_json),
                "--threshold-pct", "10",
                "--fail-on-regression",
            ])
            self.assertEqual(rc1, 1)
            self.assertIn("**OVER BUDGET**", md_out.read_text())


if __name__ == "__main__":
    unittest.main()
