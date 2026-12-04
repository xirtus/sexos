// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` CSS Grid track sizer and auto-placement engine.
//!
//! Implements CSS Grid Layout Level 1 core primitives:
//! - Track sizing units: `Px(f32)`, `Pct(f32)`, `Fr(f32)`, `Auto`, `MinMax(min, max)`,
//!   and `repeat(n, track)` / `repeat_list(n, tracks)` expansion.
//! - Row and column `gap` spacing (including gaps spanned by multi-track items).
//! - Explicit line placement (`grid-column` / `grid-row`, positive & negative lines, `span N`).
//! - Sparse and dense auto-placement (`Row`, `Column`, `RowDense`, `ColumnDense`).

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

/// Inline `no_std`-safe `f32` minimum (treats NaN conservatively by returning the non-NaN value).
#[inline]
fn f32_min(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else if b.is_nan() {
        a
    } else {
        b
    }
}

/// Inline `no_std`-safe `f32` maximum.
#[inline]
fn f32_max(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else if b.is_nan() {
        a
    } else {
        b
    }
}

/// A CSS Grid track sizing function.
#[derive(Clone, Debug, PartialEq)]
pub enum TrackSize {
    /// Fixed length in CSS pixels.
    Px(f32),
    /// Percentage of the grid container's inner size along this axis (`50.0` = 50%).
    Pct(f32),
    /// Flexible fraction of remaining free space (`1fr`, `2fr`, ...).
    Fr(f32),
    /// Content-sized track (`auto`).
    Auto,
    /// Clamped sizing function `minmax(min, max)`.
    MinMax(Box<TrackSize>, Box<TrackSize>),
}

impl TrackSize {
    /// Convenience constructor for `TrackSize::MinMax(Box::new(min), Box::new(max))`.
    pub fn minmax(min: TrackSize, max: TrackSize) -> Self {
        TrackSize::MinMax(Box::new(min), Box::new(max))
    }

    /// Returns the flex factor if this track has a flexible maximum (`Fr` or `MinMax(_, Fr)`).
    pub fn flex_factor(&self) -> Option<f32> {
        match self {
            TrackSize::Fr(f) => Some(f32_max(*f, 0.0)),
            TrackSize::MinMax(_, max) => max.flex_factor(),
            _ => None,
        }
    }

    /// True if this track is purely definite (`Px` or `Pct`).
    pub fn is_definite(&self) -> bool {
        matches!(self, TrackSize::Px(_) | TrackSize::Pct(_))
    }
}

/// Declarative track template element supporting `repeat(n, tracks)`.
#[derive(Clone, Debug, PartialEq)]
pub enum TrackTemplate {
    /// A single track definition.
    Single(TrackSize),
    /// Repeats a sequence of track definitions `count` times (`repeat(count, ...)`).
    Repeat(usize, Vec<TrackSize>),
}

/// Expands `repeat(count, track)` into a flat `Vec<TrackSize>`.
pub fn repeat(count: usize, track: TrackSize) -> Vec<TrackSize> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(track.clone());
    }
    out
}

/// Expands `repeat(count, tracks)` for a multi-track pattern into a flat `Vec<TrackSize>`.
pub fn repeat_list(count: usize, tracks: &[TrackSize]) -> Vec<TrackSize> {
    let mut out = Vec::with_capacity(count.saturating_mul(tracks.len()));
    for _ in 0..count {
        for t in tracks {
            out.push(t.clone());
        }
    }
    out
}

/// Flattens a slice of [`TrackTemplate`] items into a concrete `Vec<TrackSize>`.
pub fn expand_template(defs: &[TrackTemplate]) -> Vec<TrackSize> {
    let mut out = Vec::new();
    for d in defs {
        match d {
            TrackTemplate::Single(t) => out.push(t.clone()),
            TrackTemplate::Repeat(n, list) => {
                for _ in 0..*n {
                    for t in list {
                        out.push(t.clone());
                    }
                }
            }
        }
    }
    out
}

/// Parses a CSS `grid-template-columns` / `grid-template-rows` value such as
/// `"200px repeat(2, 1fr) minmax(80px, 1fr) auto 25%"`.
pub fn parse_track_list(input: &str) -> Vec<TrackSize> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth = depth.saturating_sub(1);
            } else if b.is_ascii_whitespace() && depth == 0 {
                break;
            }
            i += 1;
        }
        let token = input[start..i].trim();
        if token.is_empty() {
            continue;
        }
        if let Some(inner) = strip_func(token, "repeat") {
            if let Some(comma) = find_top_level_comma(inner) {
                let count_str = inner[..comma].trim();
                let body_str = inner[comma + 1..].trim();
                if let Ok(count) = count_str.parse::<usize>() {
                    let pattern = parse_track_list(body_str);
                    if !pattern.is_empty() {
                        out.extend(repeat_list(count, &pattern));
                    }
                }
            }
        } else if let Some(track) = parse_single_track(token) {
            out.push(track);
        }
    }
    out
}

fn strip_func<'a>(token: &'a str, name: &str) -> Option<&'a str> {
    if token.len() < name.len() + 2 {
        return None;
    }
    let prefix = &token[..name.len()];
    if !prefix.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = &token[name.len()..];
    if rest.starts_with('(') && rest.ends_with(')') {
        Some(&rest[1..rest.len() - 1])
    } else {
        None
    }
}

fn find_top_level_comma(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

fn parse_single_track(token: &str) -> Option<TrackSize> {
    let t = token.trim();
    if t.eq_ignore_ascii_case("auto") {
        return Some(TrackSize::Auto);
    }
    if let Some(inner) = strip_func(t, "minmax") {
        let comma = find_top_level_comma(inner)?;
        let min = parse_single_track(inner[..comma].trim())?;
        let max = parse_single_track(inner[comma + 1..].trim())?;
        return Some(TrackSize::minmax(min, max));
    }
    if let Some(num) = strip_suffix_ci(t, "px") {
        return num.trim().parse::<f32>().ok().map(|v| TrackSize::Px(f32_max(v, 0.0)));
    }
    if let Some(num) = strip_suffix_ci(t, "fr") {
        return num.trim().parse::<f32>().ok().map(|v| TrackSize::Fr(f32_max(v, 0.0)));
    }
    if let Some(num) = t.strip_suffix('%') {
        return num.trim().parse::<f32>().ok().map(|v| TrackSize::Pct(f32_max(v, 0.0)));
    }
    if let Ok(v) = t.parse::<f32>() {
        if v == 0.0 {
            return Some(TrackSize::Px(0.0));
        }
    }
    None
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

/// A single CSS Grid line endpoint (`grid-column-start`, `grid-column-end`, etc.).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GridLine {
    /// Auto-placed endpoint.
    #[default]
    Auto,
    /// Explicit 1-based line number (positive from start, negative from end of explicit grid).
    /// Line `0` is treated as `Auto` per CSS Grid spec.
    Line(i32),
    /// Relative span of `N` tracks (clamped to `>= 1`).
    Span(usize),
}

/// Start and end line placement along one axis (`grid-column` or `grid-row`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridPlacement {
    pub start: GridLine,
    pub end: GridLine,
}

impl GridPlacement {
    /// Fully automatic placement (`auto / auto`).
    pub const fn auto() -> Self {
        Self { start: GridLine::Auto, end: GridLine::Auto }
    }

    /// Explicit single-track start line (`grid-column: start`).
    pub const fn line(start: i32) -> Self {
        Self { start: GridLine::Line(start), end: GridLine::Auto }
    }

    /// Explicit start and end line (`grid-column: start / end`).
    pub const fn range(start: i32, end: i32) -> Self {
        Self { start: GridLine::Line(start), end: GridLine::Line(end) }
    }

    /// Auto start with explicit span (`grid-column: span count`).
    pub const fn span(count: usize) -> Self {
        Self { start: GridLine::Span(if count == 0 { 1 } else { count }), end: GridLine::Auto }
    }

    /// Explicit start line with span (`grid-column: start / span count`).
    pub const fn line_span(start: i32, count: usize) -> Self {
        Self { start: GridLine::Line(start), end: GridLine::Span(if count == 0 { 1 } else { count }) }
    }

    /// Parses CSS shorthand `grid-column` / `grid-row` syntax (`"1 / 3"`, `"2 / span 2"`,
    /// `"span 3"`, `"-1"`, `"auto"`).
    pub fn parse(input: &str) -> Self {
        let mut parts = input.splitn(2, '/');
        let first = parts.next().map(parse_grid_line).unwrap_or(GridLine::Auto);
        let second = parts.next().map(parse_grid_line).unwrap_or(GridLine::Auto);
        Self { start: first, end: second }
    }

    /// Resolves this placement against an explicit track count, returning either a definite
    /// `(start_track_0based, span)` or `Err(span)` when auto-placement is needed.
    fn resolve(&self, explicit_tracks: usize) -> Result<(usize, usize), usize> {
        let explicit_lines = (explicit_tracks as i32) + 1;
        let to_0based = |line: i32| -> Option<usize> {
            if line == 0 {
                return None;
            }
            let idx = if line > 0 { line - 1 } else { explicit_lines + line };
            if idx < 0 { Some(0) } else { Some(idx as usize) }
        };

        match (self.start, self.end) {
            (GridLine::Line(s), GridLine::Line(e)) => {
                match (to_0based(s), to_0based(e)) {
                    (Some(a), Some(b)) => {
                        if a == b {
                            Ok((a, 1))
                        } else if a < b {
                            Ok((a, b - a))
                        } else {
                            Ok((b, a - b))
                        }
                    }
                    (Some(a), None) => Ok((a, 1)),
                    (None, Some(b)) => Ok((b.saturating_sub(1), 1)),
                    (None, None) => Err(1),
                }
            }
            (GridLine::Line(s), GridLine::Span(sp)) => {
                let span = sp.max(1);
                match to_0based(s) {
                    Some(a) => Ok((a, span)),
                    None => Err(span),
                }
            }
            (GridLine::Span(sp), GridLine::Line(e)) => {
                let span = sp.max(1);
                match to_0based(e) {
                    Some(b) => Ok((b.saturating_sub(span), span)),
                    None => Err(span),
                }
            }
            (GridLine::Line(s), GridLine::Auto) => match to_0based(s) {
                Some(a) => Ok((a, 1)),
                None => Err(1),
            },
            (GridLine::Auto, GridLine::Line(e)) => match to_0based(e) {
                Some(b) => Ok((b.saturating_sub(1), 1)),
                None => Err(1),
            },
            (GridLine::Span(sp), GridLine::Auto) | (GridLine::Auto, GridLine::Span(sp)) => {
                Err(sp.max(1))
            }
            (GridLine::Span(sp), GridLine::Span(_)) => Err(sp.max(1)),
            (GridLine::Auto, GridLine::Auto) => Err(1),
        }
    }
}

fn parse_grid_line(s: &str) -> GridLine {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return GridLine::Auto;
    }
    if t.len() >= 4 && t.as_bytes()[..4].eq_ignore_ascii_case(b"span") {
        let rest = t[4..].trim();
        if let Ok(n) = rest.parse::<usize>() {
            return GridLine::Span(n.max(1));
        }
    }
    if let Ok(line) = t.parse::<i32>() {
        if line != 0 {
            return GridLine::Line(line);
        }
    }
    GridLine::Auto
}

/// Auto-placement flow direction and packing mode (`grid-auto-flow`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoFlow {
    /// Fill row by row, advancing forward only (sparse).
    #[default]
    Row,
    /// Fill column by column, advancing forward only (sparse).
    Column,
    /// Fill row by row, backfilling earlier empty holes (dense).
    RowDense,
    /// Fill column by column, backfilling earlier empty holes (dense).
    ColumnDense,
}

impl AutoFlow {
    #[inline]
    pub const fn is_dense(self) -> bool {
        matches!(self, AutoFlow::RowDense | AutoFlow::ColumnDense)
    }

    #[inline]
    pub const fn is_column(self) -> bool {
        matches!(self, AutoFlow::Column | AutoFlow::ColumnDense)
    }
}

/// Input specification for a single child item in a CSS Grid container.
#[derive(Clone, Debug, PartialEq)]
pub struct GridItem {
    /// Caller-supplied identifier (e.g. DOM `NodeId` or child index).
    pub id: usize,
    /// `grid-column` placement.
    pub col: GridPlacement,
    /// `grid-row` placement.
    pub row: GridPlacement,
    /// Intrinsic minimum content width in px.
    pub min_width: f32,
    /// Intrinsic preferred/max content width in px.
    pub max_width: f32,
    /// Intrinsic minimum content height in px.
    pub min_height: f32,
    /// Intrinsic preferred/max content height in px.
    pub max_height: f32,
}

impl GridItem {
    /// Creates an auto-placed item with zero intrinsic size.
    pub const fn new(id: usize) -> Self {
        Self {
            id,
            col: GridPlacement::auto(),
            row: GridPlacement::auto(),
            min_width: 0.0,
            max_width: 0.0,
            min_height: 0.0,
            max_height: 0.0,
        }
    }

    /// Builder: sets `grid-column`.
    pub const fn with_col(mut self, col: GridPlacement) -> Self {
        self.col = col;
        self
    }

    /// Builder: sets `grid-row`.
    pub const fn with_row(mut self, row: GridPlacement) -> Self {
        self.row = row;
        self
    }

    /// Builder: sets intrinsic content width and height (`min == max`).
    pub const fn with_content_size(mut self, width: f32, height: f32) -> Self {
        self.min_width = width;
        self.max_width = width;
        self.min_height = height;
        self.max_height = height;
        self
    }

    /// Builder: sets distinct min and max intrinsic sizes.
    pub const fn with_intrinsic(
        mut self,
        min_w: f32,
        max_w: f32,
        min_h: f32,
        max_h: f32,
    ) -> Self {
        self.min_width = min_w;
        self.max_width = max_w;
        self.min_height = min_h;
        self.max_height = max_h;
        self
    }
}

/// Configuration for a CSS Grid container.
#[derive(Clone, Debug, PartialEq)]
pub struct GridContainer {
    /// Explicit column track list (`grid-template-columns`).
    pub columns: Vec<TrackSize>,
    /// Explicit row track list (`grid-template-rows`).
    pub rows: Vec<TrackSize>,
    /// Implicit column track sizing (`grid-auto-columns`).
    pub auto_columns: TrackSize,
    /// Implicit row track sizing (`grid-auto-rows`).
    pub auto_rows: TrackSize,
    /// Horizontal gap between columns (`column-gap`).
    pub col_gap: f32,
    /// Vertical gap between rows (`row-gap`).
    pub row_gap: f32,
    /// Auto-placement flow mode (`grid-auto-flow`).
    pub auto_flow: AutoFlow,
}

impl Default for GridContainer {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            auto_columns: TrackSize::Auto,
            auto_rows: TrackSize::Auto,
            col_gap: 0.0,
            row_gap: 0.0,
            auto_flow: AutoFlow::Row,
        }
    }
}

impl GridContainer {
    /// Creates a new grid container with explicit column and row templates.
    pub fn new(columns: Vec<TrackSize>, rows: Vec<TrackSize>) -> Self {
        Self { columns, rows, ..Self::default() }
    }

    /// Sets both `col_gap` and `row_gap` to the same pixel distance.
    pub fn with_gap(mut self, gap: f32) -> Self {
        let g = f32_max(gap, 0.0);
        self.col_gap = g;
        self.row_gap = g;
        self
    }

    /// Sets independent column and row gaps.
    pub fn with_gaps(mut self, col_gap: f32, row_gap: f32) -> Self {
        self.col_gap = f32_max(col_gap, 0.0);
        self.row_gap = f32_max(row_gap, 0.0);
        self
    }

    /// Sets `grid-auto-flow`.
    pub fn with_auto_flow(mut self, flow: AutoFlow) -> Self {
        self.auto_flow = flow;
        self
    }

    /// Sets `grid-auto-rows`.
    pub fn with_auto_rows(mut self, track: TrackSize) -> Self {
        self.auto_rows = track;
        self
    }

    /// Sets `grid-auto-columns`.
    pub fn with_auto_columns(mut self, track: TrackSize) -> Self {
        self.auto_columns = track;
        self
    }
}

/// Resolved position and size of a single grid track along one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTrack {
    /// Starting offset from the container's content-box origin (in px).
    pub offset: f32,
    /// Computed track breadth (in px).
    pub size: f32,
}

/// Final resolved placement and pixel rectangle of a grid item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedItem {
    /// Caller-supplied item ID.
    pub id: usize,
    /// 0-based starting column track index.
    pub col_start: usize,
    /// Number of columns spanned (`>= 1`).
    pub col_span: usize,
    /// 0-based starting row track index.
    pub row_start: usize,
    /// Number of rows spanned (`>= 1`).
    pub row_span: usize,
    /// Resolved x-coordinate relative to container origin.
    pub x: f32,
    /// Resolved y-coordinate relative to container origin.
    pub y: f32,
    /// Resolved width (sum of spanned column tracks + interior column gaps).
    pub width: f32,
    /// Resolved height (sum of spanned row tracks + interior row gaps).
    pub height: f32,
}

/// Complete resolved grid layout output.
#[derive(Clone, Debug, PartialEq)]
pub struct GridLayout {
    /// Resolved column tracks (explicit + implicit).
    pub cols: Vec<ResolvedTrack>,
    /// Resolved row tracks (explicit + implicit).
    pub rows: Vec<ResolvedTrack>,
    /// Placed items in the same order as the input `items` slice.
    pub items: Vec<PlacedItem>,
    /// Total occupied grid width (including gaps).
    pub total_width: f32,
    /// Total occupied grid height (including gaps).
    pub total_height: f32,
}

/// Dynamic 2D cell occupancy matrix used during placement.
struct OccupancyGrid {
    cols: usize,
    rows: usize,
    cells: Vec<bool>,
}

impl OccupancyGrid {
    fn new(cols: usize, rows: usize) -> Self {
        Self { cols, rows, cells: vec![false; cols.saturating_mul(rows)] }
    }

    fn ensure_size(&mut self, needed_cols: usize, needed_rows: usize) {
        if needed_cols <= self.cols && needed_rows <= self.rows {
            return;
        }
        let new_cols = self.cols.max(needed_cols);
        let new_rows = self.rows.max(needed_rows);
        let mut next = vec![false; new_cols.saturating_mul(new_rows)];
        for r in 0..self.rows {
            for c in 0..self.cols {
                next[r * new_cols + c] = self.cells[r * self.cols + c];
            }
        }
        self.cols = new_cols;
        self.rows = new_rows;
        self.cells = next;
    }

    fn is_free(&self, row: usize, col: usize, row_span: usize, col_span: usize) -> bool {
        for r in row..row + row_span {
            if r >= self.rows {
                continue;
            }
            for c in col..col + col_span {
                if c >= self.cols {
                    continue;
                }
                if self.cells[r * self.cols + c] {
                    return false;
                }
            }
        }
        true
    }

    fn mark(&mut self, row: usize, col: usize, row_span: usize, col_span: usize) {
        self.ensure_size(col + col_span, row + row_span);
        for r in row..row + row_span {
            for c in col..col + col_span {
                self.cells[r * self.cols + c] = true;
            }
        }
    }
}

/// Solves placement and track sizing for `container` and `items`.
///
/// - `container_width`: definite available width in px (used for `%` and `fr` columns).
/// - `container_height`: optional definite available height in px (`None` means indefinite
///   auto height, where `%` rows resolve to `0` and `fr` rows use intrinsic content height).
pub fn layout_grid(
    container: &GridContainer,
    items: &[GridItem],
    container_width: f32,
    container_height: Option<f32>,
) -> GridLayout {
    let explicit_cols = container.columns.len();
    let explicit_rows = container.rows.len();
    let mut occ = OccupancyGrid::new(explicit_cols.max(1), explicit_rows.max(1));

    // Step 1: Resolve each item's placement constraints.
    let mut col_res: Vec<Result<(usize, usize), usize>> = Vec::with_capacity(items.len());
    let mut row_res: Vec<Result<(usize, usize), usize>> = Vec::with_capacity(items.len());
    for item in items {
        col_res.push(item.col.resolve(explicit_cols));
        row_res.push(item.row.resolve(explicit_rows));
    }

    // Track final (col_start, col_span, row_start, row_span) for each item.
    let mut placed: Vec<Option<(usize, usize, usize, usize)>> = vec![None; items.len()];

    // Pass 1: Items with definite position on BOTH axes.
    for i in 0..items.len() {
        if let (Ok((cs, csp)), Ok((rs, rsp))) = (col_res[i], row_res[i]) {
            occ.mark(rs, cs, rsp, csp);
            placed[i] = Some((cs, csp, rs, rsp));
        }
    }

    let is_col_flow = container.auto_flow.is_column();
    let is_dense = container.auto_flow.is_dense();

    // Pass 2: Items locked to the primary axis (row for Row flow, column for Column flow).
    if !is_col_flow {
        for i in 0..items.len() {
            if placed[i].is_some() {
                continue;
            }
            if let (Err(csp), Ok((rs, rsp))) = (col_res[i], row_res[i]) {
                let mut c = 0usize;
                while !occ.is_free(rs, c, rsp, csp) {
                    c += 1;
                }
                occ.mark(rs, c, rsp, csp);
                placed[i] = Some((c, csp, rs, rsp));
            }
        }
    } else {
        for i in 0..items.len() {
            if placed[i].is_some() {
                continue;
            }
            if let (Ok((cs, csp)), Err(rsp)) = (col_res[i], row_res[i]) {
                let mut r = 0usize;
                while !occ.is_free(r, cs, rsp, csp) {
                    r += 1;
                }
                occ.mark(r, cs, rsp, csp);
                placed[i] = Some((cs, csp, r, rsp));
            }
        }
    }

    // Determine implicit wrap width/height for auto-placement.
    let max_cols_for_row_flow = occ.cols.max(explicit_cols).max(1);
    let max_rows_for_col_flow = occ.rows.max(explicit_rows).max(1);

    // Pass 3: Auto-place remaining items (either fully auto, or locked only on secondary axis).
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;

    for i in 0..items.len() {
        if placed[i].is_some() {
            continue;
        }
        if !is_col_flow {
            // Row-major placement.
            match (col_res[i], row_res[i]) {
                (Ok((cs, csp)), Err(rsp)) => {
                    // Locked to a specific column, auto row.
                    let mut r = if is_dense { 0 } else { cursor_row };
                    while !occ.is_free(r, cs, rsp, csp) {
                        r += 1;
                    }
                    occ.mark(r, cs, rsp, csp);
                    placed[i] = Some((cs, csp, r, rsp));
                    if !is_dense {
                        cursor_row = r;
                        cursor_col = cs + csp;
                    }
                }
                (Err(csp), Err(rsp)) => {
                    // Fully auto.
                    let grid_cols = max_cols_for_row_flow.max(csp);
                    let (mut r, mut c) = if is_dense { (0, 0) } else { (cursor_row, cursor_col) };
                    loop {
                        if c + csp > grid_cols {
                            c = 0;
                            r += 1;
                        }
                        if occ.is_free(r, c, rsp, csp) {
                            occ.mark(r, c, rsp, csp);
                            placed[i] = Some((c, csp, r, rsp));
                            if !is_dense {
                                cursor_row = r;
                                cursor_col = c + csp;
                            }
                            break;
                        }
                        c += 1;
                    }
                }
                _ => {}
            }
        } else {
            // Column-major placement.
            match (col_res[i], row_res[i]) {
                (Err(csp), Ok((rs, rsp))) => {
                    // Locked to a specific row, auto column.
                    let mut c = if is_dense { 0 } else { cursor_col };
                    while !occ.is_free(rs, c, rsp, csp) {
                        c += 1;
                    }
                    occ.mark(rs, c, rsp, csp);
                    placed[i] = Some((c, csp, rs, rsp));
                    if !is_dense {
                        cursor_col = c;
                        cursor_row = rs + rsp;
                    }
                }
                (Err(csp), Err(rsp)) => {
                    // Fully auto.
                    let grid_rows = max_rows_for_col_flow.max(rsp);
                    let (mut r, mut c) = if is_dense { (0, 0) } else { (cursor_row, cursor_col) };
                    loop {
                        if r + rsp > grid_rows {
                            r = 0;
                            c += 1;
                        }
                        if occ.is_free(r, c, rsp, csp) {
                            occ.mark(r, c, rsp, csp);
                            placed[i] = Some((c, csp, r, rsp));
                            if !is_dense {
                                cursor_col = c;
                                cursor_row = r + rsp;
                            }
                            break;
                        }
                        r += 1;
                    }
                }
                _ => {}
            }
        }
    }

    // Determine final track counts (at least explicit tracks, or maximum placed extent).
    let mut num_cols = explicit_cols;
    let mut num_rows = explicit_rows;
    for p in placed.iter().flatten() {
        num_cols = num_cols.max(p.0 + p.1);
        num_rows = num_rows.max(p.2 + p.3);
    }

    // Build concrete track definition lists (explicit + implicit).
    let mut col_defs = Vec::with_capacity(num_cols);
    for c in 0..num_cols {
        if c < container.columns.len() {
            col_defs.push(container.columns[c].clone());
        } else {
            col_defs.push(container.auto_columns.clone());
        }
    }
    let mut row_defs = Vec::with_capacity(num_rows);
    for r in 0..num_rows {
        if r < container.rows.len() {
            row_defs.push(container.rows[r].clone());
        } else {
            row_defs.push(container.auto_rows.clone());
        }
    }

    // Collect per-axis item spans & intrinsic sizes for track sizing.
    let col_items: Vec<(usize, usize, f32, f32)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            placed[i].map(|(cs, csp, _, _)| (cs, csp, item.min_width, item.max_width))
        })
        .collect();
    let row_items: Vec<(usize, usize, f32, f32)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            placed[i].map(|(_, _, rs, rsp)| (rs, rsp, item.min_height, item.max_height))
        })
        .collect();

    let col_tracks =
        resolve_axis_tracks(&col_defs, &col_items, Some(f32_max(container_width, 0.0)), container.col_gap);
    let row_tracks = resolve_axis_tracks(
        &row_defs,
        &row_items,
        container_height.map(|h| f32_max(h, 0.0)),
        container.row_gap,
    );

    let total_width = col_tracks.last().map_or(0.0, |t| t.offset + t.size);
    let total_height = row_tracks.last().map_or(0.0, |t| t.offset + t.size);

    // Compute final item rectangles.
    let mut out_items = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let (cs, csp, rs, rsp) = placed[i].unwrap_or((0, 1, 0, 1));
        let (x, width) = span_rect(&col_tracks, cs, csp);
        let (y, height) = span_rect(&row_tracks, rs, rsp);
        out_items.push(PlacedItem {
            id: item.id,
            col_start: cs,
            col_span: csp,
            row_start: rs,
            row_span: rsp,
            x,
            y,
            width,
            height,
        });
    }

    GridLayout { cols: col_tracks, rows: row_tracks, items: out_items, total_width, total_height }
}

fn span_rect(tracks: &[ResolvedTrack], start: usize, span: usize) -> (f32, f32) {
    if tracks.is_empty() || start >= tracks.len() {
        return (0.0, 0.0);
    }
    let end_idx = (start + span).saturating_sub(1).min(tracks.len() - 1);
    let origin = tracks[start].offset;
    let end = tracks[end_idx].offset + tracks[end_idx].size;
    (origin, f32_max(end - origin, 0.0))
}

/// Resolves track sizes along a single axis (columns or rows) per CSS Grid Level 1.
fn resolve_axis_tracks(
    defs: &[TrackSize],
    items: &[(usize, usize, f32, f32)],
    container_size: Option<f32>,
    gap: f32,
) -> Vec<ResolvedTrack> {
    let n = defs.len();
    if n == 0 {
        return Vec::new();
    }

    let mut base = vec![0.0f32; n];
    let mut limit = vec![f32::INFINITY; n];
    let mut is_auto_min = vec![false; n];
    let mut is_auto_max = vec![false; n];

    // 1. Initialize base sizes and growth limits from definite track definitions.
    for (i, def) in defs.iter().enumerate() {
        init_track_bounds(
            def,
            container_size,
            &mut base[i],
            &mut limit[i],
            &mut is_auto_min[i],
            &mut is_auto_max[i],
        );
    }

    // 2. Resolve intrinsic sizes from items: single-track items first, then multi-track spans.
    for &(start, span, min_c, max_c) in items {
        if span == 1 && start < n {
            if is_auto_min[start] {
                base[start] = f32_max(base[start], min_c);
            }
            if is_auto_max[start] {
                let target = f32_max(max_c, min_c);
                if limit[start].is_infinite() {
                    limit[start] = target;
                } else {
                    limit[start] = f32_max(limit[start], target);
                }
            }
        }
    }

    // Multi-track spanning items distribute deficit evenly across intrinsic tracks in their span.
    for &(start, span, min_c, max_c) in items {
        if span <= 1 || start >= n {
            continue;
        }
        let end = (start + span).min(n);
        let spanned_gaps = gap * ((end - start).saturating_sub(1) as f32);

        // Distribute min_c deficit to auto-min tracks.
        let cur_base: f32 = base[start..end].iter().copied().sum::<f32>() + spanned_gaps;
        if min_c > cur_base {
            let flex_count = (start..end).filter(|&k| is_auto_min[k]).count();
            if flex_count > 0 {
                let extra = (min_c - cur_base) / (flex_count as f32);
                for k in start..end {
                    if is_auto_min[k] {
                        base[k] += extra;
                    }
                }
            }
        }

        // Distribute max_c deficit to auto-max tracks.
        let cur_limit: f32 = (start..end)
            .map(|k| if limit[k].is_infinite() { base[k] } else { limit[k] })
            .sum::<f32>()
            + spanned_gaps;
        let target_max = f32_max(max_c, min_c);
        if target_max > cur_limit {
            let max_count = (start..end).filter(|&k| is_auto_max[k]).count();
            if max_count > 0 {
                let extra = (target_max - cur_limit) / (max_count as f32);
                for k in start..end {
                    if is_auto_max[k] {
                        let cur = if limit[k].is_infinite() { base[k] } else { limit[k] };
                        limit[k] = cur + extra;
                    }
                }
            }
        }
    }

    // Clamp base <= limit where limit is finite; resolve Auto tracks to their growth limit if finite.
    for i in 0..n {
        if defs[i].flex_factor().is_none() {
            if limit[i].is_finite() {
                if is_auto_max[i] {
                    base[i] = f32_max(base[i], limit[i]);
                } else {
                    // Explicit max bound (e.g. minmax(auto, 120px)): cap base at limit unless min > max.
                    base[i] = f32_max(base[i], f32_min(limit[i], base[i]));
                }
            }
        }
        if limit[i] < base[i] {
            limit[i] = base[i];
        }
    }

    // 3. Distribute remaining free space to `fr` tracks (iterative freeze-on-min-violation).
    let total_gaps = gap * (n.saturating_sub(1) as f32);
    let mut frozen = vec![false; n];
    for i in 0..n {
        if defs[i].flex_factor().is_none() {
            frozen[i] = true;
        }
    }

    if let Some(avail) = container_size {
        loop {
            let mut used_fixed = total_gaps;
            let mut sum_fr = 0.0f32;
            for i in 0..n {
                if frozen[i] {
                    used_fixed += base[i];
                } else if let Some(fr) = defs[i].flex_factor() {
                    sum_fr += fr;
                }
            }
            if sum_fr <= 0.0 {
                break;
            }
            let free = f32_max(avail - used_fixed, 0.0);
            // Per CSS Grid spec: when sum(fr) < 1, each fr gets free * fr (not free * fr / sum_fr).
            let unit_fr = if sum_fr < 1.0 { free } else { free / sum_fr };

            let mut any_violated = false;
            for i in 0..n {
                if !frozen[i] {
                    let fr = defs[i].flex_factor().unwrap_or(0.0);
                    let share = unit_fr * fr;
                    if share < base[i] {
                        // Track's minimum bound exceeds its flex share: freeze at base[i].
                        frozen[i] = true;
                        any_violated = true;
                    }
                }
            }
            if !any_violated {
                for i in 0..n {
                    if !frozen[i] {
                        let fr = defs[i].flex_factor().unwrap_or(0.0);
                        base[i] = unit_fr * fr;
                    }
                }
                break;
            }
        }
    } else {
        // Indefinite container: `fr` tracks keep their intrinsic/minimum base size,
        // and if all `fr` tracks have a common hypothetical 1fr size, scale proportionally.
        let mut hypothetical_1fr = 0.0f32;
        for i in 0..n {
            if let Some(fr) = defs[i].flex_factor() {
                if fr > 0.0 {
                    hypothetical_1fr = f32_max(hypothetical_1fr, base[i] / fr);
                }
            }
        }
        for i in 0..n {
            if let Some(fr) = defs[i].flex_factor() {
                base[i] = f32_max(base[i], hypothetical_1fr * fr);
            }
        }
    }

    // 4. Compute cumulative track offsets.
    let mut out = Vec::with_capacity(n);
    let mut cursor = 0.0f32;
    for i in 0..n {
        let size = f32_max(base[i], 0.0);
        out.push(ResolvedTrack { offset: cursor, size });
        cursor += size;
        if i + 1 < n {
            cursor += gap;
        }
    }
    out
}

fn init_track_bounds(
    def: &TrackSize,
    container_size: Option<f32>,
    base: &mut f32,
    limit: &mut f32,
    is_auto_min: &mut bool,
    is_auto_max: &mut bool,
) {
    match def {
        TrackSize::Px(px) => {
            let v = f32_max(*px, 0.0);
            *base = v;
            *limit = v;
        }
        TrackSize::Pct(pct) => {
            if let Some(avail) = container_size {
                let v = f32_max(avail * (*pct / 100.0), 0.0);
                *base = v;
                *limit = v;
            } else {
                *is_auto_min = true;
                *is_auto_max = true;
            }
        }
        TrackSize::Fr(_) => {
            *base = 0.0;
            *limit = f32::INFINITY;
            *is_auto_min = false;
            *is_auto_max = false;
        }
        TrackSize::Auto => {
            *base = 0.0;
            *limit = f32::INFINITY;
            *is_auto_min = true;
            *is_auto_max = true;
        }
        TrackSize::MinMax(min, max) => {
            // Min bound determines base size.
            match min.as_ref() {
                TrackSize::Px(px) => *base = f32_max(*px, 0.0),
                TrackSize::Pct(pct) => {
                    if let Some(avail) = container_size {
                        *base = f32_max(avail * (*pct / 100.0), 0.0);
                    } else {
                        *is_auto_min = true;
                    }
                }
                TrackSize::Auto => *is_auto_min = true,
                TrackSize::Fr(_) => *base = 0.0,
                TrackSize::MinMax(inner_min, _) => {
                    let mut dummy_lim = f32::INFINITY;
                    let mut dummy_max = false;
                    init_track_bounds(
                        inner_min,
                        container_size,
                        base,
                        &mut dummy_lim,
                        is_auto_min,
                        &mut dummy_max,
                    );
                }
            }
            // Max bound determines growth limit.
            match max.as_ref() {
                TrackSize::Px(px) => *limit = f32_max(*px, 0.0),
                TrackSize::Pct(pct) => {
                    if let Some(avail) = container_size {
                        *limit = f32_max(avail * (*pct / 100.0), 0.0);
                    } else {
                        *is_auto_max = true;
                    }
                }
                TrackSize::Auto => *is_auto_max = true,
                TrackSize::Fr(_) => *limit = f32::INFINITY,
                TrackSize::MinMax(_, inner_max) => {
                    let mut dummy_base = 0.0;
                    let mut dummy_min = false;
                    init_track_bounds(
                        inner_max,
                        container_size,
                        &mut dummy_base,
                        limit,
                        &mut dummy_min,
                        is_auto_max,
                    );
                }
            }
            if *limit < *base {
                *limit = *base;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        let d = a - b;
        (if d < 0.0 { -d } else { d }) < 0.05
    }

    #[test]
    fn resolves_px_pct_fr_auto_and_gap() {
        let container = GridContainer::new(
            vec![
                TrackSize::Px(100.0),
                TrackSize::Pct(20.0),
                TrackSize::Auto,
                TrackSize::Fr(1.0),
                TrackSize::Fr(2.0),
            ],
            vec![TrackSize::Px(40.0)],
        )
        .with_gaps(10.0, 10.0);

        let items = vec![
            GridItem::new(0),
            GridItem::new(1),
            GridItem::new(2).with_content_size(60.0, 30.0),
            GridItem::new(3),
            GridItem::new(4),
        ];

        // Container width = 1000px.
        // Gaps: 4 * 10 = 40px.
        // Px = 100, Pct = 200, Auto = 60 -> fixed = 360 + 40 = 400px.
        // Remaining free = 600px -> 1fr = 200px, 2fr = 400px.
        let layout = layout_grid(&container, &items, 1000.0, Some(40.0));
        assert_eq!(layout.cols.len(), 5);
        assert!(approx(layout.cols[0].size, 100.0));
        assert!(approx(layout.cols[1].size, 200.0));
        assert!(approx(layout.cols[2].size, 60.0));
        assert!(approx(layout.cols[3].size, 200.0));
        assert!(approx(layout.cols[4].size, 400.0));
        assert!(approx(layout.total_width, 1000.0));

        // Verify x offsets account for 10px gap.
        assert!(approx(layout.items[0].x, 0.0));
        assert!(approx(layout.items[1].x, 110.0));
        assert!(approx(layout.items[2].x, 320.0));
        assert!(approx(layout.items[3].x, 390.0));
        assert!(approx(layout.items[4].x, 600.0));
    }

    #[test]
    fn minmax_clamps_fr_tracks_and_redistributes_remaining_space() {
        // Container = 500px, no gap.
        // Track 0: minmax(250px, 1fr) -> flex share would be 166.7px < 250px, so freezes at 250px!
        // Track 1: 2fr -> gets remaining 250px!
        let container = GridContainer::new(
            vec![
                TrackSize::minmax(TrackSize::Px(250.0), TrackSize::Fr(1.0)),
                TrackSize::Fr(2.0),
            ],
            vec![TrackSize::Px(50.0)],
        );
        let items = vec![GridItem::new(0), GridItem::new(1)];
        let layout = layout_grid(&container, &items, 500.0, Some(50.0));
        assert!(approx(layout.cols[0].size, 250.0));
        assert!(approx(layout.cols[1].size, 250.0));
    }

    #[test]
    fn fractional_sum_below_one_does_not_expand_beyond_fraction() {
        // 0.25fr + 0.25fr = 0.5fr < 1.0 -> each gets 25% of 400px = 100px.
        let container = GridContainer::new(
            vec![TrackSize::Fr(0.25), TrackSize::Fr(0.25)],
            vec![TrackSize::Px(20.0)],
        );
        let items = vec![GridItem::new(0), GridItem::new(1)];
        let layout = layout_grid(&container, &items, 400.0, Some(20.0));
        assert!(approx(layout.cols[0].size, 100.0));
        assert!(approx(layout.cols[1].size, 100.0));
        assert!(approx(layout.total_width, 200.0));
    }

    #[test]
    fn repeat_and_parse_track_list() {
        let parsed = parse_track_list("100px repeat(2, 1fr 2fr) minmax(50px, 1fr) auto 10%");
        assert_eq!(
            parsed,
            vec![
                TrackSize::Px(100.0),
                TrackSize::Fr(1.0),
                TrackSize::Fr(2.0),
                TrackSize::Fr(1.0),
                TrackSize::Fr(2.0),
                TrackSize::minmax(TrackSize::Px(50.0), TrackSize::Fr(1.0)),
                TrackSize::Auto,
                TrackSize::Pct(10.0),
            ]
        );
        let rep = repeat(3, TrackSize::Fr(1.0));
        assert_eq!(rep.len(), 3);
    }

    #[test]
    fn explicit_line_placement_and_spanned_gaps() {
        let container = GridContainer::new(repeat(3, TrackSize::Px(100.0)), repeat(2, TrackSize::Px(50.0)))
            .with_gaps(10.0, 20.0);

        let items = vec![
            // Spans columns 1..3 (tracks 0 and 1, plus 10px gap = 210px wide)
            GridItem::new(10)
                .with_col(GridPlacement::parse("1 / 3"))
                .with_row(GridPlacement::parse("1 / 2")),
            // Negative line -1 is line 4 (end of 3-col grid), so "2 / -1" spans cols 1..3 (tracks 1,2)
            GridItem::new(20)
                .with_col(GridPlacement::parse("2 / -1"))
                .with_row(GridPlacement::parse("2 / span 1")),
        ];

        let layout = layout_grid(&container, &items, 320.0, Some(120.0));
        assert_eq!(layout.items[0].col_start, 0);
        assert_eq!(layout.items[0].col_span, 2);
        assert!(approx(layout.items[0].x, 0.0));
        assert!(approx(layout.items[0].width, 210.0));
        assert!(approx(layout.items[0].y, 0.0));
        assert!(approx(layout.items[0].height, 50.0));

        assert_eq!(layout.items[1].col_start, 1);
        assert_eq!(layout.items[1].col_span, 2);
        assert_eq!(layout.items[1].row_start, 1);
        assert!(approx(layout.items[1].x, 110.0));
        assert!(approx(layout.items[1].width, 210.0));
        assert!(approx(layout.items[1].y, 70.0));
    }

    #[test]
    fn sparse_vs_dense_auto_placement() {
        // 3 columns:
        // Item 0: span 2 (goes to row 0, col 0..2)
        // Item 1: span 2 (doesn't fit in row 0 col 2 -> wraps to row 1, col 0..2, leaving hole at (0, 2))
        // Item 2: span 1
        //   - Sparse: goes to (1, 2)
        //   - Dense:  backfills hole at (0, 2)!
        let items = vec![
            GridItem::new(0).with_col(GridPlacement::span(2)),
            GridItem::new(1).with_col(GridPlacement::span(2)),
            GridItem::new(2),
        ];

        let sparse = GridContainer::new(repeat(3, TrackSize::Px(100.0)), Vec::new())
            .with_auto_rows(TrackSize::Px(40.0))
            .with_auto_flow(AutoFlow::Row);
        let l_sparse = layout_grid(&sparse, &items, 300.0, None);
        assert_eq!((l_sparse.items[2].row_start, l_sparse.items[2].col_start), (1, 2));

        let dense = sparse.clone().with_auto_flow(AutoFlow::RowDense);
        let l_dense = layout_grid(&dense, &items, 300.0, None);
        assert_eq!((l_dense.items[2].row_start, l_dense.items[2].col_start), (0, 2));
    }

    #[test]
    fn column_dense_auto_placement() {
        let items = vec![
            GridItem::new(0).with_row(GridPlacement::span(2)),
            GridItem::new(1).with_row(GridPlacement::span(2)),
            GridItem::new(2),
        ];
        let dense_col = GridContainer::new(Vec::new(), repeat(3, TrackSize::Px(50.0)))
            .with_auto_columns(TrackSize::Px(80.0))
            .with_auto_flow(AutoFlow::ColumnDense);
        let layout = layout_grid(&dense_col, &items, 400.0, Some(150.0));
        // Item 0: col 0, rows 0..2. Item 1: col 1, rows 0..2. Item 2 backfills col 0, row 2!
        assert_eq!((layout.items[2].col_start, layout.items[2].row_start), (0, 2));
    }

    #[test]
    fn spanning_item_distributes_intrinsic_size_across_auto_tracks() {
        let container = GridContainer::new(vec![TrackSize::Auto, TrackSize::Auto], vec![TrackSize::Auto])
            .with_gaps(20.0, 0.0);
        // Spans both Auto columns with 220px intrinsic width; minus 20px gap = 200px -> 100px each.
        let items = vec![
            GridItem::new(0)
                .with_col(GridPlacement::range(1, 3))
                .with_content_size(220.0, 40.0),
        ];
        let layout = layout_grid(&container, &items, 500.0, None);
        assert!(approx(layout.cols[0].size, 100.0));
        assert!(approx(layout.cols[1].size, 100.0));
        assert!(approx(layout.items[0].width, 220.0));
        assert!(approx(layout.items[0].height, 40.0));
    }
}
