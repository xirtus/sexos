// SPDX-License-Identifier: GPL-3.0-only
//! Dirty-subtree and version-stamped layout invalidation for `sex-html`.
//!
//! Tracks whether DOM or style mutations (such as `:hover`, `:focus`, or
//! same-width text edits) alter box geometry or only visual paint attributes.
//! Callers can query [`LayoutInvalidation::can_skip_layout`] to skip a full
//! document relayout when only paint state changed, and [`LayoutInvalidation::dirty_bounds`]
//! to clip partial repaints to the affected bounding box.

use crate::dom::{Dom, NodeId};
use crate::layout::{FontKey, Host, Page};
use crate::style::Style;
use alloc::collections::BTreeSet;

/// Classification of how a DOM or style change affects layout and painting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum InvalidationKind {
    /// No visual or geometric change.
    #[default]
    None,
    /// Only visual properties changed (colour, background, border-colour, opacity,
    /// text-decoration, shadow, hover/focus highlight). Box geometry is unchanged,
    /// so full document relayout can be skipped.
    PaintOnly,
    /// Layout geometry changed within a subtree (e.g. text length, padding, font size).
    SubtreeLayout,
    /// Document-wide layout is required (e.g. viewport resize, `display`/`position`
    /// change, stylesheet change, or structural DOM change).
    FullLayout,
}

impl InvalidationKind {
    /// Returns the stronger of two invalidations.
    #[inline]
    pub const fn max(self, other: Self) -> Self {
        match (self, other) {
            (Self::FullLayout, _) | (_, Self::FullLayout) => Self::FullLayout,
            (Self::SubtreeLayout, _) | (_, Self::SubtreeLayout) => Self::SubtreeLayout,
            (Self::PaintOnly, _) | (_, Self::PaintOnly) => Self::PaintOnly,
            (Self::None, Self::None) => Self::None,
        }
    }

    /// True when box geometry is unaffected and full relayout can be skipped.
    #[inline]
    pub const fn skips_layout(self) -> bool {
        matches!(self, Self::None | Self::PaintOnly)
    }
}

/// Compares two computed [`Style`] values and classifies whether the transition
/// requires no work, a paint-only update, a subtree relayout, or a full relayout.
pub fn classify_style_change(old: &Style, new: &Style) -> InvalidationKind {
    // Structural / out-of-flow changes affect siblings or containing blocks.
    if old.display != new.display
        || old.position != new.position
        || old.float != new.float
        || old.clear != new.clear
        || old.border_collapse != new.border_collapse
    {
        return InvalidationKind::FullLayout;
    }

    // Geometry-affecting properties within the subtree.
    let geom_changed = old.font_size != new.font_size
        || old.bold != new.bold
        || old.italic != new.italic
        || old.mono != new.mono
        || old.line_height != new.line_height
        || old.align != new.align
        || old.white_space != new.white_space
        || old.transform != new.transform
        || old.list_style != new.list_style
        || old.margin != new.margin
        || old.padding != new.padding
        || old.border != new.border
        || old.width != new.width
        || old.height != new.height
        || old.min_width != new.min_width
        || old.max_width != new.max_width
        || old.min_height != new.min_height
        || old.inset != new.inset
        || old.overflow_clip != new.overflow_clip
        || old.flex_column != new.flex_column
        || old.flex_wrap != new.flex_wrap
        || old.flex_grow != new.flex_grow
        || old.flex_basis != new.flex_basis
        || old.border_spacing != new.border_spacing
        || old.justify != new.justify
        || old.align_center != new.align_center
        || old.gap != new.gap
        || old.row_gap != new.row_gap
        || old.grid_columns != new.grid_columns
        || old.grid_auto != new.grid_auto
        || old.grid_column != new.grid_column
        || old.grid_areas != new.grid_areas
        || old.grid_area != new.grid_area
        || old.box_sizing_border != new.box_sizing_border
        || old.letter_spacing != new.letter_spacing
        || old.vertical_super != new.vertical_super
        || old.family != new.family;

    if geom_changed {
        return InvalidationKind::SubtreeLayout;
    }

    // Paint-only properties (geometry is identical).
    let paint_changed = old.color != new.color
        || old.background != new.background
        || old.border_color != new.border_color
        || old.radius != new.radius
        || old.underline != new.underline
        || old.strike != new.strike
        || old.hidden != new.hidden
        || old.pointer_events != new.pointer_events
        || old.z_index != new.z_index
        || old.opacity != new.opacity
        || old.shadow != new.shadow
        || old.translate != new.translate
        || old.linear != new.linear
        || old.origin != new.origin;

    if paint_changed {
        InvalidationKind::PaintOnly
    } else {
        InvalidationKind::None
    }
}

/// Version-stamped, dirty-subtree tracker for incremental layout and paint.
#[derive(Clone, Debug)]
pub struct LayoutInvalidation {
    layout_version: u64,
    paint_version: u64,
    last_viewport: (i32, i32),
    dirty_layout_nodes: BTreeSet<NodeId>,
    dirty_paint_nodes: BTreeSet<NodeId>,
    needs_full_layout: bool,
    needs_repaint: bool,
}

impl Default for LayoutInvalidation {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutInvalidation {
    /// Creates a fresh invalidation tracker requiring an initial layout.
    pub fn new() -> Self {
        Self {
            layout_version: 1,
            paint_version: 1,
            last_viewport: (0, 0),
            dirty_layout_nodes: BTreeSet::new(),
            dirty_paint_nodes: BTreeSet::new(),
            needs_full_layout: true,
            needs_repaint: true,
        }
    }

    /// Monotonic version bumped only when box geometry is invalidated.
    #[inline]
    pub fn layout_version(&self) -> u64 {
        self.layout_version
    }

    /// Monotonic version bumped on any paint or layout invalidation.
    #[inline]
    pub fn paint_version(&self) -> u64 {
        self.paint_version
    }

    /// True if any layout work (subtree or full) is pending.
    #[inline]
    pub fn needs_layout(&self) -> bool {
        self.needs_full_layout || !self.dirty_layout_nodes.is_empty()
    }

    /// True if a full document layout is required.
    #[inline]
    pub fn needs_full_layout(&self) -> bool {
        self.needs_full_layout
    }

    /// True if repainting is needed.
    #[inline]
    pub fn needs_repaint(&self) -> bool {
        self.needs_repaint
    }

    /// Nodes whose layout subtrees have been marked dirty since the last layout commit.
    pub fn dirty_layout_nodes(&self) -> &BTreeSet<NodeId> {
        &self.dirty_layout_nodes
    }

    /// Nodes whose visual paint state changed since the last paint commit.
    pub fn dirty_paint_nodes(&self) -> &BTreeSet<NodeId> {
        &self.dirty_paint_nodes
    }

    /// True when the caller's cached layout at `cached_layout_version` and `viewport`
    /// is still geometrically valid and full relayout can be skipped.
    pub fn can_skip_layout(&self, cached_layout_version: u64, viewport: (i32, i32)) -> bool {
        !self.needs_full_layout
            && self.dirty_layout_nodes.is_empty()
            && self.layout_version == cached_layout_version
            && self.last_viewport == viewport
    }

    /// Marks `node` as paint-dirty without invalidating layout geometry.
    pub fn mark_paint_dirty(&mut self, node: NodeId) {
        self.dirty_paint_nodes.insert(node);
        self.needs_repaint = true;
        self.paint_version = self.paint_version.wrapping_add(1);
    }

    /// Marks `node` and its ancestor chain as layout-dirty (subtree invalidation).
    pub fn mark_subtree_dirty(&mut self, dom: &Dom, node: NodeId) {
        let mut cur = Some(node);
        while let Some(id) = cur {
            self.dirty_layout_nodes.insert(id);
            self.dirty_paint_nodes.insert(id);
            cur = dom.nodes.get(id).and_then(|n| n.parent);
        }
        self.needs_repaint = true;
        self.layout_version = self.layout_version.wrapping_add(1);
        self.paint_version = self.paint_version.wrapping_add(1);
    }

    /// Forces a full document relayout and repaint.
    pub fn mark_full_layout(&mut self) {
        self.needs_full_layout = true;
        self.needs_repaint = true;
        self.layout_version = self.layout_version.wrapping_add(1);
        self.paint_version = self.paint_version.wrapping_add(1);
    }

    /// Records a viewport size change; only invalidates if the dimensions changed.
    pub fn mark_viewport_change(&mut self, width: i32, height: i32) {
        if (width, height) != self.last_viewport {
            self.mark_full_layout();
        }
    }

    /// Evaluates a `:hover` target change by comparing old vs new styles along the
    /// ancestor chains of `old_hover` and `new_hover`.
    ///
    /// Returns [`InvalidationKind::PaintOnly`] (or `None`) when no geometry-affecting
    /// properties changed, allowing the caller to skip full document relayout.
    pub fn mark_hover_change(
        &mut self,
        dom: &Dom,
        old_styles: &[Option<Style>],
        new_styles: &[Option<Style>],
        old_hover: Option<NodeId>,
        new_hover: Option<NodeId>,
    ) -> InvalidationKind {
        if old_hover == new_hover {
            return InvalidationKind::None;
        }
        self.diff_ancestor_chains(dom, old_styles, new_styles, old_hover, new_hover)
    }

    /// Evaluates a `:focus` target change by comparing old vs new styles along the
    /// ancestor chains of `old_focus` and `new_focus`.
    pub fn mark_focus_change(
        &mut self,
        dom: &Dom,
        old_styles: &[Option<Style>],
        new_styles: &[Option<Style>],
        old_focus: Option<NodeId>,
        new_focus: Option<NodeId>,
    ) -> InvalidationKind {
        if old_focus == new_focus {
            return InvalidationKind::None;
        }
        self.diff_ancestor_chains(dom, old_styles, new_styles, old_focus, new_focus)
    }

    fn diff_ancestor_chains(
        &mut self,
        dom: &Dom,
        old_styles: &[Option<Style>],
        new_styles: &[Option<Style>],
        a: Option<NodeId>,
        b: Option<NodeId>,
    ) -> InvalidationKind {
        let mut affected = BTreeSet::new();
        for start in [a, b].into_iter().flatten() {
            let mut cur = Some(start);
            while let Some(id) = cur {
                if !affected.insert(id) {
                    break;
                }
                cur = dom.nodes.get(id).and_then(|n| n.parent);
            }
        }

        let mut worst = InvalidationKind::None;
        for id in affected {
            let kind = match (
                old_styles.get(id).and_then(|s| s.as_ref()),
                new_styles.get(id).and_then(|s| s.as_ref()),
            ) {
                (Some(o), Some(n)) => classify_style_change(o, n),
                (None, None) => InvalidationKind::None,
                _ => InvalidationKind::FullLayout,
            };
            match kind {
                InvalidationKind::None => {}
                InvalidationKind::PaintOnly => self.mark_paint_dirty(id),
                InvalidationKind::SubtreeLayout => self.mark_subtree_dirty(dom, id),
                InvalidationKind::FullLayout => self.mark_full_layout(),
            }
            worst = worst.max(kind);
        }
        worst
    }

    /// Evaluates a text mutation on `node`. If the old and new strings have identical
    /// single-line pixel advance width under `font` and contain no newlines, geometry
    /// is preserved and only paint is invalidated (skipping relayout).
    pub fn mark_text_mutation(
        &mut self,
        dom: &Dom,
        node: NodeId,
        old_text: &str,
        new_text: &str,
        font: FontKey,
        host: &dyn Host,
    ) -> InvalidationKind {
        if old_text == new_text {
            return InvalidationKind::None;
        }
        let single_line = !old_text.contains('\n') && !new_text.contains('\n');
        if single_line && host.text_width(old_text, font) == host.text_width(new_text, font) {
            let paint_node = dom.nodes.get(node).and_then(|n| n.parent).unwrap_or(node);
            self.mark_paint_dirty(paint_node);
            return InvalidationKind::PaintOnly;
        }
        self.mark_subtree_dirty(dom, node);
        InvalidationKind::SubtreeLayout
    }

    /// Computes the union bounding box `[x, y, w, h]` in page coordinates of all
    /// currently dirty nodes using `page.boxes`. Returns `None` if a full layout
    /// is pending or no dirty node has a recorded box.
    pub fn dirty_bounds(&self, page: &Page) -> Option<[i32; 4]> {
        if self.needs_full_layout {
            return None;
        }
        let mut x0 = i32::MAX;
        let mut y0 = i32::MAX;
        let mut x1 = i32::MIN;
        let mut y1 = i32::MIN;
        for &id in self.dirty_paint_nodes.iter().chain(self.dirty_layout_nodes.iter()) {
            if let Some(Some([bx, by, bw, bh])) = page.boxes.get(id) {
                if *bw > 0 && *bh > 0 {
                    x0 = x0.min(*bx);
                    y0 = y0.min(*by);
                    x1 = x1.max(*bx + *bw);
                    y1 = y1.max(*by + *bh);
                }
            }
        }
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
    }

    /// Records that layout has been brought up to date for `viewport` and returns
    /// the committed `layout_version`.
    pub fn commit_layout(&mut self, viewport: (i32, i32)) -> u64 {
        self.last_viewport = viewport;
        self.needs_full_layout = false;
        self.dirty_layout_nodes.clear();
        self.layout_version
    }

    /// Records that painting has been brought up to date and returns the committed
    /// `paint_version`.
    pub fn commit_paint(&mut self) -> u64 {
        self.needs_repaint = false;
        self.dirty_paint_nodes.clear();
        self.paint_version
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse, styles};

    struct FixedHost;
    impl Host for FixedHost {
        fn text_width(&self, text: &str, font: FontKey) -> i32 {
            text.chars().count() as i32 * (font.size / 2).max(1)
        }
        fn metrics(&self, font: FontKey) -> (i32, i32) {
            (font.size * 4 / 5, font.size / 5)
        }
    }

    #[test]
    fn hover_color_change_skips_full_relayout() {
        let html = r#"<html><head><style>
            a { color: #111; background: #fff; }
            a:hover { color: #0b57d0; background: #e8f0fe; text-decoration: underline; }
        </style></head><body><p><a id="lnk" href="/x">Hello</a></p></body></html>"#;
        let mut dom = parse::parse(html);
        let lnk = dom.by_id(Dom::ROOT, "lnk").expect("link node");

        let old_styles = styles(&dom, &[], 800, 600);
        let page = crate::layout::layout(&dom, &old_styles, 800, &FixedHost);

        let mut inv = LayoutInvalidation::new();
        let ver = inv.commit_layout((800, 600));
        inv.commit_paint();
        assert!(inv.can_skip_layout(ver, (800, 600)));

        // Simulate hovering the link (only color/background/underline change).
        dom.hover = Some(lnk);
        let new_styles = styles(&dom, &[], 800, 600);
        let kind = inv.mark_hover_change(&dom, &old_styles, &new_styles, None, Some(lnk));

        assert_eq!(kind, InvalidationKind::PaintOnly);
        assert!(kind.skips_layout());
        assert!(inv.can_skip_layout(ver, (800, 600)));
        assert!(!inv.needs_layout());
        assert!(inv.needs_repaint());
        assert!(inv.dirty_bounds(&page).is_some());
    }

    #[test]
    fn hover_geometry_change_invalidates_subtree_layout() {
        let html = r#"<html><head><style>
            div { padding: 4px; }
            div:hover { padding: 16px; }
        </style></head><body><div id="box">Box</div></body></html>"#;
        let mut dom = parse::parse(html);
        let node = dom.by_id(Dom::ROOT, "box").expect("box node");

        let old_styles = styles(&dom, &[], 800, 600);
        let mut inv = LayoutInvalidation::new();
        let ver = inv.commit_layout((800, 600));
        inv.commit_paint();

        dom.hover = Some(node);
        let new_styles = styles(&dom, &[], 800, 600);
        let kind = inv.mark_hover_change(&dom, &old_styles, &new_styles, None, Some(node));

        assert_eq!(kind, InvalidationKind::SubtreeLayout);
        assert!(!kind.skips_layout());
        assert!(!inv.can_skip_layout(ver, (800, 600)));
        assert!(inv.needs_layout());
        assert!(inv.dirty_layout_nodes().contains(&node));
    }

    #[test]
    fn text_mutation_same_width_skips_relayout_different_width_invalidates() {
        let html = r#"<html><body><span id="s">12:00</span></body></html>"#;
        let dom = parse::parse(html);
        let span = dom.by_id(Dom::ROOT, "s").expect("span");
        let text_node = dom.nodes[span].children[0];
        let font = FontKey { size: 16, bold: false, italic: false, mono: true, face: 0 };

        let mut inv = LayoutInvalidation::new();
        let ver = inv.commit_layout((800, 600));
        inv.commit_paint();

        // Same width ("12:00" -> "12:01") skips layout.
        let k1 = inv.mark_text_mutation(&dom, text_node, "12:00", "12:01", font, &FixedHost);
        assert_eq!(k1, InvalidationKind::PaintOnly);
        assert!(inv.can_skip_layout(ver, (800, 600)));
        assert!(inv.needs_repaint());
        inv.commit_paint();

        // Different width ("12:01" -> "12:01:30") invalidates subtree layout.
        let k2 = inv.mark_text_mutation(&dom, text_node, "12:01", "12:01:30", font, &FixedHost);
        assert_eq!(k2, InvalidationKind::SubtreeLayout);
        assert!(!inv.can_skip_layout(ver, (800, 600)));
        assert!(inv.needs_layout());
    }

    #[test]
    fn viewport_resize_forces_full_layout() {
        let mut inv = LayoutInvalidation::new();
        let ver = inv.commit_layout((800, 600));
        inv.commit_paint();
        assert!(inv.can_skip_layout(ver, (800, 600)));

        inv.mark_viewport_change(800, 600);
        assert!(inv.can_skip_layout(ver, (800, 600)));

        inv.mark_viewport_change(1024, 768);
        assert!(inv.needs_full_layout());
        assert!(!inv.can_skip_layout(ver, (1024, 768)));
    }
}
