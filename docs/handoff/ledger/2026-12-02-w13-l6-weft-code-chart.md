# Wave 13, Lane 6 — Weft Multi-Cursor Code Editor & Chart Widget

- **Branch**: `next-wave/w13-l6-weft-code-chart`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `crates/weft/src/{code_editor.rs,chart_widget.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w13-l6-weft-code-chart.md`

## Summary of Changes

1. **Multi-Cursor Code Editor Model (`crates/weft/src/code_editor.rs`)**:
   - Implemented `#![no_std]` + `alloc`, `#[forbid(unsafe_code)]` `PieceTable` text buffer with append-only add buffer, adjacent-piece coalescing, UTF-8 char-boundary clamping, and incrementally maintained `line_starts` index (`line_count`, `line_range`, `line_text`, `offset_to_line_col`, `line_col_to_offset`).
   - Implemented `CodeEditorModel` with multiple carets/selections (`Cursor`), deterministic overlap/touching merge (`merge_cursors`), simultaneous multi-cursor `insert`, `insert_newline` (with auto-indent preservation and block-open indent increase for `{`, `(`, `[`, `:`), `backspace`, and `delete_forward`.
   - Added bracket-pair matching (`match_bracket_at` for `()[]{}`) that respects nesting and skips brackets inside string literals and comments.
   - Added incremental line-number `GutterMetrics` updating digit width and visible line range as line counts change.
   - Added undo/redo transaction coalescing (`undo`, `redo`, configurable `coalesce_window_ms`) restoring both document state and multi-cursor positions.
   - Added lightweight lexer `tokenize` emitting `TokenSpan` (`Keyword`, `String`, `Comment`, `Number`, `Ident`, `Punct`) for `Rust`, `JavaScript`, `Json`, `Toml`, and `Plain`.
   - Added 8 unit tests covering piece-table line indexing, multi-cursor edits & overlap merging, auto-indent, bracket matching, undo/redo coalescing, incremental gutter metrics, syntax tokenization, and UTF-8 multi-byte multi-cursor undo/redo.

2. **Reusable Chart Widget (`crates/weft/src/chart_widget.rs`)**:
   - Implemented `#![no_std]` + `alloc`, `#[forbid(unsafe_code)]` `ChartWidget` and `ChartLayout` supporting `SeriesKind::{Line, Area, Bar, Sparkline}`.
   - Implemented Heckbert nice-number auto-scaling (`compute_nice_scale`) using `libm` with zero-baseline anchoring for bar charts, non-finite point filtering, and `AxisTick` normalized/screen coordinates.
   - Implemented multi-series `LegendLayout` (`Top`, `Bottom`, `Right`, `Hidden`) with `toggle_series` and `hit_test_legend`.
   - Implemented hover crosshair & nearest-point hit-testing (`ChartLayout::nearest_point`, `ChartLayout::crosshair_at`).
   - Implemented normalized `[0, 1]` and screen-space polyline, closed area polygon, and grouped bar rectangle geometry (`SeriesGeometry`, `BarRect`), plus chrome-free sparkline mode.
   - Added 6 unit tests covering nice axis scaling, Line/Area geometry, grouped Bar geometry, Sparkline mode, hover crosshair/nearest-point/legend hit-testing, and non-finite/negative bar handling.

3. **Module Wiring (`crates/weft/src/lib.rs`)**:
   - Exported `pub mod chart_widget;` and `pub mod code_editor;` (both `#[forbid(unsafe_code)]`) and re-exported their public APIs.

## Verification Results

- `cargo test --locked -p weft`: **PASS**
  - **71/71** unit tests passed (14 new: 8 in `code_editor`, 6 in `chart_widget`), **13/13** integration tests (`tests/ui.rs`) passed (84 total), 0 failed, 0 ignored, 0 new warnings.
