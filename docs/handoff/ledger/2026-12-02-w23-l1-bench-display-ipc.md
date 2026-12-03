# Wave 23, Lane 1 — Display Compositor, Zero-Copy IPC & Audio Pipeline Benchmarks

- **Branch**: `next-wave/w23-l1-bench-display-ipc`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Write Scope**: `tests/bench_display_and_ipc.rs`, `docs/handoff/ledger/2026-12-02-w23-l1-bench-display-ipc.md`

## Summary of Changes

1. **Standalone Host Benchmark Suite (`tests/bench_display_and_ipc.rs`)**:
   - Includes `servers/sexdisplay/src/live_compositor.rs`, `crates/silk-client/src/zc_transport.rs`, and `servers/sexbell/src/audio_pipeline.rs` directly via `#[path = ...]` so the full suite compiles and runs natively on macOS `aarch64` host via `rustc -O --edition=2021 --test -D warnings`.
   - **Benchmark 1 (`bench_live_compositor_fast_paths`)**: exercises `LiveCompositor` at `1920x1080` across:
     - (a) Idle frame (0-pixel bypass, 20,000 iterations), asserting `< 0.5 ms` (`500 µs`) and `pixels_skipped_pct == 100%`.
     - (b) Cursor-only fast path (32x32 ARGB cursor plane, 5,000 iterations), asserting `< 0.5 ms` (`500 µs`) and `> 99%` pixels skipped.
     - (c) 1080p partial-damage (`640x480` dirty rect) across 3 stacked opaque `Pixels` layers with occlusion culling (500 iterations), asserting `< 4.0 ms` (`4,000 µs`), zero overdraw (`307,200 px`), and `occluders_applied > 0`.
   - **Benchmark 2 (`bench_zc_channel_16_batch_throughput`)**: exercises `ZcChannel<256>` 16-frame vectored `push_batch`/`pop_batch` across `100,000` frames (`6,250` batches), asserting `> 5.0 M msgs/s` in `-O` mode and exact `ZcStats` conservation.
   - **Benchmark 3 (`bench_sexbell_q15_pipeline_latency`)**: exercises `SexBellPipeline<8, 1024, 128, 64>` with 4 active streams (2 `Media`, 1 `Notification`, 1 `Voice`) + sidechain ducking + 64-tap Q15 `FirConvolver` (`IrNormalization::Energy`) + 2-band `MasterBusCompressor` over `1,000` `64`-sample blocks (`48 kHz` real-time budget = `1,333.3 µs/block`), asserting zero overruns/underruns and strict real-time headroom.

## Verification & Measured Numbers

Command:
```bash
rustc -O --edition=2021 --test -D warnings tests/bench_display_and_ipc.rs -o /tmp/bench_disp_ipc && /tmp/bench_disp_ipc --nocapture
```

Result: **PASS** — **77/77 passed** (3 benchmarks + 74 embedded subsystem unit tests), 0 failed, 0 ignored, **0 warnings** (`0.13s`).

| Benchmark | Workload | Measured | Budget / Target | Status |
| :--- | :--- | :--- | :--- | :--- |
| `bench_live_compositor_fast_paths` (idle) | 1080p 0-pixel bypass (20,000 frames) | **0.024 µs/frame** (`pixels_skipped_pct=100%` / `100.00%`, `0 px`) | `< 500 µs` (`0.5 ms`) | PASS |
| `bench_live_compositor_fast_paths` (cursor-only) | 1080p 32x32 ARGB cursor fast path (5,000 frames) | **6.882 µs/frame** (`pixels_skipped_pct=100%` / `99.90%`, `2,048 px`) | `< 500 µs` (`0.5 ms`), `> 99%` skipped | PASS |
| `bench_live_compositor_fast_paths` (partial-damage) | 1080p `640x480` dirty rect + 3-layer occlusion culling (500 frames) | **164.886 µs/frame** (`pixels_skipped_pct=85%` / `85.19%`, `307,200 px`, `2` occluders) | `< 4,000 µs` (`4.0 ms`) | PASS |
| `bench_zc_channel_16_batch_throughput` | `ZcChannel<256>` 16-frame `push_batch`/`pop_batch` (100,000 frames / 6,250 batches) | **205.15 M msgs/s** (`4.87 ns/msg`, `487.46 µs` total) | `> 5.0 M msgs/s` | PASS |
| `bench_sexbell_q15_pipeline_latency` | `SexBellPipeline` 4-stream mix + ducking (`duck_q15=8192`) + 64-tap Q15 FIR + 2-band comp (`high_gr_q8=271`), 1,000 × 64-sample blocks | **17.404 µs/block** (**1.31%** of `1,333.3 µs` 48 kHz RT budget) | `< 1,333.3 µs/block` | PASS |
