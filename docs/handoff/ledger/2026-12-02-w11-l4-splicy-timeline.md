# Wave 11, Lane 4 — Splicy 3-Column Timeline Editor & Keyframe Animation Curves

- **Branch**: `next-wave/w11-l4-splicy-timeline`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Write Scope**: `apps/splicy/src/{timeline_edit.rs,keyframe_curves.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w11-l4-splicy-timeline.md`

## Summary of Changes

Both new modules are strictly `#![forbid(unsafe_code)]` and `no_std` + `alloc` compatible, mounted and re-exported from `apps/splicy/src/lib.rs`:

1. **`apps/splicy/src/timeline_edit.rs` — Scarlet-Style 3-Column Timeline & Magnetic Trim**:
   - `MagneticTimeline`, `TimelineTrack`, `TimelineClip`, `TrimMode::{Ripple, Roll, Slip, Slide, Standard}`:
     - `drag_trim_in` & `drag_trim_out` supporting multi-track ripple, roll, slip, slide, and standard drag-to-trim with shared handle clamping across linked A/V clips (`LinkGroupId` + `link_sync`).
     - `blade_split` & `blade_split_all_at` splitting clips and linked audio/video companions at a frame while assigning a fresh linked group to the right-hand halves.
     - `ripple_delete` & `close_magnetic_gaps` removing clips + linked A/V pairs with automatic magnetic gap closure and synchronized downstream shifting, backed by full `undo()`/`redo()` snapshot history.
   - `ShortcutDecoder`, `KeyCode`, `Modifiers`, `EditorCommand`:
     - Classic NLE keyboard shortcut decoder supporting `J/K/L` shuttle playback (`-8..8` speed steps plus `K+J`/`K+L` single-frame step), `I/O` in/out marks, `B` blade, `V` select, `Cmd/Ctrl+Z` undo, `Cmd/Ctrl+Shift+Z` / `Cmd/Ctrl+Y` redo, trim-mode hotkeys, and `Shift+Backspace/Delete` ripple delete.
   - `solve_three_column_layout`, `ThreeColumnConfig`, `ThreeColumnLayout`, `LayoutRect`, `WorkspacePane`:
     - Deterministic non-overlapping 3-column layout solver (`MediaBin | Viewer + AI Chat | Inspector`) over a full-width magnetic timeline dock with collapsible panels, tiny-window clamping, and pane `hit_test`.

2. **`apps/splicy/src/keyframe_curves.rs` — Bezier Keyframe Animation Engine**:
   - `AnimProperty::{PosX, PosY, Scale, Rotation, Opacity, Volume, Crop, CropLeft, CropRight, CropTop, CropBottom}` and `ClipKeyframes` multi-property track container (`evaluate`, `evaluate_subframe`, `evaluate_all`, `shift_after`).
   - `CurveInterpolation::{Linear, Hold, EaseIn, EaseOut, EaseInOut, Bezier(BezierHandles)}` with `no_std`-safe Newton-Raphson + bracketed bisection cubic Bezier solver (`evaluate_cubic_bezier`) supporting custom overshoot/anticipation handles.
   - `KeyframeTrack` maintaining strictly frame-sorted keyframes for guaranteed **O(log N)** integer and subframe evaluation (`binary_search_by_key` / `partition_point`), plus `sample_curve` for curve-editor UI rendering.

## Verification Results

- `cargo test --locked --no-default-features --lib -p splicy`: **PASS** (80 passed, 0 failed, 0 warnings in `splicy` — includes 9 new unit tests across `timeline_edit` and `keyframe_curves`).
