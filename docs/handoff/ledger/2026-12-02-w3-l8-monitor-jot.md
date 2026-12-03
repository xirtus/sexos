# Wave 3, Lane 8 — Mesh Sparklines & Jot Pro Editor Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w3-l8-monitor-jot`
- **Worktree**: `.worktrees/next-wave/l8-office-ai-suite`
- **Exclusive Write Scope**: `apps/monitor/`, `apps/jot/`, `docs/handoff/ledger/2026-12-02-w3-l8-monitor-jot.md`

## Summary of Changes

### 1. Mesh (`apps/monitor/`) — Zero-Heap Sparkline Telemetry Engine
- Added `apps/monitor/src/sparkline.rs`:
  - `#![no_std]`, zero-heap, const-constructible `SparkRing<const N: usize = 64>` circular buffer with chronological indexing, rolling `min`, `max`, `avg`, stack-sorted nearest-rank `p95`, signed `delta`, and `Trend` (`Rising`, `Falling`, `Flat` with Unicode arrows `▲`/`▼`/`─` and ASCII `+`/`-`/`=`).
  - Unicode lower-block sparkline renderer (`BLOCKS = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']`) via `render_unicode` into caller-owned stack UTF-8 buffers.
  - Normalized, bottom-aligned pixel-height bar coordinate generator (`BarCoord`, `plot_bars`) for GUI plotting without heap allocation.
  - `TelemetryDeck` and `MetricKind` pre-allocated channels covering total & per-core CPU %, RAM pressure %, NVMe IOPS, Net RX/TX Mbps, compositor frame p99 µs, and battery watts (tenths).
  - Added 6 host unit tests.
- Wired into `apps/monitor/src/main.rs`:
  - Embedded `TelemetryDeck<64>` in `static mut MESH`, fed from `record_history()` (CPU total, per-core CPU, RAM pressure, and estimated NVMe IOPS) with `[monitor.spark]` structured serial telemetry.
  - Rendered live `p95` / trend readouts and mini pixel-bar sparklines (`draw_spark_bars`) in `draw_performance()`.

### 2. Jot (`apps/jot/`) — Find-and-Replace, Document Stats & Atomic Crash-Recovery
- Added `apps/jot/src/editor_ops.rs` (`#![no_std]` + `alloc`):
  - Case-sensitive and case-insensitive `find_all` & `replace_all` returning exact UTF-8 byte `MatchSpan`s and replacement counts (`ReplaceResult`).
  - Live `DocStats` (`lines`, `words`, `chars`, `bytes`, `reading_time_min` at 200 WPM) with both `&str` and `&[u8]` entry points.
  - Bounded `UndoRedoLog` with automatic coalescing of contiguous typing inserts and backspace deletes within a configurable time window, explicit `seal()`, and atomic `record_replace()`.
  - Atomic crash-recovery draft framing (`encode_recovery_draft` / `decode_recovery_draft`, `RecoveryDraft`, `RecoveryError`) using `JOTR` v1 binary headers and 64-bit FNV-1a checksum verification.
  - Added 5 host unit tests.
- Wired into `apps/jot/src/main.rs`:
  - Replaced manual word counting in the toolbar badge with `editor_ops::DocStats::from_bytes` (`words`, `lines`, `reading_time_min`).
  - Wired `editor_ops::find_all` for Find/Replace highlight spans and `editor_ops::replace_all` for Replace All.
  - Added `UndoRedoLog` per `Tab` for coalesced typing tracking and seal-on-save/replace.
  - Added `.jot-recovery` atomic draft persistence and checksum-verified fallback restoration alongside `.jot-session`.

## Verification Results

- `rustc --edition 2021 --test apps/monitor/src/sparkline.rs`: **PASS** (6 passed, 0 failed)
- `rustc --edition 2021 --test apps/jot/src/editor_ops.rs`: **PASS** (5 passed, 0 failed)
- `cargo check --manifest-path apps/monitor/Cargo.toml --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --release`: **PASS** (0 warnings in `monitor`)
- `cargo check --manifest-path apps/jot/Cargo.toml --target x86_64-sex-app.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem --release`: **PASS** (0 warnings in `jot`)
