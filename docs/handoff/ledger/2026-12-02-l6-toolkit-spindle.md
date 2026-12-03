# Lane 6 — Shared UI Toolkit & Spindle Makeover Ledger (2026-12-02)

Branch: `next-wave/l6-toolkit-spindle` (from `origin/master` @ `236e25a3a`)

## Summary of Changes

### 1. Spindle Makeover (S1–S8)
- **S1–S3 (Verified & Tested):** Confirmed persistent shared `spindle.history` (10,000-entry compaction threshold), fish-ranked autosuggestions (same folder first, then newest success, never `NOT_FOUND`), and filtered `Ctrl+R` search cycling `all` / `this folder` / `this pane`.
- **S4 (`history stats` with failure rates):** Added `Stat::failure_rate_pct`, `History::total_failed`, `History::failure_rate_pct`, and `history::format_stats` in `crates/spindle-shell/src/history.rs`; wired `apps/term/src/main.rs` to render per-command and overall failure rates.
- **S5 (Space-expanding abbreviations `abbr` / `unabbr`):**
  - Added `abbrs` table, `abbr` / `abbr -e` / `unabbr` session builtins, and `Engine::expand_abbr_at_cursor` in `crates/spindle-shell/src/engine.rs` and `crates/spindle-shell/src/editor.rs`.
  - Added abbreviations to Tab completion in `crates/spindle-shell/src/shell_ui.rs` and `SHELL_EXTRA_CMDS` in `crates/spindle-shell/src/ergonomics.rs`.
  - Wired space-expansion (and Enter-expansion) in `apps/term/src/main.rs` with undo snapshots so `Ctrl+Z` / `Ctrl+_` reverts an expansion.
- **S6 (`z <name>` frecency folder jump):**
  - Added `DirScore`, `History::frecency_dirs`, `History::jump_candidates`, and `History::jump` in `crates/spindle-shell/src/history.rs` (recency-weighted frequency scoring, ordered multi-term matching, basename bonus, current-folder deprioritization, clockless fallback).
  - Wired `z` and `z -l` / `z --list` in `apps/term/src/main.rs`, validating directory existence via `files::stat`.
- **S7/S8 (Readline kill ring, undo, transpose & syntax-error preview):**
  - Added `crates/spindle-shell/src/editor.rs` (`no_std` + `alloc`) implementing `KillRing` (`Ctrl+K`, `Ctrl+U`, `Ctrl+W`, `Ctrl+Y`, `Alt+Y` yank-pop, consecutive kill coalescing), `UndoStack` (`Ctrl+Z` / `Ctrl+_`, redo), `transpose_chars` (`Ctrl+T`), and `check_syntax` / `format_syntax_preview` (live inline diagnostic before Enter distinguishing incomplete constructs from syntax errors).
  - Wired all bindings and inline syntax preview drawer into `apps/term/src/main.rs`.

### 2. Shared Font / Glyph Atlas & VT Render Optimization
- **`crates/sex-font/src/cache.rs` (`GlyphCache`):**
  - Added a 4-bank direct-mapped O(1) ASCII lookup table (`0x20..=0x7F`, `phase == 0`) covering 4 active `(font, size, w, h)` cuts (regular/bold/italic/bold-italic) with zero hashing or probing on hit.
  - Replaced full-cache reset on overflow with in-place LRU compaction (`compact_lru`): binary-searches a recency cutoff to retain the hottest ~50% of glyphs, compacts their bitmaps in ascending arena order via `copy_within`, and deletes cold entries with open-addressed backward-shift deletion (`no_std`, zero heap allocation).
  - Added diagnostic counters (`hits`, `misses`, `evictions`) and `len`/`is_empty`/`clear`.
- **`crates/sex-vt/src/render.rs` (`Painter`, `Glide`):**
  - Eliminated per-frame `Vec<bool>` allocation (`painted`) in `Painter::draw` and per-run `Vec<u8>` allocation (`shape_key`) in `Painter::shape_row`.
  - Removed redundant `acc` zeroing in `Painter::cell` and `Painter::lig_cell` (already zeroed by `Raster::new`).
  - Replaced 3 integer divisions by `255` in `blend` with bit-exact division-free `(v + 1 + (v >> 8)) >> 8`.
  - Reused `Glide::from` buffer in `Glide::retarget`.

## Verification Results

- `cargo test -p spindle-shell -p spindle-panes -p sex-vt -p sex-font --lib --tests`: **all passed**
  - `sex-font`: 14 unit + 3 fallback + 5 render + 6 styles = **28 passed, 0 failed**
  - `sex-vt`: **75 passed, 0 failed** (and **90 passed, 0 failed** with `--features ligatures`)
  - `spindle-panes`: **13 passed, 0 failed**
  - `spindle-shell`: 12 commands + 4 complete + 7 `editor_and_makeover` (S1–S8) + 10 externals + 8 fish_and_tui + 9 history + 10 parse + 9 render + 2 system_route = **71 passed, 0 failed**
- `cargo test --release -p sex-vt --features ligatures --lib -- --nocapture a_full_frame`:
  - `160x48` full frame: **1.52 ms** (gate < 8 ms)
  - `160x48` full frame with ligatures: **1.70 ms** (gate < 8 ms)
- `cargo check -p sex-app -p term -p spindle --target x86_64-sex-app.json -Z build-std=core,alloc`: **passed (0 errors; 0 warnings in `term`)**
