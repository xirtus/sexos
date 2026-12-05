// SPDX-License-Identifier: GPL-3.0-only
//! Spreadeagle Live Chart Wizard, Formula Audit HUD & Kaleidoscope CSV Importer.
//!
//! Bridges Spreadeagle's spreadsheet grid state with:
//! - [`crate::chart_renderer`] (`ChartSpec`, `ChartKind`, `render_chart_svg`) for live SVG
//!   chart previews, chart-kind switching, and XML-escaped SVG export.
//! - [`crate::formula_audit`] (`FormulaAuditGraph`) for precedent/dependent arrow overlays,
//!   circular-reference HUD banners (`A1 -> B1 -> A1`), and safe topological recalc ordering.
//! - **Kaleidoscope Copilot CSV Import** ([`import_csv_table`]): RFC 4180 CSV parser that
//!   preserves neutralized formula-injection safety by never auto-executing untrusted leading
//!   `=` formulas (or dangerous DDE formula prefixes) without explicit user opt-in.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::chart_renderer::{render_chart_svg, ChartKind, ChartSeries, ChartSpec, ChartTheme};
use crate::formula_audit::{format_cycle, CellCoord, CycleError, FormulaAuditGraph, TraceEntry};

/// Normalized inclusive rectangular cell range (`start <= end` on both axes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CellRange {
    pub start: CellCoord,
    pub end: CellCoord,
}

impl CellRange {
    /// Creates a normalized rectangular range covering `a` through `b` inclusive.
    pub fn new(a: CellCoord, b: CellCoord) -> Self {
        Self {
            start: CellCoord::new(a.row.min(b.row), a.col.min(b.col)),
            end: CellCoord::new(a.row.max(b.row), a.col.max(b.col)),
        }
    }

    /// Parses an A1 range string such as `"A1:C5"` or a single cell `"B2"`.
    pub fn parse_a1(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((left, right)) = trimmed.split_once(':') {
            let a = CellCoord::parse_a1(left.trim())?;
            let b = CellCoord::parse_a1(right.trim())?;
            Some(Self::new(a, b))
        } else {
            let a = CellCoord::parse_a1(trimmed)?;
            Some(Self::new(a, a))
        }
    }

    /// Formats the range in canonical A1 notation (`"A1:C5"` or `"A1"` for a single cell).
    pub fn to_a1(self) -> String {
        if self.start == self.end {
            self.start.to_a1()
        } else {
            format!("{}:{}", self.start.to_a1(), self.end.to_a1())
        }
    }

    /// Number of rows spanned by the range.
    pub fn rows(self) -> u32 {
        self.end.row - self.start.row + 1
    }

    /// Number of columns spanned by the range.
    pub fn cols(self) -> u32 {
        self.end.col - self.start.col + 1
    }
}

/// Visual classification for a formula-audit overlay arrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuditArrowKind {
    /// Upstream precedent cell feeding into a formula cell.
    Precedent,
    /// Downstream dependent cell consuming the active cell.
    Dependent,
    /// Directed edge belonging to a circular reference cycle.
    Cycle,
}

/// Directed overlay arrow rendered on top of the spreadsheet grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AuditArrow {
    pub from: CellCoord,
    pub to: CellCoord,
    pub depth: usize,
    pub kind: AuditArrowKind,
}

/// Live Formula Audit HUD & overlay state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditOverlayState {
    pub active_cell: Option<CellCoord>,
    pub trace_precedents_enabled: bool,
    pub trace_dependents_enabled: bool,
    pub max_depth: usize,
    pub precedent_entries: Vec<TraceEntry>,
    pub dependent_entries: Vec<TraceEntry>,
    pub arrows: Vec<AuditArrow>,
    pub cycle_chains: Vec<Vec<CellCoord>>,
    pub cycle_hud_banner: Option<String>,
    pub blocked_cells: Vec<CellCoord>,
    pub safe_recalc_order: Option<Vec<CellCoord>>,
}

impl Default for AuditOverlayState {
    fn default() -> Self {
        Self {
            active_cell: None,
            trace_precedents_enabled: false,
            trace_dependents_enabled: false,
            max_depth: 8,
            precedent_entries: Vec::new(),
            dependent_entries: Vec::new(),
            arrows: Vec::new(),
            cycle_chains: Vec::new(),
            cycle_hud_banner: None,
            blocked_cells: Vec::new(),
            safe_recalc_order: Some(Vec::new()),
        }
    }
}

/// Live Chart Wizard & SVG preview state.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartPreviewState {
    pub is_open: bool,
    pub source_range: Option<CellRange>,
    pub kind: ChartKind,
    pub title: String,
    pub subtitle: Option<String>,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub theme: ChartTheme,
    pub first_row_headers: bool,
    pub first_col_categories: bool,
    pub show_legend: bool,
    pub show_grid: bool,
    pub width: f64,
    pub height: f64,
    pub last_spec: Option<ChartSpec>,
    pub live_svg: Option<String>,
    pub status_message: String,
}

impl Default for ChartPreviewState {
    fn default() -> Self {
        Self {
            is_open: false,
            source_range: None,
            kind: ChartKind::Bar,
            title: "Chart".to_string(),
            subtitle: None,
            x_label: None,
            y_label: None,
            theme: ChartTheme::light(),
            first_row_headers: true,
            first_col_categories: true,
            show_legend: true,
            show_grid: true,
            width: 640.0,
            height: 400.0,
            last_spec: None,
            live_svg: None,
            status_message: "Chart wizard closed".to_string(),
        }
    }
}

/// Options controlling Kaleidoscope Copilot RFC 4180 CSV import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvImportOptions {
    /// Top-left destination cell where imported data is placed (defaults to `A1`).
    pub anchor: CellCoord,
    /// Whether leading `=` formulas in untrusted CSV input may be activated as live formulas.
    ///
    /// Defaults to `false` to prevent spreadsheet formula injection (CSV/DDE injection).
    pub allow_untrusted_formulas: bool,
    /// When `true`, updates the controller's active selection to the imported range.
    pub auto_select_imported_range: bool,
}

impl Default for CsvImportOptions {
    fn default() -> Self {
        Self {
            anchor: CellCoord::new(0, 0),
            allow_untrusted_formulas: false,
            auto_select_imported_range: true,
        }
    }
}

/// Summary report returned after importing an RFC 4180 CSV table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvImportReport {
    pub rows_imported: usize,
    pub cols_imported: usize,
    pub cells_written: usize,
    pub imported_range: Option<CellRange>,
    /// Cells whose raw CSV content was neutralized with a leading `'` to block formula injection.
    pub neutralized_cells: Vec<CellCoord>,
    /// Cells registered as active formulas (only populated when `allow_untrusted_formulas == true`).
    pub active_formula_cells: Vec<CellCoord>,
}

/// User-initiated UI actions handled by [`SpreadsheetUiController`].
#[derive(Clone, Debug, PartialEq)]
pub enum SheetUiAction {
    SelectCell(Option<CellCoord>),
    SelectRange(Option<CellRange>),
    SetCellValue { cell: CellCoord, raw: String },
    ClearCell(CellCoord),
    OpenChartWizard { kind: ChartKind, title: String },
    SetChartKind(ChartKind),
    SetChartTitle(String),
    SetChartTheme(ChartTheme),
    SetChartLabels {
        subtitle: Option<String>,
        x_label: Option<String>,
        y_label: Option<String>,
    },
    ToggleChartLegend(bool),
    ToggleChartGrid(bool),
    CloseChartWizard,
    ToggleTracePrecedents,
    ToggleTraceDependents,
    SetTraceDepth(usize),
    ClearAuditOverlays,
    ImportCsvTable {
        csv: String,
        options: CsvImportOptions,
    },
}

/// Unified controller for Spreadeagle's Live Chart Wizard, Formula Audit HUD, and CSV Importer.
#[derive(Clone, Debug, Default)]
pub struct SpreadsheetUiController {
    cells: BTreeMap<CellCoord, String>,
    active_cell: Option<CellCoord>,
    selection: Option<CellRange>,
    audit_graph: FormulaAuditGraph,
    audit_overlay: AuditOverlayState,
    chart_preview: ChartPreviewState,
    last_import_report: Option<CsvImportReport>,
}

impl SpreadsheetUiController {
    /// Creates an empty UI controller with default chart wizard and audit HUD state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatches a [`SheetUiAction`] and synchronously refreshes live chart and audit HUD state.
    pub fn apply(&mut self, action: SheetUiAction) {
        match action {
            SheetUiAction::SelectCell(cell) => {
                self.active_cell = cell;
                self.selection = cell.map(|c| CellRange::new(c, c));
                self.refresh_audit_overlay();
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::SelectRange(range) => {
                self.selection = range;
                self.active_cell = range.map(|r| r.start);
                self.refresh_audit_overlay();
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::SetCellValue { cell, raw } => {
                self.set_cell(cell, raw);
            }
            SheetUiAction::ClearCell(cell) => {
                self.cells.remove(&cell);
                self.audit_graph.remove_cell(cell);
                self.refresh_audit_overlay();
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::OpenChartWizard { kind, title } => {
                self.chart_preview.is_open = true;
                self.chart_preview.kind = kind;
                self.chart_preview.title = title;
                self.refresh_chart_preview();
            }
            SheetUiAction::SetChartKind(kind) => {
                self.chart_preview.kind = kind;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::SetChartTitle(title) => {
                self.chart_preview.title = title;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::SetChartTheme(theme) => {
                self.chart_preview.theme = theme;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::SetChartLabels {
                subtitle,
                x_label,
                y_label,
            } => {
                self.chart_preview.subtitle = subtitle;
                self.chart_preview.x_label = x_label;
                self.chart_preview.y_label = y_label;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::ToggleChartLegend(show) => {
                self.chart_preview.show_legend = show;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::ToggleChartGrid(show) => {
                self.chart_preview.show_grid = show;
                if self.chart_preview.is_open {
                    self.refresh_chart_preview();
                }
            }
            SheetUiAction::CloseChartWizard => {
                self.chart_preview.is_open = false;
                self.chart_preview.status_message = "Chart wizard closed".to_string();
            }
            SheetUiAction::ToggleTracePrecedents => {
                self.audit_overlay.trace_precedents_enabled =
                    !self.audit_overlay.trace_precedents_enabled;
                self.refresh_audit_overlay();
            }
            SheetUiAction::ToggleTraceDependents => {
                self.audit_overlay.trace_dependents_enabled =
                    !self.audit_overlay.trace_dependents_enabled;
                self.refresh_audit_overlay();
            }
            SheetUiAction::SetTraceDepth(depth) => {
                self.audit_overlay.max_depth = depth.clamp(1, 32);
                self.refresh_audit_overlay();
            }
            SheetUiAction::ClearAuditOverlays => {
                self.audit_overlay.trace_precedents_enabled = false;
                self.audit_overlay.trace_dependents_enabled = false;
                self.refresh_audit_overlay();
            }
            SheetUiAction::ImportCsvTable { csv, options } => {
                let report = self.import_csv_table(&csv, options);
                self.last_import_report = Some(report);
            }
        }
    }

    /// Sets a cell's raw content, updates [`FormulaAuditGraph`], and refreshes active previews.
    pub fn set_cell(&mut self, cell: CellCoord, raw: impl Into<String>) {
        let raw = raw.into();
        if raw.is_empty() {
            self.cells.remove(&cell);
            self.audit_graph.remove_cell(cell);
        } else {
            self.audit_graph.set_cell_input(cell, &raw);
            self.cells.insert(cell, raw);
        }
        self.refresh_audit_overlay();
        if self.chart_preview.is_open {
            self.refresh_chart_preview();
        }
    }

    /// Convenience helper accepting an A1 cell reference such as `"B2"`.
    pub fn set_cell_a1(&mut self, a1: &str, raw: impl Into<String>) -> Result<(), String> {
        let coord = CellCoord::parse_a1(a1)
            .ok_or_else(|| format!("invalid A1 cell reference: {a1}"))?;
        self.set_cell(coord, raw);
        Ok(())
    }

    /// Reads the raw stored string for `cell`.
    pub fn cell_value(&self, cell: CellCoord) -> Option<&str> {
        self.cells.get(&cell).map(String::as_str)
    }

    /// Selects an A1 cell range (e.g. `"A1:C5"`).
    pub fn select_range_a1(&mut self, range_a1: &str) -> Result<(), String> {
        let range = CellRange::parse_a1(range_a1)
            .ok_or_else(|| format!("invalid A1 range: {range_a1}"))?;
        self.apply(SheetUiAction::SelectRange(Some(range)));
        Ok(())
    }

    /// Selects a single A1 cell (e.g. `"B2"`).
    pub fn select_cell_a1(&mut self, a1: &str) -> Result<(), String> {
        let coord = CellCoord::parse_a1(a1)
            .ok_or_else(|| format!("invalid A1 cell reference: {a1}"))?;
        self.apply(SheetUiAction::SelectCell(Some(coord)));
        Ok(())
    }

    /// Clears both the active cell and range selection.
    pub fn clear_selection(&mut self) {
        self.apply(SheetUiAction::SelectRange(None));
    }

    /// Returns the currently focused cell, if any.
    pub fn active_cell(&self) -> Option<CellCoord> {
        self.active_cell
    }

    /// Returns the current rectangular selection, if any.
    pub fn selection(&self) -> Option<CellRange> {
        self.selection
    }

    /// Returns the live Chart Wizard preview state.
    pub fn chart_preview(&self) -> &ChartPreviewState {
        &self.chart_preview
    }

    /// Returns the live Formula Audit HUD & overlay state.
    pub fn audit_overlay(&self) -> &AuditOverlayState {
        &self.audit_overlay
    }

    /// Returns a read-only reference to the underlying [`FormulaAuditGraph`].
    pub fn audit_graph(&self) -> &FormulaAuditGraph {
        &self.audit_graph
    }

    /// Returns the most recent [`CsvImportReport`], if a CSV import was executed via `apply`.
    pub fn last_import_report(&self) -> Option<&CsvImportReport> {
        self.last_import_report.as_ref()
    }

    /// Exports the current live chart as a deterministic, XML-escaped SVG 1.1 document.
    pub fn export_chart_svg(&self) -> Result<String, String> {
        if !self.chart_preview.is_open {
            return Err("chart wizard is not open".to_string());
        }
        self.chart_preview
            .live_svg
            .clone()
            .ok_or_else(|| self.chart_preview.status_message.clone())
    }

    /// Computes a safe topological recalculation order via [`FormulaAuditGraph`].
    pub fn safe_recalc_order(&self) -> Result<Vec<CellCoord>, CycleError> {
        self.audit_graph.topological_eval_order()
    }

    /// Imports an RFC 4180 CSV table (such as Kaleidoscope Copilot's 1-click export) into sheet cells.
    ///
    /// Untrusted leading `=` formulas (and dangerous CSV/DDE prefixes like `@`, `\t`, `\r`, or
    /// non-numeric `+`/`-` expressions) are neutralized with a leading `'` and never registered
    /// in [`FormulaAuditGraph`] unless `options.allow_untrusted_formulas` is explicitly `true`.
    pub fn import_csv_table(&mut self, csv: &str, options: CsvImportOptions) -> CsvImportReport {
        let rows = parse_rfc4180_csv(csv);
        if rows.is_empty() {
            return CsvImportReport {
                rows_imported: 0,
                cols_imported: 0,
                cells_written: 0,
                imported_range: None,
                neutralized_cells: Vec::new(),
                active_formula_cells: Vec::new(),
            };
        }

        let mut max_cols = 0usize;
        let mut cells_written = 0usize;
        let mut neutralized_cells = Vec::new();
        let mut active_formula_cells = Vec::new();

        for (r_idx, row) in rows.iter().enumerate() {
            max_cols = max_cols.max(row.len());
            for (c_idx, raw_field) in row.iter().enumerate() {
                let Some(row_num) = options.anchor.row.checked_add(r_idx as u32) else {
                    continue;
                };
                let Some(col_num) = options.anchor.col.checked_add(c_idx as u32) else {
                    continue;
                };
                let coord = CellCoord::new(row_num, col_num);

                if raw_field.is_empty() {
                    self.cells.remove(&coord);
                    self.audit_graph.remove_cell(coord);
                    continue;
                }

                let (safe_value, was_neutralized) =
                    neutralize_csv_cell(raw_field, options.allow_untrusted_formulas);
                if was_neutralized {
                    neutralized_cells.push(coord);
                }

                if options.allow_untrusted_formulas
                    && !safe_value.starts_with('\'')
                    && safe_value.trim_start().starts_with('=')
                {
                    self.audit_graph.set_cell_input(coord, &safe_value);
                    active_formula_cells.push(coord);
                } else {
                    // Never auto-execute untrusted CSV content as a formula.
                    self.audit_graph.remove_cell(coord);
                }

                self.cells.insert(coord, safe_value);
                cells_written += 1;
            }
        }

        let imported_range = if max_cols > 0 {
            let end_row = options
                .anchor
                .row
                .saturating_add(rows.len().saturating_sub(1) as u32);
            let end_col = options
                .anchor
                .col
                .saturating_add(max_cols.saturating_sub(1) as u32);
            Some(CellRange::new(options.anchor, CellCoord::new(end_row, end_col)))
        } else {
            None
        };

        if options.auto_select_imported_range {
            self.selection = imported_range;
            self.active_cell = imported_range.map(|r| r.start);
        }

        self.refresh_audit_overlay();
        if self.chart_preview.is_open {
            self.refresh_chart_preview();
        }

        let report = CsvImportReport {
            rows_imported: rows.len(),
            cols_imported: max_cols,
            cells_written,
            imported_range,
            neutralized_cells,
            active_formula_cells,
        };
        self.last_import_report = Some(report.clone());
        report
    }

    fn refresh_chart_preview(&mut self) {
        self.chart_preview.source_range = self.selection;
        let Some(range) = self.selection else {
            self.chart_preview.last_spec = None;
            self.chart_preview.live_svg = None;
            self.chart_preview.status_message = "No cell range selected".to_string();
            return;
        };

        let spec = self.build_chart_spec(range);
        let svg = render_chart_svg(&spec);
        self.chart_preview.status_message = format!(
            "Live {:?} preview for {} ({} series)",
            spec.kind,
            range.to_a1(),
            spec.series.len()
        );
        self.chart_preview.last_spec = Some(spec);
        self.chart_preview.live_svg = Some(svg);
    }

    fn build_chart_spec(&self, range: CellRange) -> ChartSpec {
        let mut spec = ChartSpec::new(self.chart_preview.kind, self.chart_preview.title.clone());
        spec.subtitle = self.chart_preview.subtitle.clone();
        spec.x_label = self.chart_preview.x_label.clone();
        spec.y_label = self.chart_preview.y_label.clone();
        spec.theme = self.chart_preview.theme.clone();
        spec.show_legend = self.chart_preview.show_legend;
        spec.show_grid = self.chart_preview.show_grid;
        spec.width = self.chart_preview.width;
        spec.height = self.chart_preview.height;

        let n_rows = range.rows();
        let n_cols = range.cols();

        let use_header_row = self.chart_preview.first_row_headers
            && n_rows >= 2
            && self.row_looks_like_header(range.start.row, range.start.col, range.end.col);
        let use_cat_col = self.chart_preview.first_col_categories && n_cols >= 2;

        let data_row_start = range.start.row + u32::from(use_header_row);
        let data_col_start = range.start.col + u32::from(use_cat_col);

        if use_cat_col {
            for r in data_row_start..=range.end.row {
                let label = self
                    .cell_display_text(CellCoord::new(r, range.start.col))
                    .unwrap_or_else(|| format!("{}", r - data_row_start + 1));
                spec.categories.push(label);
            }
        } else {
            for r in data_row_start..=range.end.row {
                spec.categories.push(format!("{}", r - data_row_start + 1));
            }
        }

        // For Scatter charts with a numeric first column, use column 0 as explicit X coordinates.
        let scatter_x_values: Option<Vec<Option<f64>>> =
            if self.chart_preview.kind == ChartKind::Scatter && use_cat_col {
                let xs: Vec<Option<f64>> = (data_row_start..=range.end.row)
                    .map(|r| self.parse_cell_number(CellCoord::new(r, range.start.col)))
                    .collect();
                if xs.iter().any(Option::is_some) {
                    Some(xs)
                } else {
                    None
                }
            } else {
                None
            };

        for c in data_col_start..=range.end.col {
            let series_name = if use_header_row {
                self.cell_display_text(CellCoord::new(range.start.row, c))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("Series {}", c - data_col_start + 1))
            } else {
                format!("Series {}", c - data_col_start + 1)
            };

            if let Some(ref xs) = scatter_x_values {
                let mut pts = Vec::new();
                for (idx, r) in (data_row_start..=range.end.row).enumerate() {
                    if let (Some(x), Some(y)) = (
                        xs.get(idx).copied().flatten(),
                        self.parse_cell_number(CellCoord::new(r, c)),
                    ) {
                        pts.push((x, y));
                    }
                }
                spec.series.push(ChartSeries::scatter(series_name, pts));
            } else {
                let mut values = Vec::new();
                for r in data_row_start..=range.end.row {
                    let v = self
                        .parse_cell_number(CellCoord::new(r, c))
                        .unwrap_or(f64::NAN);
                    values.push(v);
                }
                spec.series.push(ChartSeries::new(series_name, values));
            }
        }

        spec
    }

    fn row_looks_like_header(&self, row: u32, col_start: u32, col_end: u32) -> bool {
        let mut saw_non_empty = false;
        for c in col_start..=col_end {
            if let Some(raw) = self.cell_display_text(CellCoord::new(row, c)) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    saw_non_empty = true;
                    if trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
                        return false;
                    }
                }
            }
        }
        saw_non_empty
    }

    fn cell_display_text(&self, coord: CellCoord) -> Option<String> {
        let raw = self.cells.get(&coord)?;
        // Strip leading quote neutralization marker for display labels (never for formula execution).
        let display = raw.strip_prefix('\'').unwrap_or(raw);
        Some(display.to_string())
    }

    fn parse_cell_number(&self, coord: CellCoord) -> Option<f64> {
        let raw = self.cells.get(&coord)?;
        if raw.starts_with('\'') || raw.trim_start().starts_with('=') {
            return None;
        }
        let cleaned = raw.trim().replace(',', "");
        cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
    }

    fn refresh_audit_overlay(&mut self) {
        self.audit_overlay.active_cell = self.active_cell;
        self.audit_overlay.precedent_entries.clear();
        self.audit_overlay.dependent_entries.clear();
        self.audit_overlay.arrows.clear();

        match self.audit_graph.topological_eval_order() {
            Ok(order) => {
                self.audit_overlay.safe_recalc_order = Some(order);
                self.audit_overlay.cycle_chains.clear();
                self.audit_overlay.blocked_cells.clear();
                self.audit_overlay.cycle_hud_banner = None;
            }
            Err(err) => {
                let formatted_chains: Vec<String> =
                    err.cycles.iter().map(|cyc| format_cycle(cyc)).collect();
                let banner = if formatted_chains.is_empty() {
                    "Circular reference detected".to_string()
                } else {
                    format!("Circular reference: {}", formatted_chains.join("; "))
                };
                for cyc in &err.cycles {
                    for pair in cyc.windows(2) {
                        self.audit_overlay.arrows.push(AuditArrow {
                            from: pair[0],
                            to: pair[1],
                            depth: 1,
                            kind: AuditArrowKind::Cycle,
                        });
                    }
                }
                self.audit_overlay.safe_recalc_order = None;
                self.audit_overlay.cycle_chains = err.cycles;
                self.audit_overlay.blocked_cells = err.blocked_cells;
                self.audit_overlay.cycle_hud_banner = Some(banner);
            }
        }

        let Some(root) = self.active_cell else {
            self.audit_overlay.arrows.sort();
            self.audit_overlay.arrows.dedup();
            return;
        };

        let max_depth = self.audit_overlay.max_depth;
        if self.audit_overlay.trace_precedents_enabled {
            self.audit_overlay.precedent_entries =
                self.audit_graph.trace_precedents(root, max_depth);
            self.collect_trace_arrows(root, max_depth, AuditArrowKind::Precedent);
        }

        if self.audit_overlay.trace_dependents_enabled {
            self.audit_overlay.dependent_entries =
                self.audit_graph.trace_dependents(root, max_depth);
            self.collect_trace_arrows(root, max_depth, AuditArrowKind::Dependent);
        }

        self.audit_overlay.arrows.sort();
        self.audit_overlay.arrows.dedup();
    }

    fn collect_trace_arrows(&mut self, root: CellCoord, max_depth: usize, kind: AuditArrowKind) {
        if max_depth == 0 {
            return;
        }
        let mut visited: BTreeSet<CellCoord> = BTreeSet::new();
        visited.insert(root);
        let mut queue: VecDeque<(CellCoord, usize)> = VecDeque::new();
        queue.push_back((root, 0));

        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let neighbors = match kind {
                AuditArrowKind::Precedent => self.audit_graph.direct_precedents(cur),
                AuditArrowKind::Dependent => self.audit_graph.direct_dependents(cur),
                AuditArrowKind::Cycle => Vec::new(),
            };
            for next in neighbors {
                let (from, to) = match kind {
                    AuditArrowKind::Precedent => (next, cur),
                    AuditArrowKind::Dependent => (cur, next),
                    AuditArrowKind::Cycle => (cur, next),
                };
                self.audit_overlay.arrows.push(AuditArrow {
                    from,
                    to,
                    depth: depth + 1,
                    kind,
                });
                if visited.insert(next) {
                    queue.push_back((next, depth + 1));
                }
            }
        }
    }
}

/// Top-level convenience entry point for importing a Kaleidoscope Copilot RFC 4180 CSV table
/// into a [`SpreadsheetUiController`].
pub fn import_csv_table(
    controller: &mut SpreadsheetUiController,
    csv: &str,
    options: CsvImportOptions,
) -> CsvImportReport {
    controller.import_csv_table(csv, options)
}

/// Neutralizes untrusted CSV cell values to prevent spreadsheet formula / DDE injection.
///
/// Returns `(safe_value, was_neutralized)`:
/// - Cells already neutralized with a leading `'` (e.g. from Kaleidoscope Copilot's exporter)
///   are preserved verbatim and never activated as formulas.
/// - When `allow_untrusted_formulas` is `false`, any leading `=`, `@`, `\t`, `\r`, or
///   non-numeric `+`/`-` prefix (even after leading spaces) is prefixed with `'`.
/// - Plain finite numeric literals (e.g. `-42.5`, `+100`) remain numeric so charts can plot them.
pub fn neutralize_csv_cell(raw: &str, allow_untrusted_formulas: bool) -> (String, bool) {
    if raw.is_empty() || raw.starts_with('\'') {
        return (raw.to_string(), false);
    }

    if allow_untrusted_formulas {
        return (raw.to_string(), false);
    }

    let first_raw = raw.chars().next();
    if matches!(first_raw, Some('\t' | '\r')) {
        return (format!("'{raw}"), true);
    }

    let trimmed = raw.trim_start_matches([' ', '\t', '\r', '\n']);
    match trimmed.chars().next() {
        Some('=' | '@') => (format!("'{raw}"), true),
        Some('+' | '-') => {
            // Preserve plain finite numbers (e.g. `-12.5`, `+3.0`), but neutralize
            // formula/DDE expressions like `+cmd|' /C calc'!A0` or `-SUM(A1:A5)`.
            let is_plain_number = trimmed.parse::<f64>().is_ok_and(f64::is_finite);
            if is_plain_number {
                (raw.to_string(), false)
            } else {
                (format!("'{raw}"), true)
            }
        }
        _ => (raw.to_string(), false),
    }
}

/// Parses an RFC 4180 CSV document into a 2D table of strings.
///
/// Supports UTF-8 BOM stripping, quoted fields containing commas/newlines, doubled `""` quotes,
/// and `\r\n`, `\n`, or `\r` record terminators.
pub fn parse_rfc4180_csv(input: &str) -> Vec<Vec<String>> {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    if input.is_empty() {
        return Vec::new();
    }

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quotes = false;
    let mut field_started = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }

        match ch {
            '"' if !field_started => {
                in_quotes = true;
                field_started = true;
            }
            ',' => {
                current_row.push(std::mem::take(&mut field));
                field_started = false;
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                current_row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            '\n' => {
                current_row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut current_row));
                field_started = false;
            }
            _ => {
                field.push(ch);
                field_started = true;
            }
        }
    }

    if field_started || !current_row.is_empty() {
        current_row.push(field);
        rows.push(current_row);
    }

    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(a1: &str) -> CellCoord {
        CellCoord::parse_a1(a1).expect("valid A1 coord")
    }

    fn seed_quarterly_table(ctrl: &mut SpreadsheetUiController) {
        ctrl.set_cell_a1("A1", "Quarter").unwrap();
        ctrl.set_cell_a1("B1", "Revenue").unwrap();
        ctrl.set_cell_a1("C1", "Profit").unwrap();
        ctrl.set_cell_a1("A2", "Q1").unwrap();
        ctrl.set_cell_a1("B2", "120").unwrap();
        ctrl.set_cell_a1("C2", "30").unwrap();
        ctrl.set_cell_a1("A3", "Q2").unwrap();
        ctrl.set_cell_a1("B3", "180").unwrap();
        ctrl.set_cell_a1("C3", "55").unwrap();
        ctrl.set_cell_a1("A4", "Q3").unwrap();
        ctrl.set_cell_a1("B4", "240").unwrap();
        ctrl.set_cell_a1("C4", "90").unwrap();
    }

    #[test]
    fn chart_wizard_creates_switches_kinds_and_exports_svg() {
        let mut ctrl = SpreadsheetUiController::new();
        seed_quarterly_table(&mut ctrl);
        ctrl.select_range_a1("A1:C4").unwrap();

        ctrl.apply(SheetUiAction::OpenChartWizard {
            kind: ChartKind::Bar,
            title: "Quarterly Results".to_string(),
        });

        let preview = ctrl.chart_preview();
        assert!(preview.is_open);
        assert_eq!(preview.kind, ChartKind::Bar);
        let spec = preview.last_spec.as_ref().expect("chart spec present");
        assert_eq!(spec.categories, vec!["Q1", "Q2", "Q3"]);
        assert_eq!(spec.series.len(), 2);
        assert_eq!(spec.series[0].name, "Revenue");
        assert_eq!(spec.series[0].values, vec![120.0, 180.0, 240.0]);
        assert_eq!(spec.series[1].name, "Profit");
        assert_eq!(spec.series[1].values, vec![30.0, 55.0, 90.0]);

        let bar_svg = ctrl.export_chart_svg().expect("Bar SVG export");
        assert!(bar_svg.starts_with("<svg "));
        assert!(bar_svg.contains("Quarterly Results"));
        assert!(bar_svg.contains("Revenue"));

        // Switch through StackedBar, Line, Scatter, and Pie and verify live SVG updates.
        for kind in [
            ChartKind::StackedBar,
            ChartKind::Line,
            ChartKind::Scatter,
            ChartKind::Pie,
        ] {
            ctrl.apply(SheetUiAction::SetChartKind(kind));
            assert_eq!(ctrl.chart_preview().kind, kind);
            let svg = ctrl.export_chart_svg().expect("switched SVG export");
            assert!(svg.starts_with("<svg "));
            assert!(svg.ends_with("</svg>\n"));
            assert!(svg.contains("Quarterly Results"));
        }
    }

    #[test]
    fn chart_svg_export_escapes_xml_injection_in_titles_and_labels() {
        let mut ctrl = SpreadsheetUiController::new();
        ctrl.set_cell_a1("A1", "Category").unwrap();
        ctrl.set_cell_a1("B1", "<script>alert(1)</script>").unwrap();
        ctrl.set_cell_a1("A2", "R&D \"Core\"").unwrap();
        ctrl.set_cell_a1("B2", "42").unwrap();
        ctrl.select_range_a1("A1:B2").unwrap();

        ctrl.apply(SheetUiAction::OpenChartWizard {
            kind: ChartKind::Bar,
            title: "Sales <2026> & \"Net\"".to_string(),
        });

        let svg = ctrl.export_chart_svg().expect("escaped SVG export");
        assert!(!svg.contains("<script>"));
        assert!(svg.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(svg.contains("Sales &lt;2026&gt; &amp; &quot;Net&quot;"));
        assert!(svg.contains("R&amp;D &quot;Core&quot;"));
    }

    #[test]
    fn scatter_chart_uses_numeric_first_column_as_xy_coordinates() {
        let mut ctrl = SpreadsheetUiController::new();
        ctrl.set_cell_a1("A1", "Time").unwrap();
        ctrl.set_cell_a1("B1", "Temp").unwrap();
        ctrl.set_cell_a1("A2", "1.5").unwrap();
        ctrl.set_cell_a1("B2", "20.0").unwrap();
        ctrl.set_cell_a1("A3", "3.0").unwrap();
        ctrl.set_cell_a1("B3", "25.5").unwrap();
        ctrl.select_range_a1("A1:B3").unwrap();

        ctrl.apply(SheetUiAction::OpenChartWizard {
            kind: ChartKind::Scatter,
            title: "Sensor XY".to_string(),
        });

        let spec = ctrl.chart_preview().last_spec.as_ref().unwrap();
        assert_eq!(spec.series.len(), 1);
        assert_eq!(
            spec.series[0].points,
            Some(vec![(1.5, 20.0), (3.0, 25.5)])
        );
        let svg = ctrl.export_chart_svg().unwrap();
        assert!(svg.contains("<circle"));
    }

    #[test]
    fn audit_hud_traces_precedent_and_dependent_arrows_and_recalc_order() {
        let mut ctrl = SpreadsheetUiController::new();
        ctrl.set_cell_a1("A1", "10").unwrap();
        ctrl.set_cell_a1("B1", "=A1 * 2").unwrap();
        ctrl.set_cell_a1("C1", "=B1 + 5").unwrap();
        ctrl.set_cell_a1("D1", "=C1 * 3").unwrap();

        ctrl.select_cell_a1("C1").unwrap();
        ctrl.apply(SheetUiAction::ToggleTracePrecedents);
        ctrl.apply(SheetUiAction::ToggleTraceDependents);

        let hud = ctrl.audit_overlay();
        assert!(hud.cycle_hud_banner.is_none());
        assert!(hud.trace_precedents_enabled);
        assert!(hud.trace_dependents_enabled);

        // Precedents of C1: B1 (depth 1), A1 (depth 2).
        assert_eq!(
            hud.precedent_entries,
            vec![
                TraceEntry { depth: 1, cell: c("B1") },
                TraceEntry { depth: 2, cell: c("A1") },
            ]
        );
        // Dependents of C1: D1 (depth 1).
        assert_eq!(
            hud.dependent_entries,
            vec![TraceEntry { depth: 1, cell: c("D1") }]
        );

        // Verify directed arrows: A1 -> B1 (depth 2), B1 -> C1 (depth 1), C1 -> D1 (depth 1).
        assert!(hud.arrows.contains(&AuditArrow {
            from: c("B1"),
            to: c("C1"),
            depth: 1,
            kind: AuditArrowKind::Precedent,
        }));
        assert!(hud.arrows.contains(&AuditArrow {
            from: c("A1"),
            to: c("B1"),
            depth: 2,
            kind: AuditArrowKind::Precedent,
        }));
        assert!(hud.arrows.contains(&AuditArrow {
            from: c("C1"),
            to: c("D1"),
            depth: 1,
            kind: AuditArrowKind::Dependent,
        }));

        // Safe recalc order must evaluate A1 before B1 before C1 before D1.
        let order = ctrl.safe_recalc_order().expect("valid DAG recalc order");
        let pos = |a1: &str| order.iter().position(|&x| x == c(a1)).unwrap();
        assert!(pos("A1") < pos("B1"));
        assert!(pos("B1") < pos("C1"));
        assert!(pos("C1") < pos("D1"));
    }

    #[test]
    fn audit_hud_pinpoints_circular_reference_chain_banner_and_cycle_arrows() {
        let mut ctrl = SpreadsheetUiController::new();
        ctrl.set_cell_a1("A1", "=B1 + 1").unwrap();
        ctrl.set_cell_a1("B1", "=A1 * 2").unwrap();
        ctrl.set_cell_a1("C1", "=A1 + 10").unwrap();

        let hud = ctrl.audit_overlay();
        let banner = hud
            .cycle_hud_banner
            .as_deref()
            .expect("cycle HUD banner must be active");
        assert!(banner.contains("A1 -> B1 -> A1"), "got banner: {banner}");
        assert!(hud.safe_recalc_order.is_none());
        assert!(hud.blocked_cells.contains(&c("A1")));
        assert!(hud.blocked_cells.contains(&c("B1")));
        assert!(hud.blocked_cells.contains(&c("C1")));

        assert!(hud.arrows.contains(&AuditArrow {
            from: c("A1"),
            to: c("B1"),
            depth: 1,
            kind: AuditArrowKind::Cycle,
        }));
        assert!(hud.arrows.contains(&AuditArrow {
            from: c("B1"),
            to: c("A1"),
            depth: 1,
            kind: AuditArrowKind::Cycle,
        }));

        // Breaking the cycle clears the HUD banner and restores safe recalc ordering.
        ctrl.set_cell_a1("B1", "42").unwrap();
        assert!(ctrl.audit_overlay().cycle_hud_banner.is_none());
        assert!(ctrl.safe_recalc_order().is_ok());
    }

    #[test]
    fn kaleidoscope_csv_import_parses_rfc4180_and_neutralizes_untrusted_formulas() {
        let mut ctrl = SpreadsheetUiController::new();
        // Mix of RFC 4180 quoted values, Kaleidoscope already-neutralized cells,
        // raw untrusted formulas, DDE payloads, and negative numbers.
        let csv = concat!(
            "\u{FEFF}Metric,\"Note, with \"\"quotes\"\"\",Value\r\n",
            "Revenue,\"Line 1\nLine 2\",1250.5\r\n",
            "Delta,Negative ok,-42.25\r\n",
            "AlreadySafe,'=SUM(A1:A2),0\r\n",
            "InjectedEq,=HYPERLINK(\"http://evil.example\"),1\r\n",
            "InjectedDde,+cmd|' /C calc'!A0,2\r\n",
            "InjectedAt,@SUM(1+1),3\r\n",
        );

        let report = import_csv_table(&mut ctrl, csv, CsvImportOptions::default());
        assert_eq!(report.rows_imported, 7);
        assert_eq!(report.cols_imported, 3);
        assert_eq!(report.imported_range, CellRange::parse_a1("A1:C7"));
        assert!(report.active_formula_cells.is_empty());

        // RFC 4180 unquoting verified.
        assert_eq!(ctrl.cell_value(c("B1")), Some("Note, with \"quotes\""));
        assert_eq!(ctrl.cell_value(c("B2")), Some("Line 1\nLine 2"));

        // Plain negative number preserved for charting.
        assert_eq!(ctrl.cell_value(c("C3")), Some("-42.25"));

        // Already neutralized Kaleidoscope cell preserved verbatim, never executed.
        assert_eq!(ctrl.cell_value(c("B4")), Some("'=SUM(A1:A2)"));
        assert!(!report.neutralized_cells.contains(&c("B4")));

        // Raw untrusted formula payloads neutralized with leading `'`.
        assert_eq!(
            ctrl.cell_value(c("B5")),
            Some("'=HYPERLINK(\"http://evil.example\")")
        );
        assert_eq!(ctrl.cell_value(c("B6")), Some("'+cmd|' /C calc'!A0"));
        assert_eq!(ctrl.cell_value(c("B7")), Some("'@SUM(1+1)"));
        assert_eq!(report.neutralized_cells, vec![c("B5"), c("B6"), c("B7")]);

        // None of the imported cells were registered as executable formulas in FormulaAuditGraph.
        assert!(ctrl.audit_graph().direct_precedents(c("B4")).is_empty());
        assert!(ctrl.audit_graph().direct_precedents(c("B5")).is_empty());
    }

    #[test]
    fn csv_import_allows_formulas_only_with_explicit_user_opt_in() {
        let mut ctrl = SpreadsheetUiController::new();
        let csv = "Item,Val\nBase,10\nDouble,=B2*2\n";

        // Default safe import: `=B2*2` is neutralized and NOT wired into FormulaAuditGraph.
        let safe_report = ctrl.import_csv_table(csv, CsvImportOptions::default());
        assert_eq!(ctrl.cell_value(c("B3")), Some("'=B2*2"));
        assert_eq!(safe_report.neutralized_cells, vec![c("B3")]);
        assert!(ctrl.audit_graph().direct_precedents(c("B3")).is_empty());

        // Explicit user opt-in: `=B2*2` is active and tracked by FormulaAuditGraph.
        let opt_in = CsvImportOptions {
            allow_untrusted_formulas: true,
            ..CsvImportOptions::default()
        };
        let active_report = ctrl.import_csv_table(csv, opt_in);
        assert_eq!(ctrl.cell_value(c("B3")), Some("=B2*2"));
        assert!(active_report.neutralized_cells.is_empty());
        assert_eq!(active_report.active_formula_cells, vec![c("B3")]);
        assert_eq!(ctrl.audit_graph().direct_precedents(c("B3")), vec![c("B2")]);
    }

    #[test]
    fn empty_selection_and_empty_csv_are_resilient_without_panics() {
        let mut ctrl = SpreadsheetUiController::new();
        ctrl.clear_selection();

        // Opening chart wizard with no selection must not panic and must report clear status.
        ctrl.apply(SheetUiAction::OpenChartWizard {
            kind: ChartKind::Line,
            title: "Empty".to_string(),
        });
        assert!(ctrl.chart_preview().is_open);
        assert!(ctrl.chart_preview().live_svg.is_none());
        assert_eq!(ctrl.chart_preview().status_message, "No cell range selected");
        assert!(ctrl.export_chart_svg().is_err());

        // Toggling precedent/dependent traces with no active cell must stay clean and empty.
        ctrl.apply(SheetUiAction::ToggleTracePrecedents);
        ctrl.apply(SheetUiAction::ToggleTraceDependents);
        assert!(ctrl.audit_overlay().precedent_entries.is_empty());
        assert!(ctrl.audit_overlay().dependent_entries.is_empty());
        assert!(ctrl.audit_overlay().arrows.is_empty());

        // Importing empty CSV returns a zeroed report safely.
        let empty_report = ctrl.import_csv_table("", CsvImportOptions::default());
        assert_eq!(empty_report.rows_imported, 0);
        assert_eq!(empty_report.cols_imported, 0);
        assert_eq!(empty_report.cells_written, 0);
        assert!(empty_report.imported_range.is_none());
    }

    #[test]
    fn csv_import_feeds_directly_into_live_chart_wizard() {
        let mut ctrl = SpreadsheetUiController::new();
        let csv = "Month,Users,Churn\nJan,100,-5\nFeb,150,-3\nMar,220,-2\n";
        ctrl.apply(SheetUiAction::ImportCsvTable {
            csv: csv.to_string(),
            options: CsvImportOptions::default(),
        });

        assert_eq!(ctrl.selection(), CellRange::parse_a1("A1:C4"));
        ctrl.apply(SheetUiAction::OpenChartWizard {
            kind: ChartKind::Line,
            title: "Growth from Kaleidoscope".to_string(),
        });

        let spec = ctrl.chart_preview().last_spec.as_ref().unwrap();
        assert_eq!(spec.categories, vec!["Jan", "Feb", "Mar"]);
        assert_eq!(spec.series[0].name, "Users");
        assert_eq!(spec.series[0].values, vec![100.0, 150.0, 220.0]);
        assert_eq!(spec.series[1].name, "Churn");
        assert_eq!(spec.series[1].values, vec![-5.0, -3.0, -2.0]);

        let svg = ctrl.export_chart_svg().unwrap();
        assert!(svg.contains("Growth from Kaleidoscope"));
        assert!(svg.contains(r#"<g class="lines">"#));
        assert!(svg.contains("<path d="));
    }

    #[test]
    fn anchored_csv_import_and_audit_depth_and_clear_actions() {
        let mut ctrl = SpreadsheetUiController::new();
        let report = ctrl.import_csv_table(
            "K,V\nAlpha,10\nBeta,20\n",
            CsvImportOptions {
                anchor: c("C3"),
                allow_untrusted_formulas: false,
                auto_select_imported_range: true,
            },
        );
        assert_eq!(report.imported_range, CellRange::parse_a1("C3:D5"));
        assert_eq!(ctrl.cell_value(c("C3")), Some("K"));
        assert_eq!(ctrl.cell_value(c("D5")), Some("20"));

        // Build a 3-hop chain and verify depth clamping and clearing overlays.
        ctrl.set_cell_a1("A1", "1").unwrap();
        ctrl.set_cell_a1("A2", "=A1 + 1").unwrap();
        ctrl.set_cell_a1("A3", "=A2 + 1").unwrap();
        ctrl.set_cell_a1("A4", "=A3 + 1").unwrap();

        ctrl.select_cell_a1("A4").unwrap();
        ctrl.apply(SheetUiAction::SetTraceDepth(1));
        ctrl.apply(SheetUiAction::ToggleTracePrecedents);
        assert_eq!(
            ctrl.audit_overlay().precedent_entries,
            vec![TraceEntry { depth: 1, cell: c("A3") }]
        );

        ctrl.apply(SheetUiAction::ClearAuditOverlays);
        assert!(!ctrl.audit_overlay().trace_precedents_enabled);
        assert!(ctrl.audit_overlay().precedent_entries.is_empty());
        assert!(ctrl.audit_overlay().arrows.is_empty());
    }
}
