// SPDX-License-Identifier: GPL-3.0-only
//! Complete W3C CSS Flexible Box Layout Module Level 1 Engine (`#![no_std]` + `alloc`).
//!
//! Implements the W3C CSS Flexbox Level 1 layout algorithm (§9):
//! - Stable `order` sorting (§5.4).
//! - Main-axis flex base size and hypothetical main size resolution (§9.2).
//! - Multi-line flex line breaking with `column-gap` / `row-gap` accounting (§9.3).
//! - Exact W3C §9.7 Flexible Lengths Resolution iterative freeze loop:
//!   - Positive free space (`flex-grow`) and negative free space (`flex-shrink` weighted by
//!     `flex-basis`).
//!   - Sub-unit flex factor sum scaling (`sum < 1.0`).
//!   - `min` / `max` clamping and violation-sign-based freezing with redistribution until
//!     convergence.
//! - Cross-axis line sizing, `align-content` distribution, `align-items` / `align-self`
//!   alignment (including `Stretch` and `Baseline`) (§9.4–§9.6).
//! - Full axis mirroring for `RowReverse`, `ColumnReverse`, and `WrapReverse`.
//! - Multi-pass intrinsic sizing (`compute_container_intrinsic_sizes` -> `(min_content, max_content)`).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// `no_std`-safe floating-point helpers
// ---------------------------------------------------------------------------

const EPSILON: f32 = 1e-4;

#[inline]
fn f32_abs(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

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

#[inline]
fn f32_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    f32_min(f32_max(x, lo), hi)
}

#[inline]
fn non_neg(x: f32) -> f32 {
    if x.is_nan() || x < 0.0 {
        0.0
    } else {
        x
    }
}

// ===========================================================================
// 1. Public CSS Flexbox Enums & Style Types
// ===========================================================================

/// CSS `flex-direction` property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlexDirection {
    #[default]
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl FlexDirection {
    /// Returns `true` when the main axis is horizontal (`Row` or `RowReverse`).
    #[inline]
    pub const fn is_row(self) -> bool {
        matches!(self, FlexDirection::Row | FlexDirection::RowReverse)
    }

    /// Returns `true` when the main axis is vertical (`Column` or `ColumnReverse`).
    #[inline]
    pub const fn is_column(self) -> bool {
        !self.is_row()
    }

    /// Returns `true` when the main axis runs in reverse (`RowReverse` or `ColumnReverse`).
    #[inline]
    pub const fn is_reversed(self) -> bool {
        matches!(
            self,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        )
    }
}

/// CSS `flex-wrap` property.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlexWrap {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

impl FlexWrap {
    /// Returns `true` if items are permitted to wrap onto multiple flex lines.
    #[inline]
    pub const fn is_wrap(self) -> bool {
        !matches!(self, FlexWrap::NoWrap)
    }

    /// Returns `true` if the cross axis is reversed (`WrapReverse`).
    #[inline]
    pub const fn is_reversed(self) -> bool {
        matches!(self, FlexWrap::WrapReverse)
    }
}

/// CSS `justify-content` property (main-axis packing).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum JustifyContent {
    #[default]
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// CSS `align-items` property (default cross-axis alignment for items in a line).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AlignItems {
    #[default]
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
}

/// CSS `align-self` property (per-item cross-axis alignment override).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AlignSelf {
    #[default]
    Auto,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
}

impl AlignSelf {
    /// Resolves `AlignSelf::Auto` against the container's `align-items`.
    #[inline]
    pub const fn resolve(self, container_align_items: AlignItems) -> AlignItems {
        match self {
            AlignSelf::Auto => container_align_items,
            AlignSelf::Stretch => AlignItems::Stretch,
            AlignSelf::FlexStart => AlignItems::FlexStart,
            AlignSelf::FlexEnd => AlignItems::FlexEnd,
            AlignSelf::Center => AlignItems::Center,
            AlignSelf::Baseline => AlignItems::Baseline,
        }
    }
}

/// CSS `align-content` property (cross-axis packing of flex lines).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AlignContent {
    #[default]
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// CSS `flex-basis` value.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum FlexBasis {
    /// Automatic sizing (falls back to content / intrinsic max-content size).
    #[default]
    Auto,
    /// Explicit `content` keyword (sizes to intrinsic max-content).
    Content,
    /// Definite length in CSS pixels.
    Px(f32),
    /// Percentage of the flex container's inner main size (`50.0` = 50%).
    Percent(f32),
}

/// Box edges (top, right, bottom, left) used for container padding and item margins.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    /// All edges set to `0.0`.
    #[inline]
    pub const fn zero() -> Self {
        Self {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        }
    }

    /// Uniform edges on all four sides.
    #[inline]
    pub const fn all(v: f32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    /// Explicit `(top, right, bottom, left)` edges.
    #[inline]
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    /// Symmetric vertical (`top`, `bottom`) and horizontal (`left`, `right`) edges.
    #[inline]
    pub const fn symmetric(vertical: f32, horizontal: f32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }

    /// Logical main-start edge accounting for `FlexDirection`.
    #[inline]
    pub const fn main_start(self, direction: FlexDirection) -> f32 {
        match direction {
            FlexDirection::Row => self.left,
            FlexDirection::RowReverse => self.right,
            FlexDirection::Column => self.top,
            FlexDirection::ColumnReverse => self.bottom,
        }
    }

    /// Logical main-end edge accounting for `FlexDirection`.
    #[inline]
    pub const fn main_end(self, direction: FlexDirection) -> f32 {
        match direction {
            FlexDirection::Row => self.right,
            FlexDirection::RowReverse => self.left,
            FlexDirection::Column => self.bottom,
            FlexDirection::ColumnReverse => self.top,
        }
    }

    /// Sum of both edges along the main axis.
    #[inline]
    pub fn main_sum(self, direction: FlexDirection) -> f32 {
        if direction.is_row() {
            self.left + self.right
        } else {
            self.top + self.bottom
        }
    }

    /// Logical cross-start edge accounting for `FlexDirection` and `FlexWrap`.
    #[inline]
    pub const fn cross_start(self, direction: FlexDirection, wrap: FlexWrap) -> f32 {
        match (direction.is_row(), wrap.is_reversed()) {
            (true, false) => self.top,
            (true, true) => self.bottom,
            (false, false) => self.left,
            (false, true) => self.right,
        }
    }

    /// Logical cross-end edge accounting for `FlexDirection` and `FlexWrap`.
    #[inline]
    pub const fn cross_end(self, direction: FlexDirection, wrap: FlexWrap) -> f32 {
        match (direction.is_row(), wrap.is_reversed()) {
            (true, false) => self.bottom,
            (true, true) => self.top,
            (false, false) => self.right,
            (false, true) => self.left,
        }
    }

    /// Sum of both edges along the cross axis.
    #[inline]
    pub fn cross_sum(self, direction: FlexDirection) -> f32 {
        if direction.is_row() {
            self.top + self.bottom
        } else {
            self.left + self.right
        }
    }
}

/// Flex container style configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexContainerStyle {
    pub direction: FlexDirection,
    pub wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_content: AlignContent,
    pub row_gap: f32,
    pub column_gap: f32,
    pub padding: Edges,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

impl Default for FlexContainerStyle {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Row,
            wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_content: AlignContent::Stretch,
            row_gap: 0.0,
            column_gap: 0.0,
            padding: Edges::zero(),
            width: None,
            height: None,
        }
    }
}

impl FlexContainerStyle {
    /// Gap between adjacent items along the main axis.
    #[inline]
    pub fn main_gap(&self) -> f32 {
        if self.direction.is_row() {
            non_neg(self.column_gap)
        } else {
            non_neg(self.row_gap)
        }
    }

    /// Gap between adjacent flex lines along the cross axis.
    #[inline]
    pub fn cross_gap(&self) -> f32 {
        if self.direction.is_row() {
            non_neg(self.row_gap)
        } else {
            non_neg(self.column_gap)
        }
    }

    /// Definite inner main-axis size (container border-box main size minus main padding).
    #[inline]
    pub fn definite_inner_main(&self) -> Option<f32> {
        let outer = if self.direction.is_row() {
            self.width
        } else {
            self.height
        };
        outer.map(|v| non_neg(v - self.padding.main_sum(self.direction)))
    }

    /// Definite inner cross-axis size (container border-box cross size minus cross padding).
    #[inline]
    pub fn definite_inner_cross(&self) -> Option<f32> {
        let outer = if self.direction.is_row() {
            self.height
        } else {
            self.width
        };
        outer.map(|v| non_neg(v - self.padding.cross_sum(self.direction)))
    }
}

/// A single flex item participating in flexbox layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexItem {
    pub id: u64,
    pub order: i32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: FlexBasis,
    pub min_main: Option<f32>,
    pub max_main: Option<f32>,
    pub min_cross: Option<f32>,
    pub max_cross: Option<f32>,
    pub margin: Edges,
    pub align_self: AlignSelf,
    pub intrinsic_min_content: f32,
    pub intrinsic_max_content: f32,
    pub intrinsic_cross: f32,
    /// Optional distance from the item's logical cross-start edge to its first baseline.
    /// When `None`, falls back to the item's hypothetical cross size (bottom edge).
    pub baseline: Option<f32>,
}

impl FlexItem {
    /// Creates a flex item with standard CSS Flexbox initial values (`flex: 0 1 auto`).
    pub const fn new(id: u64) -> Self {
        Self {
            id,
            order: 0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: FlexBasis::Auto,
            min_main: None,
            max_main: None,
            min_cross: None,
            max_cross: None,
            margin: Edges::zero(),
            align_self: AlignSelf::Auto,
            intrinsic_min_content: 0.0,
            intrinsic_max_content: 0.0,
            intrinsic_cross: 0.0,
            baseline: None,
        }
    }

    /// Effective `(min_main, max_main)` pair, honoring CSS precedence (`min` wins over `max`).
    #[inline]
    fn effective_main_bounds(&self) -> (f32, f32) {
        let lo = self.min_main.map(non_neg).unwrap_or(0.0);
        let hi = self
            .max_main
            .map(|v| f32_max(lo, non_neg(v)))
            .unwrap_or(f32::INFINITY);
        (lo, hi)
    }

    /// Effective `(min_cross, max_cross)` pair, honoring CSS precedence (`min` wins over `max`).
    #[inline]
    fn effective_cross_bounds(&self) -> (f32, f32) {
        let lo = self.min_cross.map(non_neg).unwrap_or(0.0);
        let hi = self
            .max_cross
            .map(|v| f32_max(lo, non_neg(v)))
            .unwrap_or(f32::INFINITY);
        (lo, hi)
    }
}

// ===========================================================================
// 2. Output Geometry Types
// ===========================================================================

/// Axis-aligned rectangle in CSS pixels relative to the flex container's border-box origin.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct FlexRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Computed layout for a single flex item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlexItemLayout {
    pub id: u64,
    pub source_index: usize,
    pub line_index: usize,
    pub rect: FlexRect,
    pub main_size: f32,
    pub cross_size: f32,
}

/// Computed layout metadata for a single flex line.
#[derive(Clone, Debug, PartialEq)]
pub struct FlexLineLayout {
    pub line_index: usize,
    pub main_size: f32,
    pub cross_start: f32,
    pub cross_size: f32,
    /// Indices into [`FlexLayoutResult::items`] belonging to this line (in flex order).
    pub item_indices: Vec<usize>,
}

/// Complete output of running [`compute_flexbox_layout`].
#[derive(Clone, Debug, PartialEq)]
pub struct FlexLayoutResult {
    pub container_width: f32,
    pub container_height: f32,
    /// Laid-out items in flex-order (`order`-sorted) sequence.
    pub items: Vec<FlexItemLayout>,
    /// Flex lines in logical line order.
    pub lines: Vec<FlexLineLayout>,
}

impl FlexLayoutResult {
    /// Looks up a laid-out item by its [`FlexItem::id`].
    pub fn item_by_id(&self, id: u64) -> Option<&FlexItemLayout> {
        self.items.iter().find(|it| it.id == id)
    }
}

// ===========================================================================
// 3. Internal Working State
// ===========================================================================

#[derive(Clone, Copy, Debug)]
struct WorkingItem {
    source_index: usize,
    id: u64,
    order: i32,
    flex_grow: f32,
    flex_shrink: f32,
    flex_base_size: f32,
    hypothetical_main: f32,
    min_main: f32,
    max_main: f32,
    min_cross: f32,
    max_cross: f32,
    hypothetical_cross: f32,
    baseline: f32,
    main_margin_start: f32,
    main_margin_end: f32,
    cross_margin_start: f32,
    cross_margin_end: f32,
    align: AlignItems,
    // Mutable fields resolved during layout passes:
    target_main: f32,
    used_cross: f32,
    frozen: bool,
    violation: f32,
    logical_main_pos: f32,
    logical_cross_pos: f32,
}

impl WorkingItem {
    #[inline]
    fn main_margin_sum(&self) -> f32 {
        self.main_margin_start + self.main_margin_end
    }

    #[inline]
    fn cross_margin_sum(&self) -> f32 {
        self.cross_margin_start + self.cross_margin_end
    }

    #[inline]
    fn outer_hypothetical_main(&self) -> f32 {
        self.hypothetical_main + self.main_margin_sum()
    }
}

struct WorkingLine {
    /// Index range `[start..end)` into the order-sorted `working` slice.
    start: usize,
    end: usize,
    cross_size: f32,
    logical_cross_start: f32,
    max_ascent: f32,
}

impl WorkingLine {
    #[inline]
    fn len(&self) -> usize {
        self.end - self.start
    }
}

// ===========================================================================
// 4. Core W3C CSS Flexbox Level 1 Layout Algorithm
// ===========================================================================

/// Computes the complete W3C CSS Flexbox Level 1 layout for `container` and `items`.
pub fn compute_flexbox_layout(
    container: &FlexContainerStyle,
    items: &[FlexItem],
) -> FlexLayoutResult {
    let dir = container.direction;
    let wrap = container.wrap;
    let is_row = dir.is_row();
    let main_gap = container.main_gap();
    let cross_gap = container.cross_gap();
    let definite_inner_main = container.definite_inner_main();
    let definite_inner_cross = container.definite_inner_cross();

    // Fast path for empty containers.
    if items.is_empty() {
        let container_width = container
            .width
            .map(non_neg)
            .unwrap_or_else(|| non_neg(container.padding.left + container.padding.right));
        let container_height = container
            .height
            .map(non_neg)
            .unwrap_or_else(|| non_neg(container.padding.top + container.padding.bottom));
        return FlexLayoutResult {
            container_width,
            container_height,
            items: Vec::new(),
            lines: Vec::new(),
        };
    }

    // -----------------------------------------------------------------------
    // Step 1 (§5.4 & §9.2): Build working items and stably sort by `order`.
    // -----------------------------------------------------------------------
    let mut working: Vec<WorkingItem> = Vec::with_capacity(items.len());
    for (source_index, item) in items.iter().enumerate() {
        let (min_main, max_main) = item.effective_main_bounds();
        let (min_cross, max_cross) = item.effective_cross_bounds();

        let flex_base_size = match item.flex_basis {
            FlexBasis::Px(px) => non_neg(px),
            FlexBasis::Percent(pct) => match definite_inner_main {
                Some(avail) => non_neg(avail * pct * 0.01),
                None => non_neg(item.intrinsic_max_content),
            },
            FlexBasis::Auto | FlexBasis::Content => non_neg(item.intrinsic_max_content),
        };

        let hypothetical_main = f32_clamp(flex_base_size, min_main, max_main);
        let hypothetical_cross = f32_clamp(non_neg(item.intrinsic_cross), min_cross, max_cross);
        let baseline = match item.baseline {
            Some(b) => f32_clamp(non_neg(b), 0.0, hypothetical_cross),
            None => hypothetical_cross,
        };

        working.push(WorkingItem {
            source_index,
            id: item.id,
            order: item.order,
            flex_grow: non_neg(item.flex_grow),
            flex_shrink: non_neg(item.flex_shrink),
            flex_base_size,
            hypothetical_main,
            min_main,
            max_main,
            min_cross,
            max_cross,
            hypothetical_cross,
            baseline,
            main_margin_start: item.margin.main_start(dir),
            main_margin_end: item.margin.main_end(dir),
            cross_margin_start: item.margin.cross_start(dir, wrap),
            cross_margin_end: item.margin.cross_end(dir, wrap),
            align: item.align_self.resolve(container.align_items),
            target_main: hypothetical_main,
            used_cross: hypothetical_cross,
            frozen: false,
            violation: 0.0,
            logical_main_pos: 0.0,
            logical_cross_pos: 0.0,
        });
    }

    // Rust's `slice::sort_by_key` is a stable sort: equal `order` preserves source order.
    working.sort_by_key(|it| it.order);

    // -----------------------------------------------------------------------
    // Step 2 (§9.3): Collect flex items into flex lines.
    // -----------------------------------------------------------------------
    let mut lines: Vec<WorkingLine> = Vec::new();
    if !wrap.is_wrap() || definite_inner_main.is_none() {
        lines.push(WorkingLine {
            start: 0,
            end: working.len(),
            cross_size: 0.0,
            logical_cross_start: 0.0,
            max_ascent: 0.0,
        });
    } else {
        let avail_main = definite_inner_main.unwrap_or(0.0);
        let mut line_start = 0usize;
        let mut line_used = 0.0f32;

        for idx in 0..working.len() {
            let item_outer = working[idx].outer_hypothetical_main();
            if idx == line_start {
                line_used = item_outer;
            } else if line_used + main_gap + item_outer <= avail_main + EPSILON {
                line_used += main_gap + item_outer;
            } else {
                lines.push(WorkingLine {
                    start: line_start,
                    end: idx,
                    cross_size: 0.0,
                    logical_cross_start: 0.0,
                    max_ascent: 0.0,
                });
                line_start = idx;
                line_used = item_outer;
            }
        }
        lines.push(WorkingLine {
            start: line_start,
            end: working.len(),
            cross_size: 0.0,
            logical_cross_start: 0.0,
            max_ascent: 0.0,
        });
    }

    // Resolve the container's inner main size if indefinite.
    let resolved_inner_main = match definite_inner_main {
        Some(avail) => avail,
        None => {
            let mut max_line_main = 0.0f32;
            for line in &lines {
                let n = line.len();
                let gap_total = if n > 1 {
                    main_gap * (n - 1) as f32
                } else {
                    0.0
                };
                let mut sum = gap_total;
                for it in &working[line.start..line.end] {
                    sum += it.outer_hypothetical_main();
                }
                max_line_main = f32_max(max_line_main, sum);
            }
            non_neg(max_line_main)
        }
    };

    // -----------------------------------------------------------------------
    // Step 3 (§9.7): Resolve flexible lengths for each flex line.
    // -----------------------------------------------------------------------
    for line in &lines {
        resolve_flexible_lengths(
            &mut working[line.start..line.end],
            resolved_inner_main,
            main_gap,
        );
    }

    // -----------------------------------------------------------------------
    // Step 4 (§9.4): Cross size determination for lines and items.
    // -----------------------------------------------------------------------
    let single_line_definite_cross = !wrap.is_wrap() && definite_inner_cross.is_some();
    for line in &mut lines {
        let slice = &working[line.start..line.end];
        let mut max_ascent = 0.0f32;
        let mut max_descent = 0.0f32;
        let mut has_baseline = false;
        let mut max_non_baseline = 0.0f32;

        for it in slice {
            if it.align == AlignItems::Baseline {
                has_baseline = true;
                let ascent = it.cross_margin_start + it.baseline;
                let descent = (it.hypothetical_cross - it.baseline) + it.cross_margin_end;
                max_ascent = f32_max(max_ascent, ascent);
                max_descent = f32_max(max_descent, descent);
            } else {
                let outer = it.hypothetical_cross + it.cross_margin_sum();
                max_non_baseline = f32_max(max_non_baseline, outer);
            }
        }

        line.max_ascent = max_ascent;
        let natural_cross = if has_baseline {
            f32_max(max_ascent + max_descent, max_non_baseline)
        } else {
            max_non_baseline
        };

        line.cross_size = if single_line_definite_cross {
            definite_inner_cross.unwrap_or(natural_cross)
        } else {
            non_neg(natural_cross)
        };
    }

    // §9.4 Step 9: `align-content: stretch` distributes remaining cross free space to lines.
    let total_cross_gaps = if lines.len() > 1 {
        cross_gap * (lines.len() - 1) as f32
    } else {
        0.0
    };
    let mut sum_lines_cross: f32 = lines.iter().map(|l| l.cross_size).sum();
    if wrap.is_wrap()
        && container.align_content == AlignContent::Stretch
        && !lines.is_empty()
    {
        if let Some(avail_cross) = definite_inner_cross {
            let leftover = avail_cross - (sum_lines_cross + total_cross_gaps);
            if leftover > EPSILON {
                let extra_per_line = leftover / lines.len() as f32;
                for line in &mut lines {
                    line.cross_size += extra_per_line;
                }
                sum_lines_cross += leftover;
            }
        }
    }

    // §9.4 Step 11: Resolve used cross size of each item (`Stretch` expands to line cross size).
    for line in &lines {
        for it in &mut working[line.start..line.end] {
            if it.align == AlignItems::Stretch {
                let stretched = non_neg(line.cross_size - it.cross_margin_sum());
                it.used_cross = f32_clamp(stretched, it.min_cross, it.max_cross);
            } else {
                it.used_cross = it.hypothetical_cross;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Step 5 (§9.5): Main-axis alignment (`justify-content`).
    // -----------------------------------------------------------------------
    for line in &lines {
        let slice = &mut working[line.start..line.end];
        let n = slice.len();
        let line_gap_total = if n > 1 {
            main_gap * (n - 1) as f32
        } else {
            0.0
        };
        let mut used_main = line_gap_total;
        for it in slice.iter() {
            used_main += it.target_main + it.main_margin_sum();
        }
        let free_main = resolved_inner_main - used_main;

        let (initial_offset, between_extra) =
            distribute_justify_content(container.justify_content, free_main, n);

        let mut cursor = initial_offset;
        for (i, it) in slice.iter_mut().enumerate() {
            it.logical_main_pos = cursor + it.main_margin_start;
            cursor += it.main_margin_start + it.target_main + it.main_margin_end;
            if i + 1 < n {
                cursor += main_gap + between_extra;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Step 6 (§9.6): Cross-axis alignment (`align-content`, `align-items`/`align-self`).
    // -----------------------------------------------------------------------
    let total_lines_cross = sum_lines_cross + total_cross_gaps;
    let resolved_inner_cross = definite_inner_cross.unwrap_or(total_lines_cross);
    let free_cross = resolved_inner_cross - total_lines_cross;

    let (cross_initial, cross_between_extra) = if !wrap.is_wrap() {
        (0.0, 0.0)
    } else {
        distribute_align_content(container.align_content, free_cross, lines.len())
    };

    let mut cross_cursor = cross_initial;
    let num_lines = lines.len();
    for (line_idx, line) in lines.iter_mut().enumerate() {
        line.logical_cross_start = cross_cursor;
        for it in &mut working[line.start..line.end] {
            let local_cross = match it.align {
                AlignItems::Stretch | AlignItems::FlexStart => it.cross_margin_start,
                AlignItems::FlexEnd => line.cross_size - it.used_cross - it.cross_margin_end,
                AlignItems::Center => {
                    it.cross_margin_start
                        + (line.cross_size - it.used_cross - it.cross_margin_sum()) * 0.5
                }
                AlignItems::Baseline => line.max_ascent - it.baseline,
            };
            it.logical_cross_pos = line.logical_cross_start + local_cross;
        }
        cross_cursor += line.cross_size;
        if line_idx + 1 < num_lines {
            cross_cursor += cross_gap + cross_between_extra;
        }
    }

    // -----------------------------------------------------------------------
    // Step 7: Mirror reversed axes and emit physical coordinates.
    // -----------------------------------------------------------------------
    let main_reversed = dir.is_reversed();
    let cross_reversed = wrap.is_reversed();
    let pad_left = container.padding.left;
    let pad_top = container.padding.top;

    let mut out_items: Vec<FlexItemLayout> = Vec::with_capacity(working.len());
    let mut out_lines: Vec<FlexLineLayout> = Vec::with_capacity(lines.len());

    for (line_idx, line) in lines.iter().enumerate() {
        let mut line_item_indices = Vec::with_capacity(line.len());
        let mut line_main_extent = 0.0f32;
        if line.len() > 0 {
            let gap_total = if line.len() > 1 {
                main_gap * (line.len() - 1) as f32
            } else {
                0.0
            };
            line_main_extent = gap_total;
            for it in &working[line.start..line.end] {
                line_main_extent += it.target_main + it.main_margin_sum();
            }
        }

        for idx in line.start..line.end {
            let it = &working[idx];
            let phys_main = if main_reversed {
                resolved_inner_main - (it.logical_main_pos + it.target_main)
            } else {
                it.logical_main_pos
            };
            let phys_cross = if cross_reversed {
                resolved_inner_cross - (it.logical_cross_pos + it.used_cross)
            } else {
                it.logical_cross_pos
            };

            let rect = if is_row {
                FlexRect {
                    x: pad_left + phys_main,
                    y: pad_top + phys_cross,
                    width: it.target_main,
                    height: it.used_cross,
                }
            } else {
                FlexRect {
                    x: pad_left + phys_cross,
                    y: pad_top + phys_main,
                    width: it.used_cross,
                    height: it.target_main,
                }
            };

            line_item_indices.push(out_items.len());
            out_items.push(FlexItemLayout {
                id: it.id,
                source_index: it.source_index,
                line_index: line_idx,
                rect,
                main_size: it.target_main,
                cross_size: it.used_cross,
            });
        }

        let phys_line_cross_start = if cross_reversed {
            resolved_inner_cross - (line.logical_cross_start + line.cross_size)
        } else {
            line.logical_cross_start
        };
        let line_cross_origin = if is_row {
            pad_top + phys_line_cross_start
        } else {
            pad_left + phys_line_cross_start
        };

        out_lines.push(FlexLineLayout {
            line_index: line_idx,
            main_size: line_main_extent,
            cross_start: line_cross_origin,
            cross_size: line.cross_size,
            item_indices: line_item_indices,
        });
    }

    let (container_width, container_height) = if is_row {
        (
            resolved_inner_main + container.padding.left + container.padding.right,
            resolved_inner_cross + container.padding.top + container.padding.bottom,
        )
    } else {
        (
            resolved_inner_cross + container.padding.left + container.padding.right,
            resolved_inner_main + container.padding.top + container.padding.bottom,
        )
    };

    FlexLayoutResult {
        container_width,
        container_height,
        items: out_items,
        lines: out_lines,
    }
}

/// Exact W3C CSS Flexbox §9.7 Flexible Lengths Resolution algorithm for a single flex line.
fn resolve_flexible_lengths(line: &mut [WorkingItem], container_inner_main: f32, main_gap: f32) {
    let n = line.len();
    if n == 0 {
        return;
    }

    let line_gap_total = if n > 1 {
        main_gap * (n - 1) as f32
    } else {
        0.0
    };

    // 1. Determine the used flex factor (grow vs shrink).
    let mut sum_outer_hypothetical = line_gap_total;
    for it in line.iter() {
        sum_outer_hypothetical += it.outer_hypothetical_main();
    }
    let growing = sum_outer_hypothetical < container_inner_main;

    // 2. Size inflexible items and freeze them.
    for it in line.iter_mut() {
        let factor = if growing {
            it.flex_grow
        } else {
            it.flex_shrink
        };
        let inflexible = factor == 0.0
            || (growing && it.flex_base_size > it.hypothetical_main)
            || (!growing && it.flex_base_size < it.hypothetical_main);

        if inflexible {
            it.target_main = it.hypothetical_main;
            it.frozen = true;
        } else {
            it.target_main = it.flex_base_size;
            it.frozen = false;
        }
        it.violation = 0.0;
    }

    // 3. Calculate initial free space.
    let initial_free_space = {
        let mut used = line_gap_total;
        for it in line.iter() {
            let base = if it.frozen {
                it.target_main
            } else {
                it.flex_base_size
            };
            used += base + it.main_margin_sum();
        }
        container_inner_main - used
    };

    // 4. Iterative freeze loop until all items are frozen.
    let max_iterations = n + 2;
    for _ in 0..max_iterations {
        let mut unfrozen_count = 0usize;
        let mut unfrozen_flex_sum = 0.0f32;
        let mut used = line_gap_total;

        for it in line.iter() {
            if it.frozen {
                used += it.target_main + it.main_margin_sum();
            } else {
                unfrozen_count += 1;
                unfrozen_flex_sum += if growing {
                    it.flex_grow
                } else {
                    it.flex_shrink
                };
                used += it.flex_base_size + it.main_margin_sum();
            }
        }

        if unfrozen_count == 0 {
            break;
        }

        // 4.c Calculate remaining free space (with `< 1.0` flex factor scaling).
        let mut remaining_free = container_inner_main - used;
        if unfrozen_flex_sum < 1.0 {
            let scaled_initial = initial_free_space * unfrozen_flex_sum;
            if f32_abs(scaled_initial) < f32_abs(remaining_free) {
                remaining_free = scaled_initial;
            }
        }

        // Distribute free space proportionally.
        if f32_abs(remaining_free) <= 1e-6 {
            for it in line.iter_mut() {
                if !it.frozen {
                    it.target_main = it.flex_base_size;
                }
            }
        } else if growing && remaining_free > 0.0 && unfrozen_flex_sum > 0.0 {
            for it in line.iter_mut() {
                if !it.frozen {
                    let ratio = it.flex_grow / unfrozen_flex_sum;
                    it.target_main = it.flex_base_size + remaining_free * ratio;
                }
            }
        } else if !growing && remaining_free < 0.0 {
            let mut scaled_shrink_sum = 0.0f32;
            for it in line.iter() {
                if !it.frozen {
                    scaled_shrink_sum += it.flex_shrink * it.flex_base_size;
                }
            }
            if scaled_shrink_sum > 0.0 {
                for it in line.iter_mut() {
                    if !it.frozen {
                        let scaled_factor = it.flex_shrink * it.flex_base_size;
                        let ratio = scaled_factor / scaled_shrink_sum;
                        it.target_main = it.flex_base_size + remaining_free * ratio;
                    }
                }
            } else {
                for it in line.iter_mut() {
                    if !it.frozen {
                        it.target_main = it.flex_base_size;
                    }
                }
            }
        } else {
            for it in line.iter_mut() {
                if !it.frozen {
                    it.target_main = it.flex_base_size;
                }
            }
        }

        // 4.d Fix min/max violations and accumulate total violation.
        let mut total_violation = 0.0f32;
        for it in line.iter_mut() {
            if !it.frozen {
                let unclamped = it.target_main;
                let clamped = f32_clamp(unclamped, it.min_main, it.max_main);
                let v = clamped - unclamped;
                it.target_main = clamped;
                it.violation = v;
                total_violation += v;
            }
        }

        // 4.e Freeze over-flexed items.
        if f32_abs(total_violation) <= EPSILON {
            for it in line.iter_mut() {
                it.frozen = true;
            }
            break;
        } else if total_violation > EPSILON {
            let mut froze_any = false;
            for it in line.iter_mut() {
                if !it.frozen && it.violation > EPSILON {
                    it.frozen = true;
                    froze_any = true;
                }
            }
            if !froze_any {
                for it in line.iter_mut() {
                    it.frozen = true;
                }
                break;
            }
        } else {
            let mut froze_any = false;
            for it in line.iter_mut() {
                if !it.frozen && it.violation < -EPSILON {
                    it.frozen = true;
                    froze_any = true;
                }
            }
            if !froze_any {
                for it in line.iter_mut() {
                    it.frozen = true;
                }
                break;
            }
        }
    }
}

/// Computes `(initial_offset, extra_between_items)` for `justify-content`.
#[inline]
fn distribute_justify_content(mode: JustifyContent, free_space: f32, count: usize) -> (f32, f32) {
    match mode {
        JustifyContent::FlexStart => (0.0, 0.0),
        JustifyContent::FlexEnd => (free_space, 0.0),
        JustifyContent::Center => (free_space * 0.5, 0.0),
        JustifyContent::SpaceBetween => {
            if count > 1 && free_space > 0.0 {
                (0.0, free_space / (count - 1) as f32)
            } else {
                // W3C §8.2 fallback to flex-start on overflow or single item.
                (0.0, 0.0)
            }
        }
        JustifyContent::SpaceAround => {
            if count > 0 && free_space > 0.0 {
                let slot = free_space / count as f32;
                (slot * 0.5, slot)
            } else {
                // W3C §8.2 fallback to center on overflow.
                (free_space * 0.5, 0.0)
            }
        }
        JustifyContent::SpaceEvenly => {
            if count > 0 && free_space > 0.0 {
                let slot = free_space / (count + 1) as f32;
                (slot, slot)
            } else {
                // Fallback to center on overflow.
                (free_space * 0.5, 0.0)
            }
        }
    }
}

/// Computes `(initial_offset, extra_between_lines)` for `align-content`.
#[inline]
fn distribute_align_content(mode: AlignContent, free_space: f32, line_count: usize) -> (f32, f32) {
    match mode {
        AlignContent::FlexStart | AlignContent::Stretch => (0.0, 0.0),
        AlignContent::FlexEnd => (free_space, 0.0),
        AlignContent::Center => (free_space * 0.5, 0.0),
        AlignContent::SpaceBetween => {
            if line_count > 1 && free_space > 0.0 {
                (0.0, free_space / (line_count - 1) as f32)
            } else {
                (0.0, 0.0)
            }
        }
        AlignContent::SpaceAround => {
            if line_count > 0 && free_space > 0.0 {
                let slot = free_space / line_count as f32;
                (slot * 0.5, slot)
            } else {
                (free_space * 0.5, 0.0)
            }
        }
        AlignContent::SpaceEvenly => {
            if line_count > 0 && free_space > 0.0 {
                let slot = free_space / (line_count + 1) as f32;
                (slot, slot)
            } else {
                (free_space * 0.5, 0.0)
            }
        }
    }
}

// ===========================================================================
// 5. Multi-Pass Intrinsic Sizing (W3C §9.9)
// ===========================================================================

/// Computes the flex container's main-axis intrinsic sizes `(min_content, max_content)`
/// including container main-axis padding and gaps (W3C CSS Flexbox §9.9.1).
///
/// - For single-line (`NoWrap`) containers, `min_content` is the sum of all items'
///   min-content contributions plus gaps and padding (since items cannot wrap).
/// - For multi-line (`Wrap` / `WrapReverse`) containers, `min_content` is the largest
///   single item's min-content contribution plus padding (since items can wrap onto
///   individual lines).
/// - `max_content` is the sum of all items' max-content contributions placed on a single
///   unwrapped line plus gaps and padding.
pub fn compute_container_intrinsic_sizes(
    container: &FlexContainerStyle,
    items: &[FlexItem],
) -> (f32, f32) {
    let dir = container.direction;
    let main_pad = non_neg(container.padding.main_sum(dir));
    if items.is_empty() {
        return (main_pad, main_pad);
    }

    let main_gap = container.main_gap();
    let total_gaps = if items.len() > 1 {
        main_gap * (items.len() - 1) as f32
    } else {
        0.0
    };

    let mut min_sum = 0.0f32;
    let mut min_max_item = 0.0f32;
    let mut max_sum = 0.0f32;

    for item in items {
        let (min_bound, max_bound) = item.effective_main_bounds();
        let margins = item.margin.main_sum(dir);

        let intrinsic_min = f32_clamp(non_neg(item.intrinsic_min_content), min_bound, max_bound);
        let intrinsic_max = f32_clamp(non_neg(item.intrinsic_max_content), min_bound, max_bound);

        let item_min_contrib = match item.flex_basis {
            FlexBasis::Px(px) => {
                let basis = f32_clamp(non_neg(px), min_bound, max_bound);
                if non_neg(item.flex_shrink) == 0.0 {
                    // Inflexible against shrinking: cannot be narrower than its definite basis.
                    f32_max(basis, intrinsic_min) + margins
                } else {
                    // Can shrink down to its clamped min-content size (or basis if smaller).
                    f32_min(basis, f32_max(intrinsic_min, min_bound)) + margins
                }
            }
            FlexBasis::Auto | FlexBasis::Content | FlexBasis::Percent(_) => {
                intrinsic_min + margins
            }
        };

        let item_max_contrib = match item.flex_basis {
            FlexBasis::Px(px) => {
                let basis = f32_clamp(non_neg(px), min_bound, max_bound);
                basis + margins
            }
            FlexBasis::Auto | FlexBasis::Content | FlexBasis::Percent(_) => {
                intrinsic_max + margins
            }
        };

        let item_min_contrib = non_neg(item_min_contrib);
        let item_max_contrib = f32_max(item_min_contrib, non_neg(item_max_contrib));

        min_sum += item_min_contrib;
        min_max_item = f32_max(min_max_item, item_min_contrib);
        max_sum += item_max_contrib;
    }

    let min_content = if container.wrap.is_wrap() {
        min_max_item + main_pad
    } else {
        min_sum + total_gaps + main_pad
    };

    let max_content = f32_max(min_content, max_sum + total_gaps + main_pad);
    (min_content, max_content)
}

// ===========================================================================
// 6. Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn approx_eq(a: f32, b: f32) -> bool {
        f32_abs(a - b) < 1e-2
    }

    fn assert_approx(actual: f32, expected: f32, label: &str) {
        assert!(
            approx_eq(actual, expected),
            "{}: expected {}, got {}",
            label,
            expected,
            actual
        );
    }

    #[test]
    fn test_flex_grow_proportional_and_max_width_freeze_redistribution() {
        // Container: 400px wide row.
        // 3 items: grow 1, grow 2 (max_main = 120), grow 1.
        // Pass 1: 100, 200, 100 -> item 2 clamps to 120 (violation -80) and freezes.
        // Pass 2: remaining 280px split 1:1 -> 140, 120, 140.
        let container = FlexContainerStyle {
            width: Some(400.0),
            height: Some(50.0),
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_grow = 1.0;
        a.flex_basis = FlexBasis::Px(0.0);

        let mut b = FlexItem::new(2);
        b.flex_grow = 2.0;
        b.flex_basis = FlexBasis::Px(0.0);
        b.max_main = Some(120.0);

        let mut c = FlexItem::new(3);
        c.flex_grow = 1.0;
        c.flex_basis = FlexBasis::Px(0.0);

        let layout = compute_flexbox_layout(&container, &[a, b, c]);
        assert_eq!(layout.lines.len(), 1);
        let ra = layout.item_by_id(1).unwrap().rect;
        let rb = layout.item_by_id(2).unwrap().rect;
        let rc = layout.item_by_id(3).unwrap().rect;

        assert_approx(ra.x, 0.0, "a.x");
        assert_approx(ra.width, 140.0, "a.width");
        assert_approx(rb.x, 140.0, "b.x");
        assert_approx(rb.width, 120.0, "b.width");
        assert_approx(rc.x, 260.0, "c.x");
        assert_approx(rc.width, 140.0, "c.width");
    }

    #[test]
    fn test_flex_grow_sub_unit_sum_scales_initial_free_space() {
        // W3C §9.7 step 4.c: sum of flex-grow = 0.5 < 1.0.
        // Container = 400px, two 100px items -> initial free space = 200px.
        // Scaled free space = 200 * 0.5 = 100px -> each grows by 50px to 150px.
        let container = FlexContainerStyle {
            width: Some(400.0),
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Px(100.0);
        a.flex_grow = 0.25;

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Px(100.0);
        b.flex_grow = 0.25;

        let layout = compute_flexbox_layout(&container, &[a, b]);
        assert_approx(layout.item_by_id(1).unwrap().rect.width, 150.0, "a.width");
        assert_approx(layout.item_by_id(2).unwrap().rect.width, 150.0, "b.width");
    }

    #[test]
    fn test_flex_shrink_weighted_by_basis_with_min_width_clamping() {
        // Container: 300px wide.
        // Item 1: basis 200, shrink 1, min_main 160.
        // Item 2: basis 200, shrink 2.
        // Item 3: basis 100, shrink 1.
        // Pass 1: deficit = -200, weights = 200, 400, 100 (sum 700).
        //   Item 1 -> 200 - 57.14 = 142.86 -> clamps to 160 and freezes!
        // Pass 2: remaining = 300 - 160 = 140, items 2 & 3 bases = 300 (deficit -160).
        //   Weights = 400, 100 (sum 500).
        //   Item 2 -> 200 - 160 * 0.8 = 72.
        //   Item 3 -> 100 - 160 * 0.2 = 68.
        let container = FlexContainerStyle {
            width: Some(300.0),
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Px(200.0);
        a.flex_shrink = 1.0;
        a.min_main = Some(160.0);

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Px(200.0);
        b.flex_shrink = 2.0;

        let mut c = FlexItem::new(3);
        c.flex_basis = FlexBasis::Px(100.0);
        c.flex_shrink = 1.0;

        let layout = compute_flexbox_layout(&container, &[a, b, c]);
        let ra = layout.item_by_id(1).unwrap().rect;
        let rb = layout.item_by_id(2).unwrap().rect;
        let rc = layout.item_by_id(3).unwrap().rect;

        assert_approx(ra.width, 160.0, "a.width");
        assert_approx(rb.width, 72.0, "b.width");
        assert_approx(rc.width, 68.0, "c.width");
        assert_approx(ra.width + rb.width + rc.width, 300.0, "total width");
        assert_approx(rb.x, 160.0, "b.x");
        assert_approx(rc.x, 232.0, "c.x");
    }

    #[test]
    fn test_flex_wrap_multiline_with_row_and_column_gaps() {
        // 300px wide, Wrap, column_gap = 20, row_gap = 15.
        // 5 items of 100x40 -> 2 + 2 + 1 across 3 lines.
        let container = FlexContainerStyle {
            width: Some(300.0),
            wrap: FlexWrap::Wrap,
            column_gap: 20.0,
            row_gap: 15.0,
            ..FlexContainerStyle::default()
        };

        let mut items = Vec::new();
        for id in 1..=5 {
            let mut it = FlexItem::new(id);
            it.flex_basis = FlexBasis::Px(100.0);
            it.flex_shrink = 0.0;
            it.intrinsic_cross = 40.0;
            items.push(it);
        }

        let layout = compute_flexbox_layout(&container, &items);
        assert_eq!(layout.lines.len(), 3);
        assert_approx(layout.container_height, 150.0, "container_height");

        let r1 = layout.item_by_id(1).unwrap().rect;
        let r2 = layout.item_by_id(2).unwrap().rect;
        let r3 = layout.item_by_id(3).unwrap().rect;
        let r4 = layout.item_by_id(4).unwrap().rect;
        let r5 = layout.item_by_id(5).unwrap().rect;

        assert_approx(r1.x, 0.0, "r1.x");
        assert_approx(r1.y, 0.0, "r1.y");
        assert_approx(r2.x, 120.0, "r2.x");
        assert_approx(r2.y, 0.0, "r2.y");
        assert_approx(r3.x, 0.0, "r3.x");
        assert_approx(r3.y, 55.0, "r3.y");
        assert_approx(r4.x, 120.0, "r4.x");
        assert_approx(r4.y, 55.0, "r4.y");
        assert_approx(r5.x, 0.0, "r5.x");
        assert_approx(r5.y, 110.0, "r5.y");
    }

    #[test]
    fn test_justify_content_all_modes() {
        // 300px wide, 3 items of 50px -> free space = 150px.
        let make_items = || {
            (1..=3)
                .map(|id| {
                    let mut it = FlexItem::new(id);
                    it.flex_basis = FlexBasis::Px(50.0);
                    it.flex_shrink = 0.0;
                    it.intrinsic_cross = 20.0;
                    it
                })
                .collect::<Vec<_>>()
        };

        let cases = [
            (JustifyContent::FlexStart, [0.0, 50.0, 100.0]),
            (JustifyContent::FlexEnd, [150.0, 200.0, 250.0]),
            (JustifyContent::Center, [75.0, 125.0, 175.0]),
            (JustifyContent::SpaceBetween, [0.0, 125.0, 250.0]),
            (JustifyContent::SpaceAround, [25.0, 125.0, 225.0]),
            (JustifyContent::SpaceEvenly, [37.5, 125.0, 212.5]),
        ];

        for (mode, expected_xs) in cases {
            let container = FlexContainerStyle {
                width: Some(300.0),
                justify_content: mode,
                ..FlexContainerStyle::default()
            };
            let layout = compute_flexbox_layout(&container, &make_items());
            for (idx, expected_x) in expected_xs.iter().enumerate() {
                let actual_x = layout.item_by_id((idx + 1) as u64).unwrap().rect.x;
                assert_approx(actual_x, *expected_x, "justify-content x");
            }
        }
    }

    #[test]
    fn test_align_items_stretch_center_flex_end_and_align_self() {
        let container = FlexContainerStyle {
            width: Some(400.0),
            height: Some(200.0),
            align_items: AlignItems::Stretch,
            ..FlexContainerStyle::default()
        };

        let mut stretched = FlexItem::new(1);
        stretched.flex_basis = FlexBasis::Px(80.0);
        stretched.intrinsic_cross = 30.0;

        let mut stretched_capped = FlexItem::new(2);
        stretched_capped.flex_basis = FlexBasis::Px(80.0);
        stretched_capped.max_cross = Some(120.0);

        let mut centered = FlexItem::new(3);
        centered.flex_basis = FlexBasis::Px(80.0);
        centered.intrinsic_cross = 40.0;
        centered.align_self = AlignSelf::Center;

        let mut end = FlexItem::new(4);
        end.flex_basis = FlexBasis::Px(80.0);
        end.intrinsic_cross = 50.0;
        end.align_self = AlignSelf::FlexEnd;

        let layout = compute_flexbox_layout(
            &container,
            &[stretched, stretched_capped, centered, end],
        );

        let r1 = layout.item_by_id(1).unwrap().rect;
        let r2 = layout.item_by_id(2).unwrap().rect;
        let r3 = layout.item_by_id(3).unwrap().rect;
        let r4 = layout.item_by_id(4).unwrap().rect;

        assert_approx(r1.y, 0.0, "stretched.y");
        assert_approx(r1.height, 200.0, "stretched.height");
        assert_approx(r2.y, 0.0, "capped.y");
        assert_approx(r2.height, 120.0, "capped.height");
        assert_approx(r3.y, 80.0, "centered.y");
        assert_approx(r3.height, 40.0, "centered.height");
        assert_approx(r4.y, 150.0, "end.y");
        assert_approx(r4.height, 50.0, "end.height");
    }

    #[test]
    fn test_align_items_baseline_alignment() {
        // 3 items aligned by baseline:
        // Item 1: height 40, baseline 30 (ascent 30, descent 10)
        // Item 2: height 60, baseline 15 (ascent 15, descent 45)
        // Item 3: height 50, baseline 40 (ascent 40, descent 10)
        // max_ascent = 40, max_descent = 45 -> line cross_size = 85.
        // y offsets: item 1 = 10, item 2 = 25, item 3 = 0.
        let container = FlexContainerStyle {
            width: Some(300.0),
            align_items: AlignItems::Baseline,
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Px(50.0);
        a.intrinsic_cross = 40.0;
        a.baseline = Some(30.0);

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Px(50.0);
        b.intrinsic_cross = 60.0;
        b.baseline = Some(15.0);

        let mut c = FlexItem::new(3);
        c.flex_basis = FlexBasis::Px(50.0);
        c.intrinsic_cross = 50.0;
        c.baseline = Some(40.0);

        let layout = compute_flexbox_layout(&container, &[a, b, c]);
        assert_approx(layout.container_height, 85.0, "line height");
        assert_approx(layout.item_by_id(1).unwrap().rect.y, 10.0, "a.y");
        assert_approx(layout.item_by_id(2).unwrap().rect.y, 25.0, "b.y");
        assert_approx(layout.item_by_id(3).unwrap().rect.y, 0.0, "c.y");
    }

    #[test]
    fn test_order_stable_sorting() {
        let container = FlexContainerStyle {
            width: Some(600.0),
            ..FlexContainerStyle::default()
        };

        let orders = [(1, 2), (2, 0), (3, -1), (4, 0), (5, 2), (6, -1)];
        let items: Vec<FlexItem> = orders
            .iter()
            .map(|&(id, ord)| {
                let mut it = FlexItem::new(id);
                it.order = ord;
                it.flex_basis = FlexBasis::Px(50.0);
                it.flex_shrink = 0.0;
                it
            })
            .collect();

        let layout = compute_flexbox_layout(&container, &items);
        let visual_ids: Vec<u64> = layout.items.iter().map(|it| it.id).collect();
        assert_eq!(visual_ids, vec![3, 6, 2, 4, 1, 5]);

        // Verify x positions follow visual order monotonically.
        for (i, item_layout) in layout.items.iter().enumerate() {
            assert_approx(item_layout.rect.x, (i as f32) * 50.0, "ordered x");
        }
    }

    #[test]
    fn test_row_reverse_and_column_reverse() {
        // RowReverse with asymmetric margin on item 1.
        let row_rev = FlexContainerStyle {
            direction: FlexDirection::RowReverse,
            width: Some(300.0),
            height: Some(50.0),
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Px(50.0);
        a.flex_shrink = 0.0;
        a.margin = Edges::new(0.0, 10.0, 0.0, 0.0); // 10px right margin

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Px(40.0);
        b.flex_shrink = 0.0;

        let layout = compute_flexbox_layout(&row_rev, &[a, b]);
        let ra = layout.item_by_id(1).unwrap().rect;
        let rb = layout.item_by_id(2).unwrap().rect;
        // Item 1 placed at right edge minus 10px margin -> x = 240..290.
        // Item 2 immediately to its left -> x = 200..240.
        assert_approx(ra.x, 240.0, "row-reverse a.x");
        assert_approx(rb.x, 200.0, "row-reverse b.x");

        // ColumnReverse.
        let col_rev = FlexContainerStyle {
            direction: FlexDirection::ColumnReverse,
            width: Some(100.0),
            height: Some(200.0),
            row_gap: 10.0,
            ..FlexContainerStyle::default()
        };

        let mut c1 = FlexItem::new(1);
        c1.flex_basis = FlexBasis::Px(40.0);
        c1.flex_shrink = 0.0;

        let mut c2 = FlexItem::new(2);
        c2.flex_basis = FlexBasis::Px(60.0);
        c2.flex_shrink = 0.0;

        let col_layout = compute_flexbox_layout(&col_rev, &[c1, c2]);
        let rc1 = col_layout.item_by_id(1).unwrap().rect;
        let rc2 = col_layout.item_by_id(2).unwrap().rect;
        // c1 at bottom: y = 160..200; gap 10; c2 above: y = 90..150.
        assert_approx(rc1.y, 160.0, "col-reverse c1.y");
        assert_approx(rc1.height, 40.0, "col-reverse c1.h");
        assert_approx(rc2.y, 90.0, "col-reverse c2.y");
        assert_approx(rc2.height, 60.0, "col-reverse c2.h");
    }

    #[test]
    fn test_wrap_reverse_and_align_content_space_between() {
        // 100px wide, 200px tall, WrapReverse, AlignContent::SpaceBetween.
        // 2 items of 80x40 -> 2 lines of height 40 each.
        // Logical line 0 at cross 0..40, logical line 1 at cross 160..200.
        // WrapReverse mirrors cross axis:
        //   line 0 -> physical y = 160..200
        //   line 1 -> physical y = 0..40
        let container = FlexContainerStyle {
            width: Some(100.0),
            height: Some(200.0),
            wrap: FlexWrap::WrapReverse,
            align_content: AlignContent::SpaceBetween,
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Px(80.0);
        a.flex_shrink = 0.0;
        a.intrinsic_cross = 40.0;

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Px(80.0);
        b.flex_shrink = 0.0;
        b.intrinsic_cross = 40.0;

        let layout = compute_flexbox_layout(&container, &[a, b]);
        assert_eq!(layout.lines.len(), 2);
        assert_approx(layout.item_by_id(1).unwrap().rect.y, 160.0, "line 0 mirrored y");
        assert_approx(layout.item_by_id(2).unwrap().rect.y, 0.0, "line 1 mirrored y");
    }

    #[test]
    fn test_intrinsic_min_content_and_max_content_sizing() {
        let mut a = FlexItem::new(1);
        a.intrinsic_min_content = 40.0;
        a.intrinsic_max_content = 120.0;
        a.margin = Edges::symmetric(0.0, 5.0); // +10 main margin

        let mut b = FlexItem::new(2);
        b.intrinsic_min_content = 70.0;
        b.intrinsic_max_content = 150.0;

        let mut c = FlexItem::new(3);
        c.flex_basis = FlexBasis::Px(80.0);
        c.flex_shrink = 0.0; // cannot shrink below 80
        c.intrinsic_min_content = 20.0;
        c.intrinsic_max_content = 80.0;

        // NoWrap container with 10px column_gap and 12px horizontal padding (6 each side).
        let nowrap = FlexContainerStyle {
            wrap: FlexWrap::NoWrap,
            column_gap: 10.0,
            padding: Edges::symmetric(0.0, 6.0),
            ..FlexContainerStyle::default()
        };
        let (min_nw, max_nw) = compute_container_intrinsic_sizes(&nowrap, &[a, b, c]);
        // min = (50 + 70 + 80) + 20 (gaps) + 12 (pad) = 232
        // max = (130 + 150 + 80) + 20 (gaps) + 12 (pad) = 392
        assert_approx(min_nw, 232.0, "nowrap min_content");
        assert_approx(max_nw, 392.0, "nowrap max_content");

        // Wrap container: min_content is largest single item (80) + padding (12) = 92.
        let wrap = FlexContainerStyle {
            wrap: FlexWrap::Wrap,
            ..nowrap
        };
        let (min_w, max_w) = compute_container_intrinsic_sizes(&wrap, &[a, b, c]);
        assert_approx(min_w, 92.0, "wrap min_content");
        assert_approx(max_w, 392.0, "wrap max_content");
    }

    #[test]
    fn test_padding_margins_and_percent_flex_basis() {
        // Container: 420px wide, 10px padding all around -> 400px inner width.
        // Item 1: 25% basis (100px), left margin 10px.
        // Item 2: 50% basis (200px), left margin 5px.
        let container = FlexContainerStyle {
            width: Some(420.0),
            height: Some(120.0),
            padding: Edges::all(10.0),
            ..FlexContainerStyle::default()
        };

        let mut a = FlexItem::new(1);
        a.flex_basis = FlexBasis::Percent(25.0);
        a.flex_shrink = 0.0;
        a.margin = Edges::new(5.0, 0.0, 5.0, 10.0);

        let mut b = FlexItem::new(2);
        b.flex_basis = FlexBasis::Percent(50.0);
        b.flex_shrink = 0.0;
        b.margin = Edges::new(0.0, 0.0, 0.0, 5.0);

        let layout = compute_flexbox_layout(&container, &[a, b]);
        let ra = layout.item_by_id(1).unwrap().rect;
        let rb = layout.item_by_id(2).unwrap().rect;

        assert_approx(ra.x, 20.0, "a.x (pad 10 + margin 10)");
        assert_approx(ra.y, 15.0, "a.y (pad 10 + margin 5)");
        assert_approx(ra.width, 100.0, "a.width (25% of 400)");
        assert_approx(ra.height, 90.0, "a.height (100 inner - 10 v-margin)");
        assert_approx(rb.x, 125.0, "b.x (20 + 100 + 5)");
        assert_approx(rb.width, 200.0, "b.width (50% of 400)");
    }

    #[test]
    fn test_cascading_multi_pass_freeze_convergence() {
        // 4 items in 400px container, all flex_grow = 1, basis = 0.
        // Item 1 max = 50, Item 2 max = 110, Items 3 & 4 unconstrained.
        // Pass 1: all get 100 -> item 1 clamps to 50 (violation -50) and freezes.
        // Pass 2: remaining 350 split among 3 -> 116.67 each -> item 2 clamps to 110 and freezes!
        // Pass 3: remaining 240 split among 2 -> 120 each!
        let container = FlexContainerStyle {
            width: Some(400.0),
            ..FlexContainerStyle::default()
        };

        let mut items = Vec::new();
        for (id, max_m) in [(1, Some(50.0)), (2, Some(110.0)), (3, None), (4, None)] {
            let mut it = FlexItem::new(id);
            it.flex_grow = 1.0;
            it.flex_basis = FlexBasis::Px(0.0);
            it.max_main = max_m;
            items.push(it);
        }

        let layout = compute_flexbox_layout(&container, &items);
        assert_approx(layout.item_by_id(1).unwrap().rect.width, 50.0, "item 1");
        assert_approx(layout.item_by_id(2).unwrap().rect.width, 110.0, "item 2");
        assert_approx(layout.item_by_id(3).unwrap().rect.width, 120.0, "item 3");
        assert_approx(layout.item_by_id(4).unwrap().rect.width, 120.0, "item 4");
    }

    #[test]
    fn test_empty_container_and_min_beats_max_edge_cases() {
        let empty_container = FlexContainerStyle {
            padding: Edges::new(4.0, 8.0, 6.0, 12.0),
            ..FlexContainerStyle::default()
        };
        let empty_layout = compute_flexbox_layout(&empty_container, &[]);
        assert!(empty_layout.items.is_empty());
        assert!(empty_layout.lines.is_empty());
        assert_approx(empty_layout.container_width, 20.0, "empty width");
        assert_approx(empty_layout.container_height, 10.0, "empty height");

        // CSS rule: min-width wins when min-width > max-width.
        let container = FlexContainerStyle {
            width: Some(200.0),
            ..FlexContainerStyle::default()
        };
        let mut item = FlexItem::new(1);
        item.flex_basis = FlexBasis::Px(50.0);
        item.min_main = Some(120.0);
        item.max_main = Some(80.0);

        let layout = compute_flexbox_layout(&container, &[item]);
        assert_approx(layout.item_by_id(1).unwrap().rect.width, 120.0, "min beats max");
    }
}
