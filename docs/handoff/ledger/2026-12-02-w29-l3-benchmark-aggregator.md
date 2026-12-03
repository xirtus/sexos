# Wave 29, Lane 3 — Unified Release Benchmark Aggregator & Live Report

- **Branch**: `next-wave/w29-l3-benchmark-aggregator`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**:
  - `scripts/run_wave29_benchmarks.py`
  - `scripts/tests/test_run_wave29_benchmarks.py`
  - `docs/perf/BENCHMARKS_W29.md`
  - `docs/perf/benchmarks_w29.json`
  - `docs/handoff/ledger/2026-12-02-w29-l3-benchmark-aggregator.md`

## Summary of Changes

1. **Unified Benchmark Aggregator (`scripts/run_wave29_benchmarks.py`)**:
   - Discovers and executes all 6 SexOS release/optimized benchmark suites with `--nocapture`:
     - `display-and-ipc` (`tests/bench_display_and_ipc.rs` via `rustc -O --edition=2021 --test -D warnings`)
     - `kaleidoscope` (`crates/sex-web/tests/bench_kaleidoscope.rs` via `cargo test --release --locked -p sex-web --test bench_kaleidoscope -- --nocapture`)
     - `storage-and-net` (`tests/bench_storage_and_net.rs` via `rustc -O --edition=2021 --test -D warnings`)
     - `studio` (`apps/splicy/tests/bench_studio.rs` via `cargo test --release --locked --no-default-features -p splicy --test bench_studio -- --nocapture`)
     - `ui-layout` (`crates/weft/tests/bench_ui_layout.rs` via `cargo test --release --locked -p weft --test bench_ui_layout -- --nocapture`)
     - `boot-dag` (`tests/bench_boot_dag.rs` via `rustc -O --edition=2021 --test -D warnings`)
   - Compiles standalone `rustc` suites into an auto-cleaned `tempfile.TemporaryDirectory`.
   - Captures stdout/stderr, compile/exec/wall-clock durations, Rust libtest pass/fail/ignored counts, and structured benchmark metrics across `[bench_...]`, `[proof_...]`, `[BENCH N]` multi-line sections, and generic `BENCH ...` lines.
   - Enforces overall gate pass criteria (6/6 suites PASS, 0 failures) and supports `--dry-run`, `--parse-only`, `--json-out`, `--markdown-out`, `--suite`, `--root`, and `--timeout`.

2. **Live Wave 29 Release Benchmark Reports (`docs/perf/benchmarks_w29.json`, `docs/perf/BENCHMARKS_W29.md`)**:
   - Executed all 6 real release benchmark suites live: **6/6 PASS**, **216/216 tests passed (0 failed)**, **36 structured metrics parsed** in `7.96s` warm wall-clock (`78.79s` cold release build).
   - Highlights:
     - `display-and-ipc`: ZcChannel 16-batch `468.29 M msgs/s` (`2.14 ns/msg`), SexBell Q15 DSP `6.997 µs/block` (`0.52%` of RT budget), 1080p idle `0.0160 µs/frame`.
     - `kaleidoscope`: 240 Hz FrameScheduler `0.4336 µs/frame` (`2306.25 k frames/s`), ReadableStream pipe `9131.87 MB/s`, ShadowDom dispatch `0.9041 µs/dispatch`, FastVm IC loop `149.17 M inst/s`.
     - `storage-and-net`: SexFiles LZ4+ChaCha20+B+Tree write `1317.91 MB/s` / read `4255.22 MB/s` (`19.56x` compression), SexNet `5.469 M pkts/s`, X9Fabric `78.72 µs/frame` (`319.95x` compression).
     - `studio`: Splicy magnetic ripple/roll `0.2680 µs/edit`, Bezier evals `30.55 M evals/s`, full studio delivery `162.73 µs/project`.
     - `ui-layout`: 1,000-node zero-realloc LayoutArena `24.66 µs/frame` (`0.59%` of 240 Hz budget), SpringAnimator `80.87 M steps/s`, Rust/JS tokenize `697.76 MB/s`.
     - `boot-dag`: Cold boot critical path `850.00 ms` (`56.96%` / `2.32x` speedup vs `1975 ms` serial, `650 ms` headroom under `<1500 ms` budget), 13-organ DAG dispatch `0.0443 µs/schedule` (`22.58 M schedules/s`).

3. **Unit Tests (`scripts/tests/test_run_wave29_benchmarks.py`)**:
   - Covers 6-suite discovery and on-disk presence, Rust libtest output parsing (`ok` and `FAILED`), metric extraction across all 6 suite formats plus generic `BENCH` lines, pass/fail aggregation, and CLI `--dry-run` / `--parse-only` / `--json-out` / `--markdown-out` rendering.

## Verification Results

- `python3 scripts/run_wave29_benchmarks.py --json-out docs/perf/benchmarks_w29.json --markdown-out docs/perf/BENCHMARKS_W29.md`: **PASS** (6/6 suites PASS, 216 passed, 0 failed, 36 metrics parsed)
- `python3 -m unittest scripts/tests/test_run_wave29_benchmarks.py`: **PASS** (5/5 tests OK)
