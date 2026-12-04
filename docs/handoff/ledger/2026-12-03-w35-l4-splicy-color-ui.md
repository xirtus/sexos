# Wave 35 Lane 4 — Splicy Live Studio Color Grading & Scopes UI Controller

- **Date**: 2026-12-03
- **Branch**: `next-wave/w35-l4-splicy-color-ui`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope**:
  - `apps/splicy/src/studio_color_ui.rs`
  - `apps/splicy/src/lib.rs`
  - `docs/handoff/ledger/2026-12-03-w35-l4-splicy-color-ui.md`

## Summary

Implemented Splicy's Live Studio Color Grading & Scopes UI Controller in `apps/splicy/src/studio_color_ui.rs` (`#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, 0 warnings) and wired `pub mod studio_color_ui;` + public re-exports into `apps/splicy/src/lib.rs`:

1. **Interactive Node Graph Controller (`StudioColorUi`, `ColorUiAction`, `ColorUiResponse`, `ColorUiError`)**:
   - Drives `crate::node_color_grade::ColorGradeGraph` interactively with atomic DAG validation (rejects cycles, missing references, and invalid parallel inputs without mutating live state).
   - Supports adding, rewiring, bypassing (per-node and global), renaming, selecting, and safely removing `Source`, `Serial`, `Parallel`, and `Layer` nodes (rewiring downstream serial nodes on removal and guarding nodes still referenced by `Parallel`/`Layer` mixers).
   - Interactive primary 3-way Lift/Gamma/Gain color wheels, exposure (EV), contrast + pivot, white-balance temperature/tint, saturation, node mix, secondary `HslQualifier`, elliptical `PowerWindow`, and Adobe `.cube` 3D LUT loading/clearing.
2. **Undo/Redo Grade History & A/B Split-Screen Wipe Compare (`GradeSnapshot`, `RenderedColorFrame`)**:
   - Captures immutable `GradeSnapshot` history across grade mutations with bounded capacity (`DEFAULT_MAX_HISTORY = 64`), `Undo`/`Redo` restoration, and redo-branch truncation on new edits.
   - Renders `display_rgba` with A/B split-screen wipe compare (`before_after_split: f32` in `[0.0, 1.0]`: left of `split_column_x` shows ungraded source, right shows graded output) alongside full `graded_rgba`.
3. **Live Broadcast Scopes & Gamut-Violation HUD Alert Badge (`ScopeViewMode`, `ScopeConfig`, `ScopeFrameData`, `GamutAlertBadge`, `GamutAlertSeverity`)**:
   - Drives `crate::video_scopes` (`LumaWaveform`, `RgbParade`, `CbCrVectorscope`, and `AllScopes` quad mode) live over the graded frame with `Rec.709` / `Rec.2020` toggle (`SetColorSpace` / `ToggleColorSpace`).
   - Computes a live broadcast `GamutAlertBadge` (`Clean`, `Warning`, `Critical`) tracking vectorscope gamut violations, sub-black/super-white IRE headroom excursions, 8-bit white clipping / black crush, and chroma overshoot beyond `max_safe_chroma`, over both `RGBA8888` (`render_and_analyze_rgba8` / `analyze_graded_rgba8`) and linear/wide-range `f32` RGB (`analyze_linear_rgb`).

## Verification

- `cargo test --no-default-features -p splicy --lib`: **141 passed, 0 failed, 0 ignored** (0 warnings in `splicy` / `studio_color_ui.rs`).
- `cargo test --no-default-features -p splicy --lib studio_color_ui`: **9 passed, 0 failed, 0 ignored**, covering:
  - `live_node_creation_wiring_bypass_and_removal`
  - `parallel_and_layer_nodes_blend_and_guard_removal`
  - `three_way_wheels_and_cube_lut_application`
  - `hsl_qualifier_and_power_window_mask_grade_locally`
  - `ab_split_screen_render_left_ungraded_right_graded`
  - `live_scope_switching_rec709_rec2020_toggle_and_gamut_alert`
  - `linear_rgb_scope_analysis_surfaces_gamut_and_ire_headroom_alerts`
  - `undo_redo_grade_history_restores_snapshots_and_truncates_on_branch`
  - `global_bypass_preserves_graph_while_passing_source_through`
