# Wave 2, Lane 3 Handoff Ledger — SexDisplay macOS Glass, Springs & Row-Diff Scanout

- **Date**: 2026-12-02
- **Branch**: `next-wave/w2-l3-display-polish` (from integrated Wave 1 @ `777a42af3`)
- **Scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-w2-l3-display-polish.md`

## Summary of Changes

### 1. Critically-Damped Spring Physics (`servers/sexdisplay/src/spring.rs`, `noir_spaces.rs`)
- Added `#![no_std]`, zero-heap, deterministic Q16.16 fixed-point analytical critically-damped spring integrator (`SpringConfig`, `Spring1D`, `SpringRect`) using range-reduced Q24 exponential evaluation (`exp_neg_q24`, < 1 LSB error against `f64::exp`, zero `libm` / soft-float dependency).
- Provides macOS/Omarchy presets (`MACOS_WINDOW`, `SPACE_SLIDE`, `OVERVIEW_ZOOM`, `DOCK_HOVER`), unconditional stability for arbitrary `dt` (no Euler blowup on frame drops), mirror symmetry, zero overshoot on critical damping, and exact rest-threshold snapping (`pos = target`, `vel = 0`, `settled = true`) for zero idle CPU wakeups.
- Wired `Spring1D` (`SLIDE_SPRING`) into `servers/sexdisplay/src/noir_spaces.rs` for Space horizontal slide transitions (preserving momentum on mid-flight retargeting) and `SpringRect` (`SNAP_SPRING`) for smooth frosted Noir window-snap preview glides.

### 2. Subpixel-Smooth Rounded Corners & Cached 9-Slice Soft Shadows (`servers/sexdisplay/src/decor_lut.rs`, `decor.rs`, `chrome_candy.rs`)
- Added compile-time precomputed `.rodata` tables in `servers/sexdisplay/src/decor_lut.rs`:
  - 8x8 subpixel-supersampled rounded-corner coverage LUTs + precomputed `row_inset` tables for all standard radii `6, 8, 10, 12, 16` px at 1x/2x scale (`6, 8, 10, 12, 16, 20, 24, 32` px; 2.5 KiB total).
  - 256-entry soft Gaussian drop-shadow falloff LUT (`GAUSS_SHADOW_LUT`, `exp(-3.5 * u^2)` normalized to `255..=0`) and 64x64 quarter-circle Euclidean norm LUT (`HYPOT_64`, half-pixel precision up to 127 px for 1x/2x HiDPI shadows) enabling O(1) 9-slice soft elevation shadows (`shadow_alpha_9slice`) with **zero per-pixel `sqrt()` calls** in the inner loop.
- Wired `decor_lut::corner_coverage`, `decor_lut::corner_row_inset`, and `decor_lut::shadow_alpha_9slice` into `servers/sexdisplay/src/decor.rs` (`Win::cover`, `Win::shade`, `decorate_row`), and exposed `chrome_candy::rounded_chrome_pixel` in `servers/sexdisplay/src/chrome_candy.rs`.

### 3. SIMD Row-Diff Scanout Flush (`servers/sexdisplay/src/main.rs`, `simd_blit.rs`)
- Wired `simd_blit::find_changed_span` (AVX2/SSE2/NEON) into `publish_frame` and `write_access_view` in `servers/sexdisplay/src/main.rs` (gating the scalar fallback under `#[cfg(test)]` so `scripts/display_frame_output_host_gate.sh` and its exact mutant controls remain 100% intact).
- Added `simd_blit::RowDiffStats` and `simd_blit::flush_diff_rows_volatile` along with host correctness and partial-frame skip-ratio benchmarks in `servers/sexdisplay/src/simd_blit.rs`.
- Exposed `decor_lut` and `spring` in `servers/sexdisplay/src/lib.rs`.

## Verification & Benchmark Results

- **`spring.rs` host unit tests** (`rustc -O --test`): **5/5 passed** (exact `exp_neg_q24`, monotonic convergence, zero overshoot, mirror symmetry, large-`dt` stability, `SpringRect` exact settling).
- **`decor_lut.rs` host unit tests** (`rustc -O --test`): **5/5 passed** (4-way & diagonal symmetry, monotonicity, `0..=255` bounds, `row_inset` agreement, 1x/2x 9-slice Gaussian shadow symmetry & monotonicity).
- **`simd_blit.rs` host unit tests & partial-frame row-diff benchmark** (`rustc -O --test --nocapture`, aarch64 NEON): **8/8 passed**
  - `1920x1080` idle frame skip: **100.00%** (`0 / 2,073,600` px written)
  - `1920x1080` 16x24 caret blink skip: **99.98%** (`384 / 2,073,600` px written)
  - `1920x1080` status bar clock update skip: **99.59%** (`8,400 / 2,073,600` px written)
  - `1920x1080` 400x300 floating window update skip: **94.21%** (`120,000 / 2,073,600` px written)
  - Row-diff scan throughput (50 frames): scalar `33.81ms` -> SIMD `13.58ms` (**2.49x** speedup)
- **`tests/glass_panels.rs`**: **25/25 passed**
- **`bash scripts/display_frame_output_host_gate.sh`**: **PASS** (50 cases, 11 compiled runtime mutants, 3 paint_batch mutants, 4 compiler trait controls, 7 source controls)
- **`cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release`**: **PASS**
