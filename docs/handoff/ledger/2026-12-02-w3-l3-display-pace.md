# Wave 3, Lane 3 Handoff Ledger — SexDisplay Adaptive Frame Pacer & Focus Glow

- **Date**: 2026-12-02
- **Branch**: `next-wave/w3-l3-display-pace` (from Wave 2 integrated @ `88cc61856`)
- **Scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-w3-l3-display-pace.md`

## Summary of Changes

### 1. Adaptive VSync Frame Pacer & Glass Quality Guard (`servers/sexdisplay/src/frame_pace.rs`, `lib.rs`, `main.rs`, `frost.rs`)
- Implemented `#![no_std]`, zero-heap `FramePacer` supporting `RefreshTarget` rates `60 / 120 / 165 / 240 / 360 Hz` (exact rounded microsecond budgets: `16_667 / 8_333 / 6_061 / 4_167 / 2_778 us`).
- Maintains a 64-sample ring buffer (`SAMPLE_WINDOW = 64`) of frame durations (`us`) and computes exact nearest-rank `p50_us`, `p95_us`, `p99_us`, `percentile_us`, `recent_us`, dropped-frame counts (`duration_us > budget_us`), and VSync grid pacing (`is_due`, `wait_us`, `next_deadline_us`, `presented`, `stop`).
- Implemented automatic glass-blur quality governor (`GlassQuality::Full | Reduced | FastFlat`):
  - Steps down one tier (`Full -> Reduced -> FastFlat`) when `p95 > 85%` of the frame budget for 3 consecutive evaluation windows (`GOVERNOR_WINDOW_FRAMES = 16`, `STEP_DOWN_WINDOWS = 3`).
  - Smoothly recovers one tier (`FastFlat -> Reduced -> Full`) after 30 consecutive calm frames under `55%` of the frame budget (`RECOVER_CALM_FRAMES = 30`).
  - Exposes `GlassQuality::blur_radius(base_radius)` (`100%` / `50%` min 2 px / `0` px) and `frost::governed_radius(scale, quality)`.
- Exported `pub mod frame_pace;` in `servers/sexdisplay/src/lib.rs` and wired `mod frame_pace;` in `servers/sexdisplay/src/main.rs`.

### 2. Active-Window Candy Glow & Inactive Subtle Dimming (`servers/sexdisplay/src/chrome_candy.rs`, `compositor.rs`)
- Added `chrome_candy::active_border_glow_color(dist_from_outer, candy_hue, mode_id, bg) -> Option<u32>` implementing a crisp 2 logical-px outer accent halo (`dist 0..=1`) plus a 1 logical-px inner specular rim (`dist 2`), adapting across Dark, Light, and HighContrast modes.
- Added SIMD-backed `chrome_candy::dim_inactive_row(row, mode_id)` using `simd_blit::mix_uniform_span` + `simd_blit::blit_span` over 256-pixel stack chunks (zero heap):
  - Dark mode: `28/255 ≈ 11.0%` blend toward obsidian neutral `#0B0D12`.
  - Light mode: `24/255 ≈ 9.4%` blend toward cool slate neutral `#141822`.
  - HighContrast mode: preserved untouched for strict accessibility contrast.
- Added compositor-level helpers in `servers/sexdisplay/src/compositor.rs`: `dim_inactive_row`, `dim_inactive_rect`, and `draw_active_border_glow`.

## Verification Results

- **`frame_pace.rs` host unit tests** (`rustc -O --edition=2021 --test`): **6/6 passed** (all 5 refresh target budgets/thresholds, exact `p50`/`p95`/`p99` & 64-sample ring wraparound, 3-hot-window step-down `Full -> Reduced -> FastFlat`, 30-calm-frame recovery `FastFlat -> Reduced -> Full`, interrupted-streak hysteresis reset, 240 Hz VSync grid pacing & late-frame resync, `GlassQuality::blur_radius`).
- **`chrome_candy.rs` host unit tests** (`rustc -O --edition=2021 --test`): **16/16 passed** (3 new `chrome_candy` tests for `active_border_glow_color` 2 px halo + 1 px specular rim and SIMD `dim_inactive_row` 8–12% darkening & HighContrast preservation + 13 live `simd_blit`/`decor_lut` tests).
- **`simd_blit.rs` host unit tests** (`rustc -O --edition=2021 --test`): **8/8 passed**.
- **`spring.rs` host unit tests** (`rustc -O --edition=2021 --test`): **5/5 passed**.
- **`decor_lut.rs` host unit tests** (`rustc -O --edition=2021 --test`): **5/5 passed**.
- **`tests/glass_panels.rs`** (`rustc -O --edition=2021 --extern silkbar_model=... --test`): **25/25 passed**.
- **`bash scripts/display_frame_output_host_gate.sh`**: **PASS** (50 cases, 11 compiled runtime mutants, 3 paint_batch runtime mutants, 4 compiler trait controls, 7 source controls).
- **`cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release`**: **PASS**.
