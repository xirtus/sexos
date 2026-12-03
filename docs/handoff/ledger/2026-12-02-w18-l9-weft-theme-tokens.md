# Wave 18 Lane 9 — Weft Design Tokens & Animated Focus Ring Controller

- **Date**: 2026-12-02
- **Branch**: `next-wave/w18-l9-weft-theme-tokens`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope**: `crates/weft/`

## Summary

Added two `#![no_std]` + `alloc`, `#[forbid(unsafe_code)]` modules to `crates/weft`:

1. **Unified SexOS Design System & WCAG 2.1 Verifier (`crates/weft/src/design_tokens.rs`)**:
   - `DesignTokens`, `ThemePreset::{Noir, Obsidian, LinenLight, HighContrast, SunsetWarm}`, `ColorTokens`, `SpacingScale`, `RadiusScale`, `ElevationTokens`, `ShadowSpec`, `TypeRamp`, and `TypeStyle`.
   - Semantic surface, typography, accent, border, focus-ring, and status roles with proportional UI scaling (`DesignTokens::scaled`).
   - Built-in WCAG 2.1 relative-luminance (`relative_luminance`), alpha source-over compositing (`composite_over`), contrast ratio (`contrast_ratio`), and token-suite verifiers (`verify_wcag_aa`, `verify_wcag_aaa`, `contrast_failures`) proving all 5 built-in presets meet `>= 4.5:1` AA across 22 semantic pairs and `HighContrast` meets `>= 7.0:1` AAA.

2. **Keyboard Focus Ring & Roving-Tabindex Controller (`crates/weft/src/focus_ring.rs`)**:
   - `FocusRingController`, `FocusNode`, `FocusDirection::{Next, Prev, Up, Down, Left, Right}`, and `FocusTrapScope`.
   - ARIA-style `tab_index` ordering (`> 0` ascending, then `0`, skipping `< 0`) with roving-tabindex groups that collapse to a single Tab stop while remembering their active member and wrapping on arrow keys.
   - 2D spatial directional navigation (`Up`, `Down`, `Left`, `Right`) prioritizing orthogonal-overlap neighbors and skipping disabled/invisible nodes.
   - Nested modal focus-trap stack (`push_trap`, `push_group_trap`, `push_nodes_trap`, `pop_trap`, `pop_trap_by_id`) keeping Tab, arrows, and programmatic focus contained until dismissed, with automatic focus restoration.
   - Smooth spring-interpolated focus-ring bounding rect and corner radius reusing `SpringAnimator` (with snap-on-initial-focus and `SpringConfig::ReducedMotionInstant` support).

3. **Exports (`crates/weft/src/lib.rs`)**:
   - Exported `pub mod design_tokens;` and `pub mod focus_ring;` (both `#[forbid(unsafe_code)]`) and re-exported primary types without colliding with `theme::ThemePreset`.

## Verification

- `cargo test --locked -p weft`: **105 passed, 0 failed, 0 warnings in `weft`**
  - `src/lib.rs` unit tests: **92 passed** (+10 new tests: 5 in `design_tokens::tests`, 5 in `focus_ring::tests`)
  - `tests/ui.rs` integration tests: **13 passed**
