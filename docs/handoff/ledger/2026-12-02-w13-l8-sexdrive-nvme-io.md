# Wave 13, Lane 8 — SexDrive Priority I/O Scheduler & Smart TRIM

- **Date**: 2026-12-02
- **Branch**: `next-wave/w13-l8-sexdrive-nvme-io` (from `02c0c3ba4`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/sexdrive/`, `docs/handoff/ledger/2026-12-02-w13-l8-sexdrive-nvme-io.md`
  *(Note: `apps/sexdrive` is the active workspace `sexdrive` package containing `main.rs`, `Cargo.toml`, `ioq.rs`, and `health.rs`; `servers/sexdrive` is an unmounted legacy stub and was left untouched.)*

## Deliverables

1. **Lock-Free Priority I/O Scheduler (`apps/sexdrive/src/io_uring_sched.rs`, mounted in `apps/sexdrive/src/main.rs`)**:
   - `#![no_std]`, zero-heap lock-free fixed-capacity SPSC submission/completion ring (`LockFreeRing<T, N>`) backed by `AtomicU32` head/tail indices.
   - `IoScheduler` supporting four priority classes (`RealtimeRead`, `InteractiveRead`, `SyncWrite`, `BackgroundBulk`) with FIFO tie-breaking.
   - Starvation-free aging (`SchedulerConfig::promote_interval_ticks`): waiting requests promote one priority tier per interval so `BackgroundBulk` requests never starve under sustained realtime/interactive load.
   - Adjacent-LBA sequential request coalescing (forward and reverse adjacency) for matching `(nsid, op)` up to `max_coalesce_sectors`, preserving the highest urgency priority and earliest submission timestamp.
   - Latency and IOPS telemetry (`IoTelemetry`): submission/dispatch/completion counts, ring/pending drop counts, coalescing counts, aged promotions, min/max/avg latency overall and per priority class, and `iops(elapsed_us)`.
   - 5 host unit tests covering ring wrap-around/capacity bounds, priority ordering, anti-starvation aging, forward/reverse adjacent-LBA coalescing with sector caps, and completion/latency/IOPS telemetry.

2. **Smart TRIM Coalescer & NVMe Thermal-Throttling Advisor (`apps/sexdrive/src/wear_level_trim.rs`, mounted in `apps/sexdrive/src/main.rs`)**:
   - `#![no_std]`, zero-heap `TrimCoalescer` (fixed capacity up to NVMe DSM 256 ranges): merges contiguous and overlapping freed LBA ranges, deduplicates subsets, and aligns emitted DISCARD commands inward to erase-block boundaries while retaining unaligned head/tail fragments until adjacent frees complete a full erase block.
   - Foreground I/O rate limiting (`IoActivity`): pauses background TRIM while `RealtimeRead` I/O is in flight, throttles batch size and enforces cooldown ticks while `InteractiveRead` I/O is active, and drains full batches when idle.
   - `ThermalThrottleAdvisor`: maps composite temperature (°C) using `health.rs`-aligned tiers (`65/70/75/80 °C`) with cool-down hysteresis (`DEFAULT_HYSTERESIS_C = 3 °C`) plus SMART `media_errors` and `critical_warning` bitmask to `QueueDepthAdvice` (recommended queue depth, `ThrottleLevel`, and `pause_background_trim`).
   - 4 host unit tests covering contiguous/overlapping/subset TRIM merging, inward erase-block alignment with retained edge fragments, interactive/realtime rate limiting, and thermal/hysteresis/media-error queue-depth throttling.

## Verification

- `rustc --edition=2021 --test apps/sexdrive/src/io_uring_sched.rs` → **5/5 passed** (0 warnings)
- `rustc --edition=2021 --test apps/sexdrive/src/wear_level_trim.rs` → **4/4 passed** (0 warnings)
- `rustc --edition=2021 --test apps/sexdrive/src/health.rs` → **7/7 passed** (0 warnings)
- `cargo check --manifest-path apps/sexdrive/Cargo.toml --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem` → **passed** (0 errors, 0 warnings in `io_uring_sched.rs` and `wear_level_trim.rs`)
