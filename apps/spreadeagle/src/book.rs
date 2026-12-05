// SPDX-License-Identifier: GPL-3.0-only
//! The workbook behind the window: GridCraft's engine (storytold/gridcraft, MIT OR
//! Apache-2.0) holds the cells, recalculates, keeps undo, and reads and writes the
//! files. Nothing here draws or touches SexOS, so the host tests drive it directly.
use gridcraft_engine::Session;
use gridcraft_engine::core::{CellRef, Value};
use serde_json::{Value as Json, json};

/// How a cell reads in the grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub text: String,
    /// Numbers sit at the right of their cell, as in every spreadsheet.
    pub right: bool,
    pub error: bool,
}

/// Cells from (`r0`, `c0`) to (`r1`, `c1`), counted from 0, corners in any order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range { pub r0: u32, pub c0: u32, pub r1: u32, pub c1: u32 }

impl Range {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn cell(row: u32, col: u32) -> Range { Range { r0: row, c0: col, r1: row, c1: col } }
    /// Top, left, bottom, right.
    pub fn bounds(&self) -> (u32, u32, u32, u32) { (self.r0.min(self.r1), self.c0.min(self.c1), self.r0.max(self.r1), self.c0.max(self.c1)) }
    pub fn single(&self) -> bool { self.r0 == self.r1 && self.c0 == self.c1 }
    pub fn contains(&self, row: u32, col: u32) -> bool {
        let (t, l, b, r) = self.bounds();
        (t..=b).contains(&row) && (l..=r).contains(&col)
    }
    pub fn a1(&self) -> String {
        let (t, l, b, r) = self.bounds();
        let one = CellRef::new(t, l).a1();
        if self.single() { one } else { format!("{one}:{}", CellRef::new(b, r).a1()) }
    }
}

/// A chart's place on the grid: its anchor cell, the offset into it and its size, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed { pub row: u32, pub col: u32, pub dx: i32, pub dy: i32, pub width: i32, pub height: i32 }

/// One piece of a chart's text, in the chart's pixels; `align` and `valign` are -1, 0 or 1
/// for left/top, centre and right/bottom of the anchor point.
pub struct Label { pub x: f32, pub y: f32, pub text: String, pub size: f32, pub color: u32, pub align: i8, pub valign: i8 }

/// A drawn chart: 0x00RRGGBB pixels at the asked size, with the text still to draw over them.
pub struct ChartPicture { pub pixels: Vec<u32>, pub text: Vec<Label> }

pub struct Book {
    session: Session,
    /// The file the workbook is saved to.
    pub path: String,
}

impl Book {
    /// An empty workbook that Ctrl+S saves to `path`.
    pub fn blank(path: &str) -> Book {
        let mut session = Session::new();
        session.new_workbook();
        Book { session, path: path.to_string() }
    }

    /// Opens an xlsx, xls, ods, csv, tsv or GridCraft json file.
    pub fn open(path: &str) -> Result<(Book, Vec<String>), String> {
        let mut session = Session::new();
        let r = session.execute_headless("file.open", json!({ "path": path })).map_err(|e| e.to_string())?;
        let mut warnings: Vec<String> = r["warnings"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
        let mut book = Book { session, path: path.to_string() };
        if path.to_ascii_lowercase().ends_with(".ods") {
            match book.restore_ods_extras(path) {
                Ok(n) => if n > 0 { warnings.retain(|w| !w.contains("formulas become their saved results")); },
                Err(e) => warnings.push(format!("ODS formulas were kept as values: {e}")),
            }
        }
        Ok((book, warnings))
    }

    /// Puts the file's formulas back over the values GridCraft imported, and its fonts and
    /// column widths, as part of the opened file: no undo step, not a change. Returns how
    /// many formulas.
    fn restore_ods_extras(&mut self, path: &str) -> Result<usize, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let extras = crate::ods::extras(&bytes)?;
        if extras == crate::ods::Extras::default() { return Ok(0); }
        let active = self.active_sheet();
        let mut sheet = usize::MAX;
        for f in &extras.formulas {
            if f.sheet != sheet { self.activate(f.sheet)?; sheet = f.sheet; }
            self.set(f.row, f.col, &f.formula)?;
        }
        // Fonts by runs of a row, one command per run.
        let mut fonts = extras.fonts.clone();
        fonts.sort_by_key(|f| (f.sheet, f.row, f.col));
        let mut i = 0;
        while i < fonts.len() {
            let f = &fonts[i];
            let mut end = i + 1;
            while end < fonts.len() && fonts[end].sheet == f.sheet && fonts[end].row == f.row && fonts[end].col == fonts[end - 1].col + 1 && fonts[end].font == f.font { end += 1; }
            if f.sheet != sheet { self.activate(f.sheet)?; sheet = f.sheet; }
            let range = Range { r0: f.row, c0: f.col, r1: f.row, c1: fonts[end - 1].col };
            for (on, style) in [(f.font.0, "bold"), (f.font.1, "italic"), (f.font.2, "underline")] {
                if on { self.run(&format!("home.{style}"), json!({ "range": range.a1(), "on": true }))?; }
            }
            i = end;
        }
        for (s, row, col, code) in &extras.percents {
            if *s != sheet { self.activate(*s)?; sheet = *s; }
            self.run("home.numberFormat", json!({ "range": Range::cell(*row, *col).a1(), "format": code }))?;
        }
        for &(s, col, width) in &extras.widths {
            if s != sheet { self.activate(s)?; sheet = s; }
            if (width.round() as u32) != self.col_width(col) { self.set_col_width(col, width.round() as u32)?; }
        }
        self.activate(active)?;
        if let Ok(d) = self.session.doc_mut() {
            if !extras.charts.is_empty() {
                let wb = std::sync::Arc::make_mut(&mut d.wb);
                for (s, chart) in extras.charts {
                    if let Some(sh) = wb.sheets.get_mut(s) {
                        std::sync::Arc::make_mut(sh).charts.push(chart);
                    }
                }
            }
            d.undo.clear();
            d.redo.clear();
            d.saved = d.wb.clone();
        }
        Ok(extras.formulas.len())
    }

    fn run(&mut self, id: &str, params: Json) -> Result<Json, String> {
        self.session.execute_headless(id, params).map_err(|e| e.to_string())
    }

    pub fn sheets(&self) -> Vec<String> {
        self.session.doc().map(|d| d.wb.sheets.iter().map(|s| s.name.clone()).collect()).unwrap_or_default()
    }
    pub fn active_sheet(&self) -> usize { self.session.doc().map_or(0, |d| d.wb.active_sheet()) }
    pub fn activate(&mut self, sheet: usize) -> Result<(), String> {
        self.run("sheet.activate", json!({ "sheet": sheet })).map(|_| ())
    }
    pub fn dirty(&self) -> bool { self.session.doc().is_ok_and(|d| d.is_dirty()) }

    /// What the grid shows at (`row`, `col`), counted from 0, on the active sheet.
    pub fn shown(&self, row: u32, col: u32) -> Shown {
        let Ok(d) = self.session.doc() else { return Shown { text: String::new(), right: false, error: false } };
        let Some(sheet) = d.wb.active() else { return Shown { text: String::new(), right: false, error: false } };
        let c = CellRef::new(row, col);
        let value = sheet.value(c);
        Shown {
            text: gridcraft_engine::display::cell_text(&d.wb, sheet, c),
            right: matches!(value, Value::Number(_)),
            error: matches!(value, Value::Error(_)),
        }
    }

    /// What was typed into the cell: its formula with `=`, or its constant.
    pub fn input(&self, row: u32, col: u32) -> String {
        self.session.doc().ok().and_then(|d| d.wb.active().map(|s| s.input_text(CellRef::new(row, col)))).unwrap_or_default()
    }

    /// Types `input` into the cell, as Enter does: a formula, a number, a date or text.
    pub fn set(&mut self, row: u32, col: u32, input: &str) -> Result<(), String> {
        let cell = CellRef::new(row, col).a1();
        self.run("cell.set", json!({ "cell": cell, "input": input })).map(|_| ())
    }
    pub fn clear(&mut self, row: u32, col: u32) -> Result<(), String> {
        let cell = CellRef::new(row, col).a1();
        self.run("selection.set", json!({ "range": cell }))?;
        self.run("edit.clearContents", json!({})).map(|_| ())
    }
    /// Bold, italic and underline of the cell's font.
    pub fn font(&self, row: u32, col: u32) -> (bool, bool, bool) {
        let Ok(d) = self.session.doc() else { return (false, false, false) };
        let Some(sheet) = d.wb.active() else { return (false, false, false) };
        let f = &d.wb.styles.get(sheet.style_id(CellRef::new(row, col))).font;
        (f.bold, f.italic, f.underline != gridcraft_engine::model::Underline::None)
    }

    /// Runs `id` on `range`, as the command would run on cells dragged over.
    fn run_on(&mut self, range: Range, id: &str, params: Json) -> Result<Json, String> {
        self.select(range)?;
        self.run(id, params)
    }
    /// Copies (or cuts) `range` to the workbook's clipboard; returns the copied text,
    /// tab-separated, as the system clipboard would get it.
    pub fn copy(&mut self, range: Range, cut: bool) -> Result<String, String> {
        let r = self.run_on(range, if cut { "edit.cut" } else { "edit.copy" }, json!({}))?;
        Ok(r.get("text").and_then(Json::as_str).unwrap_or_default().to_string())
    }
    /// Pastes the clipboard with its top-left corner at (`row`, `col`); a cut moves its cells.
    /// Returns the cells pasted, as A1:B2.
    pub fn paste(&mut self, row: u32, col: u32) -> Result<String, String> {
        let r = self.run_on(Range::cell(row, col), "edit.paste", json!({}))?;
        Ok(r.get("pasted").and_then(Json::as_str).unwrap_or_default().to_string())
    }
    /// Empties every cell of `range` (values and formulas; formats stay).
    pub fn clear_range(&mut self, range: Range) -> Result<(), String> {
        self.run_on(range, "edit.clearContents", json!({})).map(|_| ())
    }
    /// Copies the top row of `range` down through it (Ctrl+D), or its left column right (Ctrl+R).
    pub fn fill(&mut self, range: Range, down: bool) -> Result<(), String> {
        self.run_on(range, if down { "edit.fillDown" } else { "edit.fillRight" }, json!({})).map(|_| ())
    }
    /// AutoSum: a SUM of the numbers above (or left of) the cell. Returns the formula.
    pub fn auto_sum(&mut self, row: u32, col: u32) -> Result<String, String> {
        let r = self.run_on(Range::cell(row, col), "formulas.autoSum", json!({}))?;
        Ok(r.get("formula").and_then(Json::as_str).unwrap_or_default().to_string())
    }
    /// Turns bold, italic or underline on or off over `range` (`style` is "bold", "italic"
    /// or "underline"), as the first cell decides. Returns whether it is now on.
    pub fn toggle_style(&mut self, range: Range, style: &str) -> Result<bool, String> {
        let r = self.run_on(range, &format!("home.{style}"), json!({}))?;
        Ok(r.get("on").and_then(Json::as_bool).unwrap_or(false))
    }
    /// The next cell after (`row`, `col`) whose text holds `what`, on any sheet, wrapping
    /// round: (sheet, row, col, how many cells match). The found sheet becomes the active one.
    pub fn find(&mut self, row: u32, col: u32, what: &str) -> Result<(usize, u32, u32, usize), String> {
        self.select(Range::cell(row, col))?;
        let r = self.run("edit.find", json!({ "what": what, "within": "workbook" }))?;
        let cell = r.get("cell").and_then(Json::as_str).ok_or("no cell")?;
        let at = CellRef::parse(cell).ok_or("bad cell")?;
        let n = |k: &str| r.get(k).and_then(Json::as_u64).unwrap_or(0) as usize;
        Ok((n("sheet"), at.row, at.col, n("count")))
    }
    /// Replaces every `what` with `with` in the text and formulas of every sheet (Excel's
    /// Replace All). Returns how many cells changed.
    pub fn replace_all(&mut self, what: &str, with: &str) -> Result<usize, String> {
        let r = self.run("edit.replace", json!({ "what": what, "with": with, "all": true, "within": "workbook" }))?;
        Ok(r.get("replaced").and_then(Json::as_u64).unwrap_or(0) as usize)
    }
    /// Sets the width of column `col` in pixels at 100% (0 hides it).
    pub fn set_col_width(&mut self, col: u32, width: u32) -> Result<(), String> {
        let name = column_name(col);
        self.run("home.columnWidth", json!({ "cols": format!("{name}:{name}"), "width": width.min(1800) })).map(|_| ())
    }
    /// Gives `range` a number format: "General", "Number", "Currency", "Short Date",
    /// "Time", "Percentage", "Scientific" (GridCraft's names), or a format code.
    pub fn number_format(&mut self, range: Range, format: &str) -> Result<(), String> {
        self.run_on(range, "home.numberFormat", json!({ "range": range.a1(), "format": format })).map(|_| ())
    }
    pub fn undo(&mut self) -> Result<(), String> { self.run("edit.undo", json!({})).map(|_| ()) }
    pub fn redo(&mut self) -> Result<(), String> { self.run("edit.redo", json!({})).map(|_| ()) }

    /// Column width and row height in pixels at 100%.
    pub fn col_width(&self, col: u32) -> u32 {
        self.session.doc().ok().and_then(|d| d.wb.active().map(|s| s.col_width(col))).map_or(64, |w| w.round() as u32)
    }
    pub fn row_height(&self, row: u32) -> u32 {
        self.session.doc().ok().and_then(|d| d.wb.active().map(|s| s.row_height(row))).map_or(20, |h| h.round() as u32)
    }

    /// Selects `range` (rows and columns counted from 0, inclusive), as dragging over cells
    /// does: sort, filter and charts work on it.
    pub fn select(&mut self, range: Range) -> Result<(), String> {
        self.run("selection.set", json!({ "range": range.a1() })).map(|_| ())
    }

    /// Sorts `range` (or the region around it when it is one cell) by column `col`,
    /// A to Z or Z to A; a header row stays on top.
    pub fn sort(&mut self, range: Range, col: u32, ascending: bool) -> Result<(), String> {
        self.select(range)?;
        let id = if ascending { "data.sortAscending" } else { "data.sortDescending" };
        let mut params = json!({ "column": column_name(col) });
        if !range.single() { params["range"] = json!(range.a1()); }
        self.run(id, params).map(|_| ())
    }

    /// The AutoFilter's range on the active sheet, if it has one.
    pub fn filter_range(&self) -> Option<Range> {
        let d = self.session.doc().ok()?;
        let r = d.wb.active()?.autofilter.as_ref()?.range;
        Some(Range { r0: r.start.row, c0: r.start.col, r1: r.end.row, c1: r.end.col })
    }

    /// Turns the AutoFilter on (over the region around `at`) or off.
    pub fn toggle_filter(&mut self, at: Range) -> Result<(), String> {
        self.select(at)?;
        self.run("data.filter", json!({})).map(|_| ())
    }

    /// Shows only the rows whose column `col` holds `value`, turning the AutoFilter on
    /// first if needed. `None` shows that column's rows again.
    pub fn filter_by(&mut self, at: Range, col: u32, value: Option<&str>) -> Result<(), String> {
        if self.filter_range().is_none() { self.toggle_filter(at)?; }
        let params = match value {
            Some(v) => json!({ "column": column_name(col), "values": [v] }),
            None => json!({ "column": column_name(col), "clear": true }),
        };
        self.run("data.filterBy", params).map(|_| ())
    }

    /// Rows above and columns left of the frozen corner, if panes are frozen.
    pub fn frozen(&self) -> Option<(u32, u32)> {
        self.session.doc().ok().and_then(|d| d.wb.active().and_then(|s| s.freeze))
    }

    /// Freezes the rows above and the columns left of (`row`, `col`), or unfreezes.
    pub fn freeze(&mut self, at: Option<(u32, u32)>) -> Result<(), String> {
        let params = match at {
            Some((row, col)) => json!({ "cell": CellRef::new(row, col).a1() }),
            None => json!({}),
        };
        self.run("view.freezePanes", params).map(|_| ())
    }

    /// Adds a column chart of `range` (its first row and column as labels) with its
    /// top-left corner at (`row`, `col`).
    pub fn add_chart(&mut self, range: Range, row: u32, col: u32) -> Result<(), String> {
        self.add_chart_of(range, row, col, "column")
    }

    /// Adds a chart of `kind` (`column`, `bar`, `line`, `pie`, `doughnut`, `area`, `scatter`,
    /// `radar`, etc.) over `range` with its top-left corner at (`row`, `col`).
    pub fn add_chart_of(&mut self, range: Range, row: u32, col: u32, kind: &str) -> Result<(), String> {
        self.select(range)?;
        let at = CellRef::new(row, col).a1();
        self.run("insert.chart", json!({ "range": range.a1(), "type": kind, "at": at })).map(|_| ())
    }

    /// The chart kinds on the active sheet, in order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn chart_kinds(&self) -> Vec<gridcraft_engine::model::ChartKind> {
        let Ok(d) = self.session.doc() else { return Vec::new() };
        let Some(sheet) = d.wb.active() else { return Vec::new() };
        sheet.charts.iter().map(|c| c.kind).collect()
    }

    /// The active sheet's charts: where each sits and how big it is.
    pub fn charts(&self) -> Vec<Placed> {
        let Ok(d) = self.session.doc() else { return Vec::new() };
        let Some(sheet) = d.wb.active() else { return Vec::new() };
        sheet.charts.iter().map(|c| {
            let a = c.anchor;
            // Anchors are in points; the grid is in pixels at 96 dpi.
            let px = |pt: f32| (pt * 4.0 / 3.0).round() as i32;
            Placed { row: a.cell.row, col: a.cell.col, dx: px(a.dx), dy: px(a.dy), width: px(a.width).max(1), height: px(a.height).max(1) }
        }).collect()
    }

    /// Chart `index` of the active sheet laid out at `width` x `height` pixels: shapes
    /// drawn as 0x00RRGGBB pixels on white, and its text left for the caller's font.
    pub fn chart_picture(&self, index: usize, width: u32, height: u32, measure: &dyn gridcraft_chart::Measure) -> Option<ChartPicture> {
        let d = self.session.doc().ok()?;
        let si = d.wb.active_sheet();
        let chart = d.wb.sheets.get(si)?.charts.get(index)?;
        let data = gridcraft_chart::resolve(&d.wb, si, chart);
        let prims = gridcraft_chart::render(chart, &data, width as f32, height as f32, measure);
        let rgba = gridcraft_chart::rasterize(&prims, width, height, [255, 255, 255, 255]);
        if rgba.len() != (width * height * 4) as usize { return None; }
        let pixels = rgba.chunks_exact(4).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
        let text = prims.into_iter().filter_map(|p| match p {
            gridcraft_chart::Prim::Text { x, y, text, size, color, align, valign, .. } => Some(Label {
                x, y, text, size,
                color: (color[0] as u32) << 16 | (color[1] as u32) << 8 | color[2] as u32,
                align: match align { gridcraft_chart::HAlign::Left => -1, gridcraft_chart::HAlign::Center => 0, gridcraft_chart::HAlign::Right => 1 },
                valign: match valign { gridcraft_chart::VAlign::Top => -1, gridcraft_chart::VAlign::Middle => 0, _ => 1 },
            }),
            _ => None,
        }).collect();
        Some(ChartPicture { pixels, text })
    }

    /// Where Ctrl+S writes: the file itself, or beside it as .xlsx when nothing here writes
    /// its format (xls, xlsb, slk).
    pub fn save_path(&self) -> String {
        let lower = self.path.to_ascii_lowercase();
        match [".xls", ".xlsb", ".slk"].iter().find(|e| lower.ends_with(*e)) {
            Some(e) => format!("{}.xlsx", &self.path[..self.path.len() - e.len()]),
            None => self.path.clone(),
        }
    }

    /// The workbook as the bytes of its file, in the format `path`'s extension names: xlsx,
    /// xlsm, ods, csv, tsv, html, json, or pdf (the active sheet, as printed).
    pub fn file_bytes(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".pdf") {
            let r = self.run("file.exportPdf", json!({}))?;
            let data = r.get("base64").and_then(Json::as_str).ok_or("no PDF")?;
            return gridcraft_engine::io::base64_decode(data).ok_or_else(|| "bad PDF data".to_string());
        }
        let d = self.session.doc().map_err(|e| e.to_string())?;
        if lower.ends_with(".ods") { return crate::ods::write(&d.wb); }
        gridcraft_engine::io::save_file_bytes(&d.wb, path).map_err(|e| e.to_string())
    }

    /// The file beside this one with extension `ext` (`report.xlsx` -> `report.pdf`).
    pub fn beside(&self, ext: &str) -> String {
        let name_at = self.path.rfind('/').map_or(0, |i| i + 1);
        let stem = match self.path[name_at..].rfind('.') { Some(dot) if dot > 0 => &self.path[..name_at + dot], _ => &self.path[..] };
        format!("{stem}.{ext}")
    }

    /// Writes the active sheet as a PDF beside the workbook (Ctrl+P: SexOS prints to PDF).
    /// Returns (its name, size).
    pub fn export_pdf(&mut self) -> Result<(String, usize), String> {
        let path = self.beside("pdf");
        let bytes = self.file_bytes(&path)?;
        std::fs::write(&path, &bytes).map_err(|e| format!("Could not write {path}: {e}"))?;
        Ok((path, bytes.len()))
    }

    /// Save As: writes the workbook as `path` in the format its extension names and, unless
    /// that is a copy-only format (pdf, html, csv or tsv of one sheet, json), goes on
    /// working in it. A name with no extension keeps this file's. Returns (path, size).
    pub fn save_as(&mut self, path: &str) -> Result<(String, usize), String> {
        let name_at = path.rfind('/').map_or(0, |i| i + 1);
        let path = if path[name_at..].contains('.') { path.to_string() } else {
            let ext = self.save_path().rsplit_once('.').map_or("xlsx".to_string(), |(_, e)| e.to_string());
            format!("{path}.{ext}")
        };
        let lower = path.to_ascii_lowercase();
        let copy = [".pdf", ".html", ".htm", ".json"].iter().any(|e| lower.ends_with(e))
            || ([".csv", ".tsv"].iter().any(|e| lower.ends_with(e)) && self.sheets().len() > 1);
        let bytes = self.file_bytes(&path)?;
        std::fs::write(&path, &bytes).map_err(|e| format!("Could not save {path}: {e}"))?;
        if !copy {
            let old = std::mem::replace(&mut self.path, path.clone());
            let _ = std::fs::remove_file(recovery_path(&old));
            if let Ok(d) = self.session.doc_mut() {
                d.saved = d.wb.clone();
                d.path = Some(path.clone());
            }
        }
        Ok((path, bytes.len()))
    }

    /// Keeps unsaved changes safe in [`recovery_path`] (on close, and after a quiet moment),
    /// as GridCraft's own xlsx so nothing is lost.
    pub fn write_recovery(&self) -> Result<(), String> {
        let d = self.session.doc().map_err(|e| e.to_string())?;
        let path = recovery_path(&self.path);
        let bytes = gridcraft_engine::io::save_bytes_as(&d.wb, &path, gridcraft_engine::io::FileKind::Xlsx).map_err(|e| e.to_string())?;
        std::fs::write(&path, bytes).map_err(|e| format!("Could not keep the changes in {path}: {e}"))
    }

    /// Opens `path` with the unsaved changes kept from last time, if there are any: the
    /// workbook is then changed (not saved) and Ctrl+S writes it to `path`.
    pub fn open_recovered(path: &str) -> Option<Book> {
        let kept = recovery_path(path);
        std::fs::metadata(&kept).ok()?;
        let (mut book, _) = Book::open(&kept).ok()?;
        book.path = path.to_string();
        if let Ok(d) = book.session.doc_mut() {
            d.path = Some(path.to_string());
            // Not the saved file: a fresh copy reads as changed.
            d.saved = std::sync::Arc::new((*d.wb).clone());
        }
        Some(book)
    }

    /// Throws the kept changes away.
    pub fn forget_recovery(&self) { let _ = std::fs::remove_file(recovery_path(&self.path)); }

    /// Ctrl+G: `B7`, `B7:D9`, `Sheet2!B7` or `'My sheet'!B7`. Activates the sheet it names
    /// and returns the range.
    pub fn go_to(&mut self, place: &str) -> Result<Range, String> {
        let place = place.trim();
        let (sheet, cells) = match place.rsplit_once('!') {
            Some((sheet, cells)) => (Some(sheet.trim_matches('\'').replace("''", "'")), cells),
            None => (None, place),
        };
        let bad = || format!("{place} is not a cell: try B7, B7:D9 or Sheet2!B7");
        let r = gridcraft_engine::core::RangeRef::parse(cells).ok_or_else(bad)?;
        if let Some(name) = sheet {
            let at = self.sheets().iter().position(|s| s.eq_ignore_ascii_case(&name)).ok_or_else(|| format!("There is no sheet called {name}"))?;
            self.activate(at)?;
        }
        Ok(Range { r0: r.start.row, c0: r.start.col, r1: r.end.row.min(LAST_ROW), c1: r.end.col.min(LAST_COL) })
    }

    /// Inserts as many rows above `range` (or columns left of it) as it spans.
    pub fn insert_lines(&mut self, range: Range, rows: bool) -> Result<(), String> {
        let (t, l, b, r) = range.bounds();
        if rows { self.run("home.insertRows", json!({ "rows": format!("{}:{}", t + 1, b + 1) })) }
        else { self.run("home.insertColumns", json!({ "cols": format!("{}:{}", column_name(l), column_name(r)) })) }.map(|_| ())
    }

    /// Deletes the rows (or columns) `range` spans.
    pub fn delete_lines(&mut self, range: Range, rows: bool) -> Result<(), String> {
        let (t, l, b, r) = range.bounds();
        if rows { self.run("home.deleteRows", json!({ "rows": format!("{}:{}", t + 1, b + 1) })) }
        else { self.run("home.deleteColumns", json!({ "cols": format!("{}:{}", column_name(l), column_name(r)) })) }.map(|_| ())
    }

    /// Writes the workbook to its file (see [`Book::save_path`]). std::fs::write, not the
    /// engine's write-then-rename, so a save works on every SexOS volume. Returns the size.
    pub fn save(&mut self) -> Result<usize, String> {
        let path = self.save_path();
        let bytes = self.file_bytes(&path)?;
        std::fs::write(&path, &bytes).map_err(|e| format!("Could not save {path}: {e}"))?;
        self.forget_recovery();
        self.path = path.clone();
        if let Ok(d) = self.session.doc_mut() {
            d.saved = d.wb.clone();
            d.path = Some(path);
        }
        Ok(bytes.len())
    }
}

/// The last row and column Excel's grid has, counted from 0.
pub const LAST_ROW: u32 = 1_048_575;
pub const LAST_COL: u32 = 16_383;

/// Where unsaved changes to `path` are kept: `report.ods` -> `report.ods.recovered.xlsx`.
/// Beside the workbook, or in Spreadeagle's own folder for a file the person chose in
/// Loom (`@/...`: only that file itself is Spreadeagle's to write).
pub fn recovery_path(path: &str) -> String {
    match path.strip_prefix('@') {
        Some(abs) => format!("recovered{}.xlsx", abs.replace('/', "_")),
        None => format!("{path}.recovered.xlsx"),
    }
}

/// `A`, `B`, … `Z`, `AA`, … for column `col` counted from 0.
pub fn column_name(col: u32) -> String {
    let mut n = u64::from(col) + 1;
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(b'A' + (n % 26) as u8);
        n /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WELCOME: &[u8] = include_bytes!("../assets/welcome.xlsx");

    fn temp(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("spreadeagle-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn column_names() {
        assert_eq!(column_name(0), "A");
        assert_eq!(column_name(25), "Z");
        assert_eq!(column_name(26), "AA");
        assert_eq!(column_name(701), "ZZ");
        assert_eq!(column_name(702), "AAA");
        // Issue #282: the last u32 column must not overflow.
        assert_eq!(column_name(u32::MAX), "MWLQKWV");
    }

    #[test]
    fn opens_the_hand_written_xlsx() {
        let path = temp("welcome.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (book, _) = Book::open(&path).unwrap();
        assert_eq!(book.sheets(), ["Budget", "Notes"]);
        assert_eq!(book.shown(0, 0).text, "Item");
        assert_eq!(book.shown(1, 1), Shown { text: "1200".into(), right: true, error: false });
        assert_eq!(book.input(4, 1), "=SUM(B2:B4)");
        assert_eq!(book.shown(4, 1).text, "1650");
        assert_eq!(book.shown(5, 1).text, "19800");
    }

    #[test]
    fn edits_recalculate_and_undo() {
        let path = temp("edit.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        assert!(!book.dirty());
        book.set(1, 1, "1500").unwrap();
        assert!(book.dirty());
        assert_eq!(book.shown(4, 1).text, "1950");
        assert_eq!(book.shown(5, 1).text, "23400");
        book.undo().unwrap();
        assert_eq!(book.shown(4, 1).text, "1650");
        book.redo().unwrap();
        assert_eq!(book.shown(4, 1).text, "1950");
        book.clear(3, 1).unwrap();
        assert_eq!(book.shown(4, 1).text, "1800");
        book.set(6, 1, "=AVERAGE(B2:B3)").unwrap();
        assert_eq!(book.shown(6, 1).text, "900");
        book.set(7, 1, "=1/0").unwrap();
        assert!(book.shown(7, 1).error);
    }

    #[test]
    fn save_and_reopen_keeps_every_cell() {
        let path = temp("round.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        book.set(1, 1, "40").unwrap();
        book.set(0, 2, "Note").unwrap();
        book.activate(1).unwrap();
        book.set(2, 0, "third line").unwrap();
        book.activate(0).unwrap();
        let bytes = book.save().unwrap();
        assert!(bytes > 1000);
        assert!(!book.dirty());
        let (mut again, _) = Book::open(&path).unwrap();
        assert_eq!(again.sheets(), ["Budget", "Notes"]);
        for row in 0..8 {
            for col in 0..4 {
                assert_eq!(again.input(row, col), book.input(row, col), "input at {row},{col}");
                assert_eq!(again.shown(row, col), book.shown(row, col), "shown at {row},{col}");
            }
        }
        assert_eq!(again.shown(4, 1).text, "490");
        again.activate(1).unwrap();
        assert_eq!(again.shown(2, 0).text, "third line");
    }

    #[test]
    fn csv_opens_and_saves_as_xlsx() {
        let csv = temp("plain.csv");
        std::fs::write(&csv, "a,b\n1,2\n3,4\n").unwrap();
        let (mut book, _) = Book::open(&csv).unwrap();
        book.set(3, 1, "=SUM(B2:B3)").unwrap();
        assert_eq!(book.shown(3, 1).text, "6");
        let out = temp("plain.xlsx");
        book.path = out.clone();
        book.save().unwrap();
        let (again, _) = Book::open(&out).unwrap();
        assert_eq!(again.shown(3, 1).text, "6");
        assert_eq!(again.input(3, 1), "=SUM(B2:B3)");
    }

    #[test]
    fn blank_book_saves() {
        let path = temp("blank.xlsx");
        let mut book = Book::blank(&path);
        book.set(0, 0, "=2^10").unwrap();
        book.save().unwrap();
        assert_eq!(Book::open(&path).unwrap().0.shown(0, 0).text, "1024");
    }
    /// Item/Cost rows of the Budget sheet, without its total rows.
    fn budget(name: &str) -> Book {
        let path = temp(name);
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        book.clear(4, 0).unwrap(); book.clear(4, 1).unwrap();
        book.clear(5, 0).unwrap(); book.clear(5, 1).unwrap();
        book
    }

    fn column(book: &Book, col: u32, rows: u32) -> Vec<String> { (0..rows).map(|r| book.shown(r, col).text).collect() }

    #[test]
    fn sorts_by_a_column_keeping_the_header() {
        let mut book = budget("sort.xlsx");
        book.sort(Range::cell(1, 1), 1, true).unwrap();
        assert_eq!(column(&book, 0, 4), ["Item", "Fun", "Food", "Rent"]);
        assert_eq!(column(&book, 1, 4), ["Cost", "150", "300", "1200"]);
        book.sort(Range { r0: 0, c0: 0, r1: 3, c1: 1 }, 0, false).unwrap();
        assert_eq!(column(&book, 0, 4), ["Item", "Rent", "Fun", "Food"]);
        book.undo().unwrap();
        assert_eq!(column(&book, 0, 4), ["Item", "Fun", "Food", "Rent"]);
    }

    #[test]
    fn filter_hides_other_rows() {
        let mut book = budget("filter.xlsx");
        assert!(book.filter_range().is_none());
        book.filter_by(Range::cell(2, 0), 0, Some("Food")).unwrap();
        assert_eq!(book.filter_range(), Some(Range { r0: 0, c0: 0, r1: 3, c1: 1 }));
        let heights: Vec<u32> = (0..4).map(|r| book.row_height(r)).collect();
        assert!(heights[0] > 0 && heights[2] > 0, "{heights:?}");
        assert_eq!((heights[1], heights[3]), (0, 0), "{heights:?}");
        book.filter_by(Range::cell(2, 0), 0, None).unwrap();
        assert!((0..4).all(|r| book.row_height(r) > 0));
        book.toggle_filter(Range::cell(2, 0)).unwrap();
        assert!(book.filter_range().is_none());
        // Turning the filter off while it hides rows shows them all again.
        book.filter_by(Range::cell(2, 0), 0, Some("Rent")).unwrap();
        assert_eq!(book.row_height(2), 0);
        book.toggle_filter(Range::cell(2, 0)).unwrap();
        assert!(book.filter_range().is_none());
        assert!((0..4).all(|r| book.row_height(r) > 0));
    }

    #[test]
    fn freezes_and_unfreezes_panes() {
        let mut book = budget("freeze.xlsx");
        assert_eq!(book.frozen(), None);
        book.freeze(Some((1, 1))).unwrap();
        assert_eq!(book.frozen(), Some((1, 1)));
        let path = book.path.clone();
        book.save().unwrap();
        assert_eq!(Book::open(&path).unwrap().0.frozen(), Some((1, 1)));
        book.freeze(None).unwrap();
        assert_eq!(book.frozen(), None);
    }

    #[test]
    fn chart_of_a_range_draws_and_saves() {
        let mut book = budget("chart.xlsx");
        book.add_chart(Range { r0: 0, c0: 0, r1: 3, c1: 1 }, 1, 3).unwrap();
        let charts = book.charts();
        assert_eq!(charts.len(), 1);
        let c = charts[0];
        assert_eq!((c.row, c.col), (1, 3));
        assert!(c.width > 100 && c.height > 80, "{c:?}");
        let picture = book.chart_picture(0, 480, 288, &gridcraft_chart::ApproxMeasure).unwrap();
        let ink = picture.pixels.iter().filter(|p| **p != 0x00ffffff).count();
        assert!(ink > 2000, "ink {ink}");
        assert!(picture.text.iter().any(|l| l.text == "Rent"), "labels: {:?}", picture.text.iter().map(|l| &l.text).collect::<Vec<_>>());
        let path = book.path.clone();
        book.save().unwrap();
        assert_eq!(Book::open(&path).unwrap().0.charts().len(), 1);
    }

    #[test]
    fn ods_opens_and_saves_as_ods() {
        let path = temp("sample.ods");
        std::fs::write(&path, include_bytes!("../assets/sample.ods")).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        assert_eq!(book.sheets(), ["Harvest"]);
        assert_eq!(column(&book, 0, 5), ["Fruit", "Pears", "Apples", "Plums", "Total"]);
        assert_eq!(book.shown(4, 1).text, "49");
        assert_eq!(book.input(4, 1), "=SUM(B2:B4)");
        assert!(!book.dirty());
        assert!(book.undo().is_err(), "the formulas are part of the opened file, not an edit");
        book.set(1, 1, "13").unwrap();
        assert_eq!(book.shown(4, 1).text, "50");
        assert!(book.save_path().ends_with("sample.ods"));
        book.save().unwrap();
        assert!(book.path.ends_with("sample.ods"));
        let (again, _) = Book::open(&book.path).unwrap();
        assert_eq!(again.shown(4, 1).text, "50");
        assert_eq!(again.input(4, 1), "=SUM(B2:B4)");
    }

    #[test]
    fn ods_keeps_sheets_formulas_dates_fonts_and_widths() {
        let path = temp("kept.ods");
        let mut book = Book::blank(&path);
        book.set(0, 0, "Item").unwrap();
        book.set(0, 1, "When").unwrap();
        book.set(0, 2, "Share").unwrap();
        book.toggle_style(Range { r0: 0, c0: 0, r1: 0, c1: 2 }, "bold").unwrap();
        book.set(1, 0, "Tea & \"cakes\" <b>").unwrap();
        book.set(1, 1, "2026-11-19").unwrap();
        book.set(1, 2, "25%").unwrap();
        book.set(2, 0, "Two\nlines").unwrap();
        book.set(2, 1, "1.5").unwrap();
        book.set(2, 2, "TRUE").unwrap();
        book.toggle_style(Range::cell(2, 0), "italic").unwrap();
        book.set(4, 1, "=SUM(B3,10)*2").unwrap();
        book.set(5, 1, "=IF(B5>10,\"big\",\"small\")").unwrap();
        book.set_col_width(0, 150).unwrap();
        book.run("home.insertSheet", json!({ "name": "Other sheet" })).unwrap();
        let other = book.sheets().iter().position(|s| s == "Other sheet").unwrap();
        book.activate(other).unwrap();
        book.set(0, 0, "='Sheet1'!B5+1").unwrap();
        let first = book.sheets()[0].clone();
        book.activate(0).unwrap();
        let shown: Vec<_> = (0..6).flat_map(|r| (0..3).map(move |c| (r, c))).map(|(r, c)| (book.input(r, c), book.shown(r, c).text)).collect();
        book.save().unwrap();
        let (mut again, warnings) = Book::open(&path).unwrap();
        assert_eq!(again.sheets(), book.sheets(), "{warnings:?}");
        let back: Vec<_> = (0..6).flat_map(|r| (0..3).map(move |c| (r, c))).map(|(r, c)| (again.input(r, c), again.shown(r, c).text)).collect();
        assert_eq!(back, shown);
        assert_eq!(again.font(0, 1), (true, false, false));
        assert_eq!(again.font(2, 0), (false, true, false));
        assert_eq!(again.col_width(0), 150);
        assert!(!again.dirty());
        again.activate(other).unwrap();
        assert_eq!(again.shown(0, 0).text, "24", "sheet {first}");
        assert_eq!(again.input(0, 0), "=Sheet1!B5+1");
    }

    #[test]
    fn exports_pdf_and_saves_as_other_formats() {
        let path = temp("export.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        let (pdf, n) = book.export_pdf().unwrap();
        assert!(pdf.ends_with("export.pdf") && n > 500);
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
        assert_eq!(book.path, path, "a PDF is a copy");
        book.set(1, 1, "7").unwrap();
        let (csv, _) = book.save_as(&temp("copy.csv")).unwrap();
        assert!(std::fs::read_to_string(&csv).unwrap().contains("Rent"));
        assert_eq!(book.path, path, "one sheet of two is a copy");
        assert!(book.dirty());
        let (ods, _) = book.save_as(&temp("moved")).unwrap();
        assert!(ods.ends_with("moved.xlsx"));
        assert_eq!(book.path, ods);
        assert!(!book.dirty());
        assert!(book.save_as(&temp("bad.cvs")).is_err());
    }

    #[test]
    fn unsaved_changes_are_recovered() {
        let path = temp("recover.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        assert!(Book::open_recovered(&path).is_none());
        book.set(1, 1, "999").unwrap();
        book.write_recovery().unwrap();
        let mut back = Book::open_recovered(&path).unwrap();
        assert_eq!(back.path, path);
        assert!(back.dirty());
        assert_eq!(back.shown(1, 1).text, "999");
        back.save().unwrap();
        assert!(Book::open_recovered(&path).is_none(), "saving forgets the kept copy");
        assert_eq!(Book::open(&path).unwrap().0.shown(1, 1).text, "999");
    }

    #[test]
    fn go_to_and_insert_delete_lines() {
        let mut book = budget("lines.xlsx");
        assert_eq!(book.go_to("c3").unwrap(), Range { r0: 2, c0: 2, r1: 2, c1: 2 });
        assert_eq!(book.go_to("B2:D4").unwrap(), Range { r0: 1, c0: 1, r1: 3, c1: 3 });
        assert_eq!(book.go_to("Notes!A2").unwrap(), Range::cell(1, 0));
        assert_eq!(book.active_sheet(), 1);
        assert!(book.go_to("Nowhere!A1").is_err());
        assert!(book.go_to("hello").is_err());
        book.activate(0).unwrap();
        let before = column(&book, 0, 4);
        book.insert_lines(Range { r0: 1, c0: 0, r1: 2, c1: 0 }, true).unwrap();
        assert_eq!(column(&book, 0, 6), [before[0].as_str(), "", "", before[1].as_str(), before[2].as_str(), before[3].as_str()]);
        book.delete_lines(Range { r0: 1, c0: 0, r1: 2, c1: 0 }, true).unwrap();
        assert_eq!(column(&book, 0, 4), before);
        let costs = column(&book, 1, 4);
        book.insert_lines(Range::cell(0, 0), false).unwrap();
        assert_eq!(column(&book, 2, 4), costs);
        book.delete_lines(Range::cell(0, 0), false).unwrap();
        assert_eq!(column(&book, 1, 4), costs);
        book.undo().unwrap();
        assert_eq!(column(&book, 2, 4), costs);
    }

    #[test]
    fn ranges_name_their_cells() {
        assert_eq!(Range::cell(0, 0).a1(), "A1");
        assert_eq!(Range { r0: 3, c0: 1, r1: 0, c1: 0 }.a1(), "A1:B4");
        assert!(Range { r0: 3, c0: 1, r1: 0, c1: 0 }.contains(2, 1));
    }

    #[test]
    fn copy_paste_fill_sum_style_and_find() {
        let path = temp("clip.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        // Copy A1:B2 to D1: both rows arrive.
        assert_eq!(book.copy(Range { r0: 0, c0: 0, r1: 1, c1: 1 }, false).unwrap(), "Item\tCost\nRent\t1200\n");
        assert_eq!(book.paste(0, 3).unwrap(), "D1:E2");
        assert_eq!(book.shown(1, 4).text, "1200");
        // Cut moves: the source empties.
        book.copy(Range::cell(1, 4), true).unwrap();
        book.paste(9, 4).unwrap();
        assert_eq!(book.shown(1, 4).text, "");
        assert_eq!(book.shown(9, 4).text, "1200");
        // Clear a whole range.
        book.clear_range(Range { r0: 0, c0: 3, r1: 9, c1: 4 }).unwrap();
        assert!((0..10).all(|r| book.shown(r, 3).text.is_empty() && book.shown(r, 4).text.is_empty()));
        // Fill down copies the top cell.
        book.set(0, 6, "7").unwrap();
        book.fill(Range { r0: 0, c0: 6, r1: 2, c1: 6 }, true).unwrap();
        assert_eq!(book.shown(2, 6).text, "7");
        // AutoSum under a column of numbers.
        book.set(1, 7, "2").unwrap();
        book.set(2, 7, "3").unwrap();
        assert_eq!(book.auto_sum(3, 7).unwrap(), "=SUM(H2:H3)");
        assert_eq!(book.shown(3, 7).text, "5");
        // Bold on, then off again.
        assert!(book.toggle_style(Range { r0: 0, c0: 0, r1: 0, c1: 1 }, "bold").unwrap());
        assert_eq!(book.font(0, 1), (true, false, false));
        assert!(!book.toggle_style(Range::cell(0, 0), "bold").unwrap());
        assert!(book.toggle_style(Range::cell(0, 0), "underline").unwrap());
        assert_eq!(book.font(0, 0), (false, false, true));
        // Find moves on from the cursor and across sheets.
        let (sheet, row, col, n) = book.find(0, 0, "Fun").unwrap();
        assert_eq!((sheet, row, col), (0, 3, 0));
        assert!(n >= 1);
        assert!(book.find(0, 0, "no such text anywhere").is_err());
    }


    #[test]
    fn replace_widths_and_number_formats() {
        let path = temp("replace.xlsx");
        std::fs::write(&path, WELCOME).unwrap();
        let (mut book, _) = Book::open(&path).unwrap();
        assert_eq!(book.replace_all("Rent", "Lodging").unwrap(), 1);
        assert_eq!(book.shown(1, 0).text, "Lodging");
        assert_eq!(book.replace_all("nothing like this", "x").unwrap_or(0), 0);
        book.set_col_width(0, 150).unwrap();
        assert_eq!(book.col_width(0), 150);
        book.number_format(Range { r0: 1, c0: 1, r1: 3, c1: 1 }, "Currency").unwrap();
        assert!(book.shown(1, 1).text.contains("1,200.00"), "{}", book.shown(1, 1).text);
        book.number_format(Range::cell(1, 1), "Percentage").unwrap();
        assert!(book.shown(1, 1).text.ends_with('%'), "{}", book.shown(1, 1).text);
        book.undo().unwrap();
        assert!(book.shown(1, 1).text.contains("1,200.00"));
    }

    #[test]
    fn formula_parity_all_twenty_functions_and_ods_round_trip() {
        let path = temp("formulas20.ods");
        let mut book = Book::blank(&path);
        // Table in A1:C6: Key, Category, Amount
        let rows = [
            ("Key", "Cat", "Amt"),
            ("Alpha", "X", "10"),
            ("Beta", "Y", "20"),
            ("Gamma", "X", "30"),
            ("Delta", "Y", "40"),
            ("Beta", "X", "50"),
        ];
        for (r, (a, b, c)) in rows.iter().enumerate() {
            book.set(r as u32, 0, a).unwrap();
            book.set(r as u32, 1, b).unwrap();
            book.set(r as u32, 2, c).unwrap();
        }
        // Cash flows in D1:D4 for NPV / IRR
        for (r, v) in ["-100", "40", "50", "60"].iter().enumerate() {
            book.set(r as u32, 3, v).unwrap();
        }
        // Dates in E1:E2 for DATEDIF / EOMONTH
        book.set(0, 4, "2024-01-15").unwrap();
        book.set(1, 4, "2026-07-20").unwrap();

        // 1-20: Every target high-value spreadsheet function.
        let formulas: &[(u32, &str)] = &[
            (0, "=XLOOKUP(\"Gamma\",A2:A6,C2:C6,\"missing\")"),
            (1, "=INDEX(C2:C6,3)"),
            (2, "=MATCH(\"Delta\",A2:A6,0)"),
            (3, "=SUMIFS(C2:C6,B2:B6,\"X\",C2:C6,\">15\")"),
            (4, "=COUNTIFS(B2:B6,\"X\",C2:C6,\">=10\")"),
            (5, "=AVERAGEIFS(C2:C6,B2:B6,\"Y\")"),
            (6, "=IFERROR(1/0,42)"),
            (7, "=IFNA(XLOOKUP(\"Nope\",A2:A6,C2:C6),\"fallback\")"),
            (8, "=TEXTJOIN(\"-\",TRUE,A2:A4)"),
            (9, "=COUNTA(UNIQUE(B2:B6))"),
            (10, "=INDEX(SORT(C2:C6,1,-1),1)"),
            (11, "=SUM(FILTER(C2:C6,B2:B6=\"X\"))"),
            (12, "=ROUND(PMT(0.05/12,12,1200),2)"),
            (13, "=ROUND(NPV(0.1,D2:D4)+D1,2)"),
            (14, "=ROUND(IRR(D1:D4)*100,2)"),
            (15, "=ROUND(STDEV.S(C2:C6),4)"),
            (16, "=MEDIAN(C2:C6)"),
            (17, "=PERCENTILE(C2:C6,0.75)"),
            (18, "=DATEDIF(E1,E2,\"Y\")"),
            (19, "=DAY(EOMONTH(E1,1))"),
        ];
        for &(r, f) in formulas {
            book.set(r, 5, f).unwrap();
        }

        let expected: &[(u32, &str)] = &[
            (0, "30"),
            (1, "30"),
            (2, "4"),
            (3, "80"),
            (4, "3"),
            (5, "30"),
            (6, "42"),
            (7, "fallback"),
            (8, "Alpha-Beta-Gamma"),
            (9, "2"),
            (10, "50"),
            (11, "90"),
            (12, "-102.73"),
            (13, "22.76"),
            (14, "21.65"),
            (15, "15.8114"),
            (16, "30"),
            (17, "40"),
            (18, "2"),
            (19, "29"), // 2024 is a leap year -> Feb has 29 days
        ];
        for &(r, want) in expected {
            let got = book.shown(r, 5);
            assert!(!got.error, "row {r} errored: {:?}", got);
            assert_eq!(got.text, want, "row {r} formula {}", formulas[r as usize].1);
        }

        // Save to .ods and reopen: every formula and computed value must survive intact.
        book.save().unwrap();
        let (again, warnings) = Book::open(&path).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        for &(r, want) in expected {
            let got = again.shown(r, 5);
            assert!(!got.error, "reopened row {r} errored: {:?}", got);
            assert_eq!(got.text, want, "reopened row {r} input={}", again.input(r, 5));
        }
    }

    #[test]
    fn ods_preserves_every_chart_type() {
        use gridcraft_engine::model::ChartKind;
        let path = temp("charts.ods");
        let mut book = Book::blank(&path);
        book.set(0, 0, "Month").unwrap();
        book.set(0, 1, "Sales").unwrap();
        book.set(1, 0, "Jan").unwrap(); book.set(1, 1, "100").unwrap();
        book.set(2, 0, "Feb").unwrap(); book.set(2, 1, "180").unwrap();
        book.set(3, 0, "Mar").unwrap(); book.set(3, 1, "140").unwrap();

        let range = Range { r0: 0, c0: 0, r1: 3, c1: 1 };
        let kinds = [
            ("column", ChartKind::ColumnClustered),
            ("bar", ChartKind::BarClustered),
            ("line", ChartKind::Line),
            ("pie", ChartKind::Pie),
            ("doughnut", ChartKind::Doughnut),
            ("area", ChartKind::Area),
            ("scatter", ChartKind::Scatter),
            ("radar", ChartKind::Radar),
        ];
        for (i, &(name, _)) in kinds.iter().enumerate() {
            book.add_chart_of(range, (i as u32) * 2, 3, name).unwrap();
        }
        let expected_kinds: Vec<ChartKind> = kinds.iter().map(|&(_, k)| k).collect();
        assert_eq!(book.chart_kinds(), expected_kinds);

        // Save to ODS and verify both standard ODF Object N/content.xml and exact reopen.
        book.save().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        assert!(zip.by_name("Object 1/content.xml").is_ok());
        assert!(zip.by_name("Object 4/content.xml").is_ok());
        let mut pie_xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("Object 4/content.xml").unwrap(), &mut pie_xml).unwrap();
        assert!(pie_xml.contains("chart:class=\"chart:circle\""), "{pie_xml}");

        let (again, _) = Book::open(&path).unwrap();
        assert!(!again.dirty());
        assert_eq!(again.chart_kinds(), expected_kinds);
        assert_eq!(again.charts().len(), kinds.len());
    }

    #[test]
    fn foreign_ods_bubble_chart_keeps_size_y_and_x_ranges() {
        use gridcraft_engine::model::ChartKind;
        use std::io::Read;
        let path = temp("external-bubble.ods");
        std::fs::write(&path, include_bytes!("../tests/external-bubble.ods")).unwrap();
        let mut book = Book::open(&path).unwrap().0;
        let chart = book.session.doc().unwrap().wb.sheets[0].charts[0].clone();
        assert_eq!(chart.kind, ChartKind::Bubble);
        assert_eq!(chart.title.as_deref(), Some("Weight & height"));
        assert_eq!((chart.anchor.cell.row, chart.anchor.cell.col), (1, 3));
        assert_eq!(chart.anchor.width, 288.);
        let series = &chart.series[0];
        assert_eq!(series.categories.as_deref(), Some("Data!A1:A2"));
        assert_eq!(series.values, "Data!B1:B2");
        assert_eq!(series.bubble_sizes.as_deref(), Some("Data!C1:C2"));
        let saved = temp("external-bubble-saved.ods");
        book.save_as(&saved).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&saved).unwrap()).unwrap();
        let mut xml = String::new();
        zip.by_name("Object 1/content.xml").unwrap().read_to_string(&mut xml).unwrap();
        assert!(xml.contains(r#"chart:values-cell-range-address="Data.C1:Data.C2""#), "{xml}");
        assert!(xml.contains(r#"<chart:domain table:cell-range-address="Data.B1:Data.B2"/><chart:domain table:cell-range-address="Data.A1:Data.A2"/>"#), "{xml}");
        let reopened = Book::open(&saved).unwrap().0;
        assert_eq!(reopened.session.doc().unwrap().wb.sheets[0].charts[0], chart);
    }


    #[test]
    fn ironcalc_formulas_evaluate_on_sheet_and_after_ods_save() {
        let mut book = Book::blank(&temp("formula-cases.ods"));
        book.set(0, 0, "2").unwrap();
        book.set(1, 0, "3").unwrap();
        let cases = [
            ("=SUM(A1:A2)", "5"), ("=PRODUCT(A1:A2)", "6"),
            ("=AVERAGE(A1:A2)", "2.5"), ("=MEDIAN(A1:A2)", "2.5"),
            ("=COUNTIF(A1:A2,\">2\")", "1"), ("=SUMIFS(A1:A2,A1:A2,\">2\")", "3"),
            ("=INDEX(A1:A2,2)", "3"), ("=MATCH(3,A1:A2,0)", "2"),
            ("=XLOOKUP(3,A1:A2,A1:A2)", "3"), ("=IFERROR(1/0,7)", "7"),
            ("=IFS(A1=3,0,A1=2,1)", "1"), ("=LET(x,A2,x*x)", "9"),
            ("=TEXTJOIN(\"/\",TRUE,A1:A2)", "2/3"), ("=LEN(\"abc\")", "3"),
            ("=DAYS(DATE(2024,3,1),DATE(2024,2,28))", "2"), ("=GCD(9,6)", "3"),
            ("=ROUND(1.234,2)", "1.23"), ("=MOD(7,4)", "3"),
            ("=BIN2DEC(\"101\")", "5"), ("=LARGE(A1:A2,1)", "3"),
        ];
        for (row, (formula, expected)) in cases.iter().enumerate() {
            book.set(row as u32, 1, formula).unwrap();
            assert_eq!(book.shown(row as u32, 1).text, *expected, "{formula}");
        }
        book.save().unwrap();
        let mut reopened = Book::open(&book.path).unwrap().0;
        for (row, (formula, expected)) in cases.iter().enumerate() {
            assert_eq!(reopened.input(row as u32, 1), book.input(row as u32, 1), "{formula}");
            assert_eq!(reopened.shown(row as u32, 1).text, *expected, "{formula}");
        }
        reopened.set(0, 0, "12").unwrap();
        assert_eq!(reopened.shown(0, 1).text, "15");
        assert_eq!(reopened.shown(1, 1).text, "36");
    }


    #[test]
    fn ironcalc_catalogue() {
        let mut b = Book::blank("check.xlsx");
        let list = b.run("formulas.functions", json!({})).unwrap();
        let names: std::collections::BTreeSet<_> = list.as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
        // English function names from IronCalc 2176cb67, generate_language/src/languages.json.
        let missing: Vec<_> = include_str!("../tests/ironcalc-functions.txt").split_whitespace().filter(|name| !names.contains(name)).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

}
