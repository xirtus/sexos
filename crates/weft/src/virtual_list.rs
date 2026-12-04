// SPDX-License-Identifier: GPL-3.0-only
//! Virtualized 100k+ row scroll list (`VirtualList`) and sortable, filterable
//! typed data table (`DataTableModel`) with sticky header geometry.
//!
//! All viewport math runs in O(1) time using `f64` pixel coordinates so tables
//! with `100_000+` (or millions of) rows avoid `f32` precision drift.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ops::Range;

use crate::geom::{Point, Rect};
use crate::input::{Key, Nav};
use crate::widget::{Align, ListModel};

/// Default number of extra overscan rows rendered above and below the viewport.
pub const DEFAULT_OVERSCAN: usize = 4;
/// Default sticky header height in logical pixels.
pub const DEFAULT_HEADER_HEIGHT: f32 = 30.0;
/// Minimum allowed row height in logical pixels to prevent division by zero.
pub const MIN_ROW_HEIGHT: f32 = 1.0;

/// Exact O(1) viewport slice returned by [`VirtualList::visible_range`].
#[derive(Clone, Debug, PartialEq)]
pub struct VisibleWindow {
    /// Rows strictly intersecting the visible viewport (`start..end`).
    pub visible: Range<usize>,
    /// Rows to materialize/paint, including overscan above and below (`start..end`).
    pub render: Range<usize>,
    /// Effective clamped scroll offset in logical pixels.
    pub scroll_offset: f64,
    /// Height in logical pixels of virtualized rows above `render.start`.
    pub top_spacer_px: f64,
    /// Height in logical pixels of virtualized rows below `render.end`.
    pub bottom_spacer_px: f64,
    /// Total virtualized content height in logical pixels.
    pub total_height_px: f64,
}

/// O(1) virtualized vertical list state for `100_000+` fixed-height rows.
///
/// Tracks scroll offset, overscan window, keyboard selection
/// (`Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`), and minimal `ensure_visible`.
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualList {
    row_count: usize,
    row_height: f32,
    viewport_height: f32,
    overscan: usize,
    scroll_offset: f64,
    selected: Option<usize>,
}

impl VirtualList {
    /// Creates a new virtualized list with `DEFAULT_OVERSCAN`.
    pub fn new(row_count: usize, row_height: f32, viewport_height: f32) -> Self {
        let mut list = Self {
            row_count,
            row_height: sanitize_row_height(row_height),
            viewport_height: sanitize_non_negative(viewport_height),
            overscan: DEFAULT_OVERSCAN,
            scroll_offset: 0.0,
            selected: None,
        };
        list.clamp_state();
        list
    }

    /// Sets the number of overscan rows rendered above and below the viewport.
    pub fn with_overscan(mut self, overscan: usize) -> Self {
        self.overscan = overscan;
        self
    }

    pub fn row_count(&self) -> usize {
        self.row_count
    }

    pub fn set_row_count(&mut self, row_count: usize) {
        self.row_count = row_count;
        self.clamp_state();
    }

    pub fn row_height(&self) -> f32 {
        self.row_height
    }

    pub fn set_row_height(&mut self, row_height: f32) {
        self.row_height = sanitize_row_height(row_height);
        self.clamp_state();
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport_height
    }

    pub fn set_viewport_height(&mut self, viewport_height: f32) {
        self.viewport_height = sanitize_non_negative(viewport_height);
        self.clamp_state();
    }

    pub fn overscan(&self) -> usize {
        self.overscan
    }

    pub fn set_overscan(&mut self, overscan: usize) {
        self.overscan = overscan;
    }

    /// Total content height in logical pixels (`row_count * row_height`).
    pub fn total_height(&self) -> f64 {
        (self.row_count as f64) * (self.row_height as f64)
    }

    /// Maximum valid scroll offset in logical pixels.
    pub fn max_scroll(&self) -> f64 {
        (self.total_height() - self.viewport_height as f64).max(0.0)
    }

    /// Current clamped vertical scroll offset in logical pixels.
    pub fn scroll_offset(&self) -> f64 {
        self.scroll_offset
    }

    /// Sets the scroll offset, clamped to `0.0..=max_scroll()`.
    pub fn set_scroll_offset(&mut self, offset: f64) {
        if !offset.is_finite() {
            return;
        }
        self.scroll_offset = offset.clamp(0.0, self.max_scroll());
    }

    /// Adjusts the scroll offset by `delta_px` (positive scrolls down).
    pub fn scroll_by(&mut self, delta_px: f64) {
        if !delta_px.is_finite() {
            return;
        }
        self.set_scroll_offset(self.scroll_offset + delta_px);
    }

    /// Number of full rows that fit in the viewport (at least 1 for paging).
    pub fn page_size(&self) -> usize {
        let rh = self.row_height as f64;
        let vh = self.viewport_height as f64;
        if vh <= 0.0 {
            return 1;
        }
        (libm::floor(vh / rh) as usize).max(1)
    }

    /// Computes the exact visible row range, overscan render range, and virtual
    /// spacers in O(1) time regardless of `row_count`.
    pub fn visible_range(&self) -> VisibleWindow {
        let rh = self.row_height as f64;
        let vh = self.viewport_height as f64;
        let total = self.total_height();
        let scroll = self.scroll_offset.clamp(0.0, self.max_scroll());

        if self.row_count == 0 || vh <= 0.0 {
            return VisibleWindow {
                visible: 0..0,
                render: 0..0,
                scroll_offset: scroll,
                top_spacer_px: 0.0,
                bottom_spacer_px: total,
                total_height_px: total,
            };
        }

        let start = (libm::floor(scroll / rh) as usize).min(self.row_count);
        let end = (libm::ceil((scroll + vh) / rh) as usize).min(self.row_count);
        let vis_start = start.min(end);
        let vis_end = end;

        let render_start = vis_start.saturating_sub(self.overscan);
        let render_end = vis_end.saturating_add(self.overscan).min(self.row_count);

        VisibleWindow {
            visible: vis_start..vis_end,
            render: render_start..render_end,
            scroll_offset: scroll,
            top_spacer_px: (render_start as f64) * rh,
            bottom_spacer_px: ((self.row_count - render_end) as f64) * rh,
            total_height_px: total,
        }
    }

    /// Absolute Y coordinate of the top edge of `index` in content space.
    pub fn row_y(&self, index: usize) -> f64 {
        (index as f64) * (self.row_height as f64)
    }

    /// Y coordinate of the top edge of `index` relative to the viewport's top.
    pub fn row_viewport_y(&self, index: usize) -> f64 {
        self.row_y(index) - self.scroll_offset
    }

    /// O(1) hit-test: returns the row index at `viewport_y` (relative to the
    /// viewport top), or `None` if outside the viewport or past the last row.
    pub fn row_at_viewport_y(&self, viewport_y: f64) -> Option<usize> {
        if self.row_count == 0
            || !viewport_y.is_finite()
            || viewport_y < 0.0
            || viewport_y >= self.viewport_height as f64
        {
            return None;
        }
        let content_y = self.scroll_offset + viewport_y;
        if content_y < 0.0 {
            return None;
        }
        let idx = libm::floor(content_y / (self.row_height as f64)) as usize;
        (idx < self.row_count).then_some(idx)
    }

    /// Currently selected row index, if any.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Sets the selected row (clamped to valid range if `row_count > 0`, or
    /// `None` if the list is empty).
    pub fn select(&mut self, index: Option<usize>) {
        self.selected = match (index, self.row_count) {
            (Some(i), n) if n > 0 => Some(i.min(n - 1)),
            _ => None,
        };
    }

    /// Scrolls minimally so that `index` is completely inside the viewport.
    /// Returns `true` if `scroll_offset` changed.
    pub fn ensure_visible(&mut self, index: usize) -> bool {
        if self.row_count == 0 {
            return false;
        }
        let idx = index.min(self.row_count - 1);
        let rh = self.row_height as f64;
        let vh = self.viewport_height as f64;
        let row_top = (idx as f64) * rh;
        let row_bottom = row_top + rh;
        let prev = self.scroll_offset;

        let target = if row_top < self.scroll_offset {
            row_top
        } else if vh > 0.0 && row_bottom > self.scroll_offset + vh {
            (row_bottom - vh).max(0.0)
        } else {
            self.scroll_offset
        };

        self.scroll_offset = target.clamp(0.0, self.max_scroll());
        (self.scroll_offset - prev).abs() > f64::EPSILON
    }

    /// Handles keyboard navigation (`Up`, `Down`, `PageUp`, `PageDown`, `Home`,
    /// `End`), updating selection and calling [`Self::ensure_visible`].
    /// Returns `Some(new_selected)` when the key was handled.
    pub fn handle_key(&mut self, key: Key) -> Option<usize> {
        let nav = key.nav()?;
        self.move_selection(nav)
    }

    /// Applies a [`Nav`] movement directly to selection and reveals the row.
    pub fn move_selection(&mut self, nav: Nav) -> Option<usize> {
        if self.row_count == 0 {
            return None;
        }
        let last = self.row_count - 1;
        let page = self.page_size();
        let next = match nav {
            Nav::Up => match self.selected {
                Some(i) => i.saturating_sub(1),
                None => 0,
            },
            Nav::Down => match self.selected {
                Some(i) => (i + 1).min(last),
                None => 0,
            },
            Nav::PageUp => match self.selected {
                Some(i) => i.saturating_sub(page),
                None => 0,
            },
            Nav::PageDown => match self.selected {
                Some(i) => i.saturating_add(page).min(last),
                None => page.min(last),
            },
            Nav::Home => 0,
            Nav::End => last,
            _ => return None,
        };
        self.selected = Some(next);
        self.ensure_visible(next);
        Some(next)
    }

    fn clamp_state(&mut self) {
        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll());
        if self.row_count == 0 {
            self.selected = None;
        } else if let Some(sel) = self.selected {
            self.selected = Some(sel.min(self.row_count - 1));
        }
    }
}

fn sanitize_row_height(h: f32) -> f32 {
    if h.is_finite() && h >= MIN_ROW_HEIGHT {
        h
    } else {
        MIN_ROW_HEIGHT
    }
}

fn sanitize_non_negative(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v
    } else {
        0.0
    }
}

// ============================================================================
// DataTableModel: typed columns, multi-column stable sort, sticky headers,
// and live filter index projection.
// ============================================================================

/// Semantic type of a [`TableColumn`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnType {
    Text,
    Int,
    Float,
    Bool,
    Size,
    Timestamp,
}

impl ColumnType {
    /// Default horizontal alignment for this column type (numbers right-aligned).
    pub const fn default_align(self) -> Align {
        match self {
            ColumnType::Text | ColumnType::Bool => Align::Start,
            ColumnType::Int | ColumnType::Float | ColumnType::Size | ColumnType::Timestamp => {
                Align::End
            }
        }
    }
}

/// Typed column definition for [`DataTableModel`].
#[derive(Clone, Debug, PartialEq)]
pub struct TableColumn {
    pub key: String,
    pub title: String,
    pub kind: ColumnType,
    pub width: f32,
    pub min_width: f32,
    pub align: Align,
    pub sortable: bool,
}

impl TableColumn {
    pub fn new(key: impl Into<String>, title: impl Into<String>, kind: ColumnType, width: f32) -> Self {
        let w = sanitize_non_negative(width).max(24.0);
        Self {
            key: key.into(),
            title: title.into(),
            kind,
            width: w,
            min_width: 24.0_f32.min(w),
            align: kind.default_align(),
            sortable: true,
        }
    }

    pub fn with_align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn with_min_width(mut self, min_width: f32) -> Self {
        self.min_width = sanitize_non_negative(min_width);
        if self.width < self.min_width {
            self.width = self.min_width;
        }
        self
    }

    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }
}

/// Typed cell value stored in a [`DataTableModel`].
#[derive(Clone, Debug, PartialEq)]
pub enum CellValue {
    Null,
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Size(u64),
    Timestamp(i64),
}

impl CellValue {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    /// Formats the cell value for display or substring filtering.
    pub fn display_text(&self) -> String {
        match self {
            CellValue::Null => String::new(),
            CellValue::Text(s) => s.clone(),
            CellValue::Int(i) => format!("{}", i),
            CellValue::Float(f) => format!("{}", f),
            CellValue::Bool(b) => if *b { String::from("true") } else { String::from("false") },
            CellValue::Size(bytes) => format_size(*bytes),
            CellValue::Timestamp(ts) => format!("{}", ts),
        }
    }

    /// Total, deterministic typed comparison (`Null` sorts after non-null values
    /// in ascending order).
    pub fn cmp_typed(&self, other: &Self, case_insensitive: bool) -> Ordering {
        match (self, other) {
            (CellValue::Null, CellValue::Null) => Ordering::Equal,
            (CellValue::Null, _) => Ordering::Greater,
            (_, CellValue::Null) => Ordering::Less,
            (CellValue::Int(a), CellValue::Int(b)) => a.cmp(b),
            (CellValue::Float(a), CellValue::Float(b)) => a.total_cmp(b),
            (CellValue::Int(a), CellValue::Float(b)) => (*a as f64).total_cmp(b),
            (CellValue::Float(a), CellValue::Int(b)) => a.total_cmp(&(*b as f64)),
            (CellValue::Size(a), CellValue::Size(b)) => a.cmp(b),
            (CellValue::Timestamp(a), CellValue::Timestamp(b)) => a.cmp(b),
            (CellValue::Bool(a), CellValue::Bool(b)) => a.cmp(b),
            (CellValue::Text(a), CellValue::Text(b)) => {
                if case_insensitive {
                    cmp_ascii_or_unicode_ci(a, b)
                } else {
                    a.cmp(b)
                }
            }
            (a, b) => {
                let da = a.display_text();
                let db = b.display_text();
                if case_insensitive {
                    cmp_ascii_or_unicode_ci(&da, &db)
                } else {
                    da.cmp(&db)
                }
            }
        }
    }
}

fn cmp_ascii_or_unicode_ci(a: &str, b: &str) -> Ordering {
    let la = a.to_lowercase();
    let lb = b.to_lowercase();
    la.cmp(&lb).then_with(|| a.cmp(b))
}

fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{} B", bytes)
    }
}

/// Sort direction for a table column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub const fn toggle(self) -> Self {
        match self {
            SortOrder::Asc => SortOrder::Desc,
            SortOrder::Desc => SortOrder::Asc,
        }
    }
}

/// One sort criterion in a multi-column sort chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortKey {
    pub column: usize,
    pub order: SortOrder,
}

impl SortKey {
    pub const fn asc(column: usize) -> Self {
        Self { column, order: SortOrder::Asc }
    }
    pub const fn desc(column: usize) -> Self {
        Self { column, order: SortOrder::Desc }
    }
}

/// Geometry of a single column cell inside a sticky table header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderCellRect {
    pub column: usize,
    pub rect: Rect,
    /// `(priority_index, order)` if this column participates in the active sort.
    pub sort: Option<(usize, SortOrder)>,
}

/// Computed sticky header and scrollable body rectangles for a table.
#[derive(Clone, Debug, PartialEq)]
pub struct StickyHeaderGeometry {
    /// Pinned header bar rectangle at the top of the table bounds.
    pub header_rect: Rect,
    /// Scrollable row body rectangle directly below the sticky header.
    pub body_rect: Rect,
    /// Horizontal layout of each column header cell (shifted by `scroll_x`).
    pub cells: Vec<HeaderCellRect>,
    /// Total horizontal width of all columns.
    pub total_columns_width: f32,
}

impl StickyHeaderGeometry {
    /// Hit-tests `point` against the pinned header bar and returns the column
    /// index if a header cell was hit.
    pub fn column_at(&self, point: Point) -> Option<usize> {
        if !self.header_rect.contains(point) {
            return None;
        }
        self.cells
            .iter()
            .find(|c| c.rect.contains(point))
            .map(|c| c.column)
    }
}

/// Typed, sortable, live-filtered table model with index projection and sticky
/// header geometry.
///
/// Underlying rows stay untouched in `rows`; `projection` holds the filtered and
/// stably sorted indices so `VirtualList` can render `100_000+` rows in O(1)
/// per visible row.
#[derive(Clone, Debug)]
pub struct DataTableModel {
    columns: Vec<TableColumn>,
    rows: Vec<Vec<CellValue>>,
    sort_keys: Vec<SortKey>,
    filter_query: String,
    filter_column: Option<usize>,
    projection: Vec<usize>,
    header_height: f32,
    case_insensitive: bool,
}

impl DataTableModel {
    pub fn new(columns: Vec<TableColumn>) -> Self {
        Self {
            columns,
            rows: Vec::new(),
            sort_keys: Vec::new(),
            filter_query: String::new(),
            filter_column: None,
            projection: Vec::new(),
            header_height: DEFAULT_HEADER_HEIGHT,
            case_insensitive: true,
        }
    }

    pub fn with_rows(columns: Vec<TableColumn>, rows: Vec<Vec<CellValue>>) -> Self {
        let mut model = Self::new(columns);
        model.set_rows(rows);
        model
    }

    pub fn columns(&self) -> &[TableColumn] {
        &self.columns
    }

    pub fn total_row_count(&self) -> usize {
        self.rows.len()
    }

    /// Number of rows visible after applying the live filter projection.
    pub fn visible_row_count(&self) -> usize {
        self.projection.len()
    }

    /// Projected row indices into the underlying raw `rows` table.
    pub fn projected_indices(&self) -> &[usize] {
        &self.projection
    }

    /// Maps a projected view row index to its underlying raw row index.
    pub fn raw_index(&self, view_row: usize) -> Option<usize> {
        self.projection.get(view_row).copied()
    }

    /// Returns the projected row at `view_row`.
    pub fn row(&self, view_row: usize) -> Option<&[CellValue]> {
        let raw = self.raw_index(view_row)?;
        self.rows.get(raw).map(Vec::as_slice)
    }

    /// Returns the cell at `(view_row, col)` in projected order.
    pub fn cell(&self, view_row: usize, col: usize) -> Option<&CellValue> {
        self.row(view_row)?.get(col)
    }

    /// Replaces all rows and rebuilds the filter + sort projection.
    pub fn set_rows(&mut self, rows: Vec<Vec<CellValue>>) {
        self.rows = rows;
        self.rebuild_projection();
    }

    /// Appends one row and updates the live projection.
    pub fn push_row(&mut self, row: Vec<CellValue>) {
        let idx = self.rows.len();
        let matches = self.row_matches_filter(&row);
        self.rows.push(row);
        if matches {
            self.projection.push(idx);
            if !self.sort_keys.is_empty() {
                self.sort_projection();
            }
        }
    }

    pub fn case_insensitive(&self) -> bool {
        self.case_insensitive
    }

    pub fn set_case_insensitive(&mut self, case_insensitive: bool) {
        if self.case_insensitive != case_insensitive {
            self.case_insensitive = case_insensitive;
            self.rebuild_projection();
        }
    }

    /// Active multi-column sort specification (primary key first).
    pub fn sort_keys(&self) -> &[SortKey] {
        &self.sort_keys
    }

    /// Sets an explicit multi-column sort specification and stably re-sorts the
    /// current projection. Non-sortable or out-of-bounds columns are ignored.
    pub fn set_sort(&mut self, keys: Vec<SortKey>) {
        let mut deduped = Vec::new();
        for key in keys {
            if let Some(col) = self.columns.get(key.column) {
                if col.sortable && !deduped.iter().any(|k: &SortKey| k.column == key.column) {
                    deduped.push(key);
                }
            }
        }
        self.sort_keys = deduped;
        self.sort_projection();
    }

    /// Toggles sorting on `column`.
    ///
    /// - When `multi` is `false`: switches between `Asc` and `Desc` if `column`
    ///   is already the sole sort key, otherwise sorts by `column` `Asc`.
    /// - When `multi` is `true` (e.g. Shift-click): toggles direction if
    ///   `column` is already in `sort_keys`, otherwise appends `Asc`.
    ///
    /// Returns `false` if `column` is out of bounds or not sortable.
    pub fn toggle_sort(&mut self, column: usize, multi: bool) -> bool {
        let Some(col) = self.columns.get(column) else {
            return false;
        };
        if !col.sortable {
            return false;
        }
        if multi {
            if let Some(existing) = self.sort_keys.iter_mut().find(|k| k.column == column) {
                existing.order = existing.order.toggle();
            } else {
                self.sort_keys.push(SortKey::asc(column));
            }
        } else if self.sort_keys.len() == 1 && self.sort_keys[0].column == column {
            self.sort_keys[0].order = self.sort_keys[0].order.toggle();
        } else {
            self.sort_keys = vec![SortKey::asc(column)];
        }
        self.sort_projection();
        true
    }

    /// Clears all sort keys and restores natural row order (keeping any filter).
    pub fn clear_sort(&mut self) {
        self.sort_keys.clear();
        self.projection.sort_unstable();
    }

    /// Current live substring filter query.
    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    /// Optional column restricted by the live filter (`None` searches all columns).
    pub fn filter_column(&self) -> Option<usize> {
        self.filter_column
    }

    /// Sets a live substring filter across all columns and rebuilds the
    /// projected index list while preserving active sorting.
    pub fn set_filter(&mut self, query: impl Into<String>) {
        self.filter_column = None;
        self.filter_query = query.into();
        self.rebuild_projection();
    }

    /// Sets a live substring filter restricted to `column` (or all columns when
    /// `None`) and rebuilds the projected index list.
    pub fn set_column_filter(&mut self, column: Option<usize>, query: impl Into<String>) {
        self.filter_column = column;
        self.filter_query = query.into();
        self.rebuild_projection();
    }

    /// Clears the live filter and restores all rows in the current sort order.
    pub fn clear_filter(&mut self) {
        self.filter_column = None;
        self.filter_query.clear();
        self.rebuild_projection();
    }

    /// Rebuilds the projection using an arbitrary live predicate over
    /// `(raw_row_index, cells)`, then applies the active multi-column stable sort.
    pub fn apply_custom_filter<F>(&mut self, predicate: F)
    where
        F: Fn(usize, &[CellValue]) -> bool,
    {
        self.projection.clear();
        for (idx, row) in self.rows.iter().enumerate() {
            if predicate(idx, row) {
                self.projection.push(idx);
            }
        }
        self.sort_projection();
    }

    pub fn header_height(&self) -> f32 {
        self.header_height
    }

    pub fn set_header_height(&mut self, height: f32) {
        self.header_height = sanitize_non_negative(height);
    }

    /// Computes sticky header bar geometry and body viewport rectangle inside
    /// `bounds`, shifted horizontally by `scroll_x`.
    ///
    /// The last column expands to fill any remaining horizontal space in
    /// `bounds` when the sum of explicit column widths is narrower than `bounds.w`.
    pub fn sticky_header_geometry(&self, bounds: Rect, scroll_x: f32) -> StickyHeaderGeometry {
        let hh = self.header_height.min(bounds.h.max(0.0));
        let header_rect = Rect::new(bounds.x, bounds.y, bounds.w.max(0.0), hh);
        let body_rect = Rect::new(
            bounds.x,
            bounds.y + hh,
            bounds.w.max(0.0),
            (bounds.h - hh).max(0.0),
        );

        let sx = if scroll_x.is_finite() { scroll_x.max(0.0) } else { 0.0 };
        let explicit_total: f32 = self.columns.iter().map(|c| c.width.max(c.min_width)).sum();
        let last_idx = self.columns.len().saturating_sub(1);
        let mut x = bounds.x - sx;
        let mut cells = Vec::with_capacity(self.columns.len());
        let mut total_w = 0.0_f32;

        for (i, col) in self.columns.iter().enumerate() {
            let base_w = col.width.max(col.min_width);
            let w = if i == last_idx && explicit_total < bounds.w {
                base_w + (bounds.w - explicit_total)
            } else {
                base_w
            };
            let sort = self
                .sort_keys
                .iter()
                .enumerate()
                .find(|(_, k)| k.column == i)
                .map(|(prio, k)| (prio, k.order));
            cells.push(HeaderCellRect {
                column: i,
                rect: Rect::new(x, header_rect.y, w, header_rect.h),
                sort,
            });
            x += w;
            total_w += w;
        }

        StickyHeaderGeometry {
            header_rect,
            body_rect,
            cells,
            total_columns_width: total_w,
        }
    }

    fn rebuild_projection(&mut self) {
        self.projection.clear();
        self.projection.reserve(self.rows.len());
        if self.filter_query.is_empty() {
            self.projection.extend(0..self.rows.len());
        } else {
            let needle = if self.case_insensitive {
                self.filter_query.to_lowercase()
            } else {
                self.filter_query.clone()
            };
            for (idx, row) in self.rows.iter().enumerate() {
                if row_matches_needle(row, self.filter_column, &needle, self.case_insensitive) {
                    self.projection.push(idx);
                }
            }
        }
        self.sort_projection();
    }

    fn row_matches_filter(&self, row: &[CellValue]) -> bool {
        if self.filter_query.is_empty() {
            return true;
        }
        let needle = if self.case_insensitive {
            self.filter_query.to_lowercase()
        } else {
            self.filter_query.clone()
        };
        row_matches_needle(row, self.filter_column, &needle, self.case_insensitive)
    }

    fn sort_projection(&mut self) {
        if self.sort_keys.is_empty() {
            return;
        }
        let rows = &self.rows;
        let keys = &self.sort_keys;
        let ci = self.case_insensitive;
        // `slice::sort_by` is guaranteed stable in Rust; final tie-break on raw
        // index guarantees deterministic stability across repeated re-sorts.
        self.projection.sort_by(|&a, &b| {
            for key in keys {
                let va = rows[a].get(key.column).unwrap_or(&CellValue::Null);
                let vb = rows[b].get(key.column).unwrap_or(&CellValue::Null);
                let ord = va.cmp_typed(vb, ci);
                let directed = match key.order {
                    SortOrder::Asc => ord,
                    SortOrder::Desc => ord.reverse(),
                };
                if directed != Ordering::Equal {
                    return directed;
                }
            }
            a.cmp(&b)
        });
    }
}

fn row_matches_needle(
    row: &[CellValue],
    filter_column: Option<usize>,
    needle: &str,
    case_insensitive: bool,
) -> bool {
    let check_cell = |cell: &CellValue| -> bool {
        let text = cell.display_text();
        if case_insensitive {
            text.to_lowercase().contains(needle)
        } else {
            text.contains(needle)
        }
    };
    match filter_column {
        Some(col) => row.get(col).map_or(false, check_cell),
        None => row.iter().any(check_cell),
    }
}

impl ListModel for DataTableModel {
    fn len(&self) -> usize {
        self.visible_row_count()
    }

    fn cell(&self, row: usize, column: usize, out: &mut String) {
        if let Some(val) = DataTableModel::cell(self, row, column) {
            out.push_str(&val.display_text());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::code;
    use alloc::vec;

    #[test]
    fn virtual_list_100k_rows_visible_range_overscan_and_hit_test() {
        let mut list = VirtualList::new(150_000, 28.0, 280.0).with_overscan(5);
        assert_eq!(list.total_height(), 150_000.0 * 28.0);
        assert_eq!(list.max_scroll(), 150_000.0 * 28.0 - 280.0);
        assert_eq!(list.page_size(), 10);

        // Top of list
        let top = list.visible_range();
        assert_eq!(top.visible, 0..10);
        assert_eq!(top.render, 0..15);
        assert_eq!(top.top_spacer_px, 0.0);
        assert_eq!(top.bottom_spacer_px, (150_000 - 15) as f64 * 28.0);
        assert_eq!(list.row_at_viewport_y(0.0), Some(0));
        assert_eq!(list.row_at_viewport_y(279.5), Some(9));
        assert_eq!(list.row_at_viewport_y(280.0), None);

        // Deep middle: row 100_000 + half a row offset
        list.set_scroll_offset(100_000.0 * 28.0 + 14.0);
        let mid = list.visible_range();
        assert_eq!(mid.visible, 100_000..100_011);
        assert_eq!(mid.render, 99_995..100_016);
        assert_eq!(mid.top_spacer_px, 99_995.0 * 28.0);
        assert_eq!(mid.bottom_spacer_px, (150_000 - 100_016) as f64 * 28.0);
        assert_eq!(
            mid.top_spacer_px + (mid.render.len() as f64) * 28.0 + mid.bottom_spacer_px,
            mid.total_height_px
        );
        assert_eq!(list.row_at_viewport_y(0.0), Some(100_000));
        assert_eq!(list.row_at_viewport_y(14.0), Some(100_001));

        // Clamp past bottom
        list.set_scroll_offset(999_999_999.0);
        assert_eq!(list.scroll_offset(), list.max_scroll());
        let bot = list.visible_range();
        assert_eq!(bot.visible, 149_990..150_000);
        assert_eq!(bot.render, 149_985..150_000);
        assert_eq!(bot.bottom_spacer_px, 0.0);

        // Empty list
        list.set_row_count(0);
        let empty = list.visible_range();
        assert_eq!(empty.visible, 0..0);
        assert_eq!(empty.render, 0..0);
        assert_eq!(list.selected(), None);
        assert_eq!(list.row_at_viewport_y(10.0), None);
    }

    #[test]
    fn virtual_list_keyboard_navigation_and_ensure_visible() {
        let mut list = VirtualList::new(100_000, 24.0, 240.0).with_overscan(2);
        assert_eq!(list.page_size(), 10);

        // Down from None selects 0
        assert_eq!(list.handle_key(Key::new(code::DOWN)), Some(0));
        assert_eq!(list.scroll_offset(), 0.0);

        // Down moves to 1, stays visible
        assert_eq!(list.handle_key(Key::new(code::DOWN)), Some(1));
        assert_eq!(list.scroll_offset(), 0.0);

        // PageDown jumps by 10 to row 11, scrolling minimally so row 11 is at bottom
        assert_eq!(list.handle_key(Key::new(code::PAGE_DOWN)), Some(11));
        assert_eq!(list.scroll_offset(), 2.0 * 24.0);
        let vis = list.visible_range();
        assert!(vis.visible.contains(&11));

        // End jumps to 99_999 and scrolls to bottom
        assert_eq!(list.handle_key(Key::new(code::END)), Some(99_999));
        assert_eq!(list.scroll_offset(), list.max_scroll());
        assert!(list.visible_range().visible.contains(&99_999));

        // PageUp jumps back 10 rows to 99_989 and reveals it at top
        assert_eq!(list.handle_key(Key::new(code::PAGE_UP)), Some(99_989));
        assert_eq!(list.scroll_offset(), 99_989.0 * 24.0);

        // Up moves to 99_988 and scrolls up by one row
        assert_eq!(list.handle_key(Key::new(code::UP)), Some(99_988));
        assert_eq!(list.scroll_offset(), 99_988.0 * 24.0);

        // Home returns to row 0 and scroll 0
        assert_eq!(list.handle_key(Key::new(code::HOME)), Some(0));
        assert_eq!(list.scroll_offset(), 0.0);

        // ensure_visible on already visible row is a no-op
        assert!(!list.ensure_visible(5));
        assert_eq!(list.scroll_offset(), 0.0);

        // ensure_visible on distant row scrolls minimally to bring it into view
        assert!(list.ensure_visible(50_000));
        assert_eq!(list.scroll_offset(), (50_001.0 * 24.0) - 240.0);
        assert!(list.visible_range().visible.contains(&50_000));
    }

    fn sample_table() -> DataTableModel {
        let cols = vec![
            TableColumn::new("name", "Name", ColumnType::Text, 140.0),
            TableColumn::new("dept", "Department", ColumnType::Text, 120.0),
            TableColumn::new("age", "Age", ColumnType::Int, 60.0),
            TableColumn::new("size", "Quota", ColumnType::Size, 90.0),
        ];
        let rows = vec![
            vec![CellValue::text("Ada"), CellValue::text("Core"), CellValue::Int(36), CellValue::Size(4096)],
            vec![CellValue::text("Linus"), CellValue::text("Kernel"), CellValue::Int(28), CellValue::Size(2048)],
            vec![CellValue::text("Grace"), CellValue::text("Core"), CellValue::Int(45), CellValue::Size(8192)],
            vec![CellValue::text("Alan"), CellValue::text("Core"), CellValue::Int(36), CellValue::Size(1024)],
            vec![CellValue::text("Ken"), CellValue::text("Kernel"), CellValue::Int(45), CellValue::Size(4096)],
        ];
        DataTableModel::with_rows(cols, rows)
    }

    #[test]
    fn data_table_multi_column_stable_sort_asc_desc() {
        let mut table = sample_table();

        // Single-column sort by dept Asc: stability preserves original order within each dept
        assert!(table.toggle_sort(1, false));
        let names: Vec<String> = (0..table.visible_row_count())
            .map(|r| table.cell(r, 0).unwrap().display_text())
            .collect();
        assert_eq!(names, vec!["Ada", "Grace", "Alan", "Linus", "Ken"]);

        // Multi-column sort: dept Asc, then age Desc (Shift-click col 2 twice -> Asc then Desc)
        assert!(table.toggle_sort(2, true));
        assert!(table.toggle_sort(2, true));
        assert_eq!(
            table.sort_keys(),
            &[SortKey::asc(1), SortKey::desc(2)]
        );
        let names: Vec<String> = (0..table.visible_row_count())
            .map(|r| table.cell(r, 0).unwrap().display_text())
            .collect();
        // Within Core: Grace (45), then Ada (36) before Alan (36) by stability!
        // Within Kernel: Ken (45), then Linus (28).
        assert_eq!(names, vec!["Grace", "Ada", "Alan", "Ken", "Linus"]);

        // Explicit 3-column sort: age Desc, size Asc
        table.set_sort(vec![SortKey::desc(2), SortKey::asc(3)]);
        let names: Vec<String> = (0..table.visible_row_count())
            .map(|r| table.cell(r, 0).unwrap().display_text())
            .collect();
        // Age 45: Ken (4096) < Grace (8192); Age 36: Alan (1024) < Ada (4096); Age 28: Linus
        assert_eq!(names, vec!["Ken", "Grace", "Alan", "Ada", "Linus"]);

        // Clear sort restores natural insertion order
        table.clear_sort();
        assert_eq!(table.projected_indices(), &[0, 1, 2, 3, 4]);
    }

    #[test]
    fn data_table_live_filter_projection_and_list_model() {
        let mut table = sample_table();
        table.set_sort(vec![SortKey::desc(2)]);

        // Global case-insensitive substring filter
        table.set_filter("core");
        assert_eq!(table.total_row_count(), 5);
        assert_eq!(table.visible_row_count(), 3);
        let names: Vec<String> = (0..table.visible_row_count())
            .map(|r| table.cell(r, 0).unwrap().display_text())
            .collect();
        // Sorted by age Desc, stable tie-break between Ada(36) and Alan(36)
        assert_eq!(names, vec!["Grace", "Ada", "Alan"]);

        // ListModel trait delegates to projected rows
        assert_eq!(ListModel::len(&table), 3);
        let mut buf = String::new();
        ListModel::cell(&table, 0, 0, &mut buf);
        assert_eq!(buf, "Grace");

        // Column-specific filter on name
        table.set_column_filter(Some(0), "a");
        let names: Vec<String> = (0..table.visible_row_count())
            .map(|r| table.cell(r, 0).unwrap().display_text())
            .collect();
        assert_eq!(names, vec!["Grace", "Ada", "Alan"]);

        // Custom predicate filter (age >= 40)
        table.apply_custom_filter(|_, cells| matches!(cells.get(2), Some(CellValue::Int(age)) if *age >= 40));
        assert_eq!(table.visible_row_count(), 2);
        assert_eq!(table.cell(0, 0).unwrap().display_text(), "Grace");
        assert_eq!(table.cell(1, 0).unwrap().display_text(), "Ken");

        // Clear filter restores all 5 rows, still sorted by age Desc
        table.clear_filter();
        assert_eq!(table.visible_row_count(), 5);
        assert_eq!(table.cell(4, 0).unwrap().display_text(), "Linus");
    }

    #[test]
    fn data_table_sticky_header_geometry_and_hit_testing() {
        let mut table = sample_table();
        table.set_header_height(32.0);
        table.set_sort(vec![SortKey::asc(0), SortKey::desc(2)]);

        // Container wider than sum of columns (140 + 120 + 60 + 90 = 410 < 500):
        // last column expands by 90px to 180px.
        let bounds = Rect::new(10.0, 20.0, 500.0, 300.0);
        let geo = table.sticky_header_geometry(bounds, 0.0);
        assert_eq!(geo.header_rect, Rect::new(10.0, 20.0, 500.0, 32.0));
        assert_eq!(geo.body_rect, Rect::new(10.0, 52.0, 500.0, 268.0));
        assert_eq!(geo.cells.len(), 4);
        assert_eq!(geo.cells[0].rect, Rect::new(10.0, 20.0, 140.0, 32.0));
        assert_eq!(geo.cells[0].sort, Some((0, SortOrder::Asc)));
        assert_eq!(geo.cells[2].sort, Some((1, SortOrder::Desc)));
        assert_eq!(geo.cells[3].rect, Rect::new(330.0, 20.0, 180.0, 32.0));
        assert_eq!(geo.total_columns_width, 500.0);

        // Click hit-testing inside sticky header vs body
        assert_eq!(geo.column_at(Point::new(20.0, 30.0)), Some(0));
        assert_eq!(geo.column_at(Point::new(160.0, 30.0)), Some(1));
        assert_eq!(geo.column_at(Point::new(290.0, 30.0)), Some(2));
        assert_eq!(geo.column_at(Point::new(400.0, 30.0)), Some(3));
        assert_eq!(geo.column_at(Point::new(20.0, 60.0)), None); // in body, not header

        // Horizontal scroll shifts header cells left while header_rect stays pinned
        let scrolled = table.sticky_header_geometry(bounds, 100.0);
        assert_eq!(scrolled.header_rect, Rect::new(10.0, 20.0, 500.0, 32.0));
        assert_eq!(scrolled.cells[0].rect.x, -90.0);
        assert_eq!(scrolled.cells[1].rect.x, 50.0);
        assert_eq!(scrolled.column_at(Point::new(60.0, 30.0)), Some(1));
    }
}
