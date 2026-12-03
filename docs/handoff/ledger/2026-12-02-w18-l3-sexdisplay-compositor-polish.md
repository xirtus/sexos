# Wave 18 Lane 3 — SexDisplay Damage-Region Algebra & Hardware Cursor Plane

- **Date**: 2026-12-02
- **Branch**: `next-wave/w18-l3-sexdisplay-compositor-polish`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `servers/sexdisplay/`

## Summary

Added two `#![no_std]`, zero-heap, pure-integer (soft-float safe) compositor polish modules to `servers/sexdisplay/` and wired them cleanly into `src/main.rs` (`4,519` lines, strictly `< 5,000` guardrail) and `src/lib.rs`:

1. **`servers/sexdisplay/src/damage_regions.rs` (Bounded Multi-Rect Damage-Region Algebra)**:
   - `DamageRegion<const MAX_RECTS: usize = 16>` and half-open `DamageRect` (`[x0, x1) x [y0, y1)`).
   - Union (`add`, `add_xywh`, `union_with`) with automatic containment absorption, exact collinear/zero-waste overlap merging, and minimum-waste-area coalescing when full—strictly preserving the covering invariant (`covers_rect`, `covers_point`).
   - Exact 4-band opaque occlusion subtraction (`subtract_occluder`, `subtract_occluders`) to discard damage covered by opaque top-level windows.
   - Screen/viewport clipping (`clip_to_screen`, `clip_to_rect`) and pure-integer bandwidth-saved calculator (`bandwidth_stats`, `bandwidth_saved_percent`, `bandwidth_saved_bps`).
2. **`servers/sexdisplay/src/cursor_plane.rs` (Zero-Tearing Hardware-Style Cursor Plane)**:
   - `CursorPlane` supporting up to `64x64` ARGB (`0xAARRGGBB`) cursor sprites with hotspot `(hx, hy)` and integer HiDPI scaling (`CursorScale::Scale1x` / `Scale2x`, up to `128x128` physical pixels).
   - `128x128` save-under backing store (`restore_under`, `composite_at_current`) for instant pixel-exact cursor restore without full-screen redraw, including screen-edge clipping and Porter-Duff source-over alpha blending (`blend_argb_over`).
   - Dirty-rect pair emission (`CursorDirtyPair { old_bounds, new_bounds }`) and 1000 Hz (`1_000 us`) pointer-move coalescing (`submit_pointer_move`, `try_commit_decoupled`) decoupled from display vblank.

## Verification

- Host unit tests (`rustc --edition=2021 --test`): **13 passed, 0 failed**
  - `servers/sexdisplay/src/damage_regions.rs`: **8 passed, 0 failed** (adjacent/overlap merge, transitive chain merge, opaque occlusion subtraction, multi-occluder subtraction, overflow coalescing covering invariant, minimum-waste pair selection, screen clipping, bandwidth-saved ratios)
  - `servers/sexdisplay/src/cursor_plane.rs`: **5 passed, 0 failed** (hotspot clipping at all 4 screen edges & offscreen, pixel-exact save-under restore across moves & 2x HiDPI, 1000 Hz decoupled pointer coalescing, 2x nearest-neighbor scaling, semi-transparent alpha blending & restore)
- SexOS target check (`cargo check -p sexdisplay --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`): **PASSED** (0 warnings from new modules)
- Line-count guardrail: `servers/sexdisplay/src/main.rs` = **4,519 lines** (`< 5,000`)
