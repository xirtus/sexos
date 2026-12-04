# Wave 35 Lane 7 (W35-L7): Spreadeagle Live Chart Wizard, Formula Audit HUD & Kaleidoscope CSV Importer

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 35 / Lane 7 (`W35-L7`)
- **Branch:** `next-wave/w35-l7-spreadeagle-charts-ui`
- **Worktree:** `.worktrees/next-wave/l7-browser-creative`
- **Status:** **PASS**

## Summary

Implemented Spreadeagle's Live Chart Wizard, Formula Audit HUD, and Kaleidoscope Copilot RFC 4180 CSV Importer in `apps/spreadeagle/src/charts_audit_ui.rs` (`#![forbid(unsafe_code)]`) and wired `pub mod charts_audit_ui;` into `apps/spreadeagle/src/main.rs`.

## Files Modified / Created

1. `apps/spreadeagle/src/charts_audit_ui.rs` (new, `#![forbid(unsafe_code)]`):
   - **Live Chart Wizard (`SpreadsheetUiController`, `SheetUiAction`, `ChartPreviewState`, `CellRange`)**:
     - Drives `crate::chart_renderer` (`ChartSpec`, `ChartKind`, `ChartSeries`, `ChartTheme`, `render_chart_svg`).
     - Selects A1 cell ranges, auto-detects header rows & category columns, maps numeric first columns to explicit `(x, y)` coordinates for `ChartKind::Scatter`, switches cleanly across all five chart kinds (`Bar`, `StackedBar`, `Line`, `Scatter`, `Pie`), updates live SVG previews on cell/selection/theme changes, and exports clean XML-escaped SVG 1.1 documents (`export_chart_svg`).
   - **Formula Audit HUD (`AuditOverlayState`, `AuditArrow`, `AuditArrowKind`)**:
     - Drives `crate::formula_audit::FormulaAuditGraph`.
     - Toggles `TracePrecedents` / `TraceDependents` directed overlay arrows with configurable hop depth (`SetTraceDepth`), computes safe topological recalculation order (`safe_recalc_order`), and surfaces an exact circular-reference HUD banner (e.g. `Circular reference: A1 -> B1 -> A1`) plus cycle-edge arrows and blocked cell lists whenever a cycle exists.
   - **Kaleidoscope Copilot CSV Import (`import_csv_table`, `parse_rfc4180_csv`, `neutralize_csv_cell`, `CsvImportOptions`, `CsvImportReport`)**:
     - Strict RFC 4180 CSV parser supporting UTF-8 BOM stripping, quoted commas/newlines, doubled `""` quotes, and `\r\n`/`\n`/`\r` terminators.
     - Preserves Kaleidoscope's neutralized cells (leading `'`) verbatim and neutralizes untrusted leading `=`, `@`, `\t`, `\r`, and non-numeric `+`/`-` formula/DDE payloads by default (`allow_untrusted_formulas = false`), never registering untrusted CSV formulas in `FormulaAuditGraph` without explicit user opt-in while preserving plain finite negative/positive numbers for charting.
   - **10 Unit Tests** covering chart wizard creation/kind switching/SVG export, XML-injection escaping, scatter XY extraction, precedent/dependent arrow overlays + topological recalc order, circular-reference HUD pinpointing & recovery, RFC 4180 CSV parsing + formula neutralization, explicit opt-in formula activation, empty-selection/empty-CSV resilience, CSV-to-live-chart pipeline, and anchored CSV import + trace depth/clear actions.
2. `apps/spreadeagle/src/main.rs`:
   - Wired `pub mod charts_audit_ui;`.
3. `docs/handoff/ledger/2026-12-03-w35-l7-spreadeagle-charts-ui.md`:
   - This handoff ledger.

## Verification

- `cargo test -p spreadeagle`:
  - **PASS**: `61 passed; 0 failed; 0 ignored` (10 new `charts_audit_ui::tests::*` tests + 51 existing tests; **0 warnings** in `spreadeagle`).
