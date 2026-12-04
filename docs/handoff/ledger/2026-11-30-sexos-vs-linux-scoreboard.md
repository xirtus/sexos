# 2026-11-30: SexOS vs Linux KVM Scoreboard

- **Author:** Gemini (Neon)
- **Branch:** `gemini/scoreboard`
- **Scope:** Userspace benchmark probes (`apps/bench`), Linux KVM baseline (`tools/bench/linux`), gate & median aggregator (`scripts/program_bench_gate.py`, `scripts/bench_median.py`), KVM CI lane (`.github/workflows/ci.yml`), scoreboard doc (`docs/perf/SCOREBOARD.md`), and kernel probe handoff (`docs/handoff/2026-11-30-scoreboard-kernel-probes.md`). No `kernel/src`, `servers/`, or `servers/silk-shell` edits.

## What Changed

1. **`apps/bench` (SexOS userspace):**
   - Added `file_create` (64 `files::create` calls timed, cleaned up via `files::remove` outside the timer) to `apps/bench/src/main.rs`.
   - Added `apps/bench/src/tcp.rs` (`run +net bench tcp`): single-run loopback TCP throughput over `127.0.0.1:18420` (2 MiB in 32 KiB chunks) reporting `tcp_loopback` cycles/MiB and `mib_s_x100`.
   - Added `apps/bench/src/idle.rs` (`run bench idle`): 2-second blocked wait via `Window::next_within` sampling `sex_pdx::system_stats::overview()` to report ring-3 idle CPU % (`idle_pct_x10`).
2. **`tools/bench/linux` (Ubuntu kernel baseline):**
   - Extended `tools/bench/linux/bench.c` with `--noop` fast exit, `/proc` mount, `file_create` (64 tmpfs creates), `file_read_4k` (256 scattered 4 KiB tmpfs reads), `app_launch` (32 `fork+execve("/init", ["--noop"])+waitpid`), `tcp_loopback` (16 MiB over `127.0.0.1` after bringing up `lo`), and `idle_wakeups_per_s` (`/proc/stat` `intr` delta over 2 s `nanosleep`).
   - Updated `tools/bench/linux/run.sh` to support `LINUX_BENCH_ACCEL=kvm` (`-accel kvm -cpu host`), `/proc`, and `.ko.zst`/`.ko.xz` NVMe modules.
   - Added `tools/bench/linux/run_kvm.py` to run 3 cold boots each at 1 and 4 cores on `-accel kvm -cpu host`, timing `boot_to_init_ms` and writing `linux-1core-{1..3}/bench.json` and `linux-4core-{1..3}/bench.json`.
3. **Gate & Scoreboard Formatter:**
   - Extended `scripts/program_bench_gate.py` with `REQUIRED_BENCH_NAMES` (11 core metrics), `--scoreboard-extras` (runs `run +net bench tcp` and `run bench idle` in the same KVM boot), and unit-testable parsers.
   - Extended `scripts/bench_median.py` to aggregate `int` and `float` medians of 3, ingest `boot-times.json`, `start-times.json`, and `ipc2.json`, format one canonical Markdown table for all 7 metric families, print it to stdout, append to `$GITHUB_STEP_SUMMARY` (`--summary`), and write `docs/perf/SCOREBOARD.md` (`--scoreboard-md`).
4. **CI & Handoff:**
   - Wired the KVM bench step in `.github/workflows/ci.yml` (`boot` job) to collect SexOS + Ubuntu Linux medians of 3 and emit the scoreboard table to the job log, `$GITHUB_STEP_SUMMARY`, and `docs/perf/SCOREBOARD.md`.
   - Documented the missing SexOS `idle_wakeups_per_s` kernel counter (`OP_IDLE_WAKEUPS`) in `docs/handoff/2026-11-30-scoreboard-kernel-probes.md`.

## Verification

- `cargo check --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p bench` — passed cleanly.
- `python3 -m unittest scripts/tests/test_scoreboard.py` — passed.
- `python3 -m unittest scripts/tests/test_kernel_design_guardrails.py` — passed.
- `bash scripts/dev/check_root_allowlist.sh --strict` — clean.
