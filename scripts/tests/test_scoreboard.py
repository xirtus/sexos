#!/usr/bin/env python3
"""Unit tests for the SexOS vs Linux KVM scoreboard aggregation, parsing, median of 3,
Markdown table formatting, $GITHUB_STEP_SUMMARY output, and kernel-probe fallback."""
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(ROOT / "tools" / "bench" / "linux"))

import bench_median
import program_bench_gate
import run_kvm


def _write_run(root, group, idx, data):
    d = root / f"{group}-{idx}"
    d.mkdir(parents=True, exist_ok=True)
    (d / "bench.json").write_text(json.dumps(data))


class TestBenchParsers(unittest.TestCase):
    def test_sexos_core_tcp_and_idle_parsers(self):
        core_log = "\n".join(
            [
                "[bench] name=null_syscall ops=20000 cycles=420 per=call",
                "[bench] name=memory_query ops=20000 cycles=510 per=call",
                "[bench] name=yield ops=2000 cycles=900 per=yield",
                "[bench] name=alloc_touch ops=32 cycles=1000000 per=MiB",
                "[bench] name=memcpy ops=32 cycles=400000 per=MiB",
                "[bench] name=file_write ops=4 cycles=2000000 per=MiB",
                "[bench] name=file_read ops=4 cycles=1500000 per=MiB",
                "[bench] name=file_read_4k ops=256 cycles=25000 per=read",
                "[bench] name=file_stat ops=500 cycles=1200 per=call",
                "[bench] name=file_create ops=64 cycles=18000 per=call",
                "[bench] name=ipc_roundtrip ops=2000 cycles=3100 per=trip",
            ]
        )
        parsed = program_bench_gate.parse_bench_results(core_log)
        self.assertTrue(program_bench_gate.REQUIRED_BENCH_NAMES.issubset(parsed.keys()))
        self.assertEqual(parsed["file_create"], 18000)

        tcp_log = (
            "[bench] name=tcp_loopback ops=2 cycles=12000000 per=MiB\n"
            "[bench.tcp] bytes=2097152 elapsed_ms=25 mib_s_x100=8000\n"
        )
        tcp = program_bench_gate.parse_tcp_results(tcp_log)
        self.assertEqual(tcp["tcp_loopback"], 12000000)
        self.assertEqual(tcp["tcp_loopback_mib_s"], 80.0)
        self.assertEqual(tcp["tcp_loopback_ms"], 25)

        idle_log = "[bench.idle] elapsed_ms=2001 cores=1 idle_pct_x10=987\n"
        idle = program_bench_gate.parse_idle_results(idle_log)
        self.assertEqual(idle["idle_pct"], 98.7)
        self.assertNotIn("idle_wakeups_per_s", idle)

        idle_with_probe = "[bench.idle] elapsed_ms=2000 cores=1 idle_pct_x10=991 wakeups_per_s_x100=4250\n"
        idle2 = program_bench_gate.parse_idle_results(idle_with_probe)
        self.assertEqual(idle2["idle_wakeups_per_s"], 42.5)

    def test_linux_bench_parser(self):
        log = "\n".join(
            [
                "[bench] name=boot_to_init ops=1 cycles=500000000 per=boot",
                "[bench] name=null_syscall ops=20000 cycles=350 per=call",
                "[bench] name=ipc_roundtrip ops=2000 cycles=9500 per=trip",
                "[bench] name=file_read_4k ops=256 cycles=1400 per=read",
                "[bench] name=file_stat ops=500 cycles=900 per=call",
                "[bench] name=file_create ops=64 cycles=6200 per=call",
                "[bench] name=app_launch ops=32 cycles=2500000 per=launch",
                "[bench.metric] name=app_launch_ms_x100 value=145",
                "[bench] name=tcp_loopback ops=16 cycles=800000 per=MiB",
                "[bench.tcp] bytes=16777216 elapsed_ms=10 mib_s_x100=160000",
                "[bench.idle] elapsed_ms=2000 intr_delta=510 wakeups_per_s_x100=25500",
                "[bench.done]",
            ]
        )
        parsed = run_kvm.parse_linux_bench_output(log, boot_to_init_ms=412.64)
        self.assertEqual(parsed["null_syscall"], 350)
        self.assertEqual(parsed["file_create"], 6200)
        self.assertEqual(parsed["file_read_4k"], 1400)
        self.assertEqual(parsed["app_launch_ms"], 1.45)
        self.assertEqual(parsed["tcp_loopback_mib_s"], 1600.0)
        self.assertEqual(parsed["idle_wakeups_per_s"], 255.0)
        self.assertEqual(parsed["boot_to_init_ms"], 412.6)


class TestScoreboardAggregationAndFormatting(unittest.TestCase):
    def _populate_fixture(self, root, *, include_sexos_wakeups=False):
        sexos_1c = [
            {"null_syscall": 410, "ipc_roundtrip": 3000, "file_create": 17000, "file_stat": 1100, "file_read_4k": 24000, "tcp_loopback_mib_s": 78.5, "idle_pct": 98.2},
            {"null_syscall": 430, "ipc_roundtrip": 3200, "file_create": 19000, "file_stat": 1300, "file_read_4k": 26000, "tcp_loopback_mib_s": 82.0, "idle_pct": 98.9},
            {"null_syscall": 420, "ipc_roundtrip": 3100, "file_create": 18000, "file_stat": 1200, "file_read_4k": 25000, "tcp_loopback_mib_s": 80.25, "idle_pct": 98.6},
        ]
        if include_sexos_wakeups:
            for r, w in zip(sexos_1c, (40.0, 46.0, 42.5)):
                r["idle_wakeups_per_s"] = w
        for i, d in enumerate(sexos_1c, 1):
            _write_run(root, "1core-pku", i, d)

        for i, v in enumerate((380, 400, 390), 1):
            _write_run(root, "1core-nopku", i, {"null_syscall": v, "ipc_roundtrip": 2900, "file_create": 17500, "file_stat": 1150, "file_read_4k": 24500})

        for i, (ipc, fc, fs, fr) in enumerate(((4100, 19000, 1400, 27000), (4500, 21000, 1600, 29000), (4300, 20000, 1500, 28000)), 1):
            _write_run(root, "4core-nopku", i, {"null_syscall": 395, "ipc_roundtrip": ipc, "file_create": fc, "file_stat": fs, "file_read_4k": fr})

        for i, (sc, ipc, fc, fs, fr, al, tcp, w) in enumerate(
            (
                (340, 9200, 6000, 880, 1350, 1.30, 1500.0, 240.0),
                (360, 9800, 6400, 920, 1450, 1.60, 1700.0, 270.0),
                (350, 9500, 6200, 900, 1400, 1.45, 1600.0, 255.0),
            ),
            1,
        ):
            _write_run(
                root,
                "linux-1core",
                i,
                {
                    "kernel": "vmlinuz-6.8.0-ubuntu",
                    "null_syscall": sc,
                    "ipc_roundtrip": ipc,
                    "file_create": fc,
                    "file_stat": fs,
                    "file_read_4k": fr,
                    "app_launch_ms": al,
                    "tcp_loopback_mib_s": tcp,
                    "idle_wakeups_per_s": w,
                    "boot_to_init_ms": 480.0 + i * 10,
                },
            )

        for i, (ipc, fc, fs, fr, bms) in enumerate(
            (
                (11000, 6500, 910, 1420, 410.0),
                (12000, 6900, 950, 1500, 450.0),
                (11500, 6700, 930, 1460, 430.0),
            ),
            1,
        ):
            _write_run(
                root,
                "linux-4core",
                i,
                {
                    "kernel": "vmlinuz-6.8.0-ubuntu",
                    "null_syscall": 355,
                    "ipc_roundtrip": ipc,
                    "file_create": fc,
                    "file_stat": fs,
                    "file_read_4k": fr,
                    "boot_to_init_ms": bms,
                },
            )

    def test_medians_of_3_and_pending_idle_probe(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._populate_fixture(root, include_sexos_wakeups=False)
            m = bench_median.medians(root)
            self.assertEqual(m["1core-pku"]["runs"], 3)
            self.assertEqual(m["1core-pku"]["null_syscall"], 420)
            self.assertEqual(m["1core-pku"]["tcp_loopback_mib_s"], 80.25)
            self.assertEqual(m["1core-pku"]["spread"]["null_syscall"], [410, 430])
            self.assertEqual(m["linux-1core"]["idle_wakeups_per_s"], 255.0)
            self.assertEqual(m["linux-4core"]["boot_to_init_ms"], 430.0)

            boot_times = {"median_ms": {"desktop_ready": 1850.0}}
            start_times = {"jot": {"from_command_ms": [95, 110, 102]}}
            rows = bench_median.build_scoreboard_rows(
                m,
                boot_times=boot_times,
                start_times=start_times,
                ipc2_1core={"ipc2_roundtrip": 1400},
                ipc2_4core={"ipc2_roundtrip": 2200},
            )
            by_key = {(r["metric"], r["cores"]): r for r in rows}

            # All 7 required metric families present
            self.assertEqual(by_key[("Syscall (`null_syscall`)", "1 (PKU)")]["sexos"], "420 cycles/call")
            self.assertEqual(by_key[("Syscall (`null_syscall`)", "1 (PKU)")]["linux"], "350 cycles/call")
            self.assertEqual(by_key[("Syscall (`null_syscall`)", "1 (PKU)")]["ratio"], "1.20x")
            self.assertEqual(by_key[("IPC round trip (`ipc_roundtrip`)", "1")]["sexos"], "3,100 cycles/trip")
            self.assertEqual(by_key[("IPC round trip (`ipc_roundtrip`)", "4")]["sexos"], "4,300 cycles/trip")
            self.assertEqual(by_key[("File create (`file_create`)", "1")]["sexos"], "18,000 cycles/call")
            self.assertEqual(by_key[("File stat (`file_stat`)", "4")]["sexos"], "1,500 cycles/call")
            self.assertEqual(by_key[("File read 4K (`file_read_4k`)", "1")]["linux"], "1,400 cycles/read")
            self.assertEqual(by_key[("App launch to first frame", "1")]["sexos"], "102.0 ms")
            self.assertEqual(by_key[("Boot to desktop", "4")]["sexos"], "1,850.0 ms")
            self.assertEqual(by_key[("Boot to desktop", "4")]["linux"], "430.0 ms")
            self.assertEqual(by_key[("Loopback TCP throughput", "1")]["sexos"], "80.25 MiB/s")
            self.assertEqual(by_key[("Loopback TCP throughput", "1")]["direction"], "↑ higher")
            self.assertEqual(by_key[("Idle wakeups per second", "1")]["sexos"], "PENDING (kernel probe)")
            self.assertIn("98.6%", by_key[("Idle wakeups per second", "1")]["notes"])
            self.assertEqual(by_key[("Idle wakeups per second", "1")]["linux"], "255.00 wakeups/s")

    def test_idle_wakeups_auto_upgrades_when_kernel_probe_present(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._populate_fixture(root, include_sexos_wakeups=True)
            m = bench_median.medians(root)
            rows = bench_median.build_scoreboard_rows(m)
            idle_row = next(r for r in rows if r["metric"] == "Idle wakeups per second")
            self.assertEqual(idle_row["sexos"], "42.50 wakeups/s")
            self.assertEqual(idle_row["linux"], "255.00 wakeups/s")
            self.assertEqual(idle_row["ratio"], "0.17x")

    def test_cli_writes_scoreboard_md_and_github_step_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._populate_fixture(root)
            boot_json = root / "boot-times.json"
            boot_json.write_text(json.dumps({"median_ms": {"desktop_ready": 1700}}))
            start_json = root / "start-times.json"
            start_json.write_text(json.dumps({"jot": {"from_command_ms": [80, 90, 85]}}))
            md_out = root / "SCOREBOARD.md"
            summary_file = root / "step_summary.md"

            old_env = os.environ.get("GITHUB_STEP_SUMMARY")
            os.environ["GITHUB_STEP_SUMMARY"] = str(summary_file)
            try:
                rc = bench_median.main(
                    [
                        str(root),
                        "--boot-times", str(boot_json),
                        "--start-times", str(start_json),
                        "--host-cpu", "AMD EPYC 7763",
                        "--scoreboard-md", str(md_out),
                        "--summary",
                    ]
                )
            finally:
                if old_env is None:
                    os.environ.pop("GITHUB_STEP_SUMMARY", None)
                else:
                    os.environ["GITHUB_STEP_SUMMARY"] = old_env

            self.assertEqual(rc, 0)
            self.assertTrue((root / "medians.json").is_file())
            md_text = md_out.read_text()
            self.assertIn("# SexOS vs Linux Scoreboard", md_text)
            self.assertIn("AMD EPYC 7763", md_text)
            self.assertIn("vmlinuz-6.8.0-ubuntu", md_text)
            self.assertIn("| Metric | Cores | SexOS (median of 3) | Linux Ubuntu (median of 3) | SexOS / Linux | Better | Notes |", md_text)
            self.assertIn("85.0 ms", md_text)
            self.assertIn("1,700.0 ms", md_text)
            self.assertTrue(summary_file.is_file())
            self.assertIn("# SexOS vs Linux Scoreboard", summary_file.read_text())


if __name__ == "__main__":
    unittest.main()
