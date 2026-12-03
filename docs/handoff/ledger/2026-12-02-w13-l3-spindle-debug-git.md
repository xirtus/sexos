# Wave 13, Lane 3 — Spindle Profiler Trace & Git-Native Diff UI

- **Branch**: `next-wave/w13-l3-spindle-debug-git`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `apps/spindle/src/{profiler_trace.rs,git_diff_ui.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w13-l3-spindle-debug-git.md`

## Summary of Changes

1. **Pipeline & Command Execution Profiler (`apps/spindle/src/profiler_trace.rs`)**:
   - Implemented `#![no_std]` + `alloc`, pure-integer (soft-float safe for `x86_64-sex.json`) `TraceSession`, `StageSpan`, `BottleneckSummary`, and `TraceSummary`.
   - Records per-stage start/end timestamps (`begin_stage`, `record_stage_metrics`, `end_stage`, `record_completed_stage`), bytes/rows processed, and per-stage & session-wide peak heap watermarks.
   - Computes bottleneck stage share (basis points + tenths-of-percent), rows/sec, and decimal MB/sec (`(whole, tenths)`) via `u128` intermediate math with zero-duration guards.
   - Renders compact terminal-bounded ASCII bar charts (`render_bar_summary`) and timeline waterfalls (`render_waterfall`) with bottleneck markers and width clamping for Spindle's 80-column display.
   - Added 5 host unit tests covering bottleneck & throughput calculations, 80-col bar rendering, overlapping/sequential waterfall rendering, empty/unclosed sessions, and zero-duration edge cases.

2. **Git-Native Diff Engine & Interactive Hunk Stager (`apps/spindle/src/git_diff_ui.rs`)**:
   - Implemented pure-Rust Myers O(ND) shortest-edit-script line diff (`diff_lines`, `diff_lines_with_limit`) with common prefix/suffix trimming, compact O(D^2) trace storage, and a deterministic linear fallback when edit distance exceeds `max_d` (`DEFAULT_MAX_MYERS_D = 2048`).
   - Implemented hunk grouping (`build_hunks`) with configurable context lines and automatic overlapping-window merging, git-style unified diff formatting (`format_unified`, `@@ -a,b +c,d @@`), and aligned side-by-side column formatting (`format_side_by_side` with `|`, `<`, `>` gutters and truncation).
   - Implemented `HunkStager` interactive hunk-staging model (`new`, `from_text`, `next_hunk`, `prev_hunk`, `set_staged`, `toggle_hunk`, `toggle_current`, `stage_all`, `unstage_all`, `reconstruct_staged_lines`, `reconstruct_staged_buffer`) for clean partial-hunk staging reconstruction.
   - Added 6 host unit tests covering Myers optimality on insertions/deletions/modifications, bounded fallback correctness, unified diff & context merging, side-by-side formatting, selective hunk staging reconstruction, and pure insertions from empty base.

3. **Module Wiring (`apps/spindle/src/main.rs`)**:
   - Wired `mod profiler_trace;` and `mod git_diff_ui;` into `apps/spindle/src/main.rs`.

## Verification Results

- `rustc -D warnings --edition=2021 --test apps/spindle/src/profiler_trace.rs`: **PASS** (5/5 passed, 0 failed, 0 warnings)
- `rustc -D warnings --edition=2021 --test apps/spindle/src/git_diff_ui.rs`: **PASS** (6/6 passed, 0 failed, 0 warnings)
- `cargo check --locked -p spindle --target x86_64-sex.json -Z build-std=core,alloc` (dev & release): **PASS** (0 errors, 0 warnings in new modules)
