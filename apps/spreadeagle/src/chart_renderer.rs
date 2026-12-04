// SPDX-License-Identifier: GPL-3.0-only
//! Native Spreadsheet Chart Layout & deterministic SVG 1.1 Exporter for Spreadeagle.
//!
//! Provides:
//! - [`ChartSpec`], [`ChartKind`] (`Bar`, `StackedBar`, `Line`, `Scatter`, `Pie`),
//!   [`ChartSeries`], and [`ChartTheme`].
//! - Nice-number axis tick calculation using the 1-2-5 rule ([`nice_num`], [`compute_nice_scale`]).
//! - Auto-scaling X/Y domains resilient to negative values, empty series, constant series,
//!   and non-finite (`NaN` / `±Inf`) data points.
//! - Deterministic legend layout and clean SVG 1.1 export ([`render_chart_svg`]) with
//!   strict XML escaping ([`escape_xml`]) to prevent SVG/XSS injection in titles, labels,
//!   categories, and series names.
#![allow(dead_code)]

use std::f64::consts::PI;
use std::fmt::Write as _;

/// Supported spreadsheet chart kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    Bar,
    StackedBar,
    Line,
    Scatter,
    Pie,
}

/// A single data series in a [`ChartSpec`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    /// Display name shown in the legend.
    pub name: String,
    /// Ordered values used by `Bar`, `StackedBar`, `Line`, `Pie` (and as Y values for `Scatter`
    /// when `points` is `None`).
    pub values: Vec<f64>,
    /// Optional explicit `(x, y)` coordinates for `Scatter` (or numeric-X `Line`) charts.
    pub points: Option<Vec<(f64, f64)>>,
    /// Optional hex/CSS color override (e.g. `"#2563eb"`). Falls back to [`ChartTheme::palette`].
    pub color: Option<String>,
}

impl ChartSeries {
    /// Creates a new series from a name and value slice.
    pub fn new(name: impl Into<String>, values: Vec<f64>) -> Self {
        Self {
            name: name.into(),
            values,
            points: None,
            color: None,
        }
    }

    /// Creates a scatter/XY series from explicit `(x, y)` points.
    pub fn scatter(name: impl Into<String>, points: Vec<(f64, f64)>) -> Self {
        Self {
            name: name.into(),
            values: Vec::new(),
            points: Some(points),
            color: None,
        }
    }

    /// Sets an explicit series color.
    pub fn with_color(mut self, color: impl Into<String>) -> Self {
        self.color = Some(color.into());
        self
    }

    /// Returns `(x, y)` pairs for scatter plotting, using `points` when provided or
    /// `(index, value)` otherwise.
    fn xy_points(&self) -> Vec<(f64, f64)> {
        if let Some(pts) = &self.points {
            pts.iter()
                .copied()
                .filter(|(x, y)| x.is_finite() && y.is_finite())
                .collect()
        } else {
            self.values
                .iter()
                .enumerate()
                .filter(|(_, y)| y.is_finite())
                .map(|(i, y)| (i as f64, *y))
                .collect()
        }
    }
}

/// Visual theme for SVG chart rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartTheme {
    pub background: String,
    pub plot_background: String,
    pub text_color: String,
    pub muted_text_color: String,
    pub axis_color: String,
    pub grid_color: String,
    pub font_family: String,
    pub palette: Vec<String>,
}

impl ChartTheme {
    /// Clean light spreadsheet theme.
    pub fn light() -> Self {
        Self {
            background: "#ffffff".to_string(),
            plot_background: "#f8fafc".to_string(),
            text_color: "#0f172a".to_string(),
            muted_text_color: "#475569".to_string(),
            axis_color: "#334155".to_string(),
            grid_color: "#e2e8f0".to_string(),
            font_family: "sans-serif".to_string(),
            palette: vec![
                "#2563eb".to_string(),
                "#dc2626".to_string(),
                "#16a34a".to_string(),
                "#d97706".to_string(),
                "#7c3aed".to_string(),
                "#0891b2".to_string(),
                "#db2777".to_string(),
                "#4f46e5".to_string(),
            ],
        }
    }

    /// High-contrast dark theme.
    pub fn dark() -> Self {
        Self {
            background: "#0f172a".to_string(),
            plot_background: "#1e293b".to_string(),
            text_color: "#f8fafc".to_string(),
            muted_text_color: "#94a3b8".to_string(),
            axis_color: "#cbd5e1".to_string(),
            grid_color: "#334155".to_string(),
            font_family: "sans-serif".to_string(),
            palette: vec![
                "#60a5fa".to_string(),
                "#f87171".to_string(),
                "#4ade80".to_string(),
                "#fbbf24".to_string(),
                "#a78bfa".to_string(),
                "#22d3ee".to_string(),
                "#f472b6".to_string(),
                "#818cf8".to_string(),
            ],
        }
    }

    fn series_color(&self, index: usize, override_color: Option<&str>) -> String {
        if let Some(c) = override_color {
            if !c.trim().is_empty() {
                return escape_xml(c.trim());
            }
        }
        if self.palette.is_empty() {
            "#2563eb".to_string()
        } else {
            escape_xml(&self.palette[index % self.palette.len()])
        }
    }
}

impl Default for ChartTheme {
    fn default() -> Self {
        Self::light()
    }
}

/// Complete specification of a spreadsheet chart to render as SVG.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSpec {
    pub title: String,
    pub subtitle: Option<String>,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub kind: ChartKind,
    pub categories: Vec<String>,
    pub series: Vec<ChartSeries>,
    pub width: f64,
    pub height: f64,
    pub theme: ChartTheme,
    pub show_legend: bool,
    pub show_grid: bool,
    pub target_ticks: usize,
}

impl ChartSpec {
    /// Creates a new chart specification with sensible defaults (640x400, light theme, legend & grid on).
    pub fn new(kind: ChartKind, title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            x_label: None,
            y_label: None,
            kind,
            categories: Vec::new(),
            series: Vec::new(),
            width: 640.0,
            height: 400.0,
            theme: ChartTheme::default(),
            show_legend: true,
            show_grid: true,
            target_ticks: 5,
        }
    }
}

/// Computed nice axis domain and tick positions.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisScale {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub ticks: Vec<f64>,
}

impl AxisScale {
    /// Maps a data value onto `[out_min, out_max]`.
    pub fn map(&self, val: f64, out_min: f64, out_max: f64) -> f64 {
        let span = self.max - self.min;
        if !span.is_finite() || span.abs() <= f64::EPSILON {
            return (out_min + out_max) * 0.5;
        }
        let t = (val - self.min) / span;
        out_min + t * (out_max - out_min)
    }
}

/// Escapes XML special characters (`&`, `<`, `>`, `"`, `'`) to prevent SVG/XSS injection.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Paul Heckbert's "Nice Numbers" 1-2-5 rule.
///
/// Given a positive `range`, returns a "nice" number approximately equal to `range`
/// of the form `{1, 2, 5} * 10^k` (when `round == true`) or the smallest such number
/// `>= range` (when `round == false`).
pub fn nice_num(range: f64, round: bool) -> f64 {
    if !range.is_finite() || range <= 0.0 {
        return 1.0;
    }
    let exp = range.log10().floor();
    let pow10 = 10_f64.powf(exp);
    let frac = range / pow10;
    let nice_frac = if round {
        if frac < 1.5 {
            1.0
        } else if frac < 3.0 {
            2.0
        } else if frac < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice_frac * pow10
}

/// Computes a nice 1-2-5 axis scale for `[data_min, data_max]`.
///
/// Resilient to non-finite inputs, reversed bounds, constant series, and negative values.
/// When `include_zero` is `true`, `0.0` is guaranteed to lie inside `[min, max]`.
pub fn compute_nice_scale(
    data_min: f64,
    data_max: f64,
    target_ticks: usize,
    include_zero: bool,
) -> AxisScale {
    let target = target_ticks.clamp(2, 20);

    let (mut lo, mut hi) = if !data_min.is_finite() || !data_max.is_finite() {
        (0.0, 1.0)
    } else if data_min <= data_max {
        (data_min, data_max)
    } else {
        (data_max, data_min)
    };

    if include_zero {
        if lo > 0.0 {
            lo = 0.0;
        }
        if hi < 0.0 {
            hi = 0.0;
        }
    }

    // Handle constant series (lo == hi) cleanly.
    if (hi - lo).abs() <= 1e-12 * lo.abs().max(1.0) {
        if lo == 0.0 {
            lo = 0.0;
            hi = 1.0;
        } else if include_zero {
            if lo > 0.0 {
                hi = lo;
                lo = 0.0;
            } else {
                hi = 0.0;
            }
        } else {
            let pad = (lo.abs() * 0.1).max(1.0);
            lo -= pad;
            hi += pad;
        }
    }

    let raw_range = nice_num(hi - lo, false);
    let step = nice_num(raw_range / ((target - 1) as f64), true);
    let nice_min = clean_zero((lo / step).floor() * step);
    let nice_max = clean_zero((hi / step).ceil() * step);

    let mut ticks = Vec::new();
    let count = ((nice_max - nice_min) / step).round().max(1.0) as usize;
    let capped_count = count.min(64);
    for i in 0..=capped_count {
        let v = nice_min + (i as f64) * step;
        let snapped = snap_tick(v, step);
        if snapped <= nice_max + step * 1e-6 {
            ticks.push(snapped);
        }
    }
    if ticks.is_empty() {
        ticks.push(nice_min);
        ticks.push(nice_max);
    }

    AxisScale {
        min: ticks.first().copied().unwrap_or(nice_min),
        max: ticks.last().copied().unwrap_or(nice_max),
        step,
        ticks,
    }
}

fn clean_zero(v: f64) -> f64 {
    if v == 0.0 || v.abs() < 1e-14 {
        0.0
    } else {
        v
    }
}

fn snap_tick(val: f64, step: f64) -> f64 {
    if val.abs() < step * 1e-9 {
        return 0.0;
    }
    // Round to eliminate IEEE-754 accumulation artifacts like 0.30000000000000004.
    let decimals = if step >= 1.0 {
        0
    } else {
        (-step.log10().floor()).clamp(0.0, 10.0) as i32
    };
    let factor = 10_f64.powi(decimals + 2);
    clean_zero((val * factor).round() / factor)
}

/// Formats an SVG coordinate deterministically to 2 decimal places without `-0.00`.
fn fmt_coord(v: f64) -> String {
    let safe = if v.is_finite() { v } else { 0.0 };
    let rounded = (safe * 100.0).round() / 100.0;
    let clean = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{clean:.2}")
}

/// Formats a numeric axis tick label compactly and deterministically.
pub fn format_tick(val: f64) -> String {
    if !val.is_finite() {
        return "0".to_string();
    }
    let v = clean_zero(val);
    if v == 0.0 {
        return "0".to_string();
    }
    let abs = v.abs();
    if abs >= 1e6 || abs < 1e-4 {
        return format!("{v:.2e}");
    }
    let rounded_int = v.round();
    if (v - rounded_int).abs() < 1e-9 {
        return format!("{rounded_int:.0}");
    }
    let s = format!("{v:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Deterministic legend entry layout item.
#[derive(Clone, Debug, PartialEq)]
struct LegendItem {
    label: String,
    color: String,
    x: f64,
    y: f64,
    width: f64,
}

/// Lays out legend items into wrapped horizontal rows starting at `start_y`.
/// Returns `(items, total_legend_height)`.
fn layout_legend(entries: &[(String, String)], total_width: f64, margin_x: f64) -> (Vec<LegendItem>, f64) {
    if entries.is_empty() {
        return (Vec::new(), 0.0);
    }
    let max_row_w = (total_width - 2.0 * margin_x).max(80.0);
    let row_height = 20.0;
    let swatch_and_gap = 20.0;
    let item_gap = 14.0;

    let mut rows: Vec<Vec<(String, String, f64)>> = vec![Vec::new()];
    let mut row_widths: Vec<f64> = vec![0.0];

    for (label, color) in entries {
        let est_text_w = (label.chars().count().min(32) as f64) * 6.8;
        let item_w = swatch_and_gap + est_text_w;
        let cur_w = *row_widths.last().unwrap();
        let next_w = if cur_w == 0.0 { item_w } else { cur_w + item_gap + item_w };
        if cur_w > 0.0 && next_w > max_row_w {
            rows.push(vec![(label.clone(), color.clone(), item_w)]);
            row_widths.push(item_w);
        } else {
            rows.last_mut().unwrap().push((label.clone(), color.clone(), item_w));
            *row_widths.last_mut().unwrap() = next_w;
        }
    }

    let mut items = Vec::with_capacity(entries.len());
    for (r_idx, row) in rows.iter().enumerate() {
        let rw = row_widths[r_idx];
        let mut cursor_x = ((total_width - rw) * 0.5).max(margin_x);
        let y = (r_idx as f64) * row_height;
        for (label, color, w) in row {
            items.push(LegendItem {
                label: label.clone(),
                color: color.clone(),
                x: cursor_x,
                y,
                width: *w,
            });
            cursor_x += w + item_gap;
        }
    }

    let total_h = (rows.len() as f64) * row_height + 6.0;
    (items, total_h)
}

#[derive(Clone, Copy, Debug)]
struct PlotRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl PlotRect {
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
}

/// Renders a [`ChartSpec`] into a self-contained, deterministic SVG 1.1 document string.
pub fn render_chart_svg(spec: &ChartSpec) -> String {
    let width = if spec.width.is_finite() {
        spec.width.clamp(160.0, 4096.0)
    } else {
        640.0
    };
    let height = if spec.height.is_finite() {
        spec.height.clamp(120.0, 4096.0)
    } else {
        400.0
    };

    let theme = &spec.theme;
    let bg = escape_xml(&theme.background);
    let plot_bg = escape_xml(&theme.plot_background);
    let text_col = escape_xml(&theme.text_color);
    let muted_col = escape_xml(&theme.muted_text_color);
    let axis_col = escape_xml(&theme.axis_color);
    let grid_col = escape_xml(&theme.grid_color);
    let font_fam = escape_xml(&theme.font_family);

    // Prepare legend entries (for Pie: one entry per slice; for others: one entry per series).
    let legend_entries: Vec<(String, String)> = if spec.show_legend {
        match spec.kind {
            ChartKind::Pie => {
                let slices = collect_pie_slices(spec);
                slices
                    .iter()
                    .enumerate()
                    .map(|(i, (label, _))| (label.clone(), theme.series_color(i, None)))
                    .collect()
            }
            _ => spec
                .series
                .iter()
                .enumerate()
                .map(|(i, s)| (s.name.clone(), theme.series_color(i, s.color.as_deref())))
                .collect(),
        }
    } else {
        Vec::new()
    };

    let (legend_items, legend_h) = layout_legend(&legend_entries, width, 16.0);

    // Compute margins deterministically.
    let has_title = !spec.title.trim().is_empty();
    let has_subtitle = spec.subtitle.as_deref().is_some_and(|s| !s.trim().is_empty());
    let top_margin = 16.0
        + if has_title { 24.0 } else { 0.0 }
        + if has_subtitle { 18.0 } else { 0.0 };
    let has_x_label = spec.x_label.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_y_label = spec.y_label.as_deref().is_some_and(|s| !s.trim().is_empty());

    let bottom_margin = match spec.kind {
        ChartKind::Pie => 16.0 + legend_h,
        _ => 34.0 + if has_x_label { 18.0 } else { 0.0 } + legend_h,
    };
    let left_margin = match spec.kind {
        ChartKind::Pie => 20.0,
        _ => 58.0 + if has_y_label { 16.0 } else { 0.0 },
    };
    let right_margin = 20.0;

    let plot = PlotRect {
        x: left_margin,
        y: top_margin,
        w: (width - left_margin - right_margin).max(40.0),
        h: (height - top_margin - bottom_margin).max(40.0),
    };

    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.1" width="{w}" height="{h}" viewBox="0 0 {w} {h}">"#,
        w = fmt_coord(width),
        h = fmt_coord(height),
    );
    let _ = writeln!(
        svg,
        r#"  <rect x="0" y="0" width="{w}" height="{h}" fill="{bg}" />"#,
        w = fmt_coord(width),
        h = fmt_coord(height),
    );

    // Title & subtitle.
    let mut header_y = 28.0;
    if has_title {
        let _ = writeln!(
            svg,
            r#"  <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="16" font-weight="bold" fill="{text_col}">{t}</text>"#,
            x = fmt_coord(width * 0.5),
            y = fmt_coord(header_y),
            t = escape_xml(&spec.title),
        );
        header_y += 18.0;
    }
    if let Some(sub) = spec.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = writeln!(
            svg,
            r#"  <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="12" fill="{muted_col}">{t}</text>"#,
            x = fmt_coord(width * 0.5),
            y = fmt_coord(header_y),
            t = escape_xml(sub),
        );
    }

    // Dispatch by chart kind.
    match spec.kind {
        ChartKind::Bar => render_bar_chart(&mut svg, spec, plot, &plot_bg, &grid_col, &axis_col, &muted_col, &font_fam, false),
        ChartKind::StackedBar => render_bar_chart(&mut svg, spec, plot, &plot_bg, &grid_col, &axis_col, &muted_col, &font_fam, true),
        ChartKind::Line => render_line_chart(&mut svg, spec, plot, &plot_bg, &grid_col, &axis_col, &muted_col, &font_fam),
        ChartKind::Scatter => render_scatter_chart(&mut svg, spec, plot, &plot_bg, &grid_col, &axis_col, &muted_col, &font_fam),
        ChartKind::Pie => render_pie_chart(&mut svg, spec, plot, &text_col, &muted_col, &font_fam),
    }

    // Axis titles (non-pie).
    if spec.kind != ChartKind::Pie {
        if let Some(xl) = spec.x_label.as_deref().filter(|s| !s.trim().is_empty()) {
            let y_pos = plot.bottom() + 34.0;
            let _ = writeln!(
                svg,
                r#"  <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="12" fill="{text_col}">{t}</text>"#,
                x = fmt_coord(plot.x + plot.w * 0.5),
                y = fmt_coord(y_pos),
                t = escape_xml(xl),
            );
        }
        if let Some(yl) = spec.y_label.as_deref().filter(|s| !s.trim().is_empty()) {
            let cx = 16.0;
            let cy = plot.y + plot.h * 0.5;
            let _ = writeln!(
                svg,
                r#"  <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="12" fill="{text_col}" transform="rotate(-90 {x} {y})">{t}</text>"#,
                x = fmt_coord(cx),
                y = fmt_coord(cy),
                t = escape_xml(yl),
            );
        }
    }

    // Legend strip at bottom.
    if !legend_items.is_empty() {
        let legend_top = height - legend_h - 4.0;
        let _ = writeln!(svg, r#"  <g class="legend">"#);
        for item in &legend_items {
            let sy = legend_top + item.y;
            let _ = writeln!(
                svg,
                r#"    <rect x="{x}" y="{y}" width="12" height="12" rx="2" fill="{col}" />"#,
                x = fmt_coord(item.x),
                y = fmt_coord(sy),
                col = item.color,
            );
            let _ = writeln!(
                svg,
                r#"    <text x="{x}" y="{y}" font-family="{font_fam}" font-size="11" fill="{text_col}">{lbl}</text>"#,
                x = fmt_coord(item.x + 16.0),
                y = fmt_coord(sy + 10.0),
                lbl = escape_xml(&item.label),
            );
        }
        let _ = writeln!(svg, "  </g>");
    }

    svg.push_str("</svg>\n");
    svg
}

fn draw_empty_placeholder(svg: &mut String, plot: PlotRect, muted_col: &str, font_fam: &str) {
    let _ = writeln!(
        svg,
        r#"  <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="13" fill="{muted_col}">No data</text>"#,
        x = fmt_coord(plot.x + plot.w * 0.5),
        y = fmt_coord(plot.y + plot.h * 0.5),
    );
}

fn draw_plot_frame_and_y_axis(
    svg: &mut String,
    plot: PlotRect,
    y_scale: &AxisScale,
    show_grid: bool,
    plot_bg: &str,
    grid_col: &str,
    axis_col: &str,
    muted_col: &str,
    font_fam: &str,
) {
    let _ = writeln!(
        svg,
        r#"  <rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{plot_bg}" />"#,
        x = fmt_coord(plot.x),
        y = fmt_coord(plot.y),
        w = fmt_coord(plot.w),
        h = fmt_coord(plot.h),
    );

    // Horizontal grid lines and Y-axis tick labels.
    let _ = writeln!(svg, r#"  <g class="y-axis">"#);
    for &tick in &y_scale.ticks {
        let py = y_scale.map(tick, plot.bottom(), plot.y);
        if show_grid {
            let _ = writeln!(
                svg,
                r#"    <line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="{grid_col}" stroke-width="1" />"#,
                x1 = fmt_coord(plot.x),
                x2 = fmt_coord(plot.right()),
                y = fmt_coord(py),
            );
        }
        let _ = writeln!(
            svg,
            r#"    <line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="{axis_col}" stroke-width="1" />"#,
            x1 = fmt_coord(plot.x - 4.0),
            x2 = fmt_coord(plot.x),
            y = fmt_coord(py),
        );
        let _ = writeln!(
            svg,
            r#"    <text x="{x}" y="{y}" text-anchor="end" font-family="{font_fam}" font-size="11" fill="{muted_col}">{lbl}</text>"#,
            x = fmt_coord(plot.x - 8.0),
            y = fmt_coord(py + 4.0),
            lbl = escape_xml(&format_tick(tick)),
        );
    }
    // Y-axis spine and X-axis spine.
    let _ = writeln!(
        svg,
        r#"    <line x1="{x}" y1="{y1}" x2="{x}" y2="{y2}" stroke="{axis_col}" stroke-width="1.2" />"#,
        x = fmt_coord(plot.x),
        y1 = fmt_coord(plot.y),
        y2 = fmt_coord(plot.bottom()),
    );
    let _ = writeln!(
        svg,
        r#"    <line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="{axis_col}" stroke-width="1.2" />"#,
        x1 = fmt_coord(plot.x),
        x2 = fmt_coord(plot.right()),
        y = fmt_coord(plot.bottom()),
    );
    let _ = writeln!(svg, "  </g>");
}

fn category_count(spec: &ChartSpec) -> usize {
    let max_series = spec.series.iter().map(|s| s.values.len()).max().unwrap_or(0);
    spec.categories.len().max(max_series)
}

fn category_label(spec: &ChartSpec, index: usize) -> String {
    spec.categories
        .get(index)
        .cloned()
        .unwrap_or_else(|| format!("{}", index + 1))
}

#[allow(clippy::too_many_arguments)]
fn render_bar_chart(
    svg: &mut String,
    spec: &ChartSpec,
    plot: PlotRect,
    plot_bg: &str,
    grid_col: &str,
    axis_col: &str,
    muted_col: &str,
    font_fam: &str,
    stacked: bool,
) {
    let n_cats = category_count(spec);
    let mut d_min = f64::INFINITY;
    let mut d_max = f64::NEG_INFINITY;

    if stacked {
        for c in 0..n_cats {
            let mut pos_sum = 0.0_f64;
            let mut neg_sum = 0.0_f64;
            let mut any = false;
            for s in &spec.series {
                if let Some(&v) = s.values.get(c) {
                    if v.is_finite() {
                        any = true;
                        if v >= 0.0 {
                            pos_sum += v;
                        } else {
                            neg_sum += v;
                        }
                    }
                }
            }
            if any {
                d_min = d_min.min(neg_sum);
                d_max = d_max.max(pos_sum);
            }
        }
    } else {
        for s in &spec.series {
            for &v in &s.values {
                if v.is_finite() {
                    d_min = d_min.min(v);
                    d_max = d_max.max(v);
                }
            }
        }
    }

    if n_cats == 0 || !d_min.is_finite() || !d_max.is_finite() {
        let fallback_scale = compute_nice_scale(0.0, 1.0, spec.target_ticks, true);
        draw_plot_frame_and_y_axis(svg, plot, &fallback_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);
        draw_empty_placeholder(svg, plot, muted_col, font_fam);
        return;
    }

    let y_scale = compute_nice_scale(d_min, d_max, spec.target_ticks, true);
    draw_plot_frame_and_y_axis(svg, plot, &y_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);

    let zero_y = y_scale.map(0.0, plot.bottom(), plot.y);
    // Draw zero baseline if strictly inside plot area.
    if zero_y > plot.y + 0.5 && zero_y < plot.bottom() - 0.5 {
        let _ = writeln!(
            svg,
            r#"  <line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="{axis_col}" stroke-width="1" stroke-dasharray="3,2" />"#,
            x1 = fmt_coord(plot.x),
            x2 = fmt_coord(plot.right()),
            y = fmt_coord(zero_y),
        );
    }

    let group_w = plot.w / (n_cats as f64);
    let group_pad = (group_w * 0.16).clamp(2.0, 16.0);
    let inner_w = (group_w - 2.0 * group_pad).max(2.0);
    let n_series = spec.series.len().max(1);

    let _ = writeln!(svg, r#"  <g class="bars">"#);
    for c in 0..n_cats {
        let gx = plot.x + (c as f64) * group_w + group_pad;
        if stacked {
            let mut pos_acc = 0.0_f64;
            let mut neg_acc = 0.0_f64;
            for (s_idx, s) in spec.series.iter().enumerate() {
                let Some(&v) = s.values.get(c) else { continue };
                if !v.is_finite() || v == 0.0 {
                    continue;
                }
                let col = spec.theme.series_color(s_idx, s.color.as_deref());
                let (v0, v1) = if v >= 0.0 {
                    let start = pos_acc;
                    pos_acc += v;
                    (start, pos_acc)
                } else {
                    let start = neg_acc;
                    neg_acc += v;
                    (neg_acc, start)
                };
                let y_top = y_scale.map(v1, plot.bottom(), plot.y);
                let y_bot = y_scale.map(v0, plot.bottom(), plot.y);
                let bar_h = (y_bot - y_top).abs();
                let _ = writeln!(
                    svg,
                    r#"    <rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{col}" />"#,
                    x = fmt_coord(gx),
                    y = fmt_coord(y_top.min(y_bot)),
                    w = fmt_coord(inner_w),
                    h = fmt_coord(bar_h),
                );
            }
        } else {
            let bar_gap = if n_series > 1 { 2.0 } else { 0.0 };
            let bar_w = ((inner_w - bar_gap * ((n_series - 1) as f64)) / (n_series as f64)).max(1.5);
            for (s_idx, s) in spec.series.iter().enumerate() {
                let Some(&v) = s.values.get(c) else { continue };
                if !v.is_finite() {
                    continue;
                }
                let col = spec.theme.series_color(s_idx, s.color.as_deref());
                let bx = gx + (s_idx as f64) * (bar_w + bar_gap);
                let vy = y_scale.map(v, plot.bottom(), plot.y);
                let y_top = vy.min(zero_y);
                let bar_h = (vy - zero_y).abs();
                let _ = writeln!(
                    svg,
                    r#"    <rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{col}" />"#,
                    x = fmt_coord(bx),
                    y = fmt_coord(y_top),
                    w = fmt_coord(bar_w),
                    h = fmt_coord(bar_h),
                );
            }
        }
    }
    let _ = writeln!(svg, "  </g>");

    // X-axis category labels.
    let _ = writeln!(svg, r#"  <g class="x-axis">"#);
    for c in 0..n_cats {
        let cx = plot.x + ((c as f64) + 0.5) * group_w;
        let lbl = category_label(spec, c);
        let _ = writeln!(
            svg,
            r#"    <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="11" fill="{muted_col}">{lbl}</text>"#,
            x = fmt_coord(cx),
            y = fmt_coord(plot.bottom() + 16.0),
            lbl = escape_xml(&lbl),
        );
    }
    let _ = writeln!(svg, "  </g>");
}

#[allow(clippy::too_many_arguments)]
fn render_line_chart(
    svg: &mut String,
    spec: &ChartSpec,
    plot: PlotRect,
    plot_bg: &str,
    grid_col: &str,
    axis_col: &str,
    muted_col: &str,
    font_fam: &str,
) {
    let n_cats = category_count(spec);
    let mut d_min = f64::INFINITY;
    let mut d_max = f64::NEG_INFINITY;
    for s in &spec.series {
        for &v in &s.values {
            if v.is_finite() {
                d_min = d_min.min(v);
                d_max = d_max.max(v);
            }
        }
    }

    if n_cats == 0 || !d_min.is_finite() || !d_max.is_finite() {
        let fallback_scale = compute_nice_scale(0.0, 1.0, spec.target_ticks, false);
        draw_plot_frame_and_y_axis(svg, plot, &fallback_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);
        draw_empty_placeholder(svg, plot, muted_col, font_fam);
        return;
    }

    let y_scale = compute_nice_scale(d_min, d_max, spec.target_ticks, false);
    draw_plot_frame_and_y_axis(svg, plot, &y_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);

    let x_for_idx = |i: usize| -> f64 {
        if n_cats <= 1 {
            plot.x + plot.w * 0.5
        } else {
            plot.x + (i as f64) * plot.w / ((n_cats - 1) as f64)
        }
    };

    let _ = writeln!(svg, r#"  <g class="lines">"#);
    for (s_idx, s) in spec.series.iter().enumerate() {
        let col = spec.theme.series_color(s_idx, s.color.as_deref());
        // Split polyline cleanly across NaN / Inf gaps.
        let mut path_d = String::new();
        let mut in_seg = false;
        let mut markers = Vec::new();
        for (i, &v) in s.values.iter().enumerate() {
            if v.is_finite() {
                let px = x_for_idx(i);
                let py = y_scale.map(v, plot.bottom(), plot.y);
                if !in_seg {
                    let _ = write!(path_d, "M {} {} ", fmt_coord(px), fmt_coord(py));
                    in_seg = true;
                } else {
                    let _ = write!(path_d, "L {} {} ", fmt_coord(px), fmt_coord(py));
                }
                markers.push((px, py));
            } else {
                in_seg = false;
            }
        }
        let trimmed = path_d.trim();
        if !trimmed.is_empty() {
            let _ = writeln!(
                svg,
                r#"    <path d="{trimmed}" fill="none" stroke="{col}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" />"#,
            );
        }
        for (px, py) in markers {
            let _ = writeln!(
                svg,
                r#"    <circle cx="{x}" cy="{y}" r="3.5" fill="{col}" />"#,
                x = fmt_coord(px),
                y = fmt_coord(py),
            );
        }
    }
    let _ = writeln!(svg, "  </g>");

    // X-axis category labels.
    let _ = writeln!(svg, r#"  <g class="x-axis">"#);
    for c in 0..n_cats {
        let cx = x_for_idx(c);
        let lbl = category_label(spec, c);
        let _ = writeln!(
            svg,
            r#"    <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="11" fill="{muted_col}">{lbl}</text>"#,
            x = fmt_coord(cx),
            y = fmt_coord(plot.bottom() + 16.0),
            lbl = escape_xml(&lbl),
        );
    }
    let _ = writeln!(svg, "  </g>");
}

#[allow(clippy::too_many_arguments)]
fn render_scatter_chart(
    svg: &mut String,
    spec: &ChartSpec,
    plot: PlotRect,
    plot_bg: &str,
    grid_col: &str,
    axis_col: &str,
    muted_col: &str,
    font_fam: &str,
) {
    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;

    let series_pts: Vec<Vec<(f64, f64)>> = spec.series.iter().map(|s| s.xy_points()).collect();
    for pts in &series_pts {
        for &(x, y) in pts {
            x_min = x_min.min(x);
            x_max = x_max.max(x);
            y_min = y_min.min(y);
            y_max = y_max.max(y);
        }
    }

    if !x_min.is_finite() || !y_min.is_finite() {
        let fallback_scale = compute_nice_scale(0.0, 1.0, spec.target_ticks, false);
        draw_plot_frame_and_y_axis(svg, plot, &fallback_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);
        draw_empty_placeholder(svg, plot, muted_col, font_fam);
        return;
    }

    let x_scale = compute_nice_scale(x_min, x_max, spec.target_ticks, false);
    let y_scale = compute_nice_scale(y_min, y_max, spec.target_ticks, false);
    draw_plot_frame_and_y_axis(svg, plot, &y_scale, spec.show_grid, plot_bg, grid_col, axis_col, muted_col, font_fam);

    // Vertical grid lines & numeric X-axis ticks.
    let _ = writeln!(svg, r#"  <g class="x-axis">"#);
    for &tick in &x_scale.ticks {
        let px = x_scale.map(tick, plot.x, plot.right());
        if spec.show_grid {
            let _ = writeln!(
                svg,
                r#"    <line x1="{x}" y1="{y1}" x2="{x}" y2="{y2}" stroke="{grid_col}" stroke-width="1" />"#,
                x = fmt_coord(px),
                y1 = fmt_coord(plot.y),
                y2 = fmt_coord(plot.bottom()),
            );
        }
        let _ = writeln!(
            svg,
            r#"    <line x1="{x}" y1="{y1}" x2="{x}" y2="{y2}" stroke="{axis_col}" stroke-width="1" />"#,
            x = fmt_coord(px),
            y1 = fmt_coord(plot.bottom()),
            y2 = fmt_coord(plot.bottom() + 4.0),
        );
        let _ = writeln!(
            svg,
            r#"    <text x="{x}" y="{y}" text-anchor="middle" font-family="{font_fam}" font-size="11" fill="{muted_col}">{lbl}</text>"#,
            x = fmt_coord(px),
            y = fmt_coord(plot.bottom() + 16.0),
            lbl = escape_xml(&format_tick(tick)),
        );
    }
    let _ = writeln!(svg, "  </g>");

    // Scatter points.
    let _ = writeln!(svg, r#"  <g class="scatter-points">"#);
    for (s_idx, (s, pts)) in spec.series.iter().zip(series_pts.iter()).enumerate() {
        let col = spec.theme.series_color(s_idx, s.color.as_deref());
        for &(x, y) in pts {
            let px = x_scale.map(x, plot.x, plot.right());
            let py = y_scale.map(y, plot.bottom(), plot.y);
            let _ = writeln!(
                svg,
                r#"    <circle cx="{x}" cy="{y}" r="4.0" fill="{col}" fill-opacity="0.85" />"#,
                x = fmt_coord(px),
                y = fmt_coord(py),
            );
        }
    }
    let _ = writeln!(svg, "  </g>");
}

fn collect_pie_slices(spec: &ChartSpec) -> Vec<(String, f64)> {
    let Some(first) = spec.series.first() else {
        return Vec::new();
    };
    first
        .values
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| {
            if v.is_finite() && v > 0.0 {
                Some((category_label(spec, i), v))
            } else {
                None
            }
        })
        .collect()
}

fn render_pie_chart(
    svg: &mut String,
    spec: &ChartSpec,
    plot: PlotRect,
    text_col: &str,
    muted_col: &str,
    font_fam: &str,
) {
    let slices = collect_pie_slices(spec);
    let total: f64 = slices.iter().map(|(_, v)| *v).sum();
    if slices.is_empty() || !total.is_finite() || total <= 0.0 {
        draw_empty_placeholder(svg, plot, muted_col, font_fam);
        return;
    }

    let cx = plot.x + plot.w * 0.5;
    let cy = plot.y + plot.h * 0.5;
    let radius = (plot.w.min(plot.h) * 0.44).max(16.0);
    let stroke_bg = escape_xml(&spec.theme.background);

    let _ = writeln!(svg, r#"  <g class="pie-slices">"#);
    if slices.len() == 1 {
        let col = spec.theme.series_color(0, None);
        let _ = writeln!(
            svg,
            r#"    <circle cx="{cx}" cy="{cy}" r="{r}" fill="{col}" stroke="{stroke_bg}" stroke-width="1.5" />"#,
            cx = fmt_coord(cx),
            cy = fmt_coord(cy),
            r = fmt_coord(radius),
        );
        let _ = writeln!(
            svg,
            r#"    <text x="{cx}" y="{cy}" text-anchor="middle" font-family="{font_fam}" font-size="12" font-weight="bold" fill="{text_col}">100%</text>"#,
            cx = fmt_coord(cx),
            cy = fmt_coord(cy + 4.0),
        );
    } else {
        let mut angle = -PI * 0.5; // Start at 12 o'clock.
        for (i, (_, val)) in slices.iter().enumerate() {
            let frac = val / total;
            let sweep = frac * 2.0 * PI;
            let end_angle = angle + sweep;
            let x0 = cx + radius * angle.cos();
            let y0 = cy + radius * angle.sin();
            let x1 = cx + radius * end_angle.cos();
            let y1 = cy + radius * end_angle.sin();
            let large_arc = if sweep > PI { 1 } else { 0 };
            let col = spec.theme.series_color(i, None);

            let _ = writeln!(
                svg,
                r#"    <path d="M {cx} {cy} L {x0} {y0} A {r} {r} 0 {large_arc} 1 {x1} {y1} Z" fill="{col}" stroke="{stroke_bg}" stroke-width="1.5" />"#,
                cx = fmt_coord(cx),
                cy = fmt_coord(cy),
                x0 = fmt_coord(x0),
                y0 = fmt_coord(y0),
                r = fmt_coord(radius),
                x1 = fmt_coord(x1),
                y1 = fmt_coord(y1),
            );

            // Percentage label for slices >= 5%.
            if frac >= 0.05 {
                let mid = angle + sweep * 0.5;
                let lx = cx + radius * 0.65 * mid.cos();
                let ly = cy + radius * 0.65 * mid.sin() + 4.0;
                let pct = (frac * 100.0).round() as u32;
                let _ = writeln!(
                    svg,
                    r#"    <text x="{lx}" y="{ly}" text-anchor="middle" font-family="{font_fam}" font-size="11" fill="{text_col}">{pct}%</text>"#,
                    lx = fmt_coord(lx),
                    ly = fmt_coord(ly),
                );
            }

            angle = end_angle;
        }
    }
    let _ = writeln!(svg, "  </g>");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_svg_envelope(svg: &str) {
        assert!(
            svg.starts_with(r#"<svg xmlns="http://www.w3.org/2000/svg" version="1.1""#),
            "SVG must start with SVG 1.1 header"
        );
        assert!(svg.trim_end().ends_with("</svg>"), "SVG must end with </svg>");
        assert!(!svg.contains("NaN"), "SVG must never contain NaN:\n{svg}");
        assert!(!svg.contains("inf"), "SVG must never contain inf:\n{svg}");
    }

    #[test]
    fn nice_num_follows_1_2_5_rule() {
        assert_eq!(nice_num(1.0, false), 1.0);
        assert_eq!(nice_num(1.4, false), 2.0);
        assert_eq!(nice_num(3.7, false), 5.0);
        assert_eq!(nice_num(7.2, false), 10.0);
        assert_eq!(nice_num(12.0, true), 10.0);
        assert_eq!(nice_num(23.0, true), 20.0);
        assert_eq!(nice_num(48.0, true), 50.0);
        assert_eq!(nice_num(82.0, true), 100.0);
        assert_eq!(nice_num(f64::NAN, true), 1.0);
        assert_eq!(nice_num(-5.0, false), 1.0);
    }

    #[test]
    fn compute_nice_scale_handles_standard_negative_and_constant_domains() {
        let s = compute_nice_scale(3.0, 97.0, 5, true);
        assert_eq!(s.min, 0.0);
        assert!(s.max >= 97.0);
        assert!(s.step == 20.0 || s.step == 25.0 || s.step == 50.0 || s.step == 10.0);
        assert!(s.ticks.len() >= 3);

        // Negative values.
        let neg = compute_nice_scale(-42.0, 18.0, 5, true);
        assert!(neg.min <= -42.0);
        assert!(neg.max >= 18.0);
        assert!(neg.ticks.contains(&0.0));

        // Constant series (all equal to 50.0).
        let constant = compute_nice_scale(50.0, 50.0, 5, false);
        assert!(constant.min < 50.0 && constant.max > 50.0);
        assert!(constant.ticks.len() >= 2);

        // Non-finite fallback.
        let bad = compute_nice_scale(f64::NAN, f64::INFINITY, 5, true);
        assert_eq!(bad.min, 0.0);
        assert_eq!(bad.max, 1.0);
    }

    #[test]
    fn renders_all_five_chart_kinds_deterministically() {
        let kinds = [
            ChartKind::Bar,
            ChartKind::StackedBar,
            ChartKind::Line,
            ChartKind::Scatter,
            ChartKind::Pie,
        ];

        for kind in kinds {
            let mut spec = ChartSpec::new(kind, format!("Quarterly {kind:?}"));
            spec.subtitle = Some("FY 2026".to_string());
            spec.x_label = Some("Quarter".to_string());
            spec.y_label = Some("USD".to_string());
            spec.categories = vec!["Q1".into(), "Q2".into(), "Q3".into(), "Q4".into()];
            spec.series = match kind {
                ChartKind::Scatter => vec![
                    ChartSeries::scatter("Alpha", vec![(1.0, 2.5), (2.5, 4.0), (4.0, 3.2)]),
                    ChartSeries::scatter("Beta", vec![(1.2, -1.0), (3.1, 2.2)]),
                ],
                _ => vec![
                    ChartSeries::new("Revenue", vec![120.0, 150.0, 180.0, 210.0]),
                    ChartSeries::new("Cost", vec![80.0, 95.0, 110.0, 130.0]),
                ],
            };

            let svg1 = render_chart_svg(&spec);
            let svg2 = render_chart_svg(&spec);
            assert_eq!(svg1, svg2, "SVG export must be byte-for-byte deterministic for {kind:?}");
            assert_valid_svg_envelope(&svg1);
            assert!(svg1.contains(r#"class="legend""#));

            match kind {
                ChartKind::Bar | ChartKind::StackedBar => assert!(svg1.contains(r#"class="bars""#)),
                ChartKind::Line => {
                    assert!(svg1.contains(r#"class="lines""#));
                    assert!(svg1.contains("<path d=\"M "));
                }
                ChartKind::Scatter => assert!(svg1.contains(r#"class="scatter-points""#)),
                ChartKind::Pie => {
                    assert!(svg1.contains(r#"class="pie-slices""#));
                    assert!(svg1.contains("<path d=\"M "));
                }
            }
        }
    }

    #[test]
    fn xml_escaping_prevents_svg_xss_injection() {
        let payload = r#"<script>alert("xss")</script> & 'quoted'"#;
        let mut spec = ChartSpec::new(ChartKind::Bar, payload);
        spec.subtitle = Some(payload.to_string());
        spec.x_label = Some("<img src=x onerror=alert(1)>".to_string());
        spec.y_label = Some("A & B > C".to_string());
        spec.categories = vec![r#"Cat<"1">"#.into()];
        spec.series = vec![ChartSeries::new(r#"Ser&'2'"#, vec![42.0])];

        let svg = render_chart_svg(&spec);
        assert_valid_svg_envelope(&svg);
        assert!(!svg.contains("<script>"), "raw <script> tag must be escaped");
        assert!(!svg.contains("<img "), "raw <img> tag must be escaped");
        assert!(svg.contains("&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt; &amp; &apos;quoted&apos;"));
        assert!(svg.contains("Cat&lt;&quot;1&quot;&gt;"));
        assert!(svg.contains("Ser&amp;&apos;2&apos;"));
    }

    #[test]
    fn resilient_to_empty_negative_constant_and_nan_inf_inputs() {
        // 1. Empty series across all chart kinds.
        for kind in [
            ChartKind::Bar,
            ChartKind::StackedBar,
            ChartKind::Line,
            ChartKind::Scatter,
            ChartKind::Pie,
        ] {
            let spec = ChartSpec::new(kind, "Empty");
            let svg = render_chart_svg(&spec);
            assert_valid_svg_envelope(&svg);
            assert!(svg.contains("No data"));
        }

        // 2. All-NaN / Inf series.
        let mut nan_spec = ChartSpec::new(ChartKind::Line, "Non-finite");
        nan_spec.series = vec![ChartSeries::new(
            "Broken",
            vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        )];
        let nan_svg = render_chart_svg(&nan_spec);
        assert_valid_svg_envelope(&nan_svg);
        assert!(nan_svg.contains("No data"));

        // 3. Mixed negative, NaN, Inf in StackedBar and Line.
        let mut neg_stack = ChartSpec::new(ChartKind::StackedBar, "Profit & Loss");
        neg_stack.categories = vec!["Jan".into(), "Feb".into(), "Mar".into()];
        neg_stack.series = vec![
            ChartSeries::new("Gain", vec![100.0, f64::NAN, 50.0]),
            ChartSeries::new("Loss", vec![-40.0, -75.0, f64::NEG_INFINITY]),
        ];
        let stack_svg = render_chart_svg(&neg_stack);
        assert_valid_svg_envelope(&stack_svg);
        assert!(stack_svg.contains(r#"stroke-dasharray="3,2""#), "zero baseline expected for mixed sign");

        // 4. Single-slice Pie (100%) and dark theme.
        let mut single_pie = ChartSpec::new(ChartKind::Pie, "Monopoly");
        single_pie.theme = ChartTheme::dark();
        single_pie.categories = vec!["Only".into(), "Neg".into(), "Nan".into()];
        single_pie.series = vec![ChartSeries::new("Share", vec![10.0, -5.0, f64::NAN])];
        let pie_svg = render_chart_svg(&single_pie);
        assert_valid_svg_envelope(&pie_svg);
        assert!(pie_svg.contains("100%"));
    }
}
