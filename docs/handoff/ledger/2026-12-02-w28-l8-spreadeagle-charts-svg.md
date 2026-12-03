# Wave 28, Lane 8 — Spreadeagle Native Chart Layout, SVG 1.1 Exporter & Formula Dependency Auditor

- **Branch**: `next-wave/w28-l8-spreadeagle-charts-svg`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `apps/spreadeagle/src/{chart_renderer.rs,formula_audit.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w28-l8-spreadeagle-charts-svg.md`

## Summary of Changes

1. **Native Spreadsheet Chart Layout & SVG 1.1 Exporter (`apps/spreadeagle/src/chart_renderer.rs`)**:
   - Implemented `ChartSpec`, `ChartKind::{Bar, StackedBar, Line, Scatter, Pie}`, `ChartSeries`, and `ChartTheme` (`light()` / `dark()` presets).
   - Implemented Paul Heckbert's 1-2-5 nice-number axis tick calculator (`nice_num`, `compute_nice_scale`, `AxisScale`, `format_tick`) with zero-baseline support, negative-value scaling, constant-series expansion, and `NaN`/`±Inf` filtering.
   - Implemented deterministic multi-row wrapped legend layout and clean SVG 1.1 export (`render_chart_svg(&ChartSpec) -> String`) with strict XML escaping (`escape_xml`) across titles, subtitles, axis labels, categories, series names, and colors to prevent SVG/XSS injection.
   - Handled mixed-sign bars/stacked bars (separate positive and negative stacks from zero baseline), `NaN`/gap-splitting polylines, numeric X/Y scatter plots, single-slice 100% pies, and empty/non-finite `"No data"` fallbacks without emitting `NaN`/`inf`.
   - Added 5 unit tests covering 1-2-5 nice ticks, auto-scaling domains, deterministic rendering of all 5 chart kinds, XML/XSS escaping, and empty/negative/constant/`NaN`/`Inf` resilience.

2. **Formula Dependency Auditor (`apps/spreadeagle/src/formula_audit.rs`)**:
   - Implemented `CellCoord` with case-insensitive A1 parsing (including `$` absolute markers) and canonical A1 formatting.
   - Implemented `parse_formula_refs` supporting single A1 references and `A1:B5` range expansion (including reversed corners and safety cap), while ignoring double-quoted string literals (with `""` escapes), single-quoted sheet names (`'My Sheet'!A1`), and function identifiers (`LOG10`, `ATAN2`).
   - Implemented `FormulaAuditGraph` with precedent/dependent adjacency maps and:
     - `trace_precedents(cell, max_depth)` & `trace_dependents(cell, max_depth)` (cycle-safe BFS returning deterministic `(depth, cell)` `TraceEntry` lists).
     - `detect_cycles()` using Tarjan's SCC + canonical shortest-cycle BFS to pinpoint minimal closed cycle chains (e.g. `A1 -> B1 -> C1 -> A1`, `F1 -> F1`) while excluding non-cycle tails/branches.
     - `topological_eval_order()` using Kahn's algorithm with a deterministic min-queue returning safe recalc order or `Err(CycleError)` with exact cycle paths and blocked cells.
   - Added 5 unit tests covering A1 round-tripping, range expansion & string-literal/function filtering, precedent/dependent depth tracing, exact cycle pinpointing, and Kahn topological ordering & cycle recovery.

3. **Module Wiring (`apps/spreadeagle/src/main.rs`)**:
   - Exported `pub mod chart_renderer;` and `pub mod formula_audit;`.

## Verification Results

- `cargo test -p spreadeagle`: **PASS**
  - **51/51 passed**, 0 failed, 0 ignored (10 new tests: 5 in `chart_renderer::tests`, 5 in `formula_audit::tests`), 0 warnings in `spreadeagle`.
- `cargo check -p spreadeagle`: **PASS**, 0 warnings in `spreadeagle`.
