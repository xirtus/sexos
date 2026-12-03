# W19-L4 Handoff Ledger — SexDisplay Live Compositor Pipeline Wiring

- **Date:** 2026-12-02
- **Lane:** W19-L4 (SexDisplay Live Compositor Pipeline Wiring Engineer)
- **Branch:** `next-wave/w19-l4-sexdisplay-live-wire`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`

## Summary of Changes

1. **Created `servers/sexdisplay/src/live_compositor.rs`** (`#![no_std]` + `alloc`, pure integer / fixed-point arithmetic — zero floating-point):
   - **`LiveCompositor`** unifies `DamageRegion<16>`, `CursorPlane` (boxed to keep stack footprint small), `VrrPacer`, `HdrToneMapper` (`ToneMapLut10`), `P3ToSrgb`, and `SubpixelTextBlender` into a single end-to-end 5-stage frame lifecycle:
     - `begin_frame(now_us)`
     - `submit_window_damage(rect)` / `submit_window_damage_xywh(...)` / `submit_opaque_occluder(rect)`
     - `move_cursor(x, y, timestamp_us)`
     - `composite_frame(fb, fb_stride, layers) -> CompositorStats`
     - `present_vrr(measured_render_us) -> (VrrDecision, CompositorStats)`
   - **Fast-path bypasses:**
     - **Idle frame (`FramePath::Idle`)**: 0 window damage & cursor unchanged → 0 pixels touched (`pixels_skipped_pct = 100`, `bandwidth_saved_bps = 10_000`), and `present_vrr` smoothly ramps VRR down to `min_hz` / LFC while obeying OLED `max_slew_us`.
     - **Cursor-only frame (`FramePath::CursorOnly`)**: 0 window damage & cursor moved → restores old save-under + blits `CursorPlane` only, skipping >99% of framebuffer pixels (99.98% on 1080p with a 16x16 cursor).
     - **Partial-damage frame (`FramePath::PartialDamage`)**: clips `DamageRegion<16>` to screen, subtracts stationary opaque occluders and per-layer opaque windows above each layer (zero overdraw), composites HDR10/HLG (`ToneMapLut10`), Display-P3 -> sRGB (`P3ToSrgb`), and LCD subpixel text (`SubpixelTextBlender`), and preserves `CursorPlane` on top with refreshed save-under.
   - **Telemetry (`CompositorStats`)**: emits `pixels_skipped_pct`, `cursor_only_fast_paths`, `vrr_interval_us`, `bandwidth_saved_bps`, plus `path`, `pixels_composited`, `idle_fast_paths`, `partial_damage_frames`, `damage_rects_composited`, `occluders_applied`, `hdr_p3_pixels_mapped`, `subpixel_text_pixels`, `vrr_hz_x100`, `vrr_lfc_active`, and `vrr_lfc_multiplier`.
2. **Wired module declarations:**
   - `servers/sexdisplay/src/lib.rs`: added `pub mod live_compositor;`
   - `servers/sexdisplay/src/main.rs`: added `#[allow(dead_code)] mod live_compositor;` (`main.rs` is 4,521 lines, strictly `< 5,000`).

## Verification

- **Host unit tests (`rustc --edition=2021 --test servers/sexdisplay/src/live_compositor.rs`):**
  - **37 passed, 0 failed** (6 new `live_compositor` end-to-end tests + 31 integrated subsystem tests covering `damage_regions`, `cursor_plane`, `vrr_pacer`, `hdr_gamut`, `subpixel_text`).
  - Proven invariants:
    - Idle bypass touches 0 framebuffer pixels and drops VRR to `min_hz` + LFC.
    - Cursor-only fast path skips >99% of pixels on 1920x1080 and restores save-under bit-for-bit.
    - Partial-damage occlusion culling achieves zero overdraw and full stationary-occluder culling.
    - VRR adapts smoothly across active 120 FPS → idle `min_hz` + LFC (strictly respecting OLED slew cap) → wakeup.
    - HDR10 PQ 10-bit LUT, Display-P3 -> sRGB gamut clip, and RGB subpixel text blending compose cleanly within clipped damage rects.
    - Partial-damage redraws beneath the cursor keep the cursor on top and refresh save-under accurately.
- **SexOS target check:**
  - `cargo check -p sexdisplay --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec` → **PASSED** (exit 0, 0 warnings in `live_compositor.rs`).
