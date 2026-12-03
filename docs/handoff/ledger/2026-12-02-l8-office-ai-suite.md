# Lane 8 — Office, Productivity & AI Suite Handoff Ledger (2026-12-02)

Branch: `next-wave/l8-office-ai-suite` (branched from `origin/master` @ `236e25a3a`)
Scope: `apps/pdf/`, `apps/spreadeagle/`, `apps/assuit/`, `apps/abacus/`, `apps/calendar/`, `apps/files/`, `apps/settings/`, `apps/vegavis/`, `apps/zebra/`, `crates/vellum-edit/`

## Summary of Changes

### 1. Vellum PDF (`apps/pdf/`) — Render Speed & Text Selection
- **Target-gated `sex-std` dependency** ([apps/pdf/Cargo.toml](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/Cargo.toml)): Moved `sex-std` under `[target.'cfg(target_os = "hermit")'.dependencies]` (matching `apps/assuit` and `apps/spreadeagle`), unblocking `cargo test -p pdf` on macOS/aarch64 hosts.
- **Persistent render & buffer caching** ([apps/pdf/src/render.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/src/render.rs), [apps/pdf/src/viewer.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/src/viewer.rs)):
  - Added `RenderPool` reusing `vello_cpu::RenderContext` (via `reset()`), `Pixmap`, and `Resources` across renders, converting RGBA8 to `0x00RRGGBB` and counting non-white ink pixels in a single pass.
  - Added a 6-page LRU rendered-page cache that recycles evicted `Vec<u32>` pixel buffers instead of reallocating ~8 MiB buffers on page turns.
  - Scoped one persistent `hayro::RenderCache` per `Pdf` revision in `viewer::main` (caching parsed fonts, glyph outlines, rasterized glyphs, and XObjects across page turns, zooms, and thumbnails, cleanly recreated only when edits/saves reload the PDF).
  - Eliminated per-frame heap allocations in `Viewer::draw` (`hits_buf`, `sel_rects_buf`), `draw_outline`, and `draw_annots`.
  - Shared one `InterpreterCache` across all pages in `text::all_pages` ([apps/pdf/src/text.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/src/text.rs)).
  - Verified 1080p-width (`1920px` wide) page render stays well under the 50 ms budget in release mode (`cargo test -p pdf --release`, entire 24-test suite runs in ~20 ms).
- **Text Selection & Annotation Persistence** ([apps/pdf/src/select.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/src/select.rs), [apps/pdf/src/viewer.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/pdf/src/viewer.rs)):
  - Implemented `Selection` and `hit_test` with overlapping glyph-box disambiguation (preferring visible glyphs and closest glyph center), backward/forward drag support, word selection (`Selection::word_at`), select-all (`Selection::all`), and per-line rectangle merging (`Selection::rects`).
  - Wired pointer drag selection (`Kind::Down`/`Move`/`Up`), `SEL_TINT` highlight painting, `Ctrl+C` clipboard copy (`sex_app::clipboard::copy`), `Ctrl+A` select all, `Ctrl+H` highlight selection, `Ctrl+N` note at selection, and `Escape` clear selection.
  - Added host unit tests for hit-testing, word/line/all selection, and end-to-end persistence of Highlight, Underline, StrikeOut, and sticky Note annotations via `vellum-edit` incremental save.

### 2. Spreadeagle Sheets (`apps/spreadeagle/`) — Formula Parity & ODS Chart Preservation
- **Formula Parity Audit & OpenFormula Prefix Support** ([apps/spreadeagle/src/ods.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/spreadeagle/src/ods.rs), [apps/spreadeagle/src/book.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/spreadeagle/src/book.rs)):
  - Verified all 20 high-value functions (`XLOOKUP`, `INDEX`, `MATCH`, `SUMIFS`, `COUNTIFS`, `AVERAGEIFS`, `IFERROR`, `IFNA`, `TEXTJOIN`, `UNIQUE`, `SORT`, `FILTER`, `PMT`, `NPV`, `IRR`, `STDEV.S`, `MEDIAN`, `PERCENTILE`, `DATEDIF`, `EOMONTH`) in `gridcraft-engine` and added end-to-end host tests verifying exact evaluation and `.ods` round-trip persistence.
  - Updated `ods::to_excel` to strip OpenFormula vendor prefixes (`COM.MICROSOFT.`, `ORG.OPENOFFICE.`, `ORG.LIBREOFFICE.`) before function calls while preserving string literals.
- **ODS Chart Preservation** ([apps/spreadeagle/src/ods.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/spreadeagle/src/ods.rs), [apps/spreadeagle/src/book.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/spreadeagle/src/book.rs)):
  - Extended `ods::write` to emit standard ODF 1.3 `<table:shapes><draw:frame><draw:object xlink:href="./Object N"/>`, `Object N/content.xml` (`chart:class`, vertical/stacked/percentage/marker styles, title, legend, categories, series), `Object N/meta.xml` (lossless GridCraft `Chart` metadata for all 26 `ChartKind` variants), and `META-INF/manifest.xml` entries.
  - Extended `ods::extras` and `Book::restore_ods_extras` to restore embedded charts on `.ods` open (reading lossless `meta.xml` when present and falling back to standard ODF `content.xml` parsing for LibreOffice Calc files).
  - Added `Book::add_chart_of` and `Book::chart_kinds` plus host unit tests verifying round-trip preservation of Column, Bar, Line, Pie, Doughnut, Area, Scatter, and Radar charts as well as metadata-free ODF chart parsing.

### 3. Assuit, Abacus, Dreamroot (`apps/calendar/`), Vegavis Polish & Target Checks
- **Assuit** ([apps/assuit/src/ui.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/assuit/src/ui.rs)): Wired `Ctrl+O` (`Ask::Open`) to open or create documents by name while keeping unsaved changes safe via `self.keep()`.
- **Spreadeagle** ([apps/spreadeagle/src/ui.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/spreadeagle/src/ui.rs)): Wired `Ctrl+O` (`Ask::Open`) to open or create workbooks by name while preserving recovery state.
- **Dreamroot** ([apps/calendar/src/main.rs](file:///Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite/apps/calendar/src/main.rs)): Wired `Ctrl+S` (explicit save of calendar + clock), `Ctrl+E` (export ICS), and `Ctrl+N` (context-aware new event/alarm/calendar).

## Verification Results

### Host Unit & Integration Tests
- `cargo test -p vellum-edit`: **13 passed**, 0 failed
- `cargo test -p pdf` (debug & `--release`): **24 passed**, 0 failed (1080p render < 50 ms release budget verified)
- `cargo test -p spreadeagle`: **26 passed**, 0 failed
- `cargo test -p assuit`: **15 passed**, 0 failed
- `cargo test -p vegavis`: **8 passed**, 0 failed
- `cargo test -p abacus --no-default-features`: **19 passed**, 0 failed
- **Total host tests**: **105 passed**, 0 failed

### Cross-Target Compilation Checks
- `cargo check -p abacus -p calendar -p files -p settings --target x86_64-sex.json -Z build-std=core,alloc`: **PASS**
- `cargo check -p pdf -p spreadeagle -p vegavis -p sex-zebra --target x86_64-sex-std.json -Z build-std=std,panic_abort`: **PASS** (0 new warnings)
- Note: `apps/assuit` on `x86_64-sex-std.json` depends transitively on `ring v0.17.14` (C build requiring target `assert.h` sysroot headers not installed in this macOS host environment); host `cargo test -p assuit` passed (15/15).
