# Wave 12, Lane 8 — Monitor Live Telemetry & Flamegraph Sampler

- **Branch**: `next-wave/w12-l8-monitor-telemetry`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/monitor/src/{live_telemetry.rs,flame_sampler.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w12-l8-monitor-telemetry.md`

## Summary of Changes

1. **Live Telemetry Aggregator (`apps/monitor/src/live_telemetry.rs`)**:
   - Implemented `#![no_std]`, zero-heap, const-constructible `TelemetryRing<const N: usize = 64>` circular buffer with wraparound eviction, chronological indexing, and stack-sorted nearest-rank `p50`/`p95`/`p99` `PercentileStats`.
   - Implemented `TelemetryHub<N>` aggregating:
     - Per-process CPU% (`ProcessCpuEntry<N>`, up to `MAX_PROCESSES = 32` slots with lowest-CPU eviction on overflow).
     - IPC throughput (`ipc_msgs_per_sec` with p50/p95/p99 stats).
     - Kernel capability-cache hit rate in basis points (`cap_cache_hit_bps`, `0..=10_000`, plus direct hit/lookup ingestion).
     - Memory pressure classification (`MemoryPressure::{Nominal, Warning, Critical}`) with configurable warning/critical permille thresholds.
     - Thermal zones (`ThermalZone<N>`, up to `MAX_THERMAL_ZONES = 8`) in °C with hysteresis alerting (`high_c` latch, `clear_c` release) and rolling °C stats.
     - NVMe SMART health (`NvmeSmart<N>`) tracking wear percentage, controller temperature, critical warning mask, media errors, power-on hours, and rolling temperature/wear stats.
     - Network RX/TX throughput (`net_rx_bytes_per_sec`, `net_tx_bytes_per_sec`) with p50/p95/p99 `NetThroughputStats`.
   - Added 5 host unit tests covering ring-buffer wraparound, exact nearest-rank p50/p95/p99 percentiles, thermal alert hysteresis latching/release, memory pressure classification, and full hub ingestion.

2. **Stack-Sample Flamegraph Trie (`apps/monitor/src/flame_sampler.rs`)**:
   - Implemented `#![no_std]` + `alloc` prefix-trie `FlameGraph` ingesting `&[&str]` frame slices (`ingest_frames`), `&[u64]` raw address slices (`ingest_addrs` / `ingest_addrs_with`), and Brendan Gregg folded-stack text (`ingest_folded_line` / `ingest_folded_text`).
   - Computed per-frame `self_time` and recursion-safe `total_time` (deduplicated along each root-to-leaf path) with basis-point shares (`FrameStats`).
   - Added deterministic top-K hotspot extraction (`top_hotspots` by self-time, `top_total_hotspots` by total-time).
   - Added differential flamegraph comparison (`FlameGraph::diff(before, after) -> FlameDiff`) with per-stack and per-frame deltas, `top_regressions`, `top_improvements`, and `export_folded_diff`.
   - Added deterministic Brendan Gregg folded-stack export (`export_folded`).
   - Added 4 host unit tests covering aggregation/round-trip export, `&[u64]` ingestion and recursion-safe total-time, top-K hotspot ranking/tie-breaking, and differential flamegraph output.

3. **Module Wiring (`apps/monitor/src/main.rs`)**:
   - Added `extern crate alloc;`, `mod flame_sampler;`, and `mod live_telemetry;`.

## Verification Results

- `rustc --edition 2021 --test apps/monitor/src/live_telemetry.rs`: **PASS** (5 passed, 0 failed, 0 warnings)
- `rustc --edition 2021 --test apps/monitor/src/flame_sampler.rs`: **PASS** (4 passed, 0 failed, 0 warnings)
- `rustc --edition 2021 --test apps/monitor/src/sparkline.rs`: **PASS** (6 passed, 0 failed, 0 warnings)
- `cargo check --manifest-path apps/monitor/Cargo.toml --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --release`: **PASS** (0 warnings in `monitor`)
