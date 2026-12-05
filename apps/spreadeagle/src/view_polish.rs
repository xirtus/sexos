// SPDX-License-Identifier: GPL-3.0-only
//! Viewport polish for Spreadeagle: freeze-panes split-rect & scroll-offset resolution,
//! plus deterministic conditional formatting rule evaluation.
#![allow(dead_code)]

use gridcraft_engine::core::Value;

/// Axis-aligned integer pixel rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    /// Returns the intersection of two rectangles, or `None` if disjoint/empty.
    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 > x0 && y1 > y0 {
            Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

/// Which quadrant of a frozen-pane grid a cell or viewport belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneKind {
    /// Frozen rows AND frozen columns (does not scroll).
    Corner,
    /// Frozen rows, scrollable columns (scrolls horizontally only).
    Top,
    /// Scrollable rows, frozen columns (scrolls vertically only).
    Left,
    /// Scrollable rows AND scrollable columns.
    Body,
}

/// Resolved viewport rectangle and scroll offsets for a single freeze-pane quadrant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneViewport {
    pub kind: PaneKind,
    pub rect: Rect,
    pub scroll_x: i32,
    pub scroll_y: i32,
    pub row_start: u32,
    pub col_start: u32,
}

/// Complete 4-quadrant split layout produced by [`FreezePanes::resolve_layout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitLayout {
    pub corner: PaneViewport,
    pub top: PaneViewport,
    pub left: PaneViewport,
    pub body: PaneViewport,
    /// Pixel X coordinate of the vertical freeze divider.
    pub split_x: i32,
    /// Pixel Y coordinate of the horizontal freeze divider.
    pub split_y: i32,
}

impl SplitLayout {
    /// Returns the pane viewport matching `kind`.
    pub const fn pane(&self, kind: PaneKind) -> PaneViewport {
        match kind {
            PaneKind::Corner => self.corner,
            PaneKind::Top => self.top,
            PaneKind::Left => self.left,
            PaneKind::Body => self.body,
        }
    }

    /// Hit-tests a pixel coordinate against the four panes.
    pub fn pane_at(&self, px: i32, py: i32) -> Option<PaneKind> {
        for pane in [self.corner, self.top, self.left, self.body] {
            if !pane.rect.is_empty() && pane.rect.contains(px, py) {
                return Some(pane.kind);
            }
        }
        None
    }
}

/// Freeze-panes configuration for a worksheet view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FreezePanes {
    pub frozen_rows: u32,
    pub frozen_cols: u32,
}

impl FreezePanes {
    pub const fn new(frozen_rows: u32, frozen_cols: u32) -> Self {
        Self {
            frozen_rows,
            frozen_cols,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.frozen_rows > 0 || self.frozen_cols > 0
    }

    /// Classifies `(row, col)` into its freeze-pane quadrant.
    pub const fn pane_for_cell(&self, row: u32, col: u32) -> PaneKind {
        match (row < self.frozen_rows, col < self.frozen_cols) {
            (true, true) => PaneKind::Corner,
            (true, false) => PaneKind::Top,
            (false, true) => PaneKind::Left,
            (false, false) => PaneKind::Body,
        }
    }

    /// Resolves the effective `(scroll_x, scroll_y)` applied to `(row, col)`.
    pub const fn cell_scroll_offset(
        &self,
        row: u32,
        col: u32,
        scroll_x: i32,
        scroll_y: i32,
    ) -> (i32, i32) {
        let sx = if scroll_x > 0 { scroll_x } else { 0 };
        let sy = if scroll_y > 0 { scroll_y } else { 0 };
        match self.pane_for_cell(row, col) {
            PaneKind::Corner => (0, 0),
            PaneKind::Top => (sx, 0),
            PaneKind::Left => (0, sy),
            PaneKind::Body => (sx, sy),
        }
    }

    /// Splits `viewport` into four deterministic pane rects and assigns per-pane scroll offsets.
    pub fn resolve_layout(
        &self,
        viewport: Rect,
        scroll_x: i32,
        scroll_y: i32,
        col_width: impl Fn(u32) -> i32,
        row_height: impl Fn(u32) -> i32,
    ) -> SplitLayout {
        let vw = viewport.w.max(0);
        let vh = viewport.h.max(0);
        let sx = scroll_x.max(0);
        let sy = scroll_y.max(0);

        let mut frozen_w = 0i32;
        for c in 0..self.frozen_cols {
            frozen_w = frozen_w.saturating_add(col_width(c).max(0));
            if frozen_w >= vw {
                frozen_w = vw;
                break;
            }
        }
        let mut frozen_h = 0i32;
        for r in 0..self.frozen_rows {
            frozen_h = frozen_h.saturating_add(row_height(r).max(0));
            if frozen_h >= vh {
                frozen_h = vh;
                break;
            }
        }

        let split_x = viewport.x + frozen_w;
        let split_y = viewport.y + frozen_h;
        let body_w = (vw - frozen_w).max(0);
        let body_h = (vh - frozen_h).max(0);

        SplitLayout {
            corner: PaneViewport {
                kind: PaneKind::Corner,
                rect: Rect::new(viewport.x, viewport.y, frozen_w, frozen_h),
                scroll_x: 0,
                scroll_y: 0,
                row_start: 0,
                col_start: 0,
            },
            top: PaneViewport {
                kind: PaneKind::Top,
                rect: Rect::new(split_x, viewport.y, body_w, frozen_h),
                scroll_x: sx,
                scroll_y: 0,
                row_start: 0,
                col_start: self.frozen_cols,
            },
            left: PaneViewport {
                kind: PaneKind::Left,
                rect: Rect::new(viewport.x, split_y, frozen_w, body_h),
                scroll_x: 0,
                scroll_y: sy,
                row_start: self.frozen_rows,
                col_start: 0,
            },
            body: PaneViewport {
                kind: PaneKind::Body,
                rect: Rect::new(split_x, split_y, body_w, body_h),
                scroll_x: sx,
                scroll_y: sy,
                row_start: self.frozen_rows,
                col_start: self.frozen_cols,
            },
            split_x,
            split_y,
        }
    }

    /// Computes the clipped screen rectangle for cell `(row, col)`, or `None` if clipped out.
    pub fn cell_screen_rect(
        &self,
        row: u32,
        col: u32,
        viewport: Rect,
        scroll_x: i32,
        scroll_y: i32,
        col_width: impl Fn(u32) -> i32,
        row_height: impl Fn(u32) -> i32,
    ) -> Option<Rect> {
        let layout = self.resolve_layout(viewport, scroll_x, scroll_y, &col_width, &row_height);
        let pane = layout.pane(self.pane_for_cell(row, col));
        if pane.rect.is_empty() {
            return None;
        }
        let mut x_off = 0i32;
        for c in pane.col_start..col {
            x_off = x_off.saturating_add(col_width(c).max(0));
        }
        let mut y_off = 0i32;
        for r in pane.row_start..row {
            y_off = y_off.saturating_add(row_height(r).max(0));
        }
        let cw = col_width(col).max(0);
        let rh = row_height(row).max(0);
        let raw = Rect::new(
            pane.rect.x + x_off - pane.scroll_x,
            pane.rect.y + y_off - pane.scroll_y,
            cw,
            rh,
        );
        raw.intersect(pane.rect)
    }
}

/// Fill and text colors (packed `0x00RRGGBB`) applied when a conditional format matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fill_color: Option<u32>,
    pub text_color: Option<u32>,
}

impl CellStyle {
    pub const fn new(fill_color: Option<u32>, text_color: Option<u32>) -> Self {
        Self {
            fill_color,
            text_color,
        }
    }
}

/// Deterministic output of evaluating a [`CondFormatRule`] against a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CondFormatResult {
    pub matched: bool,
    pub fill_color: Option<u32>,
    pub text_color: Option<u32>,
    /// Data-bar fill ratio in `0.0..=1.0`, if produced by a [`CondFormatRule::DataBar`].
    pub bar_fill_ratio: Option<f32>,
}

impl CondFormatResult {
    pub const fn none() -> Self {
        Self {
            matched: false,
            fill_color: None,
            text_color: None,
            bar_fill_ratio: None,
        }
    }
}

/// Cell value passed into the conditional formatting evaluator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CellInput<'a> {
    Number(f64),
    Text(&'a str),
    Empty,
}

/// Conditional formatting rule variants.
#[derive(Clone, Debug, PartialEq)]
pub enum CondFormatRule {
    GreaterThan {
        threshold: f64,
        style: CellStyle,
    },
    LessThan {
        threshold: f64,
        style: CellStyle,
    },
    Between {
        min: f64,
        max: f64,
        style: CellStyle,
    },
    TextContains {
        needle: String,
        case_sensitive: bool,
        style: CellStyle,
    },
    ColorScale {
        min_val: f64,
        mid_val: Option<f64>,
        max_val: f64,
        min_color: u32,
        mid_color: Option<u32>,
        max_color: u32,
    },
    DataBar {
        min_val: f64,
        max_val: f64,
        bar_color: u32,
        text_color: Option<u32>,
    },
}

/// Evaluates a single conditional formatting rule against `input`.
pub fn evaluate_rule(rule: &CondFormatRule, input: CellInput<'_>) -> CondFormatResult {
    match rule {
        CondFormatRule::GreaterThan { threshold, style } => {
            if let CellInput::Number(v) = input {
                if v.is_finite() && threshold.is_finite() && v > *threshold {
                    return CondFormatResult {
                        matched: true,
                        fill_color: style.fill_color,
                        text_color: style.text_color,
                        bar_fill_ratio: None,
                    };
                }
            }
            CondFormatResult::none()
        }
        CondFormatRule::LessThan { threshold, style } => {
            if let CellInput::Number(v) = input {
                if v.is_finite() && threshold.is_finite() && v < *threshold {
                    return CondFormatResult {
                        matched: true,
                        fill_color: style.fill_color,
                        text_color: style.text_color,
                        bar_fill_ratio: None,
                    };
                }
            }
            CondFormatResult::none()
        }
        CondFormatRule::Between { min, max, style } => {
            if let CellInput::Number(v) = input {
                if v.is_finite() && min.is_finite() && max.is_finite() {
                    let lo = min.min(*max);
                    let hi = min.max(*max);
                    if v >= lo && v <= hi {
                        return CondFormatResult {
                            matched: true,
                            fill_color: style.fill_color,
                            text_color: style.text_color,
                            bar_fill_ratio: None,
                        };
                    }
                }
            }
            CondFormatResult::none()
        }
        CondFormatRule::TextContains {
            needle,
            case_sensitive,
            style,
        } => {
            if let CellInput::Text(haystack) = input {
                if needle.is_empty() {
                    return CondFormatResult::none();
                }
                let hit = if *case_sensitive {
                    haystack.contains(needle.as_str())
                } else {
                    haystack
                        .to_lowercase()
                        .contains(&needle.to_lowercase())
                };
                if hit {
                    return CondFormatResult {
                        matched: true,
                        fill_color: style.fill_color,
                        text_color: style.text_color,
                        bar_fill_ratio: None,
                    };
                }
            }
            CondFormatResult::none()
        }
        CondFormatRule::ColorScale {
            min_val,
            mid_val,
            max_val,
            min_color,
            mid_color,
            max_color,
        } => {
            let CellInput::Number(v) = input else {
                return CondFormatResult::none();
            };
            if !v.is_finite() || !min_val.is_finite() || !max_val.is_finite() {
                return CondFormatResult::none();
            }
            let fill = if let (Some(mid_v), Some(mid_c)) = (*mid_val, *mid_color) {
                if !mid_v.is_finite() {
                    return CondFormatResult::none();
                }
                if v <= mid_v {
                    let t = normalize_ratio(v, *min_val, mid_v);
                    lerp_rgb(*min_color, mid_c, t)
                } else {
                    let t = normalize_ratio(v, mid_v, *max_val);
                    lerp_rgb(mid_c, *max_color, t)
                }
            } else {
                let t = normalize_ratio(v, *min_val, *max_val);
                lerp_rgb(*min_color, *max_color, t)
            };
            CondFormatResult {
                matched: true,
                fill_color: Some(fill),
                text_color: Some(contrast_text_color(fill)),
                bar_fill_ratio: None,
            }
        }
        CondFormatRule::DataBar {
            min_val,
            max_val,
            bar_color,
            text_color,
        } => {
            let CellInput::Number(v) = input else {
                return CondFormatResult::none();
            };
            if !v.is_finite() || !min_val.is_finite() || !max_val.is_finite() {
                return CondFormatResult::none();
            }
            let ratio = normalize_ratio(v, *min_val, *max_val) as f32;
            CondFormatResult {
                matched: true,
                fill_color: Some(*bar_color & 0x00FF_FFFF),
                text_color: *text_color,
                bar_fill_ratio: Some(ratio),
            }
        }
    }
}

/// Evaluates an ordered list of conditional formatting rules; the first match wins.
pub fn evaluate_rules(rules: &[CondFormatRule], input: CellInput<'_>) -> CondFormatResult {
    for rule in rules {
        let res = evaluate_rule(rule, input);
        if res.matched {
            return res;
        }
    }
    CondFormatResult::none()
}

/// Evaluates conditional formatting rules directly against a GridCraft [`Value`].
pub fn evaluate_grid_value(rules: &[CondFormatRule], value: &Value) -> CondFormatResult {
    let input = match value {
        Value::Number(n) => CellInput::Number(*n),
        Value::Text(s) => CellInput::Text(s),
        Value::Bool(true) => CellInput::Text("TRUE"),
        Value::Bool(false) => CellInput::Text("FALSE"),
        _ => CellInput::Empty,
    };
    evaluate_rules(rules, input)
}

fn normalize_ratio(v: f64, lo: f64, hi: f64) -> f64 {
    let span = hi - lo;
    if span <= 0.0 {
        if v >= hi { 1.0 } else { 0.0 }
    } else {
        ((v - lo) / span).clamp(0.0, 1.0)
    }
}

fn lerp_rgb(a: u32, b: u32, t: f64) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_ch = |shift: u32| -> u32 {
        let ca = ((a >> shift) & 0xFF) as f64;
        let cb = ((b >> shift) & 0xFF) as f64;
        (ca + (cb - ca) * t).round().clamp(0.0, 255.0) as u32
    };
    (lerp_ch(16) << 16) | (lerp_ch(8) << 8) | lerp_ch(0)
}

/// Picks dark ink on light fills and light ink on dark fills using ITU-R BT.601 luma.
fn contrast_text_color(rgb: u32) -> u32 {
    let r = ((rgb >> 16) & 0xFF) as f64;
    let g = ((rgb >> 8) & 0xFF) as f64;
    let b = (rgb & 0xFF) as f64;
    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
    if luma >= 140.0 {
        0x0011_1827
    } else {
        0x00F8_FAFC
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_panes_splits_viewport_and_resolves_scroll_offsets() {
        let fp = FreezePanes::new(2, 1);
        assert!(fp.is_active());
        let vp = Rect::new(40, 24, 800, 600);
        let col_w = |c: u32| if c == 0 { 100 } else { 80 };
        let row_h = |_r: u32| 25;

        let layout = fp.resolve_layout(vp, 120, 75, col_w, row_h);
        assert_eq!(layout.split_x, 140);
        assert_eq!(layout.split_y, 74);

        assert_eq!(layout.corner.rect, Rect::new(40, 24, 100, 50));
        assert_eq!((layout.corner.scroll_x, layout.corner.scroll_y), (0, 0));

        assert_eq!(layout.top.rect, Rect::new(140, 24, 700, 50));
        assert_eq!((layout.top.scroll_x, layout.top.scroll_y), (120, 0));
        assert_eq!((layout.top.row_start, layout.top.col_start), (0, 1));

        assert_eq!(layout.left.rect, Rect::new(40, 74, 100, 550));
        assert_eq!((layout.left.scroll_x, layout.left.scroll_y), (0, 75));
        assert_eq!((layout.left.row_start, layout.left.col_start), (2, 0));

        assert_eq!(layout.body.rect, Rect::new(140, 74, 700, 550));
        assert_eq!((layout.body.scroll_x, layout.body.scroll_y), (120, 75));
        assert_eq!((layout.body.row_start, layout.body.col_start), (2, 1));

        assert_eq!(fp.cell_scroll_offset(0, 0, 120, 75), (0, 0));
        assert_eq!(fp.cell_scroll_offset(1, 3, 120, 75), (120, 0));
        assert_eq!(fp.cell_scroll_offset(5, 0, 120, 75), (0, 75));
        assert_eq!(fp.cell_scroll_offset(5, 3, 120, 75), (120, 75));

        assert_eq!(layout.pane_at(50, 30), Some(PaneKind::Corner));
        assert_eq!(layout.pane_at(200, 30), Some(PaneKind::Top));
        assert_eq!(layout.pane_at(50, 200), Some(PaneKind::Left));
        assert_eq!(layout.pane_at(200, 200), Some(PaneKind::Body));
    }

    #[test]
    fn freeze_panes_clips_scrolled_cells_against_their_quadrant() {
        let fp = FreezePanes::new(1, 1);
        let vp = Rect::new(0, 0, 300, 200);
        let col_w = |_c: u32| 100;
        let row_h = |_r: u32| 40;

        // Frozen corner cell (0,0) stays pinned despite large scroll.
        assert_eq!(
            fp.cell_screen_rect(0, 0, vp, 500, 500, col_w, row_h),
            Some(Rect::new(0, 0, 100, 40))
        );
        // Body cell (1,1) scrolled left by 50px is partially clipped at split_x=100.
        assert_eq!(
            fp.cell_screen_rect(1, 1, vp, 50, 0, col_w, row_h),
            Some(Rect::new(100, 40, 50, 40))
        );
        // Body cell (1,1) scrolled past 100px is completely clipped out.
        assert_eq!(fp.cell_screen_rect(1, 1, vp, 100, 0, col_w, row_h), None);
    }

    #[test]
    fn cond_format_comparisons_and_text_contains() {
        let red = CellStyle::new(Some(0x00FE_E2E2), Some(0x0099_1B1B));
        let green = CellStyle::new(Some(0x00DC_FCE7), Some(0x0016_6534));
        let amber = CellStyle::new(Some(0x00FE_F3C7), Some(0x0092_400E));

        let gt = CondFormatRule::GreaterThan {
            threshold: 100.0,
            style: green,
        };
        assert!(evaluate_rule(&gt, CellInput::Number(101.0)).matched);
        assert!(!evaluate_rule(&gt, CellInput::Number(100.0)).matched);

        let lt = CondFormatRule::LessThan {
            threshold: 0.0,
            style: red,
        };
        let r_lt = evaluate_rule(&lt, CellInput::Number(-5.0));
        assert!(r_lt.matched);
        assert_eq!(r_lt.fill_color, Some(0x00FE_E2E2));
        assert_eq!(r_lt.text_color, Some(0x0099_1B1B));

        let between = CondFormatRule::Between {
            min: 50.0,
            max: 10.0, // intentionally reversed to verify normalization
            style: amber,
        };
        assert!(evaluate_rule(&between, CellInput::Number(10.0)).matched);
        assert!(evaluate_rule(&between, CellInput::Number(30.0)).matched);
        assert!(evaluate_rule(&between, CellInput::Number(50.0)).matched);
        assert!(!evaluate_rule(&between, CellInput::Number(51.0)).matched);

        let text = CondFormatRule::TextContains {
            needle: "warn".into(),
            case_sensitive: false,
            style: amber,
        };
        assert!(evaluate_rule(&text, CellInput::Text("WARNING: low disk")).matched);
        assert!(!evaluate_rule(&text, CellInput::Text("OK")).matched);
    }

    #[test]
    fn cond_format_color_scale_and_data_bar_are_deterministic() {
        let scale = CondFormatRule::ColorScale {
            min_val: 0.0,
            mid_val: Some(50.0),
            max_val: 100.0,
            min_color: 0x00FF_0000,
            mid_color: Some(0x00FF_FF00),
            max_color: 0x0000_FF00,
        };
        let low = evaluate_rule(&scale, CellInput::Number(0.0));
        assert_eq!(low.fill_color, Some(0x00FF_0000));
        let mid = evaluate_rule(&scale, CellInput::Number(50.0));
        assert_eq!(mid.fill_color, Some(0x00FF_FF00));
        assert_eq!(mid.text_color, Some(0x0011_1827)); // dark text on bright yellow
        let high = evaluate_rule(&scale, CellInput::Number(100.0));
        assert_eq!(high.fill_color, Some(0x0000_FF00));

        let bar = CondFormatRule::DataBar {
            min_val: 0.0,
            max_val: 200.0,
            bar_color: 0x003B_82F6,
            text_color: Some(0x000F_172A),
        };
        let b50 = evaluate_rule(&bar, CellInput::Number(50.0));
        assert!(b50.matched);
        assert_eq!(b50.fill_color, Some(0x003B_82F6));
        assert_eq!(b50.text_color, Some(0x000F_172A));
        assert!((b50.bar_fill_ratio.unwrap() - 0.25).abs() < 1e-6);

        // Values outside bounds clamp cleanly to [0.0, 1.0].
        assert_eq!(
            evaluate_rule(&bar, CellInput::Number(-20.0)).bar_fill_ratio,
            Some(0.0)
        );
        assert_eq!(
            evaluate_rule(&bar, CellInput::Number(999.0)).bar_fill_ratio,
            Some(1.0)
        );

        // Priority evaluation on GridCraft Value.
        let rules = vec![
            CondFormatRule::GreaterThan {
                threshold: 100.0,
                style: CellStyle::new(Some(0x0000_AA00), None),
            },
            bar,
        ];
        let res = evaluate_grid_value(&rules, &Value::Number(150.0));
        assert_eq!(res.fill_color, Some(0x0000_AA00));
        assert_eq!(res.bar_fill_ratio, None);
    }
}
