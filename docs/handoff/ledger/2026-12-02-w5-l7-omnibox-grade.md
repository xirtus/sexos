# Wave 5, Lane 7 — Browser Omnibox/Bookmarks & Splicy 3-Way Color Grading

- **Branch**: `next-wave/w5-l7-omnibox-grade`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `crates/sex-web/`, `apps/splicy/`, `docs/handoff/ledger/2026-12-02-w5-l7-omnibox-grade.md`

## Summary of Changes

### 1. Browser Bookmarks & Frecency Omnibox (`crates/sex-web/src/bookmarks.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Added `#![no_std]` + `alloc` `BookmarkStore` (re-exported at root as `BookmarkLibrary` alongside `pub mod bookmarks` so existing `chrome::BookmarkStore` callers remain unaffected) with hierarchical folders (`ROOT_FOLDER_ID`, `create_folder`, `rename_folder`, `move_folder` with cycle detection, `remove_folder` recursive or reparenting, `folder_path`, `bookmarks_in_subtree`), case-normalized sorted tags, canonical URL deduplication (`normalize_url_key` normalizing scheme/host case, default `:80`/`:443` ports, and lone trailing slash), and pure-`no_std` JSON export/import (`export_json`, `import_json`) with string escaping and duplicate-URL collapsing.
- Added `OmniboxIndex` combining bookmarks and visit history (`HistoryEntry`, `record_visit`, `sync_bookmarks`, `from_bookmarks`) with recency-weighted integer frecency (`recency_weight`, `compute_frecency`, typed-visit boost, bookmark bonus) and multi-token prefix, host-prefix, word-boundary, tag, substring, and fuzzy-subsequence ranking via `suggest(query, now_ms, limit)`.
- Added 4 host unit tests covering hierarchical folder/tag/dedup operations, JSON roundtrip with escaping & dedup, recency-weighted frecency + bookmark/history merging, and prefix vs. fuzzy + multi-token tag ranking.

### 2. Splicy 3-Way Color Grading & RGB Histogram (`apps/splicy/src/color_grade.rs`, re-exported from `apps/splicy/src/lib.rs`)
- Added `no_std`-compatible `#![forbid(unsafe_code)]` `ColorGrade` (`exposure_ev`, `contrast`, `saturation`, `temperature`, and 3-way `lift`, `gamma`, `gain` RGB triples) backed by pure-`core` safe IEEE-754 `log2`/`exp2`/`pow` helpers (no `std` float methods, no `unsafe`).
- Added `GradeLut1D::bake(&ColorGrade)` precomputing 256-entry per-channel 1D LUTs plus fixed-point Q8 saturation for fast real-time RGBA8888 grading (`apply_rgba8`, preserving alpha, with a zero-multiply fast path when saturation is neutral) and `0x00RRGGBB`/`0xAARRGGBB` grading (`apply_xrgb32`).
- Added `RgbHistogram` (256 bins per R, G, B, and Rec.709 Luma channel) with `from_rgba8`, `accumulate_rgba8`, `from_xrgb32`, `mean_luma`, `peak_bin_count`, and `ClippingTelemetry` reporting aggregate and per-channel shadow (`0`) and highlight (`255`) clipping percentages.
- Added 4 host unit tests covering identity LUT/RGBA8 preservation, exposure/temperature/contrast/3-way lift-gamma-gain curves, Rec.709 desaturation with alpha preservation, and histogram bin accumulation + clipping percentages.

## Verification

| Command | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | PASS (47 lib tests + 29 integration tests across 8 binaries passed, 0 failed; +4 new `bookmarks` tests) |
| `cargo test --locked --no-default-features --lib -p splicy` | PASS (30 passed, 0 failed; +4 new `color_grade` tests) |
