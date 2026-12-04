// SPDX-License-Identifier: GPL-3.0-only
//! Reusable [`ChartWidget`] data & layout model supporting `Line`, `Area`,
//! `Bar`, and `Sparkline` series, auto-scaling nice axis ticks, multi-series
//! legends, hover crosshair hit-testing (`nearest_point`), and normalized +
//! screen-space polyline/rect geometry output.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::geom::{Point, Rect};
use crate::theme::Color;

/// Visual representation for a [`ChartSeries`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesKind {
    Line,
    Area,
    Bar,
    Sparkline,
}

/// One 2D data point in domain coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DataPoint {
    pub x: f64,
    pub y: f64,
}

impl DataPoint {
    /// Creates a new domain data point.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Returns `true` if both coordinates are finite numbers.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// One plotted data series inside a [`ChartWidget`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    pub id: String,
    pub label: String,
    pub kind: SeriesKind,
    pub color: Color,
    pub points: Vec<DataPoint>,
    pub visible: bool,
    pub stroke_width: f32,
}

impl ChartSeries {
    /// Creates a visible series with default stroke width `2.0`.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        kind: SeriesKind,
        color: Color,
        points: Vec<DataPoint>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind,
            color,
            points,
            visible: true,
            stroke_width: 2.0,
        }
    }
}

/// Closed domain interval `[min, max]` for an axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisBounds {
    pub min: f64,
    pub max: f64,
}

impl AxisBounds {
    /// Creates axis bounds ensuring `min <= max`.
    pub fn new(a: f64, b: f64) -> Self {
        if a <= b {
            Self { min: a, max: b }
        } else {
            Self { min: b, max: a }
        }
    }

    /// Domain span `max - min`.
    pub fn span(self) -> f64 {
        self.max - self.min
    }

    /// Maps `value` into `[0.0, 1.0]` (clamped only if degenerate span).
    pub fn normalize(self, value: f64) -> f32 {
        let span = self.span();
        if span <= 0.0 || !span.is_finite() {
            return 0.5;
        }
        ((value - self.min) / span) as f32
    }
}

/// One tick mark along an axis.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisTick {
    pub value: f64,
    /// Normalized position along the axis in `[0.0, 1.0]`.
    pub normalized: f32,
    /// Screen-space X (for horizontal axis) or Y (for vertical axis).
    pub screen_pos: f32,
    pub label: String,
}

/// Placement of the multi-series legend relative to the plot area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LegendPosition {
    #[default]
    Top,
    Bottom,
    Right,
    Hidden,
}

/// One entry in [`LegendLayout`].
#[derive(Clone, Debug, PartialEq)]
pub struct LegendItem {
    pub series_index: usize,
    pub label: String,
    pub color: Color,
    pub visible: bool,
    pub swatch_rect: Rect,
    pub bounds: Rect,
}

/// Laid-out multi-series legend geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LegendLayout {
    pub bounds: Rect,
    pub items: Vec<LegendItem>,
}

/// One bar rectangle produced for a [`SeriesKind::Bar`] series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarRect {
    pub point_index: usize,
    /// Screen-space rectangle inside `plot_rect`.
    pub rect: Rect,
    /// Normalized `[0.0, 1.0]` rectangle relative to `plot_rect` (`y = 0` at top).
    pub normalized_rect: Rect,
    pub value: f64,
}

/// Screen-space and normalized geometry for one visible series.
#[derive(Clone, Debug, PartialEq)]
pub struct SeriesGeometry {
    pub series_index: usize,
    pub kind: SeriesKind,
    pub color: Color,
    pub stroke_width: f32,
    /// Screen-space polyline points (`Line`, `Area`, `Sparkline`).
    pub polyline: Vec<Point>,
    /// Normalized polyline points (`x in [0, 1]` left-to-right, `y in [0, 1]` bottom-to-top).
    pub normalized_polyline: Vec<Point>,
    /// Closed polygon vertices for `Area` series (polyline + baseline return).
    pub area_polygon: Vec<Point>,
    /// Bar rectangles for `Bar` series.
    pub bars: Vec<BarRect>,
    /// Screen-space point positions paired with their original `point_index` and `DataPoint`.
    pub markers: Vec<(usize, DataPoint, Point)>,
}

/// Nearest-point hit-test result returned by [`ChartLayout::nearest_point`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitPoint {
    pub series_index: usize,
    pub point_index: usize,
    pub data: DataPoint,
    pub screen: Point,
    pub distance: f32,
}

/// Hover crosshair coordinates and optional snapped data point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crosshair {
    pub cursor: Point,
    pub vertical_x: f32,
    pub horizontal_y: f32,
    pub snapped: Option<HitPoint>,
}

/// Complete laid-out geometry for a [`ChartWidget`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChartLayout {
    pub bounds: Rect,
    pub plot_rect: Rect,
    pub x_bounds: AxisBounds,
    pub y_bounds: AxisBounds,
    pub x_ticks: Vec<AxisTick>,
    pub y_ticks: Vec<AxisTick>,
    pub legend: LegendLayout,
    pub series: Vec<SeriesGeometry>,
}

impl ChartLayout {
    /// Finds the nearest visible data point in screen space to `cursor` within
    /// `max_radius` pixels (pass `f32::INFINITY` or `<= 0.0` for unbounded).
    pub fn nearest_point(&self, cursor: Point, max_radius: f32) -> Option<HitPoint> {
        let limit = if max_radius > 0.0 {
            max_radius
        } else {
            f32::INFINITY
        };
        let mut best: Option<HitPoint> = None;

        for geom in &self.series {
            for &(point_index, data, screen) in &geom.markers {
                let dx = screen.x - cursor.x;
                let dy = screen.y - cursor.y;
                let dist = libm::sqrtf(dx * dx + dy * dy);
                if dist <= limit {
                    let is_better = match best {
                        None => true,
                        Some(prev) => {
                            dist < prev.distance
                                || (dist == prev.distance
                                    && (geom.series_index, point_index)
                                        < (prev.series_index, prev.point_index))
                        }
                    };
                    if is_better {
                        best = Some(HitPoint {
                            series_index: geom.series_index,
                            point_index,
                            data,
                            screen,
                            distance: dist,
                        });
                    }
                }
            }
        }
        best
    }

    /// Computes hover crosshair geometry for `cursor` when inside `plot_rect`.
    ///
    /// If a visible point lies within `snap_radius` pixels, the crosshair snaps
    /// its coordinates to that point and populates [`Crosshair::snapped`].
    pub fn crosshair_at(&self, cursor: Point, snap_radius: f32) -> Option<Crosshair> {
        if self.plot_rect.is_empty() || !self.plot_rect.contains(cursor) {
            return None;
        }
        let snapped = self.nearest_point(cursor, snap_radius);
        let (vx, hy) = match snapped {
            Some(hit) => (hit.screen.x, hit.screen.y),
            None => (cursor.x, cursor.y),
        };
        Some(Crosshair {
            cursor,
            vertical_x: vx.clamp(self.plot_rect.x, self.plot_rect.right()),
            horizontal_y: hy.clamp(self.plot_rect.y, self.plot_rect.bottom()),
            snapped,
        })
    }

    /// Hit-tests the legend items and returns the clicked `series_index`, if any.
    pub fn hit_test_legend(&self, pos: Point) -> Option<usize> {
        self.legend
            .items
            .iter()
            .find(|item| item.bounds.contains(pos))
            .map(|item| item.series_index)
    }
}

/// Reusable chart widget data and configuration model.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartWidget {
    pub title: String,
    pub series: Vec<ChartSeries>,
    pub legend_position: LegendPosition,
    pub x_bounds: Option<AxisBounds>,
    pub y_bounds: Option<AxisBounds>,
    pub target_x_ticks: usize,
    pub target_y_ticks: usize,
    pub include_zero_y: bool,
    pub show_axes: bool,
}

impl Default for ChartWidget {
    fn default() -> Self {
        Self::new("")
    }
}

impl ChartWidget {
    /// Creates an empty chart widget.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            series: Vec::new(),
            legend_position: LegendPosition::Top,
            x_bounds: None,
            y_bounds: None,
            target_x_ticks: 5,
            target_y_ticks: 5,
            include_zero_y: false,
            show_axes: true,
        }
    }

    /// Appends a series to the chart and returns its index.
    pub fn add_series(&mut self, series: ChartSeries) -> usize {
        let idx = self.series.len();
        self.series.push(series);
        idx
    }

    /// Toggles the visibility of series `index`. Returns the new visibility state.
    pub fn toggle_series(&mut self, index: usize) -> Option<bool> {
        let s = self.series.get_mut(index)?;
        s.visible = !s.visible;
        Some(s.visible)
    }

    /// Sets the legend placement.
    pub fn set_legend_position(&mut self, position: LegendPosition) {
        self.legend_position = position;
    }

    /// Overrides automatic X-axis scaling with explicit bounds.
    pub fn set_x_bounds(&mut self, bounds: Option<AxisBounds>) {
        self.x_bounds = bounds;
    }

    /// Overrides automatic Y-axis scaling with explicit bounds.
    pub fn set_y_bounds(&mut self, bounds: Option<AxisBounds>) {
        self.y_bounds = bounds;
    }

    /// Sets the desired approximate tick counts for X and Y axes.
    pub fn set_target_ticks(&mut self, x_ticks: usize, y_ticks: usize) {
        self.target_x_ticks = x_ticks.max(2);
        self.target_y_ticks = y_ticks.max(2);
    }

    /// Forces Y-axis auto-scaling to include `0.0` (always enabled for bar series).
    pub fn set_include_zero_y(&mut self, include: bool) {
        self.include_zero_y = include;
    }

    /// Computes axes, legend, and screen-space + normalized geometry for `bounds`.
    pub fn layout(&self, bounds: Rect) -> ChartLayout {
        let sparkline_only = !self.series.is_empty()
            && self
                .series
                .iter()
                .all(|s| s.kind == SeriesKind::Sparkline);
        let has_bar = self
            .series
            .iter()
            .any(|s| s.visible && s.kind == SeriesKind::Bar);

        let show_axes = self.show_axes && !sparkline_only;
        let effective_legend = if sparkline_only || self.series.is_empty() {
            LegendPosition::Hidden
        } else {
            self.legend_position
        };

        // 1. Reserve space for legend and axes.
        let mut inner = if sparkline_only {
            bounds.inset(2.0)
        } else {
            bounds.inset(8.0)
        };

        let legend = layout_legend(&self.series, effective_legend, &mut inner);

        let plot_rect = if show_axes {
            let left_axis_w = 48.0_f32.min(inner.w * 0.35);
            let bottom_axis_h = 24.0_f32.min(inner.h * 0.35);
            let top_pad = 6.0_f32.min(inner.h * 0.1);
            let right_pad = 8.0_f32.min(inner.w * 0.1);
            Rect::new(
                inner.x + left_axis_w,
                inner.y + top_pad,
                (inner.w - left_axis_w - right_pad).max(0.0),
                (inner.h - top_pad - bottom_axis_h).max(0.0),
            )
        } else {
            inner
        };

        // 2. Compute raw data extents from visible finite points.
        let (raw_x, raw_y) = self.compute_data_extents(has_bar);

        // 3. Apply nice axis scaling (unless explicitly overridden or sparkline-only).
        let (x_bounds, x_tick_vals) = match self.x_bounds {
            Some(explicit) => {
                let (_, vals) = compute_nice_scale(explicit.min, explicit.max, self.target_x_ticks);
                (explicit, vals)
            }
            None if sparkline_only => (raw_x, Vec::new()),
            None => compute_nice_scale(raw_x.min, raw_x.max, self.target_x_ticks),
        };

        let (y_bounds, y_tick_vals) = match self.y_bounds {
            Some(explicit) => {
                let (_, vals) = compute_nice_scale(explicit.min, explicit.max, self.target_y_ticks);
                (explicit, vals)
            }
            None if sparkline_only => (raw_y, Vec::new()),
            None => compute_nice_scale(raw_y.min, raw_y.max, self.target_y_ticks),
        };

        // 4. Materialize AxisTicks with normalized and screen-space coordinates.
        let x_ticks: Vec<AxisTick> = if show_axes {
            x_tick_vals
                .into_iter()
                .filter(|&v| v >= x_bounds.min - 1e-9 && v <= x_bounds.max + 1e-9)
                .map(|value| {
                    let normalized = x_bounds.normalize(value).clamp(0.0, 1.0);
                    AxisTick {
                        value,
                        normalized,
                        screen_pos: plot_rect.x + normalized * plot_rect.w,
                        label: format_tick_label(value),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let y_ticks: Vec<AxisTick> = if show_axes {
            y_tick_vals
                .into_iter()
                .filter(|&v| v >= y_bounds.min - 1e-9 && v <= y_bounds.max + 1e-9)
                .map(|value| {
                    let normalized = y_bounds.normalize(value).clamp(0.0, 1.0);
                    AxisTick {
                        value,
                        normalized,
                        screen_pos: plot_rect.bottom() - normalized * plot_rect.h,
                        label: format_tick_label(value),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        // 5. Build screen-space and normalized geometry per visible series.
        let bar_series_indices: Vec<usize> = self
            .series
            .iter()
            .enumerate()
            .filter(|(_, s)| s.visible && s.kind == SeriesKind::Bar)
            .map(|(i, _)| i)
            .collect();
        let bar_group_count = bar_series_indices.len().max(1);

        let baseline_y_norm = y_bounds.normalize(0.0).clamp(0.0, 1.0);
        let baseline_screen_y = plot_rect.bottom() - baseline_y_norm * plot_rect.h;

        let mut series_geom = Vec::new();
        for (series_index, s) in self.series.iter().enumerate() {
            if !s.visible {
                continue;
            }
            let finite_pts: Vec<(usize, DataPoint)> = s
                .points
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, p)| p.is_finite())
                .collect();

            let mut polyline = Vec::new();
            let mut normalized_polyline = Vec::new();
            let mut area_polygon = Vec::new();
            let mut bars = Vec::new();
            let mut markers = Vec::with_capacity(finite_pts.len());

            match s.kind {
                SeriesKind::Line | SeriesKind::Area | SeriesKind::Sparkline => {
                    for &(pt_idx, dp) in &finite_pts {
                        let nx = x_bounds.normalize(dp.x);
                        let ny = y_bounds.normalize(dp.y);
                        let sx = plot_rect.x + nx * plot_rect.w;
                        let sy = plot_rect.bottom() - ny * plot_rect.h;
                        let screen_pt = Point::new(sx, sy);
                        polyline.push(screen_pt);
                        normalized_polyline.push(Point::new(nx, ny));
                        markers.push((pt_idx, dp, screen_pt));
                    }
                    if s.kind == SeriesKind::Area && !polyline.is_empty() {
                        area_polygon.extend_from_slice(&polyline);
                        let last_x = polyline.last().map_or(plot_rect.x, |p| p.x);
                        let first_x = polyline.first().map_or(plot_rect.x, |p| p.x);
                        area_polygon.push(Point::new(last_x, baseline_screen_y));
                        area_polygon.push(Point::new(first_x, baseline_screen_y));
                    }
                }
                SeriesKind::Bar => {
                    let group_slot = bar_series_indices
                        .iter()
                        .position(|&i| i == series_index)
                        .unwrap_or(0);
                    let count = finite_pts.len().max(1);
                    let category_w = if plot_rect.w > 0.0 {
                        (plot_rect.w / (count as f32)) * 0.72
                    } else {
                        0.0
                    };
                    let single_bar_w = (category_w / (bar_group_count as f32)).max(1.0);
                    let group_total_w = single_bar_w * (bar_group_count as f32);

                    for &(pt_idx, dp) in &finite_pts {
                        let nx = x_bounds.normalize(dp.x);
                        let ny = y_bounds.normalize(dp.y);
                        let center_x = plot_rect.x + nx * plot_rect.w;
                        let max_group_left = (plot_rect.right() - group_total_w).max(plot_rect.x);
                        let group_left = (center_x - group_total_w * 0.5)
                            .clamp(plot_rect.x, max_group_left);
                        let bar_x = group_left + (group_slot as f32) * single_bar_w;
                        let value_y = plot_rect.bottom() - ny * plot_rect.h;
                        let top_y = value_y.min(baseline_screen_y);
                        let bot_y = value_y.max(baseline_screen_y);
                        let rect = Rect::new(
                            bar_x,
                            top_y,
                            single_bar_w.min((plot_rect.right() - bar_x).max(0.0)),
                            (bot_y - top_y).max(0.0),
                        );
                        let normalized_rect = if plot_rect.w > 0.0 && plot_rect.h > 0.0 {
                            Rect::new(
                                (rect.x - plot_rect.x) / plot_rect.w,
                                (rect.y - plot_rect.y) / plot_rect.h,
                                rect.w / plot_rect.w,
                                rect.h / plot_rect.h,
                            )
                        } else {
                            Rect::ZERO
                        };
                        bars.push(BarRect {
                            point_index: pt_idx,
                            rect,
                            normalized_rect,
                            value: dp.y,
                        });
                        markers.push((
                            pt_idx,
                            dp,
                            Point::new(rect.x + rect.w * 0.5, value_y),
                        ));
                    }
                }
            }

            series_geom.push(SeriesGeometry {
                series_index,
                kind: s.kind,
                color: s.color,
                stroke_width: s.stroke_width,
                polyline,
                normalized_polyline,
                area_polygon,
                bars,
                markers,
            });
        }

        ChartLayout {
            bounds,
            plot_rect,
            x_bounds,
            y_bounds,
            x_ticks,
            y_ticks,
            legend,
            series: series_geom,
        }
    }

    fn compute_data_extents(&self, has_bar: bool) -> (AxisBounds, AxisBounds) {
        let mut x_min = f64::INFINITY;
        let mut x_max = f64::NEG_INFINITY;
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;

        for s in &self.series {
            if !s.visible {
                continue;
            }
            for p in &s.points {
                if !p.is_finite() {
                    continue;
                }
                if p.x < x_min {
                    x_min = p.x;
                }
                if p.x > x_max {
                    x_max = p.x;
                }
                if p.y < y_min {
                    y_min = p.y;
                }
                if p.y > y_max {
                    y_max = p.y;
                }
            }
        }

        if !x_min.is_finite() || !x_max.is_finite() {
            return (AxisBounds::new(0.0, 1.0), AxisBounds::new(0.0, 1.0));
        }

        if self.include_zero_y || has_bar {
            if y_min > 0.0 {
                y_min = 0.0;
            }
            if y_max < 0.0 {
                y_max = 0.0;
            }
        }

        if x_min == x_max {
            let pad = if x_min == 0.0 {
                1.0
            } else {
                libm::fabs(x_min) * 0.5
            };
            x_min -= pad;
            x_max += pad;
        }
        if y_min == y_max {
            let pad = if y_min == 0.0 {
                1.0
            } else {
                libm::fabs(y_min) * 0.5
            };
            y_min -= pad;
            y_max += pad;
        }

        (AxisBounds::new(x_min, x_max), AxisBounds::new(y_min, y_max))
    }
}

/// Heckbert's "Nice Numbers for Graph Labels" scaling.
///
/// Returns `(nice_bounds, tick_values)` where tick spacing is chosen from
/// `{1, 2, 5} * 10^k`.
pub fn compute_nice_scale(min: f64, max: f64, target_ticks: usize) -> (AxisBounds, Vec<f64>) {
    let target = target_ticks.max(2);
    let (mut lo, mut hi) = if min <= max { (min, max) } else { (max, min) };
    if !lo.is_finite() || !hi.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    if (hi - lo).abs() < 1e-12 {
        let pad = if lo == 0.0 { 1.0 } else { libm::fabs(lo) * 0.5 };
        lo -= pad;
        hi += pad;
    }

    let range = nice_num(hi - lo, false);
    let step = nice_num(range / ((target - 1) as f64), true);
    let nice_min = libm::floor(lo / step) * step;
    let nice_max = libm::ceil(hi / step) * step;

    let mut ticks = Vec::new();
    let mut v = nice_min;
    // Cap loop iterations defensively against floating-point edge cases.
    let max_iters = (target * 4).max(32);
    for _ in 0..max_iters {
        if v > nice_max + step * 0.5 {
            break;
        }
        // Normalize `-0.0` to `0.0`.
        let clean = if libm::fabs(v) < step * 1e-9 { 0.0 } else { v };
        ticks.push(clean);
        v += step;
    }

    (AxisBounds::new(nice_min, nice_max), ticks)
}

fn nice_num(range: f64, round: bool) -> f64 {
    if range <= 0.0 || !range.is_finite() {
        return 1.0;
    }
    let exp = libm::floor(libm::log10(range));
    let pow10 = libm::pow(10.0, exp);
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

fn format_tick_label(value: f64) -> String {
    let abs = libm::fabs(value);
    if abs < 1e-9 {
        return String::from("0");
    }
    let rounded = libm::round(value);
    if libm::fabs(value - rounded) < 1e-6 && abs < 1e9 {
        return format!("{}", rounded as i64);
    }
    if abs >= 100.0 {
        format!("{:.1}", value)
    } else if abs >= 1.0 {
        format!("{:.2}", value)
    } else {
        format!("{:.3}", value)
    }
}

fn layout_legend(
    series: &[ChartSeries],
    position: LegendPosition,
    inner: &mut Rect,
) -> LegendLayout {
    if position == LegendPosition::Hidden || series.is_empty() {
        return LegendLayout::default();
    }

    const ITEM_H: f32 = 20.0;
    const SWATCH: f32 = 10.0;
    const GAP: f32 = 10.0;
    const CHAR_W: f32 = 7.0;

    let mut items = Vec::with_capacity(series.len());

    match position {
        LegendPosition::Top | LegendPosition::Bottom => {
            let legend_h = ITEM_H.min(inner.h * 0.25);
            let legend_y = if position == LegendPosition::Top {
                let y = inner.y;
                inner.y += legend_h + 4.0;
                inner.h = (inner.h - legend_h - 4.0).max(0.0);
                y
            } else {
                inner.h = (inner.h - legend_h - 4.0).max(0.0);
                inner.y + inner.h + 4.0
            };
            let legend_bounds = Rect::new(inner.x, legend_y, inner.w, legend_h);
            let mut cursor_x = legend_bounds.x;
            for (idx, s) in series.iter().enumerate() {
                let text_w = (s.label.chars().count() as f32) * CHAR_W;
                let item_w = SWATCH + 6.0 + text_w + 6.0;
                let swatch_rect = Rect::new(
                    cursor_x,
                    legend_y + (legend_h - SWATCH) * 0.5,
                    SWATCH,
                    SWATCH,
                );
                let item_bounds = Rect::new(cursor_x, legend_y, item_w, legend_h);
                items.push(LegendItem {
                    series_index: idx,
                    label: s.label.clone(),
                    color: s.color,
                    visible: s.visible,
                    swatch_rect,
                    bounds: item_bounds,
                });
                cursor_x += item_w + GAP;
            }
            LegendLayout {
                bounds: legend_bounds,
                items,
            }
        }
        LegendPosition::Right => {
            let legend_w = 120.0_f32.min(inner.w * 0.35);
            inner.w = (inner.w - legend_w - 6.0).max(0.0);
            let legend_bounds = Rect::new(inner.x + inner.w + 6.0, inner.y, legend_w, inner.h);
            let mut cursor_y = legend_bounds.y;
            for (idx, s) in series.iter().enumerate() {
                let swatch_rect = Rect::new(
                    legend_bounds.x,
                    cursor_y + (ITEM_H - SWATCH) * 0.5,
                    SWATCH,
                    SWATCH,
                );
                let item_bounds = Rect::new(legend_bounds.x, cursor_y, legend_w, ITEM_H);
                items.push(LegendItem {
                    series_index: idx,
                    label: s.label.clone(),
                    color: s.color,
                    visible: s.visible,
                    swatch_rect,
                    bounds: item_bounds,
                });
                cursor_y += ITEM_H + 4.0;
            }
            LegendLayout {
                bounds: legend_bounds,
                items,
            }
        }
        LegendPosition::Hidden => LegendLayout::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn nice_axis_scaling_produces_clean_ticks_covering_data() {
        let (bounds, ticks) = compute_nice_scale(3.2, 97.4, 5);
        assert!(bounds.min <= 3.2);
        assert!(bounds.max >= 97.4);
        assert_eq!(bounds.min, 0.0);
        assert_eq!(bounds.max, 100.0);
        assert!(ticks.len() >= 3);
        // Uniform nice step size.
        let step = ticks[1] - ticks[0];
        assert!(step > 0.0);
        for w in ticks.windows(2) {
            assert!(((w[1] - w[0]) - step).abs() < 1e-6);
        }
    }

    #[test]
    fn line_and_area_geometry_output_normalized_and_screen_space_coordinates() {
        let mut chart = ChartWidget::new("Latency");
        chart.add_series(ChartSeries::new(
            "p50",
            "p50",
            SeriesKind::Line,
            Color::rgb(0x3b, 0x82, 0xf6),
            vec![
                DataPoint::new(0.0, 10.0),
                DataPoint::new(5.0, 50.0),
                DataPoint::new(10.0, 90.0),
            ],
        ));
        chart.add_series(ChartSeries::new(
            "p95",
            "p95",
            SeriesKind::Area,
            Color::rgb(0xef, 0x44, 0x44),
            vec![
                DataPoint::new(0.0, 20.0),
                DataPoint::new(5.0, 60.0),
                DataPoint::new(10.0, 100.0),
            ],
        ));

        let layout = chart.layout(Rect::new(0.0, 0.0, 400.0, 240.0));
        assert!(!layout.plot_rect.is_empty());
        assert_eq!(layout.series.len(), 2);

        let line = &layout.series[0];
        assert_eq!(line.polyline.len(), 3);
        assert_eq!(line.normalized_polyline.len(), 3);
        // Monotonically increasing X and decreasing screen Y (higher value = higher on screen).
        assert!(line.polyline[0].x < line.polyline[1].x);
        assert!(line.polyline[1].x < line.polyline[2].x);
        assert!(line.polyline[0].y > line.polyline[2].y);
        for np in &line.normalized_polyline {
            assert!((0.0..=1.0).contains(&np.x));
            assert!((0.0..=1.0).contains(&np.y));
        }

        // Area series closes polygon with 2 baseline vertices.
        let area = &layout.series[1];
        assert_eq!(area.area_polygon.len(), 5);
    }

    #[test]
    fn bar_chart_anchors_zero_and_groups_multiple_bar_series() {
        let mut chart = ChartWidget::new("Throughput");
        chart.add_series(ChartSeries::new(
            "read",
            "Read",
            SeriesKind::Bar,
            Color::rgb(0x10, 0xb9, 0x81),
            vec![
                DataPoint::new(1.0, 40.0),
                DataPoint::new(2.0, 80.0),
                DataPoint::new(3.0, 60.0),
            ],
        ));
        chart.add_series(ChartSeries::new(
            "write",
            "Write",
            SeriesKind::Bar,
            Color::rgb(0xf5, 0x9e, 0x0b),
            vec![
                DataPoint::new(1.0, 20.0),
                DataPoint::new(2.0, 50.0),
                DataPoint::new(3.0, 30.0),
            ],
        ));

        let layout = chart.layout(Rect::new(0.0, 0.0, 360.0, 200.0));
        assert!(layout.y_bounds.min <= 0.0);
        assert_eq!(layout.series[0].bars.len(), 3);
        assert_eq!(layout.series[1].bars.len(), 3);

        // Grouped bars at the same X do not overlap horizontally.
        for i in 0..3 {
            let b0 = layout.series[0].bars[i].rect;
            let b1 = layout.series[1].bars[i].rect;
            assert!(b0.w > 0.0 && b0.h > 0.0);
            assert!(b1.w > 0.0 && b1.h > 0.0);
            assert!(b0.right() <= b1.x + 0.01);
        }
    }

    #[test]
    fn sparkline_omits_axes_and_legend_and_fills_bounds() {
        let mut chart = ChartWidget::new("CPU");
        chart.add_series(ChartSeries::new(
            "cpu",
            "CPU",
            SeriesKind::Sparkline,
            Color::rgb(0x8b, 0x5c, 0xf6),
            vec![
                DataPoint::new(0.0, 12.0),
                DataPoint::new(1.0, 45.0),
                DataPoint::new(2.0, 30.0),
                DataPoint::new(3.0, 78.0),
            ],
        ));

        let bounds = Rect::new(10.0, 20.0, 120.0, 32.0);
        let layout = chart.layout(bounds);
        assert!(layout.x_ticks.is_empty());
        assert!(layout.y_ticks.is_empty());
        assert!(layout.legend.items.is_empty());
        assert_eq!(layout.plot_rect, bounds.inset(2.0));
        assert_eq!(layout.series[0].polyline.len(), 4);
    }

    #[test]
    fn hover_crosshair_nearest_point_and_legend_toggle_hit_testing() {
        let mut chart = ChartWidget::new("Metrics");
        chart.set_legend_position(LegendPosition::Top);
        chart.add_series(ChartSeries::new(
            "a",
            "Alpha",
            SeriesKind::Line,
            Color::rgb(0x25, 0x63, 0xeb),
            vec![
                DataPoint::new(0.0, 0.0),
                DataPoint::new(5.0, 50.0),
                DataPoint::new(10.0, 100.0),
            ],
        ));
        chart.add_series(ChartSeries::new(
            "b",
            "Beta",
            SeriesKind::Line,
            Color::rgb(0xdc, 0x26, 0x26),
            vec![
                DataPoint::new(0.0, 100.0),
                DataPoint::new(5.0, 20.0),
                DataPoint::new(10.0, 0.0),
            ],
        ));

        let layout = chart.layout(Rect::new(0.0, 0.0, 400.0, 260.0));
        assert_eq!(layout.legend.items.len(), 2);

        // Hit-test legend item 1 ("Beta").
        let beta_center = layout.legend.items[1].bounds.center();
        assert_eq!(layout.hit_test_legend(beta_center), Some(1));

        // Hover near middle point of series 0 (5.0, 50.0).
        let target_screen = layout.series[0].polyline[1];
        let probe = Point::new(target_screen.x + 3.0, target_screen.y - 2.0);
        let hit = layout.nearest_point(probe, 20.0).expect("should hit");
        assert_eq!(hit.series_index, 0);
        assert_eq!(hit.point_index, 1);
        assert_eq!(hit.data, DataPoint::new(5.0, 50.0));

        // Crosshair snaps to the hit point inside plot_rect.
        let ch = layout.crosshair_at(probe, 20.0).expect("inside plot");
        assert_eq!(ch.snapped, Some(hit));
        assert_eq!(ch.vertical_x, target_screen.x);
        assert_eq!(ch.horizontal_y, target_screen.y);

        // Outside plot_rect returns None.
        assert_eq!(layout.crosshair_at(Point::new(1.0, 1.0), 20.0), None);

        // Toggling series 0 hides it from geometry and hit-testing.
        assert_eq!(chart.toggle_series(0), Some(false));
        let layout2 = chart.layout(Rect::new(0.0, 0.0, 400.0, 260.0));
        assert_eq!(layout2.series.len(), 1);
        assert_eq!(layout2.series[0].series_index, 1);
    }

    #[test]
    fn non_finite_points_are_skipped_and_negative_bars_extend_below_zero_baseline() {
        let mut chart = ChartWidget::new("Delta");
        chart.set_legend_position(LegendPosition::Right);
        chart.add_series(ChartSeries::new(
            "delta",
            "Delta",
            SeriesKind::Bar,
            Color::rgb(0x63, 0x66, 0xf1),
            vec![
                DataPoint::new(0.0, -25.0),
                DataPoint::new(1.0, f64::NAN),
                DataPoint::new(2.0, 50.0),
            ],
        ));

        let layout = chart.layout(Rect::new(0.0, 0.0, 420.0, 220.0));
        assert!(layout.y_bounds.min < 0.0 && layout.y_bounds.max > 0.0);
        assert_eq!(layout.series[0].bars.len(), 2);
        let neg_bar = layout.series[0].bars[0].rect;
        let pos_bar = layout.series[0].bars[1].rect;
        // Negative bar sits lower on screen (larger Y) than positive bar.
        assert!(neg_bar.y >= pos_bar.bottom() - 0.5);
        // Right legend sits to the right of plot_rect.
        assert!(layout.legend.bounds.x > layout.plot_rect.right());
    }
}
