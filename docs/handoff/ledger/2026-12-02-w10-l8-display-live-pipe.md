# Wave 10, Lane 8 — SexDisplay Live Frame Pipeline Integration & Combined Benchmark

- **Branch**: `next-wave/w10-l8-display-live-pipe`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `servers/sexdisplay/src/{frame_pipeline.rs,lib.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w10-l8-display-live-pipe.md`

## Summary of Changes

1. **Unified Live Frame Pipeline (`servers/sexdisplay/src/frame_pipeline.rs`)**:
   - Implemented `#![no_std]` + `alloc` `FramePipeline` uniting all five SexDisplay compositor subsystems with zero per-frame heap allocations (reusable `back_buf`, `prev_buf`, `blur_tmp`, and `row_scratch` buffers):
     - **Stage 1 — Exact Opaque Occlusion Culling (`scene_graph::SceneGraph`)**: Compiles minimal back-to-front `CompositeOp`s clipped to the viewport, completely dropping 100%-occluded background windows and wallpaper regions while preserving backdrops behind translucent and glass-blur nodes.
     - **Stage 2 — Adaptive Glass-Blur Governor (`frame_pace::FramePacer`)**: Dynamically governs frosted-glass blur radius (`Full` -> `Reduced` -> `FastFlat`) from recorded frame durations (`p50`/`p95`/`p99` over 64-frame ring buffer) and executes an O(1)-per-pixel separable horizontal + vertical box blur when `effective_blur_radius > 0`.
     - **Stage 3 — SIMD Pixel Compositing (`simd_blit`)**: Dispatches `fill_span`, `blit_span`, `src_over_premul_span`, `blend_straight_over_xrgb_span`, and `mix_uniform_span` across `SurfaceBacking::{Solid, OpaqueBuffer, PremulBuffer, StraightAlphaBuffer, GlassTint}` via the `SurfaceResolver<'a>` trait.
     - **Stages 4 & 5 — Fused L1-Hot Post-Processing + SIMD Row-Diff VRAM Scanout**: Applies `color_temp::ColorTempLut` (Night Shift) and `a11y_filter::VisionFilter` per scanline in L1 cache (with O(1) identity short-circuit), immediately compares each row against `prev_buf` via `simd_blit::find_changed_span`, and flushes only the tightest changed `[first..end)` pixel span to either a safe slice (`render_frame`) or volatile MMIO/VRAM pointer (`render_frame_volatile`).
   - Added 7 unit tests + 1 full `1920x1080` 5-window desktop pipeline microbenchmark (standalone-compilable with `rustc -O --edition=2021 --test servers/sexdisplay/src/frame_pipeline.rs`).

2. **Module Wiring (`servers/sexdisplay/src/lib.rs`, `servers/sexdisplay/src/main.rs`)**:
   - Exported `pub mod frame_pipeline;` in `lib.rs` and mounted `#[allow(dead_code)] mod frame_pipeline;` in `main.rs` while preserving all `display_frame_output_host_gate.sh` contracts untouched.

## Verification & Benchmark Results

- **`rustc -O --edition=2021 --test servers/sexdisplay/src/frame_pipeline.rs`**: **PASS** (47/47 passed, 0 failed, 0 warnings)
  - **1920x1080 5-Window Desktop Microbenchmark** (wallpaper + 4 opaque windows + 1 frosted-glass HUD + 24x24 live pulse, Night Shift `4200K`, `GlassQuality::Full`, `blur_r=6`, `SimdLevel::Neon`):
    - **Occlusion Culling**: `63%` pixels culled (`1` window 100% occluded & dropped)
    - **Row-Diff VRAM Skip**: `99.97%` skipped (`24/1080` rows written, `576/2,073,600` pixels flushed)
    - **Frame Time**: `cold=3.408ms`, `steady_avg=2.106ms` (`474.8 fps`, `p50=1751us`, `p95=3261us`, `p99=9041us`)
- **`tests/glass_panels.rs`** (linked against `libsilkbar_model.rlib`): **PASS** (25/25 passed, 0 failed)
- **`bash scripts/display_frame_output_host_gate.sh`**: **PASS** (`cases: layout=7, paint_batch=14, pipeline=13, store=10, va=6`, 14 runtime mutants rejected, 4 compiler trait controls, 7 source controls)
- **`cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release`**: **PASS** (0 errors, 0 warnings in `frame_pipeline.rs`)
