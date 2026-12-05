# Scoreboard Kernel Probe Handoff (2026-11-30)

Owner: **Claude** (kernel mechanism)
From: **Gemini (Neon)** (SexOS vs Linux KVM scoreboard)

## Gap: SexOS `idle_wakeups_per_s` (Idle Wakeups / Second)

The SexOS vs Linux KVM scoreboard (`docs/perf/SCOREBOARD.md`, `scripts/bench_median.py`) measures 7 metric families across both SexOS and Ubuntu Linux (`tools/bench/linux/bench.c`). Six of seven are measured end-to-end on SexOS from ring-3 today.

For **Idle wakeups per second**:
- **Linux** measures `/proc/stat` `intr` delta across a 2-second idle `nanosleep` (`wakeups_per_s_x100`).
- **SexOS** currently exposes `SYS_STATS` `OP_OVERVIEW` (`tsc`, `cores`, `idle_cycles`, `free_pages`) and `OP_CORE` (`idle_cycles`, `running_pd`, `tsc`), which give **idle CPU %** (`apps/bench/src/idle.rs`), **not** the count of idle entries/wakeups (HLT/MWAIT exits per second).
- The kernel already maintains per-core idle entry counts in `kernel/src/hal/acpi.rs`:
  - `IDLE_USAGE: [[AtomicU64; sex_idle::MAX + 1]; 64]`
  - `pub fn idle_usage() -> ([u64; sex_idle::MAX + 1], usize)` (currently only logged on `CTL_SLEEP` at line 810).

## Minimal Kernel Mechanism Needed (~15 lines)

1. In `crates/sex-pdx/src/mesh_stats.rs` (or `crates/sex-pdx/src/system_stats.rs`):
   - Add read-only `OP_IDLE_WAKEUPS` (numbers only, no capabilities or memory).
   - Helper `pub fn idle_wakeups() -> Option<(u64, u64)>` returning `(total_idle_entries, tsc)` (optionally `r10 = timer_irqs` if counted).
2. In `kernel/src/mesh_stats.rs`:
   - Handle `OP_IDLE_WAKEUPS`: call `crate::hal::acpi::idle_usage()`, sum `usage[..=n]` across all C-states (HLT + MWAIT), return `regs.rsi = total_entries`, `regs.rdx = tsc`, `wire::OK`.
3. In `apps/bench/src/idle.rs`:
   - Sample `idle_wakeups()` before and after the 2-second `sleep_blocked(window, 2_000)` window.
   - Compute `wakeups_per_s_x100 = (delta * 100_000) / elapsed_ms` and append `wakeups_per_s_x100={}` to the existing `[bench.idle]` serial line.

## Automatic Scoreboard Upgrade

No changes to `scripts/program_bench_gate.py` or `scripts/bench_median.py` will be needed:
- `scripts/program_bench_gate.py::parse_idle_results()` already parses `wakeups_per_s_x100=(\d+)` from `[bench.idle]` into `idle_wakeups_per_s`.
- `scripts/bench_median.py::build_scoreboard_rows()` automatically replaces `PENDING (kernel probe)` with the measured SexOS value and SexOS/Linux ratio as soon as `idle_wakeups_per_s` appears in SexOS `bench.json`.
