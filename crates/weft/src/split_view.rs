// SPDX-License-Identifier: GPL-3.0-only
//! Resizable split-pane layout (`SplitView`): horizontal or vertical divider with
//! minimum-pane constraints, double-click snap-to-50%, collapsible sidebar state,
//! and a self-contained pointer drag state machine.

#![forbid(unsafe_code)]

use crate::geom::{Point, Rect};
use crate::input::{Button, Pointer, PointerKind};

/// Maximum interval between two clicks on the divider to count as a double-click.
pub const DOUBLE_CLICK_MS: u64 = 400;
/// Maximum pointer travel (logical pixels) between two clicks to count as a double-click.
pub const DOUBLE_CLICK_DIST_PX: f32 = 6.0;
/// Default divider visual thickness in logical pixels.
pub const DEFAULT_DIVIDER_THICKNESS: f32 = 6.0;
/// Default extra grab slop on each side of the divider in logical pixels.
pub const DEFAULT_HIT_SLOP: f32 = 2.0;
/// Default minimum pane extent in logical pixels.
pub const DEFAULT_MIN_PANE: f32 = 80.0;

/// Orientation of a [`SplitView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// Left (`Primary`) and right (`Secondary`) panes separated by a vertical divider.
    Horizontal,
    /// Top (`Primary`) and bottom (`Secondary`) panes separated by a horizontal divider.
    Vertical,
}

/// Which side of a [`SplitView`] is referenced (e.g., for collapsible sidebars).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitPane {
    Primary,
    Secondary,
}

/// Computed rectangles for a [`SplitView`] within a container `Rect`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitLayout {
    pub primary: Rect,
    pub divider: Rect,
    pub secondary: Rect,
    pub collapsed: Option<SplitPane>,
}

/// Outcome of a pointer or state interaction on a [`SplitView`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplitEvent {
    None,
    HoverDivider(bool),
    DragStarted,
    RatioChanged(f32),
    DragEnded(f32),
    SnappedToCenter,
    CollapsedChanged(Option<SplitPane>),
}

/// Resizable two-pane split container with min-pane constraints, double-click
/// snap-to-50%, collapsible pane support, and pointer drag state machine.
#[derive(Clone, Debug, PartialEq)]
pub struct SplitView {
    axis: SplitAxis,
    ratio: f32,
    saved_ratio: f32,
    min_primary: f32,
    min_secondary: f32,
    divider_thickness: f32,
    hit_slop: f32,
    collapsed: Option<SplitPane>,
    dragging: bool,
    drag_offset: f32,
    hovered: bool,
    last_click_ms: Option<u64>,
    last_click_pos: Option<Point>,
}

impl Default for SplitView {
    fn default() -> Self {
        Self::horizontal()
    }
}

impl SplitView {
    /// Creates a new `SplitView` with a 50/50 split and default constraints.
    pub fn new(axis: SplitAxis) -> Self {
        Self {
            axis,
            ratio: 0.5,
            saved_ratio: 0.5,
            min_primary: DEFAULT_MIN_PANE,
            min_secondary: DEFAULT_MIN_PANE,
            divider_thickness: DEFAULT_DIVIDER_THICKNESS,
            hit_slop: DEFAULT_HIT_SLOP,
            collapsed: None,
            dragging: false,
            drag_offset: 0.0,
            hovered: false,
            last_click_ms: None,
            last_click_pos: None,
        }
    }

    pub fn horizontal() -> Self {
        Self::new(SplitAxis::Horizontal)
    }

    pub fn vertical() -> Self {
        Self::new(SplitAxis::Vertical)
    }

    /// Sets the initial split ratio, clamped to `0.0..=1.0`.
    pub fn with_ratio(mut self, ratio: f32) -> Self {
        let r = clamp_unit(ratio);
        self.ratio = r;
        self.saved_ratio = r;
        self
    }

    /// Sets minimum logical pixel sizes for primary and secondary panes.
    pub fn with_min_panes(mut self, min_primary: f32, min_secondary: f32) -> Self {
        self.min_primary = min_primary.max(0.0);
        self.min_secondary = min_secondary.max(0.0);
        self
    }

    /// Sets the divider bar thickness in logical pixels.
    pub fn with_divider_thickness(mut self, px: f32) -> Self {
        self.divider_thickness = px.max(1.0);
        self
    }

    /// Sets extra hit-test slop on each side of the divider in logical pixels.
    pub fn with_hit_slop(mut self, px: f32) -> Self {
        self.hit_slop = px.max(0.0);
        self
    }

    pub fn axis(&self) -> SplitAxis {
        self.axis
    }

    pub fn ratio(&self) -> f32 {
        self.ratio
    }

    pub fn min_primary(&self) -> f32 {
        self.min_primary
    }

    pub fn min_secondary(&self) -> f32 {
        self.min_secondary
    }

    pub fn divider_thickness(&self) -> f32 {
        self.divider_thickness
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn collapsed(&self) -> Option<SplitPane> {
        self.collapsed
    }

    /// Updates the split ratio, clamping it to honor minimum pane sizes within `bounds`.
    pub fn set_ratio(&mut self, ratio: f32, bounds: Rect) -> f32 {
        let clamped = self.clamp_ratio(ratio, bounds);
        self.ratio = clamped;
        if self.collapsed.is_none() {
            self.saved_ratio = clamped;
        }
        clamped
    }

    /// Collapses `pane` (e.g., hiding a sidebar), remembering the current ratio for later expansion.
    pub fn collapse(&mut self, pane: SplitPane) -> SplitEvent {
        if self.collapsed == Some(pane) {
            return SplitEvent::None;
        }
        if self.collapsed.is_none() {
            self.saved_ratio = self.ratio;
        }
        self.collapsed = Some(pane);
        self.dragging = false;
        SplitEvent::CollapsedChanged(self.collapsed)
    }

    /// Restores both panes to the ratio saved before collapsing.
    pub fn expand(&mut self) -> SplitEvent {
        if self.collapsed.is_none() {
            return SplitEvent::None;
        }
        self.collapsed = None;
        self.ratio = self.saved_ratio;
        SplitEvent::CollapsedChanged(None)
    }

    /// Toggles collapsed state for `pane`.
    pub fn toggle_collapse(&mut self, pane: SplitPane) -> SplitEvent {
        if self.collapsed == Some(pane) {
            self.expand()
        } else {
            self.collapse(pane)
        }
    }

    /// Snaps the divider to 50% (clamped to min-pane constraints) and expands if collapsed.
    pub fn snap_to_center(&mut self, bounds: Rect) -> SplitEvent {
        self.collapsed = None;
        self.dragging = false;
        let r = self.clamp_ratio(0.5, bounds);
        self.ratio = r;
        self.saved_ratio = r;
        SplitEvent::SnappedToCenter
    }

    /// Cancels an active divider drag without changing the current ratio.
    pub fn cancel_drag(&mut self) -> SplitEvent {
        if self.dragging {
            self.dragging = false;
            SplitEvent::DragEnded(self.ratio)
        } else {
            SplitEvent::None
        }
    }

    /// Computes pane and divider rectangles within `bounds`.
    pub fn layout(&self, bounds: Rect) -> SplitLayout {
        if bounds.is_empty() {
            return SplitLayout {
                primary: Rect::ZERO,
                divider: Rect::ZERO,
                secondary: Rect::ZERO,
                collapsed: self.collapsed,
            };
        }
        let total = self.axis_extent(bounds);
        let div = self.divider_thickness.min(total);
        let avail = (total - div).max(0.0);

        let primary_extent = match self.collapsed {
            Some(SplitPane::Primary) => 0.0,
            Some(SplitPane::Secondary) => avail,
            None => self.clamp_primary_extent(avail * self.ratio, avail),
        };
        let secondary_extent = (avail - primary_extent).max(0.0);

        let (primary, divider, secondary) = match self.axis {
            SplitAxis::Horizontal => (
                Rect::new(bounds.x, bounds.y, primary_extent, bounds.h),
                Rect::new(bounds.x + primary_extent, bounds.y, div, bounds.h),
                Rect::new(bounds.x + primary_extent + div, bounds.y, secondary_extent, bounds.h),
            ),
            SplitAxis::Vertical => (
                Rect::new(bounds.x, bounds.y, bounds.w, primary_extent),
                Rect::new(bounds.x, bounds.y + primary_extent, bounds.w, div),
                Rect::new(bounds.x, bounds.y + primary_extent + div, bounds.w, secondary_extent),
            ),
        };

        SplitLayout { primary, divider, secondary, collapsed: self.collapsed }
    }

    /// Hit-test rectangle for grabbing the divider (expanded by `hit_slop` along the split axis).
    pub fn divider_hit_rect(&self, bounds: Rect) -> Rect {
        let d = self.layout(bounds).divider;
        if d.is_empty() {
            return Rect::ZERO;
        }
        let slop = self.hit_slop;
        let expanded = match self.axis {
            SplitAxis::Horizontal => Rect::new(d.x - slop, d.y, d.w + 2.0 * slop, d.h),
            SplitAxis::Vertical => Rect::new(d.x, d.y - slop, d.w, d.h + 2.0 * slop),
        };
        expanded.intersect(&bounds)
    }

    /// Processes a pointer event against `bounds` at timestamp `now_ms`.
    pub fn handle_pointer(&mut self, pointer: Pointer, bounds: Rect, now_ms: u64) -> SplitEvent {
        let pos = Point::new(pointer.x, pointer.y);
        let hit = self.divider_hit_rect(bounds);
        match pointer.kind {
            PointerKind::Down(Button::Left) => {
                if !hit.contains(pos) {
                    return SplitEvent::None;
                }
                if self.is_double_click(pos, now_ms) {
                    self.last_click_ms = None;
                    self.last_click_pos = None;
                    return self.snap_to_center(bounds);
                }
                self.last_click_ms = Some(now_ms);
                self.last_click_pos = Some(pos);
                let div = self.layout(bounds).divider;
                self.drag_offset = self.axis_coord(pos) - self.axis_origin(div);
                self.dragging = true;
                self.hovered = true;
                SplitEvent::DragStarted
            }
            PointerKind::Move => {
                if self.dragging {
                    let total = self.axis_extent(bounds);
                    let div = self.divider_thickness.min(total);
                    let avail = (total - div).max(0.0);
                    if avail <= 0.0 {
                        return SplitEvent::None;
                    }
                    // Dragging out of a collapsed state uncollapses seamlessly.
                    if self.collapsed.is_some() {
                        self.collapsed = None;
                    }
                    let raw_primary = self.axis_coord(pos) - self.axis_origin(bounds) - self.drag_offset;
                    let clamped = self.clamp_primary_extent(raw_primary, avail);
                    let new_ratio = clamp_unit(clamped / avail);
                    self.ratio = new_ratio;
                    self.saved_ratio = new_ratio;
                    return SplitEvent::RatioChanged(new_ratio);
                }
                let now_hovered = hit.contains(pos);
                if now_hovered != self.hovered {
                    self.hovered = now_hovered;
                    SplitEvent::HoverDivider(now_hovered)
                } else {
                    SplitEvent::None
                }
            }
            PointerKind::Up(Button::Left) => {
                if self.dragging {
                    self.dragging = false;
                    self.hovered = hit.contains(pos);
                    SplitEvent::DragEnded(self.ratio)
                } else {
                    SplitEvent::None
                }
            }
            PointerKind::Leave => {
                if !self.dragging && self.hovered {
                    self.hovered = false;
                    SplitEvent::HoverDivider(false)
                } else {
                    SplitEvent::None
                }
            }
            _ => SplitEvent::None,
        }
    }

    fn is_double_click(&self, pos: Point, now_ms: u64) -> bool {
        let (Some(prev_ms), Some(prev_pos)) = (self.last_click_ms, self.last_click_pos) else {
            return false;
        };
        if now_ms < prev_ms || now_ms - prev_ms > DOUBLE_CLICK_MS {
            return false;
        }
        let dx = pos.x - prev_pos.x;
        let dy = pos.y - prev_pos.y;
        libm::hypotf(dx, dy) <= DOUBLE_CLICK_DIST_PX
    }

    fn axis_extent(&self, r: Rect) -> f32 {
        match self.axis {
            SplitAxis::Horizontal => r.w,
            SplitAxis::Vertical => r.h,
        }
    }

    fn axis_origin(&self, r: Rect) -> f32 {
        match self.axis {
            SplitAxis::Horizontal => r.x,
            SplitAxis::Vertical => r.y,
        }
    }

    fn axis_coord(&self, p: Point) -> f32 {
        match self.axis {
            SplitAxis::Horizontal => p.x,
            SplitAxis::Vertical => p.y,
        }
    }

    fn clamp_primary_extent(&self, desired: f32, avail: f32) -> f32 {
        if avail <= 0.0 {
            return 0.0;
        }
        let min_sum = self.min_primary + self.min_secondary;
        if min_sum > avail {
            if min_sum <= 0.0 {
                return avail * 0.5;
            }
            return avail * (self.min_primary / min_sum);
        }
        desired.clamp(self.min_primary, avail - self.min_secondary)
    }

    fn clamp_ratio(&self, ratio: f32, bounds: Rect) -> f32 {
        let total = self.axis_extent(bounds);
        let div = self.divider_thickness.min(total);
        let avail = (total - div).max(0.0);
        if avail <= 0.0 {
            return clamp_unit(ratio);
        }
        let primary = self.clamp_primary_extent(avail * clamp_unit(ratio), avail);
        clamp_unit(primary / avail)
    }
}

fn clamp_unit(v: f32) -> f32 {
    if v.is_nan() { 0.5 } else { v.clamp(0.0, 1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn horizontal_and_vertical_layout_respect_min_panes() {
        let bounds = Rect::new(0.0, 0.0, 1006.0, 600.0);
        let mut sv = SplitView::horizontal()
            .with_divider_thickness(6.0)
            .with_min_panes(200.0, 300.0)
            .with_ratio(0.5);
        let lay = sv.layout(bounds);
        assert!(approx(lay.primary.w, 500.0));
        assert!(approx(lay.divider.x, 500.0) && approx(lay.divider.w, 6.0));
        assert!(approx(lay.secondary.x, 506.0) && approx(lay.secondary.w, 500.0));

        // Ratio too small clamps to min_primary (200 / 1000 = 0.2).
        let r = sv.set_ratio(0.05, bounds);
        assert!(approx(r, 0.2));
        assert!(approx(sv.layout(bounds).primary.w, 200.0));

        // Ratio too large clamps to avail - min_secondary (700 / 1000 = 0.7).
        let r = sv.set_ratio(0.95, bounds);
        assert!(approx(r, 0.7));
        assert!(approx(sv.layout(bounds).secondary.w, 300.0));

        // Vertical split checks y/h axes.
        let vbounds = Rect::new(10.0, 20.0, 400.0, 506.0);
        let vsv = SplitView::vertical()
            .with_divider_thickness(6.0)
            .with_min_panes(100.0, 100.0)
            .with_ratio(0.4);
        let vlay = vsv.layout(vbounds);
        assert!(approx(vlay.primary.y, 20.0) && approx(vlay.primary.h, 200.0));
        assert!(approx(vlay.divider.y, 220.0) && approx(vlay.divider.h, 6.0));
        assert!(approx(vlay.secondary.y, 226.0) && approx(vlay.secondary.h, 300.0));
    }

    #[test]
    fn narrow_bounds_proportionally_clamps_without_overflow() {
        let bounds = Rect::new(0.0, 0.0, 106.0, 200.0);
        let sv = SplitView::horizontal()
            .with_divider_thickness(6.0)
            .with_min_panes(100.0, 300.0);
        let lay = sv.layout(bounds);
        // avail = 100, min_primary / (min_primary + min_secondary) = 0.25 -> 25 / 75.
        assert!(approx(lay.primary.w, 25.0));
        assert!(approx(lay.divider.w, 6.0));
        assert!(approx(lay.secondary.w, 75.0));
    }

    #[test]
    fn pointer_drag_state_machine_and_double_click_snap_to_center() {
        let bounds = Rect::new(0.0, 0.0, 1006.0, 500.0);
        let mut sv = SplitView::horizontal()
            .with_divider_thickness(6.0)
            .with_min_panes(100.0, 100.0)
            .with_ratio(0.5);

        // Hover divider.
        assert_eq!(
            sv.handle_pointer(Pointer { x: 503.0, y: 100.0, kind: PointerKind::Move }, bounds, 100),
            SplitEvent::HoverDivider(true)
        );
        assert!(sv.is_hovered());

        // Start drag on divider.
        assert_eq!(
            sv.handle_pointer(Pointer { x: 503.0, y: 100.0, kind: PointerKind::Down(Button::Left) }, bounds, 200),
            SplitEvent::DragStarted
        );
        assert!(sv.is_dragging());

        // Move left by 200 px -> primary goes from 500 to 300 (ratio 0.3).
        let ev = sv.handle_pointer(Pointer { x: 303.0, y: 100.0, kind: PointerKind::Move }, bounds, 216);
        assert!(matches!(ev, SplitEvent::RatioChanged(r) if approx(r, 0.3)));
        assert!(approx(sv.ratio(), 0.3));

        // Drag past min_primary -> clamped to 100 px (ratio 0.1).
        let ev = sv.handle_pointer(Pointer { x: 10.0, y: 100.0, kind: PointerKind::Move }, bounds, 232);
        assert!(matches!(ev, SplitEvent::RatioChanged(r) if approx(r, 0.1)));

        // Release drag.
        let ev = sv.handle_pointer(Pointer { x: 10.0, y: 100.0, kind: PointerKind::Up(Button::Left) }, bounds, 250);
        assert!(matches!(ev, SplitEvent::DragEnded(r) if approx(r, 0.1)));
        assert!(!sv.is_dragging());

        // Double-click on divider (at x=103) snaps back to 50%.
        assert_eq!(
            sv.handle_pointer(Pointer { x: 103.0, y: 120.0, kind: PointerKind::Down(Button::Left) }, bounds, 1000),
            SplitEvent::DragStarted
        );
        let _ = sv.handle_pointer(Pointer { x: 103.0, y: 120.0, kind: PointerKind::Up(Button::Left) }, bounds, 1050);
        assert_eq!(
            sv.handle_pointer(Pointer { x: 104.0, y: 120.0, kind: PointerKind::Down(Button::Left) }, bounds, 1200),
            SplitEvent::SnappedToCenter
        );
        assert!(approx(sv.ratio(), 0.5));
        assert!(!sv.is_dragging());
    }

    #[test]
    fn collapsible_sidebar_preserves_ratio() {
        let bounds = Rect::new(0.0, 0.0, 1006.0, 500.0);
        let mut sv = SplitView::horizontal()
            .with_divider_thickness(6.0)
            .with_min_panes(120.0, 200.0)
            .with_ratio(0.25);

        assert_eq!(sv.collapse(SplitPane::Primary), SplitEvent::CollapsedChanged(Some(SplitPane::Primary)));
        assert_eq!(sv.collapsed(), Some(SplitPane::Primary));
        let lay = sv.layout(bounds);
        assert!(approx(lay.primary.w, 0.0));
        assert!(approx(lay.divider.x, 0.0) && approx(lay.divider.w, 6.0));
        assert!(approx(lay.secondary.x, 6.0) && approx(lay.secondary.w, 1000.0));

        // Expanding restores saved 0.25 ratio.
        assert_eq!(sv.toggle_collapse(SplitPane::Primary), SplitEvent::CollapsedChanged(None));
        assert_eq!(sv.collapsed(), None);
        assert!(approx(sv.ratio(), 0.25));
        assert!(approx(sv.layout(bounds).primary.w, 250.0));
    }
}
