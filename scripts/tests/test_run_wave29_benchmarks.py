#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Unit tests for scripts/run_wave29_benchmarks.py."""
from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = SCRIPTS_DIR.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import run_wave29_benchmarks as bench  # noqa: E402


SAMPLE_OUTPUTS = {
    "display-and-ipc": """
running 3 tests
[bench_live_compositor_fast_paths] 1080p idle:           0.145 µs/frame | pixels_skipped_pct=100% (100.00%) | px=0
[bench_live_compositor_fast_paths] 1080p cursor-only:    0.612 µs/frame | pixels_skipped_pct=99% (99.95%) | px=1024
[bench_live_compositor_fast_paths] 1080p partial-damage: 14.250 µs/frame | pixels_skipped_pct=95% (95.40%) | px=95200 | occluders=1
[bench_zc_channel_16_batch_throughput] 16384 frames (1024 x 16-batches) in 120.50 µs => 135.97 M msgs/s (7.35 ns/msg)
[bench_sexbell_q15_pipeline_latency] 2000 x 128-sample blocks (4 streams + ducking + 64-tap Q15 FIR + 2-band comp): 18.420 µs/block | 0.69% of 2666.7 µs RT budget | duck_q15=16384 | low_gr_q8=12 high_gr_q8=8
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.12s
""",
    "kaleidoscope": """
running 6 tests
[bench_privacy_shields_and_blocker] DomainBlocker: 50000 reqs in 6.100 ms | 0.1220 us/req (122.0 ns/req) | 8.20 M req/s (blocked=15000)
[bench_privacy_shields_and_blocker] PrivacyShields+CNAME: 50000 reqs in 11.400 ms | 0.2280 us/req (228.0 ns/req) | 4.39 M req/s (blocked=20000, cname=5000)
[bench_frame_scheduler_240hz] 10000 frames in 0.450 ms | 0.0450 us/frame (45.0 ns/frame) | 22222.22 k frames/s | raf_coalesced=500
[bench_fetch_streams_and_websocket] ReadableStream/WritableStream pipe: 4096 chunks in 1.200 ms | 3413.33 MB/s | 3413.33 k chunks/s
[bench_fetch_streams_and_websocket] WsClient RFC 6455 masked encode+decode: 4096 round-trips (8192 frames, 1024B) in 4.100 ms | 1998.05 MB/s | 1998.05 k frames/s
[bench_cinema_handoff_sxch_codec] 10000 SXCH v1 round-trips (256B packet) in 5.200 ms | 0.5200 us/op (520.0 ns/op) | 1923.08 k ops/s
[bench_js_fast_vm_ic_and_regexp_antiredos] FastVm IC loop: 1000000 insts (999900 IC hits, 99.990% hit rate) in 8.000 ms | 125.00 M inst/s
[bench_js_fast_vm_ic_and_regexp_antiredos] RegExp anti-ReDoS `(a+)+b` vs 1000x'a'+'c': 200 runs in 1.400 ms | 7.00 us/match
[bench_html_shadow_dom_event_dispatch] 10000 composed dispatches across nested Open+Closed ShadowDom in 4.300 ms | 0.4300 us/dispatch | 2325.58 k dispatches/s
test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.15s
""",
    "storage-and-net": """
running 3 tests

[BENCH 1] SexFilesIoPipeline (2,000 x 4 KiB = 8192000 bytes / 7.81 MiB):
  Write (LZ4 + ChaCha20-Poly1305 + B+Tree): 145.60 MB/s (138.85 MiB/s) in 56.264 ms
  Read  (B+Tree + AEAD open + LZ4 decomp):  210.40 MB/s (200.65 MiB/s) in 38.935 ms
  Compression ratio: 22.50x (8192000 logical -> 364088 stored bytes, saved 7827912 bytes)

[BENCH 2] SexNetPipeline (50000 full egress QoS+WG LPM+encap + ingress ReplayWindow packets):
  Throughput: 1.850 M pkts/s (540.5 ns/pkt) in 27.027 ms
  Counters: shaped=50000, wg_encapped=50000, wg_ingress_accepted=50000, replays_dropped=10

[BENCH 3] X9FabricSession (60 frames, 1280x720 16x16 delta-XOR+RLE + 48kHz stereo IMA-ADPCM):
  Latency: 48.20 us/frame (20746.9 fps equivalent) in 2.892 ms
  Combined bandwidth compression: 14.80x (221184000 raw -> 14944864 wire bytes)
  Breakdown: Display 16.00x (220000000 -> 13750000 bytes) | Audio 4.00x (1184000 -> 296000 bytes)
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.14s
""",
    "studio": """
running 3 tests
[bench_splicy_timeline_and_keyframes] edits=10000 total=4.500 ms (0.450 µs/edit) | bezier_evals=100000 total=6.200 ms (16.129 M evals/s)
[bench_splicy_optical_retime_and_motion_track] frames=30 (160x90) | optical_retime=0.820 ms/frame | planar_track=0.410 ms/frame (locked=30/30, max_err=0.120 px) | combined=1.230 ms/frame
[bench_splicy_full_studio_delivery] iterations=100 total=12.400 ms (124.00 µs/project) | total_planned_frames=90000
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.08s
""",
    "ui-layout": """
running 4 tests
[bench_layout_arena_1000_nodes_240hz] frames=2000 nodes/frame=1000 elapsed=62.40 ms | 31.20 µs/frame (0.75% of 240Hz 4166.67 µs budget) | zero-realloc=OK (cap=1000/1000)
[bench_spring_animator_throughput] steps=1000000 elapsed=7.10 ms | 140.85 M steps/s (7.1 ns/step)
[bench_code_editor_multicursor_and_tokenize] 10-cursor batch edits: ops=2000 | 8.40 µs/op
[bench_code_editor_multicursor_and_tokenize] Rust tokenize (2000 lines, 84000 bytes, 14000 tokens/pass): 142.50 µs/op | 589.47 MB/s
[bench_code_editor_multicursor_and_tokenize] JS tokenize   (2000 lines, 78000 bytes, 12500 tokens/pass): 131.20 µs/op | 594.51 MB/s
[bench_wcag_design_tokens_audit] presets=5 (all AA PASS, HighContrast AAA PASS) | iters=10000 elapsed=9.80 ms | 0.98 µs/full-5-preset-audit (0.20 µs/preset, 11.2 ns/pair)
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s
""",
    "boot-dag": """
running 3 tests
[bench_cold_boot_under_1500ms] organs=13 waves=5 max_parallelism=7 | serial=1905 ms | critical_path=770 ms | wave_barrier=920 ms | speedup=59% (59.58%, 2.47x; barrier 51.71%) | budget=<1500 ms (headroom=730 ms) | profile=BareMetalModern legacy_flash_frames=0 settle_delay=0 ms
[proof_boot_dag_cycle_and_degraded_recovery] cycles=3/3_rejected self_dep=rejected missing_dep=rejected cap_guard=rejected | degraded_non_critical=(cufflinks+sexprint timeout -> print-spooler skipped, started=11/14, desktop_reached=true at 770 ms, critical_failure=false) | critical_fault=(sexdisplay fail -> desktop_reached=false, critical_failure=true)
[bench_boot_dag_dispatch_overhead] sexos_13_organs: iters=10000 elapsed=1.150 ms | 0.1150 µs/schedule (115.0 ns/schedule, 8.70 M schedules/s)
[bench_boot_dag_dispatch_overhead] max_32_organs:   iters=10000 elapsed=3.400 ms | 0.3400 µs/schedule (340.0 ns/schedule, 2.94 M schedules/s)
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
""",
    "kaleidoscope-conquest": """
running 8 tests
BENCH bench_es2024_parse_component_bundle bytes=18400 iters=120 us_per_parse=312.40 throughput_mb_s=56.18
BENCH bench_json_parse_and_stringify_api_payload payload_bytes=28500 iters=150 us_per_roundtrip=245.10 throughput_mb_s=215.40
BENCH bench_webcrypto_aes256_gcm_encrypt_decrypt chunk_bytes=65536 iters=40 us_per_enc_dec=480.50 throughput_mb_s=260.15
BENCH bench_flexbox_200_item_responsive_layout items=200 lines=25 iters=2000 us_per_frame=42.80 budget_240hz_us=4166.67 pct_budget=1.03%
BENCH bench_css4_math_calc_and_selector_specificity evals=36000 elapsed_ms=18.20 evals_per_sec=1978022
BENCH bench_http_gzip_inflate_cdn_asset gz_bytes=16800 raw_bytes=65536 ratio=3.90x iters=200 us_per_inflate=210.30 throughput_mb_s=297.20
BENCH bench_wgsl_pbr_shader_parse_and_validate shader_bytes=1720 structs=5 bindings=10 iters=2000 us_per_shader=28.45
BENCH bench_threejs_1000_node_frustum_cull_and_sort nodes=1000 visible_opaque=420 visible_transparent=70 culled=510 iters=500 us_per_frame=68.90 budget_240hz_us=4166.67 pct_budget=1.65%
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.25s
""",
}


class TestWave29BenchmarkAggregator(unittest.TestCase):
    def test_suite_discovery_all_seven_present_and_exist_on_disk(self) -> None:
        expected_ids = [
            "display-and-ipc",
            "kaleidoscope",
            "storage-and-net",
            "studio",
            "ui-layout",
            "boot-dag",
            "kaleidoscope-conquest",
        ]
        actual_ids = [s.suite_id for s in bench.BENCHMARK_SUITES]
        self.assertEqual(actual_ids, expected_ids)
        self.assertEqual(len(bench.BENCHMARK_SUITES), 7)

        for suite in bench.BENCHMARK_SUITES:
            source_path = REPO_ROOT / suite.source_path
            self.assertTrue(
                source_path.is_file(),
                f"Expected benchmark source file to exist: {source_path}",
            )

    def test_parse_rust_test_output_ok_and_failed(self) -> None:
        matches, passed, failed, ignored, measured, filtered, any_failed = (
            bench.parse_rust_test_output(
                "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.42s"
            )
        )
        self.assertEqual((matches, passed, failed, ignored, measured, filtered, any_failed), (1, 12, 0, 1, 0, 0, False))

        matches2, passed2, failed2, _, _, _, any_failed2 = bench.parse_rust_test_output(
            "test result: FAILED. 5 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s"
        )
        self.assertEqual((matches2, passed2, failed2, any_failed2), (1, 5, 2, True))

    def test_metric_parser_extracts_all_seven_suite_formats_and_generic_bench(self) -> None:
        for suite in bench.BENCHMARK_SUITES:
            metrics = bench.parse_benchmark_metrics(suite.suite_id, SAMPLE_OUTPUTS[suite.suite_id])
            self.assertGreaterEqual(
                len(metrics),
                3,
                f"Expected at least 3 parsed metrics for {suite.suite_id}, got {len(metrics)}",
            )

        # Spot-check kaleidoscope-conquest 8 BENCH key=value lines
        conquest_metrics = bench.parse_benchmark_metrics(
            "kaleidoscope-conquest", SAMPLE_OUTPUTS["kaleidoscope-conquest"]
        )
        self.assertEqual(len(conquest_metrics), 8)
        self.assertEqual(conquest_metrics[0].label, "bench_es2024_parse_component_bundle")
        self.assertAlmostEqual(conquest_metrics[0].value, 312.40)
        self.assertEqual(conquest_metrics[0].unit, "µs/parse")
        self.assertIn("56.18 MB/s", conquest_metrics[0].secondary)
        self.assertEqual(conquest_metrics[4].label, "bench_css4_math_calc_and_selector_specificity")
        self.assertEqual(conquest_metrics[4].unit, "evals/s")
        self.assertAlmostEqual(conquest_metrics[4].value, 1978022.0)
        self.assertEqual(conquest_metrics[7].label, "bench_threejs_1000_node_frustum_cull_and_sort")
        self.assertEqual(conquest_metrics[7].unit, "µs/frame")
        self.assertIn("1.65% of 240Hz", conquest_metrics[7].secondary)

        # Spot-check boot-dag cold boot speedup parsing
        boot_metrics = bench.parse_benchmark_metrics("boot-dag", SAMPLE_OUTPUTS["boot-dag"])
        self.assertEqual(boot_metrics[0].unit, "ms critical path")
        self.assertAlmostEqual(boot_metrics[0].value, 770.0)
        self.assertIn("2.47x speedup", boot_metrics[0].secondary)

        # Spot-check studio multi-metric parsing
        studio_metrics = bench.parse_benchmark_metrics("studio", SAMPLE_OUTPUTS["studio"])
        units = [m.unit for m in studio_metrics]
        self.assertIn("µs/edit", units)
        self.assertIn("M evals/s", units)
        self.assertIn("ms/frame", units)
        self.assertIn("µs/project", units)

        # Spot-check generic BENCH line support
        generic = bench.parse_benchmark_metrics(
            "custom", "BENCH memcpy_fast: 12.34 µs/op | 456.78 MB/s\n"
        )
        self.assertEqual(len(generic), 1)
        self.assertEqual(generic[0].label, "memcpy_fast")
        self.assertAlmostEqual(generic[0].value, 12.34)
        self.assertEqual(generic[0].unit, "µs/op")

    def test_pass_and_fail_aggregation(self) -> None:
        passing_results = [
            bench.build_suite_result_from_output(s, SAMPLE_OUTPUTS[s.suite_id], returncode=0, duration_s=1.25)
            for s in bench.BENCHMARK_SUITES
        ]
        report = bench.aggregate_report(
            passing_results, root=REPO_ROOT, mode="release", generated_at="2026-12-03T20:00:00Z"
        )
        self.assertEqual(report["overall_status"], "PASS")
        self.assertEqual(report["summary"]["suites_total"], 7)
        self.assertEqual(report["summary"]["suites_passed"], 7)
        self.assertEqual(report["summary"]["suites_failed"], 0)
        self.assertEqual(report["summary"]["tests_failed"], 0)
        self.assertEqual(report["summary"]["tests_passed"], 30)

        # Inject one failing suite
        failing_results = list(passing_results)
        failing_results[2] = bench.build_suite_result_from_output(
            bench.BENCHMARK_SUITES[2],
            "test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out",
            returncode=101,
            duration_s=0.5,
        )
        failed_report = bench.aggregate_report(
            failing_results, root=REPO_ROOT, mode="release", generated_at="2026-12-03T20:00:00Z"
        )
        self.assertEqual(failed_report["overall_status"], "FAIL")
        self.assertEqual(failed_report["summary"]["suites_passed"], 6)
        self.assertEqual(failed_report["summary"]["suites_failed"], 1)
        self.assertEqual(failed_report["summary"]["tests_failed"], 1)

    def test_cli_dry_run_and_parse_only_json_and_markdown_rendering(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            # 1. Dry-run mode
            dry_json = tmp_path / "dry.json"
            dry_md = tmp_path / "dry.md"
            rc = bench.main(
                [
                    "--root",
                    str(REPO_ROOT),
                    "--dry-run",
                    "--json-out",
                    str(dry_json),
                    "--markdown-out",
                    str(dry_md),
                ]
            )
            self.assertEqual(rc, 0)
            dry_data = json.loads(dry_json.read_text(encoding="utf-8"))
            self.assertEqual(dry_data["overall_status"], "DRY_RUN")
            self.assertEqual(dry_data["summary"]["suites_total"], 7)

            # 2. Parse-only mode from JSON fixture
            fixture_json = tmp_path / "captured.json"
            fixture_json.write_text(json.dumps(SAMPLE_OUTPUTS), encoding="utf-8")
            out_json = tmp_path / "w29.json"
            out_md = tmp_path / "W29.md"
            rc2 = bench.main(
                [
                    "--root",
                    str(REPO_ROOT),
                    "--parse-only",
                    str(fixture_json),
                    "--json-out",
                    str(out_json),
                    "--markdown-out",
                    str(out_md),
                ]
            )
            self.assertEqual(rc2, 0)

            parsed = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(parsed["overall_status"], "PASS")
            self.assertEqual(parsed["summary"]["suites_passed"], 7)
            self.assertGreater(parsed["summary"]["metrics_parsed"], 33)

            md_text = out_md.read_text(encoding="utf-8")
            self.assertIn("# SexOS Wave 29 Unified Performance Benchmark Report", md_text)
            self.assertIn("## Executive Summary", md_text)
            self.assertIn("## Detailed Per-Suite Metrics", md_text)
            for suite in bench.BENCHMARK_SUITES:
                self.assertIn(f"`{suite.suite_id}`", md_text)
            self.assertIn("2.47x speedup", md_text)


if __name__ == "__main__":
    unittest.main()
