// SPDX-License-Identifier: GPL-3.0-only
//! CSS Positioning, CSS 2.1 Appendix E Stacking Contexts, Scroll Containers &
//! Scroll-Snap, and CSS Table Layout (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Provides four self-contained layout & compositing subsystems:
//! 1. **CSS Positioning** ([`Position`], [`PositionInput`], [`resolve_positioned_rect`]):
//!    `Static`, `Relative`, `Absolute`, `Fixed`, and `Sticky` box resolution with exact
//!    `position: sticky` clamping against both the scroll container viewport and the
//!    parent containing block bounds.
//! 2. **CSS 2.1 Appendix E Stacking Context Tree** ([`StackingContextTree`], [`PaintOrder`]):
//!    Stacking context root detection (`z-index != auto` on positioned elements,
//!    `opacity < 1.0`, `has_transform`, `isolation: isolate`, `position: fixed/sticky`),
//!    exact 7-phase CSS paint order emission, and reverse-paint-order hit-testing
//!    respecting visibility, overflow clipping, and `pointer-events: none`.
//! 3. **Overflow Scroll Containers & Scroll-Snap** ([`ScrollContainer`], [`OverflowMode`],
//!    [`ScrollSnapType`]):
//!    Scroll offset clamping to `[0, max_scroll]`, `overflow: visible/hidden/scroll/auto/clip`,
//!    momentum decay physics, and `scroll-snap-type: mandatory | proximity` snapping to
//!    `Start` / `Center` / `End` targets.
//! 4. **CSS Table Layout** ([`TableLayoutEngine`], [`TableLayoutMode`]):
//!    Non-overlapping `colspan` / `rowspan` occupancy matrix placement, `Fixed` (first-row /
//!    `<col>`) and `Auto` (min/max-content proportional distribution) column sizing, row
//!    height distribution, `border-collapse` vs `border-separate`, and final cell rects.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// no_std float helpers
// ---------------------------------------------------------------------------

#[inline]
fn f32_abs(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

#[inline]
fn f32_min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

#[inline]
fn f32_max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

#[inline]
fn f32_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// Stable node identifier used across positioning, stacking contexts, scroll-snap,
/// and table layout.
pub type NodeId = u64;

// ---------------------------------------------------------------------------
// Core Geometry Primitives
// ---------------------------------------------------------------------------

/// Axis-aligned 2D rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    #[inline]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    #[inline]
    pub const fn zero() -> Self { Self::new(0.0, 0.0, 0.0, 0.0) }

    #[inline]
    pub fn right(&self) -> f32 { self.x + self.width }

    #[inline]
    pub fn bottom(&self) -> f32 { self.y + self.height }

    /// Half-open point containment `[x, x + width) × [y, y + height)`.
    #[inline]
    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && px < self.right()
            && py >= self.y
            && py < self.bottom()
    }

    /// Returns the intersection of two rectangles, or `None` if disjoint/empty.
    #[inline]
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x1 = f32_max(self.x, other.x);
        let y1 = f32_max(self.y, other.y);
        let x2 = f32_min(self.right(), other.right());
        let y2 = f32_min(self.bottom(), other.bottom());
        if x2 > x1 && y2 > y1 { Some(Rect::new(x1, y1, x2 - x1, y2 - y1)) } else { None }
    }

    /// Returns whether two rectangles overlap with positive area.
    #[inline]
    pub fn intersects(&self, other: &Rect) -> bool { self.intersection(other).is_some() }

    #[inline]
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.width, self.height)
    }
}

/// Four-sided optional CSS inset offsets (`top`, `right`, `bottom`, `left`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
}

impl Insets {
    pub const fn none() -> Self {
        Self { top: None, right: None, bottom: None, left: None }
    }

    pub const fn new(top: Option<f32>, right: Option<f32>, bottom: Option<f32>, left: Option<f32>) -> Self {
        Self { top, right, bottom, left }
    }
}

/// Four-sided resolved CSS edge thicknesses (margins, padding, borders, scroll-padding).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub const fn zero() -> Self { Self { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 } }

    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self { top, right, bottom, left }
    }

    pub const fn uniform(v: f32) -> Self { Self::new(v, v, v, v) }

    #[inline]
    pub fn horizontal(&self) -> f32 { self.left + self.right }

    #[inline]
    pub fn vertical(&self) -> f32 { self.top + self.bottom }
}

// ===========================================================================
// 1. CSS Positioning (Static, Relative, Absolute, Fixed, Sticky)
// ===========================================================================

/// CSS `position` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    /// Returns `true` if the element is positioned (anything other than `static`).
    #[inline]
    pub const fn is_positioned(self) -> bool {
        !matches!(self, Position::Static)
    }
}

/// Input parameters required to resolve a positioned element's final border-box rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionInput {
    pub position: Position,
    /// Hypothetical normal-flow (static) rectangle of the element.
    pub static_rect: Rect,
    /// CSS `top`, `right`, `bottom`, `left` inset values.
    pub insets: Insets,
    /// Resolved margin box edges (used for `absolute`, `fixed`, and `sticky` clamping).
    pub margins: Edges,
    /// Explicit computed `width` if non-`auto` (prevents `left`+`right` stretching).
    pub explicit_width: Option<f32>,
    /// Explicit computed `height` if non-`auto` (prevents `top`+`bottom` stretching).
    pub explicit_height: Option<f32>,
    /// Containing block rectangle:
    /// - For `Absolute`: nearest positioned ancestor's padding box (or initial containing block).
    /// - For `Sticky`: parent containing block bounds that the sticky box cannot escape.
    /// - For `Relative` / `Static`: parent block box.
    pub containing_block: Rect,
    /// Viewport (initial containing block) rectangle used by `Fixed` (and fallback for `Sticky`).
    pub viewport: Rect,
    /// Visible scrollport rectangle of the nearest scroll container in the same coordinate
    /// space as `static_rect` and `containing_block` (used by `Sticky`).
    /// When `None`, `viewport` is used as the scrollport.
    pub scroll_viewport: Option<Rect>,
}

impl PositionInput {
    /// Convenience constructor with zero margins and `auto` explicit dimensions.
    pub fn new(
        position: Position,
        static_rect: Rect,
        insets: Insets,
        containing_block: Rect,
        viewport: Rect,
    ) -> Self {
        Self {
            position,
            static_rect,
            insets,
            margins: Edges::zero(),
            explicit_width: None,
            explicit_height: None,
            containing_block,
            viewport,
            scroll_viewport: None,
        }
    }
}

/// Resolves the final positioned rectangle according to CSS Positioned Layout Level 3.
///
/// - `Static`: returns `static_rect` unchanged.
/// - `Relative`: offsets `static_rect` by `left` (or `-right`) and `top` (or `-bottom`).
/// - `Absolute` / `Fixed`: positions relative to `containing_block` (`Absolute`) or
///   `viewport` (`Fixed`), supporting single-side insets, dual-side stretching (when
///   `explicit_width` / `explicit_height` is `None`), and static-position fallback.
/// - `Sticky`: computes normal-flow position and clamps it inside the nearest scroll
///   container viewport (`scroll_viewport` or `viewport`) while never escaping the parent
///   `containing_block` bounds.
pub fn resolve_positioned_rect(input: &PositionInput) -> Rect {
    match input.position {
        Position::Static => input.static_rect,
        Position::Relative => resolve_relative(input),
        Position::Absolute => resolve_out_of_flow(input, input.containing_block),
        Position::Fixed => resolve_out_of_flow(input, input.viewport),
        Position::Sticky => resolve_sticky(input),
    }
}

fn resolve_relative(input: &PositionInput) -> Rect {
    let dx = match (input.insets.left, input.insets.right) {
        (Some(l), _) => l,
        (None, Some(r)) => -r,
        (None, None) => 0.0,
    };
    let dy = match (input.insets.top, input.insets.bottom) {
        (Some(t), _) => t,
        (None, Some(b)) => -b,
        (None, None) => 0.0,
    };
    Rect::new(
        input.static_rect.x + dx,
        input.static_rect.y + dy,
        input.explicit_width.unwrap_or(input.static_rect.width),
        input.explicit_height.unwrap_or(input.static_rect.height),
    )
}

fn resolve_out_of_flow(input: &PositionInput, cb: Rect) -> Rect {
    let m = input.margins;

    let (x, width) = match (input.insets.left, input.insets.right) {
        (Some(l), Some(r)) => {
            let w = match input.explicit_width {
                Some(ew) => f32_max(0.0, ew),
                None => f32_max(0.0, cb.width - l - r - m.left - m.right),
            };
            (cb.x + l + m.left, w)
        }
        (Some(l), None) => {
            let w = f32_max(0.0, input.explicit_width.unwrap_or(input.static_rect.width));
            (cb.x + l + m.left, w)
        }
        (None, Some(r)) => {
            let w = f32_max(0.0, input.explicit_width.unwrap_or(input.static_rect.width));
            (cb.right() - r - m.right - w, w)
        }
        (None, None) => {
            let w = f32_max(0.0, input.explicit_width.unwrap_or(input.static_rect.width));
            (input.static_rect.x, w)
        }
    };

    let (y, height) = match (input.insets.top, input.insets.bottom) {
        (Some(t), Some(b)) => {
            let h = match input.explicit_height {
                Some(eh) => f32_max(0.0, eh),
                None => f32_max(0.0, cb.height - t - b - m.top - m.bottom),
            };
            (cb.y + t + m.top, h)
        }
        (Some(t), None) => {
            let h = f32_max(
                0.0,
                input.explicit_height.unwrap_or(input.static_rect.height),
            );
            (cb.y + t + m.top, h)
        }
        (None, Some(b)) => {
            let h = f32_max(
                0.0,
                input.explicit_height.unwrap_or(input.static_rect.height),
            );
            (cb.bottom() - b - m.bottom - h, h)
        }
        (None, None) => {
            let h = f32_max(
                0.0,
                input.explicit_height.unwrap_or(input.static_rect.height),
            );
            (input.static_rect.y, h)
        }
    };

    Rect::new(x, y, width, height)
}

fn resolve_sticky(input: &PositionInput) -> Rect {
    let w = f32_max(0.0, input.explicit_width.unwrap_or(input.static_rect.width));
    let h = f32_max(
        0.0,
        input.explicit_height.unwrap_or(input.static_rect.height),
    );
    let sv = input.scroll_viewport.unwrap_or(input.viewport);
    let pb = input.containing_block;
    let m = input.margins;

    let mut x = input.static_rect.x;
    let mut y = input.static_rect.y;

    // Vertical sticky constraints:
    // - `top` shifts the box downward when the scrollport top + inset passes `static_rect.y`,
    //   clamped so the box never crosses the parent containing block's bottom edge.
    // - `bottom` shifts the box upward when the scrollport bottom - inset rises above
    //   `static_rect.bottom()`, clamped so the box never crosses the parent's top edge.
    if let Some(t) = input.insets.top {
        let sticky_min_y = sv.y + t;
        let parent_max_y = pb.bottom() - h - m.bottom;
        let max_allowed_y = f32_max(input.static_rect.y, parent_max_y);
        if sticky_min_y > y {
            y = f32_min(sticky_min_y, max_allowed_y);
        }
    }
    if let Some(b) = input.insets.bottom {
        let sticky_max_y = sv.bottom() - b - h;
        let parent_min_y = pb.y + m.top;
        let min_allowed_y = f32_min(input.static_rect.y, parent_min_y);
        if sticky_max_y < y {
            y = f32_max(sticky_max_y, min_allowed_y);
        }
    }

    // Horizontal sticky constraints:
    if let Some(l) = input.insets.left {
        let sticky_min_x = sv.x + l;
        let parent_max_x = pb.right() - w - m.right;
        let max_allowed_x = f32_max(input.static_rect.x, parent_max_x);
        if sticky_min_x > x {
            x = f32_min(sticky_min_x, max_allowed_x);
        }
    }
    if let Some(r) = input.insets.right {
        let sticky_max_x = sv.right() - r - w;
        let parent_min_x = pb.x + m.left;
        let min_allowed_x = f32_min(input.static_rect.x, parent_min_x);
        if sticky_max_x < x {
            x = f32_max(sticky_max_x, min_allowed_x);
        }
    }

    Rect::new(x, y, w, h)
}

// ===========================================================================
// 2. CSS 2.1 Appendix E Stacking Context Tree & Reverse Hit-Testing
// ===========================================================================

/// CSS `z-index` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZIndex {
    #[default]
    Auto,
    Integer(i32),
}

impl ZIndex {
    /// Returns the numeric z-index (`0` for `Auto`).
    #[inline]
    pub const fn effective(self) -> i32 {
        match self {
            ZIndex::Auto => 0,
            ZIndex::Integer(z) => z,
        }
    }
}

/// CSS `isolation` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Isolation {
    #[default]
    Auto,
    Isolate,
}

/// CSS `pointer-events` property (hit-testing participation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerEvents {
    #[default]
    Auto,
    None,
}

/// Simplified CSS display participation for Appendix E paint-order bucketing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayKind {
    #[default]
    Block,
    Float,
    Inline,
}

/// Node descriptor fed into [`StackingContextTree::build`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StackingNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub rect: Rect,
    pub position: Position,
    pub z_index: ZIndex,
    pub opacity: f32,
    pub has_transform: bool,
    pub isolation: Isolation,
    pub display: DisplayKind,
    pub visible: bool,
    pub pointer_events: PointerEvents,
    /// Optional overflow clip rectangle applied to this node's descendants.
    pub clip_rect: Option<Rect>,
}

impl StackingNode {
    /// Constructs a visible, static, opaque, non-transformed block node with `pointer-events: auto`.
    pub fn new(id: NodeId, parent: Option<NodeId>, rect: Rect) -> Self {
        Self {
            id,
            parent,
            rect,
            position: Position::Static,
            z_index: ZIndex::Auto,
            opacity: 1.0,
            has_transform: false,
            isolation: Isolation::Auto,
            display: DisplayKind::Block,
            visible: true,
            pointer_events: PointerEvents::Auto,
            clip_rect: None,
        }
    }

    /// Returns `true` if this node establishes a new CSS stacking context.
    #[inline]
    pub fn creates_stacking_context(&self, is_root: bool) -> bool {
        if is_root {
            return true;
        }
        if matches!(self.position, Position::Fixed | Position::Sticky) {
            return true;
        }
        if self.position.is_positioned() && matches!(self.z_index, ZIndex::Integer(_)) {
            return true;
        }
        if self.opacity < 1.0 {
            return true;
        }
        if self.has_transform {
            return true;
        }
        if self.isolation == Isolation::Isolate {
            return true;
        }
        false
    }
}

/// CSS 2.1 Appendix E painting phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintPhase {
    /// Phase 1: Stacking context root's own background and borders.
    BackgroundAndBorders,
    /// Phase 2: Child stacking contexts with negative `z-index` (sorted ascending).
    NegativeZIndex,
    /// Phase 3: In-flow, non-inline-level, non-positioned descendants.
    InFlowBlock,
    /// Phase 4: Non-positioned floating descendants.
    Float,
    /// Phase 5: In-flow, inline-level, non-positioned descendants.
    Inline,
    /// Phase 6: Positioned descendants with `z-index: auto` / `0` and child stacking
    /// contexts with effective `z-index: 0` (in tree order).
    ZeroOrAutoPositioned,
    /// Phase 7: Child stacking contexts with positive `z-index` (sorted ascending).
    PositiveZIndex,
}

/// Single emitted item in [`PaintOrder`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintItem {
    pub node_id: NodeId,
    pub phase: PaintPhase,
    pub z_index: i32,
    pub rect: Rect,
    pub clip_rect: Option<Rect>,
    pub visible: bool,
    pub pointer_events: PointerEvents,
}

/// Complete back-to-front CSS paint order emitted by [`StackingContextTree`].
#[derive(Debug, Clone, PartialEq)]
pub struct PaintOrder {
    pub items: Vec<PaintItem>,
}

impl PaintOrder {
    /// Returns the sequence of visible painted `NodeId`s from back to front.
    pub fn node_ids(&self) -> Vec<NodeId> {
        self.items
            .iter()
            .filter(|it| it.visible)
            .map(|it| it.node_id)
            .collect()
    }
}

#[derive(Debug, Clone)]
struct IndexedNode {
    node: StackingNode,
    tree_index: usize,
    children: Vec<usize>,
    effective_clip: Option<Rect>,
}

/// CSS 2.1 Appendix E stacking context tree with paint-order emission and hit-testing.
#[derive(Debug, Clone)]
pub struct StackingContextTree {
    nodes: Vec<IndexedNode>,
    roots: Vec<usize>,
}

impl StackingContextTree {
    /// Builds a stacking context tree from a flat slice of [`StackingNode`]s in DOM tree order.
    pub fn build(input_nodes: &[StackingNode]) -> Self {
        let mut id_to_idx: BTreeMap<NodeId, usize> = BTreeMap::new();
        let mut nodes = Vec::with_capacity(input_nodes.len());

        for (i, &node) in input_nodes.iter().enumerate() {
            id_to_idx.insert(node.id, i);
            nodes.push(IndexedNode {
                node,
                tree_index: i,
                children: Vec::new(),
                effective_clip: None,
            });
        }

        let mut roots = Vec::new();
        for i in 0..nodes.len() {
            match nodes[i].node.parent.and_then(|pid| id_to_idx.get(&pid).copied()) {
                Some(pidx) if pidx != i => {
                    nodes[pidx].children.push(i);
                }
                _ => {
                    roots.push(i);
                }
            }
        }

        // Propagate ancestor overflow clips down the tree.
        let mut stack: Vec<(usize, Option<Rect>)> = roots.iter().map(|&r| (r, None)).collect();
        while let Some((idx, inherited_clip)) = stack.pop() {
            nodes[idx].effective_clip = inherited_clip;
            let child_clip = match (inherited_clip, nodes[idx].node.clip_rect) {
                (Some(a), Some(b)) => a.intersection(&b).or(Some(Rect::zero())),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            for &cidx in &nodes[idx].children {
                stack.push((cidx, child_clip));
            }
        }

        Self { nodes, roots }
    }

    /// Returns whether the node with `id` creates a stacking context.
    pub fn is_stacking_context(&self, id: NodeId) -> bool {
        for (idx, n) in self.nodes.iter().enumerate() {
            if n.node.id == id {
                let is_root = self.roots.contains(&idx);
                return n.node.creates_stacking_context(is_root);
            }
        }
        false
    }

    /// Emits the exact CSS 2.1 Appendix E back-to-front paint order.
    pub fn paint_order(&self) -> PaintOrder {
        let mut items = Vec::with_capacity(self.nodes.len());
        for &root_idx in &self.roots {
            self.paint_stacking_context(root_idx, true, PaintPhase::BackgroundAndBorders, &mut items);
        }
        PaintOrder { items }
    }

    /// Reverse-paint-order hit-testing: returns the topmost visible node at `(x, y)`
    /// whose `pointer-events` is not `None` and whose clipped border box contains `(x, y)`.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let order = self.paint_order();
        for item in order.items.iter().rev() {
            if !item.visible || item.pointer_events == PointerEvents::None {
                continue;
            }
            if let Some(clip) = item.clip_rect {
                if !clip.contains_point(x, y) {
                    continue;
                }
            }
            if item.rect.contains_point(x, y) {
                return Some(item.node_id);
            }
        }
        None
    }

    /// Returns all visible, hit-testable nodes at `(x, y)` ordered from topmost to bottommost.
    pub fn hit_test_all(&self, x: f32, y: f32) -> Vec<NodeId> {
        let order = self.paint_order();
        let mut hits = Vec::new();
        for item in order.items.iter().rev() {
            if !item.visible || item.pointer_events == PointerEvents::None {
                continue;
            }
            if let Some(clip) = item.clip_rect {
                if !clip.contains_point(x, y) {
                    continue;
                }
            }
            if item.rect.contains_point(x, y) {
                hits.push(item.node_id);
            }
        }
        hits
    }

    fn paint_stacking_context(
        &self,
        root_idx: usize,
        is_doc_root: bool,
        root_phase: PaintPhase,
        out: &mut Vec<PaintItem>,
    ) {
        let root = &self.nodes[root_idx];

        // Phase 1: Stacking context root's own background and borders.
        out.push(PaintItem {
            node_id: root.node.id,
            phase: root_phase,
            z_index: root.node.z_index.effective(),
            rect: root.node.rect,
            clip_rect: root.effective_clip,
            visible: root.node.visible,
            pointer_events: root.node.pointer_events,
        });

        let mut neg_contexts: Vec<(i32, usize, usize)> = Vec::new();
        let mut block_descendants: Vec<usize> = Vec::new();
        let mut float_descendants: Vec<usize> = Vec::new();
        let mut inline_descendants: Vec<usize> = Vec::new();
        let mut zero_or_auto: Vec<(usize, bool)> = Vec::new(); // (idx, is_stacking_context)
        let mut pos_contexts: Vec<(i32, usize, usize)> = Vec::new();

        // Traverse descendants within this stacking context (stopping recursion at child
        // stacking context boundaries).
        let _ = is_doc_root;
        for &child_idx in &root.children {
            self.collect_in_context(
                child_idx,
                &mut neg_contexts,
                &mut block_descendants,
                &mut float_descendants,
                &mut inline_descendants,
                &mut zero_or_auto,
                &mut pos_contexts,
            );
        }

        // Phase 2: Negative z-index child stacking contexts (ascending z-index, then tree order).
        neg_contexts.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for &(_, _, idx) in &neg_contexts {
            self.paint_stacking_context(idx, false, PaintPhase::NegativeZIndex, out);
        }

        // Phase 3: In-flow non-positioned block descendants (tree order).
        for &idx in &block_descendants {
            let n = &self.nodes[idx];
            out.push(PaintItem {
                node_id: n.node.id,
                phase: PaintPhase::InFlowBlock,
                z_index: 0,
                rect: n.node.rect,
                clip_rect: n.effective_clip,
                visible: n.node.visible,
                pointer_events: n.node.pointer_events,
            });
        }

        // Phase 4: Non-positioned floats (tree order).
        for &idx in &float_descendants {
            let n = &self.nodes[idx];
            out.push(PaintItem {
                node_id: n.node.id,
                phase: PaintPhase::Float,
                z_index: 0,
                rect: n.node.rect,
                clip_rect: n.effective_clip,
                visible: n.node.visible,
                pointer_events: n.node.pointer_events,
            });
        }

        // Phase 5: In-flow non-positioned inline descendants (tree order).
        for &idx in &inline_descendants {
            let n = &self.nodes[idx];
            out.push(PaintItem {
                node_id: n.node.id,
                phase: PaintPhase::Inline,
                z_index: 0,
                rect: n.node.rect,
                clip_rect: n.effective_clip,
                visible: n.node.visible,
                pointer_events: n.node.pointer_events,
            });
        }

        // Phase 6: z-index: 0 child stacking contexts & positioned z-index: auto descendants
        // in tree order.
        for &(idx, is_sc) in &zero_or_auto {
            if is_sc {
                self.paint_stacking_context(idx, false, PaintPhase::ZeroOrAutoPositioned, out);
            } else {
                let n = &self.nodes[idx];
                out.push(PaintItem {
                    node_id: n.node.id,
                    phase: PaintPhase::ZeroOrAutoPositioned,
                    z_index: 0,
                    rect: n.node.rect,
                    clip_rect: n.effective_clip,
                    visible: n.node.visible,
                    pointer_events: n.node.pointer_events,
                });
            }
        }

        // Phase 7: Positive z-index child stacking contexts (ascending z-index, then tree order).
        pos_contexts.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for &(_, _, idx) in &pos_contexts {
            self.paint_stacking_context(idx, false, PaintPhase::PositiveZIndex, out);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_in_context(
        &self,
        idx: usize,
        neg_contexts: &mut Vec<(i32, usize, usize)>,
        block_descendants: &mut Vec<usize>,
        float_descendants: &mut Vec<usize>,
        inline_descendants: &mut Vec<usize>,
        zero_or_auto: &mut Vec<(usize, bool)>,
        pos_contexts: &mut Vec<(i32, usize, usize)>,
    ) {
        let indexed = &self.nodes[idx];
        let node = &indexed.node;

        if node.creates_stacking_context(false) {
            let z = node.z_index.effective();
            if z < 0 {
                neg_contexts.push((z, indexed.tree_index, idx));
            } else if z > 0 {
                pos_contexts.push((z, indexed.tree_index, idx));
            } else {
                zero_or_auto.push((idx, true));
            }
            // Child stacking context traps its own subtree — do not recurse here.
            return;
        }

        // Non-stacking-context node: classify self and continue traversing children in
        // this enclosing stacking context.
        if node.position.is_positioned() {
            // Positioned with `z-index: auto` (does not create a stacking context).
            zero_or_auto.push((idx, false));
        } else {
            match node.display {
                DisplayKind::Block => block_descendants.push(idx),
                DisplayKind::Float => float_descendants.push(idx),
                DisplayKind::Inline => inline_descendants.push(idx),
            }
        }

        for &child_idx in &indexed.children {
            self.collect_in_context(
                child_idx,
                neg_contexts,
                block_descendants,
                float_descendants,
                inline_descendants,
                zero_or_auto,
                pos_contexts,
            );
        }
    }
}

// ===========================================================================
// 3. Overflow Scroll Containers, Momentum Physics & Scroll-Snap
// ===========================================================================

/// CSS `overflow-x` / `overflow-y` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverflowMode {
    #[default]
    Visible,
    Hidden,
    Scroll,
    Auto,
    Clip,
}

impl OverflowMode {
    /// Whether this axis clips overflowing content.
    #[inline]
    pub const fn clips_content(self) -> bool {
        !matches!(self, OverflowMode::Visible)
    }

    /// Whether user-initiated scrolling (wheel, drag, fling) is permitted on this axis.
    #[inline]
    pub const fn allows_user_scroll(self) -> bool {
        matches!(self, OverflowMode::Scroll | OverflowMode::Auto)
    }

    /// Whether programmatic scrolling (`scrollTo` / `scrollTop`) is permitted on this axis.
    #[inline]
    pub const fn allows_programmatic_scroll(self) -> bool {
        matches!(
            self,
            OverflowMode::Hidden | OverflowMode::Scroll | OverflowMode::Auto
        )
    }
}

/// Axis on which scroll-snap operates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollSnapAxis {
    #[default]
    None,
    X,
    Y,
    Both,
}

/// CSS `scroll-snap-type` strictness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollSnapStrictness {
    #[default]
    None,
    Mandatory,
    Proximity,
}

/// Combined CSS `scroll-snap-type` configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollSnapType {
    pub axis: ScrollSnapAxis,
    pub strictness: ScrollSnapStrictness,
    /// Maximum distance (CSS px) from a snap point for `Proximity` snapping to engage.
    pub proximity_threshold: f32,
}

impl Default for ScrollSnapType {
    fn default() -> Self {
        Self::none()
    }
}

impl ScrollSnapType {
    pub const fn none() -> Self {
        Self {
            axis: ScrollSnapAxis::None,
            strictness: ScrollSnapStrictness::None,
            proximity_threshold: 0.0,
        }
    }

    pub const fn mandatory(axis: ScrollSnapAxis) -> Self {
        Self {
            axis,
            strictness: ScrollSnapStrictness::Mandatory,
            proximity_threshold: 0.0,
        }
    }

    pub const fn proximity(axis: ScrollSnapAxis, proximity_threshold: f32) -> Self {
        Self {
            axis,
            strictness: ScrollSnapStrictness::Proximity,
            proximity_threshold,
        }
    }
}

/// CSS `scroll-snap-align` alignment per axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollSnapAlign {
    #[default]
    None,
    Start,
    Center,
    End,
}

/// A snap-aligned descendant box inside a [`ScrollContainer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapTarget {
    pub node_id: NodeId,
    /// Target box in scroll container content coordinates.
    pub rect: Rect,
    pub align_x: ScrollSnapAlign,
    pub align_y: ScrollSnapAlign,
}

/// Scroll container state supporting clamping, momentum decay, and CSS scroll-snap.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollContainer {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub content_width: f32,
    pub content_height: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    /// Current momentum velocity in CSS px/second.
    pub velocity_x: f32,
    pub velocity_y: f32,
    pub overflow_x: OverflowMode,
    pub overflow_y: OverflowMode,
    pub snap_type: ScrollSnapType,
    pub scroll_padding: Edges,
    pub snap_targets: Vec<SnapTarget>,
    /// Per-second friction damping coefficient (higher = faster stop; default `5.0`).
    pub momentum_decay_rate: f32,
    /// Speed threshold (px/s) below which momentum snaps to `0.0` (default `2.0`).
    pub velocity_stop_threshold: f32,
}

impl ScrollContainer {
    pub fn new(
        viewport_width: f32,
        viewport_height: f32,
        content_width: f32,
        content_height: f32,
        overflow_x: OverflowMode,
        overflow_y: OverflowMode,
    ) -> Self {
        Self {
            viewport_width: f32_max(0.0, viewport_width),
            viewport_height: f32_max(0.0, viewport_height),
            content_width: f32_max(0.0, content_width),
            content_height: f32_max(0.0, content_height),
            scroll_x: 0.0,
            scroll_y: 0.0,
            velocity_x: 0.0,
            velocity_y: 0.0,
            overflow_x,
            overflow_y,
            snap_type: ScrollSnapType::none(),
            scroll_padding: Edges::zero(),
            snap_targets: Vec::new(),
            momentum_decay_rate: 5.0,
            velocity_stop_threshold: 2.0,
        }
    }

    /// Maximum horizontal scroll offset `[0, max_scroll_x]`.
    #[inline]
    pub fn max_scroll_x(&self) -> f32 {
        if self.overflow_x.allows_programmatic_scroll() {
            f32_max(0.0, self.content_width - self.viewport_width)
        } else {
            0.0
        }
    }

    /// Maximum vertical scroll offset `[0, max_scroll_y]`.
    #[inline]
    pub fn max_scroll_y(&self) -> f32 {
        if self.overflow_y.allows_programmatic_scroll() {
            f32_max(0.0, self.content_height - self.viewport_height)
        } else {
            0.0
        }
    }

    /// Programmatically sets scroll position, clamped to `[0, max_scroll]`.
    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.scroll_x = f32_clamp(x, 0.0, self.max_scroll_x());
        self.scroll_y = f32_clamp(y, 0.0, self.max_scroll_y());
    }

    /// Applies a user scroll delta on axes whose `OverflowMode` permits user scrolling,
    /// clamping to `[0, max_scroll]`.
    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        if self.overflow_x.allows_user_scroll() {
            self.scroll_x = f32_clamp(self.scroll_x + dx, 0.0, self.max_scroll_x());
        }
        if self.overflow_y.allows_user_scroll() {
            self.scroll_y = f32_clamp(self.scroll_y + dy, 0.0, self.max_scroll_y());
        }
    }

    /// Initiates a momentum fling with velocity `(vx, vy)` in px/sec on user-scrollable axes.
    pub fn fling(&mut self, vx: f32, vy: f32) {
        self.velocity_x = if self.overflow_x.allows_user_scroll() {
            vx
        } else {
            0.0
        };
        self.velocity_y = if self.overflow_y.allows_user_scroll() {
            vy
        } else {
            0.0
        };
    }

    /// Advances momentum scroll physics by `dt_sec` seconds.
    ///
    /// Uses unconditionally stable linear-implicit damping `v_next = v / (1 + decay * dt)`
    /// (pure `no_std`, no transcendental `exp` required), clamps scroll offsets to
    /// `[0, max_scroll]`, and zeroes velocity when hitting a scroll boundary or falling
    /// below `velocity_stop_threshold`. Returns `true` if momentum is still active.
    pub fn step_momentum(&mut self, dt_sec: f32) -> bool {
        if dt_sec <= 0.0 {
            return self.velocity_x != 0.0 || self.velocity_y != 0.0;
        }

        let max_x = self.max_scroll_x();
        let max_y = self.max_scroll_y();
        let damping = 1.0 + f32_max(0.0, self.momentum_decay_rate) * dt_sec;

        if self.velocity_x != 0.0 {
            let next_x = self.scroll_x + self.velocity_x * dt_sec;
            if next_x <= 0.0 {
                self.scroll_x = 0.0;
                self.velocity_x = 0.0;
            } else if next_x >= max_x {
                self.scroll_x = max_x;
                self.velocity_x = 0.0;
            } else {
                self.scroll_x = next_x;
                self.velocity_x /= damping;
                if f32_abs(self.velocity_x) < self.velocity_stop_threshold {
                    self.velocity_x = 0.0;
                }
            }
        }

        if self.velocity_y != 0.0 {
            let next_y = self.scroll_y + self.velocity_y * dt_sec;
            if next_y <= 0.0 {
                self.scroll_y = 0.0;
                self.velocity_y = 0.0;
            } else if next_y >= max_y {
                self.scroll_y = max_y;
                self.velocity_y = 0.0;
            } else {
                self.scroll_y = next_y;
                self.velocity_y /= damping;
                if f32_abs(self.velocity_y) < self.velocity_stop_threshold {
                    self.velocity_y = 0.0;
                }
            }
        }

        self.velocity_x != 0.0 || self.velocity_y != 0.0
    }

    /// Computes the aligned scroll offset `(snap_x, snap_y)` for a single [`SnapTarget`].
    pub fn snap_offset_for_target(&self, target: &SnapTarget) -> (Option<f32>, Option<f32>) {
        let pad = self.scroll_padding;
        let inner_w = f32_max(0.0, self.viewport_width - pad.left - pad.right);
        let inner_h = f32_max(0.0, self.viewport_height - pad.top - pad.bottom);

        let snap_x = match target.align_x {
            ScrollSnapAlign::None => None,
            ScrollSnapAlign::Start => Some(f32_clamp(
                target.rect.x - pad.left,
                0.0,
                self.max_scroll_x(),
            )),
            ScrollSnapAlign::Center => {
                let target_center = target.rect.x + target.rect.width * 0.5;
                let viewport_center_offset = pad.left + inner_w * 0.5;
                Some(f32_clamp(
                    target_center - viewport_center_offset,
                    0.0,
                    self.max_scroll_x(),
                ))
            }
            ScrollSnapAlign::End => Some(f32_clamp(
                target.rect.right() - (self.viewport_width - pad.right),
                0.0,
                self.max_scroll_x(),
            )),
        };

        let snap_y = match target.align_y {
            ScrollSnapAlign::None => None,
            ScrollSnapAlign::Start => Some(f32_clamp(
                target.rect.y - pad.top,
                0.0,
                self.max_scroll_y(),
            )),
            ScrollSnapAlign::Center => {
                let target_center = target.rect.y + target.rect.height * 0.5;
                let viewport_center_offset = pad.top + inner_h * 0.5;
                Some(f32_clamp(
                    target_center - viewport_center_offset,
                    0.0,
                    self.max_scroll_y(),
                ))
            }
            ScrollSnapAlign::End => Some(f32_clamp(
                target.rect.bottom() - (self.viewport_height - pad.bottom),
                0.0,
                self.max_scroll_y(),
            )),
        };

        (snap_x, snap_y)
    }

    /// Computes the destination `(scroll_x, scroll_y)` after applying `scroll-snap-type`
    /// without mutating the container.
    pub fn compute_snap_destination(&self) -> (f32, f32) {
        if self.snap_type.strictness == ScrollSnapStrictness::None
            || self.snap_type.axis == ScrollSnapAxis::None
        {
            return (self.scroll_x, self.scroll_y);
        }

        let snap_x_enabled = matches!(
            self.snap_type.axis,
            ScrollSnapAxis::X | ScrollSnapAxis::Both
        );
        let snap_y_enabled = matches!(
            self.snap_type.axis,
            ScrollSnapAxis::Y | ScrollSnapAxis::Both
        );

        let mut best_x: Option<(f32, f32)> = None; // (distance, offset)
        let mut best_y: Option<(f32, f32)> = None;

        for target in &self.snap_targets {
            let (tx, ty) = self.snap_offset_for_target(target);
            if snap_x_enabled {
                if let Some(ox) = tx {
                    let dist = f32_abs(ox - self.scroll_x);
                    if best_x.map_or(true, |(best_d, _)| dist < best_d) {
                        best_x = Some((dist, ox));
                    }
                }
            }
            if snap_y_enabled {
                if let Some(oy) = ty {
                    let dist = f32_abs(oy - self.scroll_y);
                    if best_y.map_or(true, |(best_d, _)| dist < best_d) {
                        best_y = Some((dist, oy));
                    }
                }
            }
        }

        let final_x = match (self.snap_type.strictness, best_x) {
            (ScrollSnapStrictness::Mandatory, Some((_, ox))) => ox,
            (ScrollSnapStrictness::Proximity, Some((dist, ox)))
                if dist <= self.snap_type.proximity_threshold =>
            {
                ox
            }
            _ => self.scroll_x,
        };

        let final_y = match (self.snap_type.strictness, best_y) {
            (ScrollSnapStrictness::Mandatory, Some((_, oy))) => oy,
            (ScrollSnapStrictness::Proximity, Some((dist, oy)))
                if dist <= self.snap_type.proximity_threshold =>
            {
                oy
            }
            _ => self.scroll_y,
        };

        (final_x, final_y)
    }

    /// Snaps the scroll container to the nearest valid snap point (per `snap_type`),
    /// stops momentum velocity, and returns the resulting `(scroll_x, scroll_y)`.
    pub fn apply_scroll_snap(&mut self) -> (f32, f32) {
        let (sx, sy) = self.compute_snap_destination();
        self.scroll_x = f32_clamp(sx, 0.0, self.max_scroll_x());
        self.scroll_y = f32_clamp(sy, 0.0, self.max_scroll_y());
        self.velocity_x = 0.0;
        self.velocity_y = 0.0;
        (self.scroll_x, self.scroll_y)
    }

    /// Returns the visible scrollport [`Rect`] in content coordinates, ready to pass as
    /// [`PositionInput::scroll_viewport`] for `position: sticky` resolution.
    #[inline]
    pub fn visible_scrollport(&self, content_origin_x: f32, content_origin_y: f32) -> Rect {
        Rect::new(
            content_origin_x + self.scroll_x,
            content_origin_y + self.scroll_y,
            self.viewport_width,
            self.viewport_height,
        )
    }
}

// ===========================================================================
// 4. CSS Table Layout Engine (Fixed & Auto, colspan/rowspan, border-collapse)
// ===========================================================================

/// CSS `table-layout` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TableLayoutMode {
    #[default]
    Auto,
    Fixed,
}

/// CSS `border-collapse` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderCollapse {
    #[default]
    Separate,
    Collapse,
}

/// Specification of a single table cell (`<td>` / `<th>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableCellSpec {
    pub id: NodeId,
    pub colspan: usize,
    pub rowspan: usize,
    pub min_content_width: f32,
    pub max_content_width: f32,
    pub specified_width: Option<f32>,
    pub intrinsic_height: f32,
    pub specified_height: Option<f32>,
    pub padding: Edges,
    pub border_width: f32,
}

impl TableCellSpec {
    /// Creates a `1×1` cell with given content widths and intrinsic height.
    pub fn new(
        id: NodeId,
        min_content_width: f32,
        max_content_width: f32,
        intrinsic_height: f32,
    ) -> Self {
        Self {
            id,
            colspan: 1,
            rowspan: 1,
            min_content_width,
            max_content_width: f32_max(min_content_width, max_content_width),
            specified_width: None,
            intrinsic_height,
            specified_height: None,
            padding: Edges::zero(),
            border_width: 0.0,
        }
    }

    #[inline]
    pub fn with_span(mut self, colspan: usize, rowspan: usize) -> Self {
        self.colspan = colspan.max(1);
        self.rowspan = rowspan.max(1);
        self
    }

    #[inline]
    pub fn with_specified_width(mut self, width: f32) -> Self {
        self.specified_width = Some(f32_max(0.0, width));
        self
    }

    #[inline]
    pub fn with_specified_height(mut self, height: f32) -> Self {
        self.specified_height = Some(f32_max(0.0, height));
        self
    }

    #[inline]
    pub fn with_padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    #[inline]
    pub fn with_border(mut self, border_width: f32) -> Self {
        self.border_width = f32_max(0.0, border_width);
        self
    }
}

/// Specification of a table row (`<tr>`).
#[derive(Debug, Clone, PartialEq)]
pub struct TableRowSpec {
    pub cells: Vec<TableCellSpec>,
    pub specified_height: Option<f32>,
}

impl TableRowSpec {
    pub fn new(cells: Vec<TableCellSpec>) -> Self {
        Self {
            cells,
            specified_height: None,
        }
    }
}

/// Input specification for [`TableLayoutEngine::layout`].
#[derive(Debug, Clone, PartialEq)]
pub struct TableSpec {
    pub mode: TableLayoutMode,
    pub border_collapse: BorderCollapse,
    pub border_spacing_x: f32,
    pub border_spacing_y: f32,
    /// Explicit CSS `width` on the `<table>` element (`None` = `auto`).
    pub table_width: Option<f32>,
    /// Available containing-block width for the table.
    pub available_width: f32,
    /// Optional `<col>` specified widths.
    pub column_widths: Vec<Option<f32>>,
    pub rows: Vec<TableRowSpec>,
}

/// Resolved layout of a single table cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableCellLayout {
    pub id: NodeId,
    pub row: usize,
    pub col: usize,
    pub rowspan: usize,
    pub colspan: usize,
    pub rect: Rect,
}

/// Complete resolved layout of a CSS table.
#[derive(Debug, Clone, PartialEq)]
pub struct TableLayoutResult {
    pub total_width: f32,
    pub total_height: f32,
    pub num_rows: usize,
    pub num_cols: usize,
    pub column_widths: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub cells: Vec<TableCellLayout>,
}

struct PlacedCell {
    spec: TableCellSpec,
    row: usize,
    col: usize,
    rowspan: usize,
    colspan: usize,
}

/// CSS 2.1 §17 Table Layout Engine supporting `Fixed` and `Auto` modes,
/// non-overlapping `colspan`/`rowspan` occupancy placement, and `border-collapse`.
pub struct TableLayoutEngine;

impl TableLayoutEngine {
    /// Computes the complete table grid, column widths, row heights, and cell rects.
    pub fn layout(spec: &TableSpec) -> TableLayoutResult {
        // 1. Place all cells into a dynamic 2D occupancy matrix (guarantees 0 overlaps).
        let mut occupied: Vec<Vec<bool>> = Vec::new();
        let mut placed: Vec<PlacedCell> = Vec::new();
        let mut num_cols: usize = spec.column_widths.len();

        for (r, row_spec) in spec.rows.iter().enumerate() {
            if occupied.len() <= r {
                occupied.resize(r + 1, Vec::new());
            }
            let mut c = 0usize;
            for &cell in &row_spec.cells {
                let colspan = cell.colspan.max(1);
                let rowspan = cell.rowspan.max(1);

                // Advance past slots already claimed by earlier rowspans.
                while c < occupied[r].len() && occupied[r][c] {
                    c += 1;
                }

                // Ensure occupancy grid covers `[r..r+rowspan][c..c+colspan]`.
                let end_row = r + rowspan;
                let end_col = c + colspan;
                if occupied.len() < end_row {
                    occupied.resize(end_row, Vec::new());
                }
                for occ_row in occupied.iter_mut().take(end_row).skip(r) {
                    if occ_row.len() < end_col {
                        occ_row.resize(end_col, false);
                    }
                    for slot in occ_row.iter_mut().take(end_col).skip(c) {
                        *slot = true;
                    }
                }

                if end_col > num_cols {
                    num_cols = end_col;
                }

                placed.push(PlacedCell {
                    spec: cell,
                    row: r,
                    col: c,
                    rowspan,
                    colspan,
                });

                c += colspan;
            }
        }

        let num_rows = occupied.len().max(spec.rows.len());
        if num_cols == 0 || num_rows == 0 {
            return TableLayoutResult {
                total_width: 0.0,
                total_height: 0.0,
                num_rows,
                num_cols,
                column_widths: Vec::new(),
                row_heights: Vec::new(),
                cells: Vec::new(),
            };
        }

        // 2. Effective border spacing & border contribution factor.
        let (spacing_x, spacing_y, border_mult) = match spec.border_collapse {
            BorderCollapse::Separate => (
                f32_max(0.0, spec.border_spacing_x),
                f32_max(0.0, spec.border_spacing_y),
                2.0,
            ),
            // In border-collapse mode, border-spacing is 0 and adjacent borders collapse
            // to a single shared border (1x per cell edge pair instead of 2x).
            BorderCollapse::Collapse => (0.0, 0.0, 1.0),
        };

        let total_h_spacing = (num_cols as f32 + 1.0) * spacing_x;
        let total_v_spacing = (num_rows as f32 + 1.0) * spacing_y;

        // 3. Column width calculation.
        let column_widths = match spec.mode {
            TableLayoutMode::Fixed => {
                Self::compute_fixed_columns(spec, &placed, num_cols, spacing_x, total_h_spacing)
            }
            TableLayoutMode::Auto => Self::compute_auto_columns(
                spec,
                &placed,
                num_cols,
                spacing_x,
                total_h_spacing,
                border_mult,
            ),
        };

        // 4. Row height calculation.
        let mut row_heights = vec![0.0_f32; num_rows];
        for (r, row_spec) in spec.rows.iter().enumerate() {
            if let Some(sh) = row_spec.specified_height {
                row_heights[r] = f32_max(row_heights[r], f32_max(0.0, sh));
            }
        }

        // Pass 1: single-row cells (`rowspan == 1`).
        for cell in &placed {
            if cell.rowspan == 1 {
                let req_h = Self::cell_required_height(&cell.spec, border_mult);
                row_heights[cell.row] = f32_max(row_heights[cell.row], req_h);
            }
        }

        // Pass 2: multi-row spanning cells (`rowspan > 1`), ascending by `rowspan`.
        let mut multi_row_indices: Vec<usize> = placed
            .iter()
            .enumerate()
            .filter_map(|(i, c)| if c.rowspan > 1 { Some(i) } else { None })
            .collect();
        multi_row_indices.sort_by_key(|&i| placed[i].rowspan);

        for idx in multi_row_indices {
            let cell = &placed[idx];
            let req_h = Self::cell_required_height(&cell.spec, border_mult);
            let span_end = (cell.row + cell.rowspan).min(num_rows);
            let actual_span = span_end - cell.row;
            if actual_span == 0 {
                continue;
            }
            let internal_v_spacing = (actual_span.saturating_sub(1) as f32) * spacing_y;
            let current_h: f32 = row_heights[cell.row..span_end].iter().sum::<f32>()
                + internal_v_spacing;
            if req_h > current_h {
                let deficit = req_h - current_h;
                let share = deficit / (actual_span as f32);
                for rh in &mut row_heights[cell.row..span_end] {
                    *rh += share;
                }
            }
        }

        // 5. Prefix sums for column X and row Y coordinates.
        let mut col_x = Vec::with_capacity(num_cols);
        let mut cursor_x = spacing_x;
        for &w in &column_widths {
            col_x.push(cursor_x);
            cursor_x += w + spacing_x;
        }
        let total_width = column_widths.iter().sum::<f32>() + total_h_spacing;

        let mut row_y = Vec::with_capacity(num_rows);
        let mut cursor_y = spacing_y;
        for &h in &row_heights {
            row_y.push(cursor_y);
            cursor_y += h + spacing_y;
        }
        let total_height = row_heights.iter().sum::<f32>() + total_v_spacing;

        // 6. Final cell rectangles.
        let mut cells = Vec::with_capacity(placed.len());
        for cell in &placed {
            let end_col = (cell.col + cell.colspan).min(num_cols);
            let end_row = (cell.row + cell.rowspan).min(num_rows);
            let w: f32 = column_widths[cell.col..end_col].iter().sum::<f32>()
                + (end_col.saturating_sub(cell.col).saturating_sub(1) as f32) * spacing_x;
            let h: f32 = row_heights[cell.row..end_row].iter().sum::<f32>()
                + (end_row.saturating_sub(cell.row).saturating_sub(1) as f32) * spacing_y;
            cells.push(TableCellLayout {
                id: cell.spec.id,
                row: cell.row,
                col: cell.col,
                rowspan: cell.rowspan,
                colspan: cell.colspan,
                rect: Rect::new(col_x[cell.col], row_y[cell.row], w, h),
            });
        }

        TableLayoutResult {
            total_width,
            total_height,
            num_rows,
            num_cols,
            column_widths,
            row_heights,
            cells,
        }
    }

    #[inline]
    fn cell_required_height(cell: &TableCellSpec, border_mult: f32) -> f32 {
        let chrome = cell.padding.vertical() + cell.border_width * border_mult;
        let content_h = f32_max(0.0, cell.intrinsic_height) + chrome;
        match cell.specified_height {
            Some(sh) => f32_max(content_h, f32_max(0.0, sh)),
            None => content_h,
        }
    }

    fn compute_fixed_columns(
        spec: &TableSpec,
        placed: &[PlacedCell],
        num_cols: usize,
        spacing_x: f32,
        total_h_spacing: f32,
    ) -> Vec<f32> {
        // CSS 2.1 §17.5.2.1: Fixed layout inspects only `<col>` widths and row 0 cells.
        let mut assigned: Vec<Option<f32>> = vec![None; num_cols];

        for (c, &col_w) in spec.column_widths.iter().enumerate().take(num_cols) {
            if let Some(w) = col_w {
                assigned[c] = Some(f32_max(0.0, w));
            }
        }

        for cell in placed.iter().filter(|c| c.row == 0) {
            if let Some(sw) = cell.spec.specified_width {
                let end_col = (cell.col + cell.colspan).min(num_cols);
                let span = end_col - cell.col;
                if span == 1 {
                    if assigned[cell.col].is_none() {
                        assigned[cell.col] = Some(f32_max(0.0, sw));
                    }
                } else if span > 1 {
                    let internal = (span.saturating_sub(1) as f32) * spacing_x;
                    let per_col = f32_max(0.0, sw - internal) / (span as f32);
                    for slot in &mut assigned[cell.col..end_col] {
                        if slot.is_none() {
                            *slot = Some(per_col);
                        }
                    }
                }
            }
        }

        let target_table_w = f32_max(0.0, spec.table_width.unwrap_or(spec.available_width));
        let target_inner_w = f32_max(0.0, target_table_w - total_h_spacing);

        let mut fixed_sum = 0.0_f32;
        let mut unset_count = 0usize;
        for &w in &assigned {
            match w {
                Some(v) => fixed_sum += v,
                None => unset_count += 1,
            }
        }

        let mut widths = vec![0.0_f32; num_cols];
        if unset_count > 0 {
            let rem = f32_max(0.0, target_inner_w - fixed_sum);
            let each = rem / (unset_count as f32);
            for (c, w) in assigned.iter().enumerate() {
                widths[c] = w.unwrap_or(each);
            }
        } else {
            for (c, w) in assigned.iter().enumerate() {
                widths[c] = w.unwrap_or(0.0);
            }
            // If specified columns sum to less than explicit table width, distribute excess.
            if target_inner_w > fixed_sum {
                let extra = target_inner_w - fixed_sum;
                let each = extra / (num_cols as f32);
                for w in &mut widths {
                    *w += each;
                }
            }
        }

        widths
    }

    fn compute_auto_columns(
        spec: &TableSpec,
        placed: &[PlacedCell],
        num_cols: usize,
        spacing_x: f32,
        total_h_spacing: f32,
        border_mult: f32,
    ) -> Vec<f32> {
        let mut min_w = vec![0.0_f32; num_cols];
        let mut max_w = vec![0.0_f32; num_cols];

        for (c, &col_w) in spec.column_widths.iter().enumerate().take(num_cols) {
            if let Some(w) = col_w {
                let w = f32_max(0.0, w);
                min_w[c] = f32_max(min_w[c], w);
                max_w[c] = f32_max(max_w[c], w);
            }
        }

        // Pass 1: single-column cells (`colspan == 1`).
        for cell in placed {
            if cell.colspan == 1 && cell.col < num_cols {
                let chrome = cell.spec.padding.horizontal() + cell.spec.border_width * border_mult;
                let c_min = f32_max(0.0, cell.spec.min_content_width) + chrome;
                let mut c_max = f32_max(c_min, f32_max(0.0, cell.spec.max_content_width) + chrome);
                if let Some(sw) = cell.spec.specified_width {
                    c_max = f32_max(c_min, f32_max(0.0, sw));
                }
                min_w[cell.col] = f32_max(min_w[cell.col], c_min);
                max_w[cell.col] = f32_max(max_w[cell.col], c_max);
            }
        }

        // Pass 2: multi-column spanning cells (`colspan > 1`), ascending by `colspan`.
        let mut multi_col_indices: Vec<usize> = placed
            .iter()
            .enumerate()
            .filter_map(|(i, c)| if c.colspan > 1 { Some(i) } else { None })
            .collect();
        multi_col_indices.sort_by_key(|&i| placed[i].colspan);

        for idx in multi_col_indices {
            let cell = &placed[idx];
            let end_col = (cell.col + cell.colspan).min(num_cols);
            let span = end_col - cell.col;
            if span == 0 {
                continue;
            }
            let chrome = cell.spec.padding.horizontal() + cell.spec.border_width * border_mult;
            let internal = (span.saturating_sub(1) as f32) * spacing_x;
            let req_min = f32_max(0.0, cell.spec.min_content_width) + chrome;
            let mut req_max = f32_max(req_min, f32_max(0.0, cell.spec.max_content_width) + chrome);
            if let Some(sw) = cell.spec.specified_width {
                req_max = f32_max(req_min, f32_max(0.0, sw));
            }

            // Distribute min-content deficit proportionally (or equally if all zero).
            let cur_min: f32 = min_w[cell.col..end_col].iter().sum::<f32>() + internal;
            if req_min > cur_min {
                let deficit = req_min - cur_min;
                let base_sum: f32 = min_w[cell.col..end_col].iter().sum();
                if base_sum > 0.0 {
                    for w in &mut min_w[cell.col..end_col] {
                        *w += deficit * (*w / base_sum);
                    }
                } else {
                    let share = deficit / (span as f32);
                    for w in &mut min_w[cell.col..end_col] {
                        *w += share;
                    }
                }
            }

            // Ensure max_w >= min_w after min redistribution.
            for c in cell.col..end_col {
                if max_w[c] < min_w[c] {
                    max_w[c] = min_w[c];
                }
            }

            // Distribute max-content deficit proportionally (or equally if all zero).
            let cur_max: f32 = max_w[cell.col..end_col].iter().sum::<f32>() + internal;
            if req_max > cur_max {
                let deficit = req_max - cur_max;
                let base_sum: f32 = max_w[cell.col..end_col].iter().sum();
                if base_sum > 0.0 {
                    for w in &mut max_w[cell.col..end_col] {
                        *w += deficit * (*w / base_sum);
                    }
                } else {
                    let share = deficit / (span as f32);
                    for w in &mut max_w[cell.col..end_col] {
                        *w += share;
                    }
                }
            }
        }

        // Ensure invariant max_w[c] >= min_w[c].
        for c in 0..num_cols {
            if max_w[c] < min_w[c] {
                max_w[c] = min_w[c];
            }
        }

        // Pass 3: Final column width distribution.
        let total_min: f32 = min_w.iter().sum();
        let total_max: f32 = max_w.iter().sum();
        let target_inner = f32_max(
            0.0,
            spec.table_width.unwrap_or(spec.available_width) - total_h_spacing,
        );

        // Shrink-to-fit when `table_width` is `auto` and max-content fits in available width.
        if spec.table_width.is_none() && total_max <= target_inner {
            return max_w;
        }

        if target_inner <= total_min {
            return min_w;
        }

        if target_inner <= total_max {
            let span = total_max - total_min;
            let extra = target_inner - total_min;
            let mut out = Vec::with_capacity(num_cols);
            for c in 0..num_cols {
                let flex = max_w[c] - min_w[c];
                let w = if span > 0.0 {
                    min_w[c] + extra * (flex / span)
                } else {
                    min_w[c]
                };
                out.push(w);
            }
            return out;
        }

        // `target_inner > total_max`: distribute surplus proportionally to `max_w`.
        let surplus = target_inner - total_max;
        let mut out = Vec::with_capacity(num_cols);
        if total_max > 0.0 {
            for &mw in &max_w {
                out.push(mw + surplus * (mw / total_max));
            }
        } else {
            let each = surplus / (num_cols as f32);
            out.resize(num_cols, each);
        }
        out
    }
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        f32_abs(a - b) < 1e-3
    }

    // -----------------------------------------------------------------------
    // 1. CSS Positioning: Static, Relative, Absolute, Fixed
    // -----------------------------------------------------------------------

    #[test]
    fn test_static_and_relative_positioning() {
        let cb = Rect::new(0.0, 0.0, 800.0, 600.0);
        let vp = cb;
        let static_rect = Rect::new(50.0, 100.0, 120.0, 40.0);

        // Static ignores insets completely.
        let static_in = PositionInput::new(
            Position::Static,
            static_rect,
            Insets::new(Some(30.0), None, None, Some(25.0)),
            cb,
            vp,
        );
        assert_eq!(resolve_positioned_rect(&static_in), static_rect);

        // Relative with left + top offsets from static_rect.
        let rel_lt = PositionInput::new(
            Position::Relative,
            static_rect,
            Insets::new(Some(15.0), Some(999.0), None, Some(20.0)),
            cb,
            vp,
        );
        assert_eq!(
            resolve_positioned_rect(&rel_lt),
            Rect::new(70.0, 115.0, 120.0, 40.0)
        );

        // Relative with right + bottom offsets negatively.
        let rel_rb = PositionInput::new(
            Position::Relative,
            static_rect,
            Insets::new(None, Some(10.0), Some(25.0), None),
            cb,
            vp,
        );
        assert_eq!(
            resolve_positioned_rect(&rel_rb),
            Rect::new(40.0, 75.0, 120.0, 40.0)
        );
    }

    #[test]
    fn test_absolute_and_fixed_containing_blocks() {
        let ancestor_cb = Rect::new(100.0, 200.0, 400.0, 300.0);
        let viewport = Rect::new(0.0, 0.0, 1280.0, 720.0);
        let static_rect = Rect::new(120.0, 220.0, 80.0, 30.0);

        // Absolute resolves against nearest positioned ancestor containing block.
        let abs_right_bottom = PositionInput::new(
            Position::Absolute,
            static_rect,
            Insets::new(None, Some(20.0), Some(10.0), None),
            ancestor_cb,
            viewport,
        );
        let r_abs = resolve_positioned_rect(&abs_right_bottom);
        // right = 100 + 400 - 20 - 80 = 400; bottom = 200 + 300 - 10 - 30 = 460
        assert_eq!(r_abs, Rect::new(400.0, 460.0, 80.0, 30.0));

        // Absolute with left + right and auto width stretches across containing block.
        let abs_stretch = PositionInput::new(
            Position::Absolute,
            static_rect,
            Insets::new(Some(10.0), Some(30.0), Some(20.0), Some(50.0)),
            ancestor_cb,
            viewport,
        );
        let r_stretch = resolve_positioned_rect(&abs_stretch);
        assert_eq!(r_stretch, Rect::new(150.0, 210.0, 320.0, 270.0));

        // Fixed ignores ancestor_cb and resolves against viewport.
        let fixed_in = PositionInput::new(
            Position::Fixed,
            static_rect,
            Insets::new(None, Some(16.0), Some(24.0), None),
            ancestor_cb,
            viewport,
        );
        let r_fixed = resolve_positioned_rect(&fixed_in);
        // x = 1280 - 16 - 80 = 1184; y = 720 - 24 - 30 = 666
        assert_eq!(r_fixed, Rect::new(1184.0, 666.0, 80.0, 30.0));
    }

    // -----------------------------------------------------------------------
    // 2. CSS Positioning: Sticky Clamping Before / During / After Parent Exit
    // -----------------------------------------------------------------------

    #[test]
    fn test_sticky_clamping_before_during_after_parent_exit() {
        // Parent section spans y = 200..600 (height 400).
        // Sticky header starts at y = 200, height = 50, with `top: 20px`.
        let parent_cb = Rect::new(0.0, 200.0, 800.0, 400.0);
        let viewport = Rect::new(0.0, 0.0, 800.0, 500.0);
        let static_rect = Rect::new(0.0, 200.0, 800.0, 50.0);

        let make_sticky = |scroll_y: f32| {
            let mut input = PositionInput::new(
                Position::Sticky,
                static_rect,
                Insets::new(Some(20.0), None, None, None),
                parent_cb,
                viewport,
            );
            input.scroll_viewport = Some(Rect::new(0.0, scroll_y, 800.0, 500.0));
            resolve_positioned_rect(&input)
        };

        // 1. Before activation (scroll_y = 0 -> scrollport top + 20 = 20 < 200): stays at static y = 200.
        assert_eq!(make_sticky(0.0).y, 200.0);

        // 2. Just at threshold (scroll_y = 180 -> 180 + 20 = 200): still at y = 200.
        assert_eq!(make_sticky(180.0).y, 200.0);

        // 3. During sticky pinning (scroll_y = 300 -> 300 + 20 = 320, within [200, 550]): pinned at y = 320.
        assert_eq!(make_sticky(300.0).y, 320.0);

        // 4. Hitting parent bottom boundary (parent bottom = 600, header height = 50 -> max y = 550).
        // At scroll_y = 540 -> desired y = 560, clamped to 550!
        assert_eq!(make_sticky(540.0).y, 550.0);

        // 5. After parent exits scrollport (scroll_y = 900): remains clamped at parent bottom (y = 550).
        assert_eq!(make_sticky(900.0).y, 550.0);
    }

    #[test]
    fn test_sticky_bottom_and_horizontal_clamping() {
        // Parent box: x = 100..500, y = 100..600. Sticky footer sits at bottom of parent.
        let parent_cb = Rect::new(100.0, 100.0, 400.0, 500.0);
        let static_rect = Rect::new(100.0, 560.0, 60.0, 40.0);

        let mut input = PositionInput::new(
            Position::Sticky,
            static_rect,
            Insets::new(None, None, Some(10.0), Some(15.0)),
            parent_cb,
            Rect::new(0.0, 0.0, 300.0, 300.0),
        );

        // Scrollport at x=200..500, y=50..350 -> bottom = 350.
        // Desired bottom-sticky y = 350 - 10 - 40 = 300 (within [100, 560]).
        // Desired left-sticky x = 200 + 15 = 215 (within [100, 440]).
        input.scroll_viewport = Some(Rect::new(200.0, 50.0, 300.0, 300.0));
        let r = resolve_positioned_rect(&input);
        assert_eq!(r.x, 215.0);
        assert_eq!(r.y, 300.0);

        // When scrollport rises completely above parent (y = -300..0), sticky bottom clamps at parent top (100).
        input.scroll_viewport = Some(Rect::new(600.0, -300.0, 300.0, 300.0));
        let r2 = resolve_positioned_rect(&input);
        // Horizontal clamps at parent right - width = 500 - 60 = 440.
        assert_eq!(r2.x, 440.0);
        assert_eq!(r2.y, 100.0);
    }

    // -----------------------------------------------------------------------
    // 3. CSS 2.1 Appendix E Stacking Context Order & Isolation Trapping
    // -----------------------------------------------------------------------

    #[test]
    fn test_appendix_e_paint_order_all_phases() {
        // Root (1) with children spanning every CSS 2.1 Appendix E phase:
        // - id 2: negative z-index (-5)
        // - id 3: negative z-index (-1)
        // - id 4: in-flow block
        // - id 5: float
        // - id 6: inline
        // - id 7: positioned z-index: auto
        // - id 8: opacity < 1.0 (stacking context, effective z = 0)
        // - id 9: positive z-index (+10)
        // - id 10: positive z-index (+2)
        let r = Rect::new(0.0, 0.0, 100.0, 100.0);
        let root = StackingNode::new(1, None, r);

        let mut neg_high = StackingNode::new(3, Some(1), r);
        neg_high.position = Position::Relative;
        neg_high.z_index = ZIndex::Integer(-1);

        let mut neg_low = StackingNode::new(2, Some(1), r);
        neg_low.position = Position::Absolute;
        neg_low.z_index = ZIndex::Integer(-5);

        let mut inline_node = StackingNode::new(6, Some(1), r);
        inline_node.display = DisplayKind::Inline;

        let mut float_node = StackingNode::new(5, Some(1), r);
        float_node.display = DisplayKind::Float;

        let block_node = StackingNode::new(4, Some(1), r);

        let mut pos_auto = StackingNode::new(7, Some(1), r);
        pos_auto.position = Position::Relative;
        pos_auto.z_index = ZIndex::Auto;

        let mut translucent = StackingNode::new(8, Some(1), r);
        translucent.opacity = 0.5;

        let mut pos_ten = StackingNode::new(9, Some(1), r);
        pos_ten.position = Position::Relative;
        pos_ten.z_index = ZIndex::Integer(10);

        let mut pos_two = StackingNode::new(10, Some(1), r);
        pos_two.position = Position::Fixed;
        pos_two.z_index = ZIndex::Integer(2);

        // Intentionally supply in scrambled DOM order to prove phase & z-index sorting.
        let tree = StackingContextTree::build(&[
            root,
            pos_ten,
            inline_node,
            neg_high,
            float_node,
            pos_auto,
            block_node,
            translucent,
            neg_low,
            pos_two,
        ]);

        assert!(tree.is_stacking_context(1));
        assert!(tree.is_stacking_context(2));
        assert!(tree.is_stacking_context(8));
        assert!(!tree.is_stacking_context(7)); // position: relative + z-index: auto is NOT a SC

        let ids = tree.paint_order().node_ids();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8, 10, 9]);
    }

    #[test]
    fn test_isolation_isolate_traps_high_z_index_child() {
        // Root (1):
        // - Isolated wrapper (2): `isolation: isolate` (stacking context, effective z = 0)
        //   - Child (3): `position: absolute; z-index: 9999` (TRAPPED inside wrapper 2!)
        // - Sibling (4): `position: relative; z-index: 1` (paints ABOVE wrapper 2 & child 3!)
        let r = Rect::new(0.0, 0.0, 200.0, 200.0);
        let root = StackingNode::new(1, None, r);

        let mut isolated = StackingNode::new(2, Some(1), r);
        isolated.isolation = Isolation::Isolate;

        let mut trapped_child = StackingNode::new(3, Some(2), r);
        trapped_child.position = Position::Absolute;
        trapped_child.z_index = ZIndex::Integer(9999);

        let mut sibling_z1 = StackingNode::new(4, Some(1), r);
        sibling_z1.position = Position::Relative;
        sibling_z1.z_index = ZIndex::Integer(1);

        let tree = StackingContextTree::build(&[root, isolated, trapped_child, sibling_z1]);
        assert!(tree.is_stacking_context(2));

        // Paint order: root(1) -> isolated(2) -> trapped_child(3) -> sibling_z1(4)
        assert_eq!(tree.paint_order().node_ids(), vec![1, 2, 3, 4]);
        // Hit-test at (50, 50) must return sibling_z1(4), NOT trapped_child(3)!
        assert_eq!(tree.hit_test(50.0, 50.0), Some(4));
    }

    // -----------------------------------------------------------------------
    // 4. Reverse-Paint-Order Hit-Testing (z-index, pointer-events: none, clip)
    // -----------------------------------------------------------------------

    #[test]
    fn test_hit_testing_z_index_pointer_events_and_clipping() {
        let root = StackingNode::new(1, None, Rect::new(0.0, 0.0, 400.0, 400.0));

        // Base card (z = 1) at (20, 20, 200, 200)
        let mut card = StackingNode::new(2, Some(1), Rect::new(20.0, 20.0, 200.0, 200.0));
        card.position = Position::Relative;
        card.z_index = ZIndex::Integer(1);

        // Higher overlay (z = 10) at (20, 20, 200, 200) with `pointer-events: none`
        let mut passthrough_overlay =
            StackingNode::new(3, Some(1), Rect::new(20.0, 20.0, 200.0, 200.0));
        passthrough_overlay.position = Position::Absolute;
        passthrough_overlay.z_index = ZIndex::Integer(10);
        passthrough_overlay.pointer_events = PointerEvents::None;

        // Clipped container (4) with clip (250, 20, 50, 50)
        let mut clipper = StackingNode::new(4, Some(1), Rect::new(250.0, 20.0, 50.0, 50.0));
        clipper.clip_rect = Some(Rect::new(250.0, 20.0, 50.0, 50.0));

        // Overflowing child (5) extending outside clipper to x = 350
        let clipped_child = StackingNode::new(5, Some(4), Rect::new(250.0, 20.0, 120.0, 50.0));

        let tree = StackingContextTree::build(&[
            root,
            card,
            passthrough_overlay,
            clipper,
            clipped_child,
        ]);

        // Overlay (3) has pointer-events: none, so hit passes through to card (2).
        assert_eq!(tree.hit_test(50.0, 50.0), Some(2));
        assert_eq!(tree.hit_test_all(50.0, 50.0), vec![2, 1]);

        // Inside clipper bounds: hits clipped_child (5).
        assert_eq!(tree.hit_test(270.0, 40.0), Some(5));

        // Outside clipper bounds (x = 320): child (5) is clipped out, so hits root (1).
        assert_eq!(tree.hit_test(320.0, 40.0), Some(1));
    }

    // -----------------------------------------------------------------------
    // 5. Scroll Container Clamping, Overflow Modes & Momentum Decay
    // -----------------------------------------------------------------------

    #[test]
    fn test_scroll_clamping_overflow_modes_and_momentum() {
        let mut sc = ScrollContainer::new(
            200.0,
            300.0,
            200.0,  // no horizontal overflow
            1000.0, // max_scroll_y = 700
            OverflowMode::Hidden,
            OverflowMode::Auto,
        );

        assert_eq!(sc.max_scroll_x(), 0.0);
        assert_eq!(sc.max_scroll_y(), 700.0);

        // User scroll clamps to [0, 700].
        sc.scroll_by(50.0, 900.0);
        assert_eq!(sc.scroll_x, 0.0);
        assert_eq!(sc.scroll_y, 700.0);

        sc.scroll_by(0.0, -1500.0);
        assert_eq!(sc.scroll_y, 0.0);

        // Momentum fling decays smoothly and eventually stops.
        sc.fling(500.0, 600.0);
        assert_eq!(sc.velocity_x, 0.0); // overflow_x is Hidden -> no user fling
        assert_eq!(sc.velocity_y, 600.0);

        let mut steps = 0;
        let mut prev_v = sc.velocity_y;
        while sc.step_momentum(0.016) {
            steps += 1;
            assert!(sc.velocity_y <= prev_v);
            prev_v = sc.velocity_y;
            assert!(steps < 500, "momentum failed to settle");
        }
        assert!(sc.scroll_y > 50.0 && sc.scroll_y <= 700.0);
        assert_eq!(sc.velocity_y, 0.0);
    }

    // -----------------------------------------------------------------------
    // 6. Scroll-Snap: Mandatory & Proximity (Start, Center, End)
    // -----------------------------------------------------------------------

    #[test]
    fn test_scroll_snap_mandatory_start_center_end() {
        let mut sc = ScrollContainer::new(
            400.0,
            200.0,
            1600.0,
            200.0,
            OverflowMode::Scroll,
            OverflowMode::Hidden,
        );
        sc.snap_type = ScrollSnapType::mandatory(ScrollSnapAxis::X);
        sc.snap_targets = vec![
            SnapTarget {
                node_id: 1,
                rect: Rect::new(0.0, 0.0, 400.0, 200.0),
                align_x: ScrollSnapAlign::Start, // snap at x = 0
                align_y: ScrollSnapAlign::None,
            },
            SnapTarget {
                node_id: 2,
                rect: Rect::new(500.0, 0.0, 200.0, 200.0),
                align_x: ScrollSnapAlign::Center, // center = 600 -> viewport center 200 -> snap at x = 400
                align_y: ScrollSnapAlign::None,
            },
            SnapTarget {
                node_id: 3,
                rect: Rect::new(1000.0, 0.0, 300.0, 200.0),
                align_x: ScrollSnapAlign::End, // right = 1300 -> 1300 - 400 = snap at x = 900
                align_y: ScrollSnapAlign::None,
            },
        ];

        // Near slide 2's center snap (400): mandatory snaps to 400.
        sc.scroll_to(350.0, 0.0);
        let (sx, _) = sc.apply_scroll_snap();
        assert!(approx(sx, 400.0));

        // Far from all targets (e.g., 720 is closer to 900 than 400): mandatory still snaps to 900.
        sc.scroll_to(720.0, 0.0);
        let (sx2, _) = sc.apply_scroll_snap();
        assert!(approx(sx2, 900.0));
    }

    #[test]
    fn test_scroll_snap_proximity_threshold() {
        let mut sc = ScrollContainer::new(
            300.0,
            300.0,
            300.0,
            1500.0,
            OverflowMode::Hidden,
            OverflowMode::Scroll,
        );
        sc.snap_type = ScrollSnapType::proximity(ScrollSnapAxis::Y, 35.0);
        sc.snap_targets = vec![
            SnapTarget {
                node_id: 1,
                rect: Rect::new(0.0, 0.0, 300.0, 300.0),
                align_x: ScrollSnapAlign::None,
                align_y: ScrollSnapAlign::Start, // 0
            },
            SnapTarget {
                node_id: 2,
                rect: Rect::new(0.0, 500.0, 300.0, 300.0),
                align_x: ScrollSnapAlign::None,
                align_y: ScrollSnapAlign::Start, // 500
            },
        ];

        // Distance 150 > 35: proximity does NOT snap.
        sc.scroll_to(0.0, 250.0);
        let (_, sy_far) = sc.apply_scroll_snap();
        assert!(approx(sy_far, 250.0));

        // Distance 20 <= 35: proximity snaps to 500.
        sc.scroll_to(0.0, 480.0);
        let (_, sy_near) = sc.apply_scroll_snap();
        assert!(approx(sy_near, 500.0));
    }

    // -----------------------------------------------------------------------
    // 7. CSS Table Layout: Fixed & Auto Modes with colspan + rowspan
    // -----------------------------------------------------------------------

    #[test]
    fn test_table_layout_fixed_with_colspan_and_rowspan() {
        // 3 columns, fixed width 300px, border-collapse: collapse (spacing = 0).
        // Row 0: [Cell 1: width=60, rowspan=2] [Cell 2: colspan=2, specified_width=240]
        // Row 1: [Cell 3] [Cell 4]  <-- placed at col 1 and col 2 because col 0 is occupied!
        let spec = TableSpec {
            mode: TableLayoutMode::Fixed,
            border_collapse: BorderCollapse::Collapse,
            border_spacing_x: 10.0, // ignored in Collapse mode
            border_spacing_y: 10.0,
            table_width: Some(300.0),
            available_width: 500.0,
            column_widths: Vec::new(),
            rows: vec![
                TableRowSpec::new(vec![
                    TableCellSpec::new(1, 20.0, 20.0, 40.0)
                        .with_span(1, 2)
                        .with_specified_width(60.0),
                    TableCellSpec::new(2, 20.0, 20.0, 30.0)
                        .with_span(2, 1)
                        .with_specified_width(240.0),
                ]),
                TableRowSpec::new(vec![
                    TableCellSpec::new(3, 10.0, 10.0, 25.0),
                    TableCellSpec::new(4, 10.0, 10.0, 25.0),
                ]),
            ],
        };

        let res = TableLayoutEngine::layout(&spec);
        assert_eq!(res.num_rows, 2);
        assert_eq!(res.num_cols, 3);
        assert!(approx(res.total_width, 300.0));
        assert!(approx(res.column_widths[0], 60.0));
        assert!(approx(res.column_widths[1], 120.0));
        assert!(approx(res.column_widths[2], 120.0));
        // Row 0 height = 30, Row 1 height = 25 -> sum = 55 >= Cell 1's 40.
        assert!(approx(res.total_height, 55.0));

        // Verify zero overlaps and exact grid coordinates.
        let c1 = res.cells.iter().find(|c| c.id == 1).unwrap();
        let c2 = res.cells.iter().find(|c| c.id == 2).unwrap();
        let c3 = res.cells.iter().find(|c| c.id == 3).unwrap();
        let c4 = res.cells.iter().find(|c| c.id == 4).unwrap();

        assert_eq!((c1.row, c1.col), (0, 0));
        assert_eq!((c2.row, c2.col), (0, 1));
        assert_eq!((c3.row, c3.col), (1, 1));
        assert_eq!((c4.row, c4.col), (1, 2));

        assert_eq!(c1.rect, Rect::new(0.0, 0.0, 60.0, 55.0));
        assert_eq!(c2.rect, Rect::new(60.0, 0.0, 240.0, 30.0));
        assert_eq!(c3.rect, Rect::new(60.0, 30.0, 120.0, 25.0));
        assert_eq!(c4.rect, Rect::new(180.0, 30.0, 120.0, 25.0));

        for i in 0..res.cells.len() {
            for j in (i + 1)..res.cells.len() {
                assert!(
                    !res.cells[i].rect.intersects(&res.cells[j].rect),
                    "table cells {} and {} overlap!",
                    res.cells[i].id,
                    res.cells[j].id
                );
            }
        }
    }

    #[test]
    fn test_table_layout_auto_proportional_and_span_distribution() {
        // Auto mode with border-separate (spacing = 4px).
        // Col 0: min=40, max=80 (flex=40)
        // Col 1: min=60, max=180 (flex=120)
        // Row 0: [Cell 1 (col 0, rowspan=2, h=100)] [Cell 2 (col 1, h=30)]
        // Row 1: [Cell 3 (col 1, h=30)]
        // Row 2: [Cell 4 (colspan=2, min=120, max=260, h=20)]
        // Available table width = 200 + 3*4 = 212 -> target_inner = 200.
        // Cell 4 (colspan=2, min=120) exceeds cur_min = 40+60+4 = 104 by 16:
        // proportional min redistribution -> min_w = [46.4, 69.6] (total_min = 116).
        // total_max = 260, extra = 84, span = 144:
        // Col 0 = 46.4 + 84 * (33.6 / 144) = 66.0
        // Col 1 = 69.6 + 84 * (110.4 / 144) = 134.0
        let spec = TableSpec {
            mode: TableLayoutMode::Auto,
            border_collapse: BorderCollapse::Separate,
            border_spacing_x: 4.0,
            border_spacing_y: 4.0,
            table_width: Some(212.0),
            available_width: 400.0,
            column_widths: Vec::new(),
            rows: vec![
                TableRowSpec::new(vec![
                    TableCellSpec::new(1, 40.0, 80.0, 100.0).with_span(1, 2),
                    TableCellSpec::new(2, 60.0, 180.0, 30.0),
                ]),
                TableRowSpec::new(vec![TableCellSpec::new(3, 60.0, 180.0, 30.0)]),
                TableRowSpec::new(vec![
                    TableCellSpec::new(4, 120.0, 260.0, 20.0).with_span(2, 1),
                ]),
            ],
        };

        let res = TableLayoutEngine::layout(&spec);
        assert_eq!(res.num_rows, 3);
        assert_eq!(res.num_cols, 2);
        assert!(approx(res.column_widths[0], 66.0));
        assert!(approx(res.column_widths[1], 134.0));
        assert!(approx(res.total_width, 212.0));

        // Row 0 & Row 1 had 30 + 30 + 4(spacing) = 64 < Cell 1's 100 -> deficit 36 split +18 each -> 48, 48!
        assert!(approx(res.row_heights[0], 48.0));
        assert!(approx(res.row_heights[1], 48.0));
        assert!(approx(res.row_heights[2], 20.0));

        // Cell 1 spans rows 0..2: height = 48 + 48 + 4 = 100.
        let c1 = res.cells.iter().find(|c| c.id == 1).unwrap();
        assert!(approx(c1.rect.height, 100.0));
        assert!(approx(c1.rect.x, 4.0));
        assert!(approx(c1.rect.y, 4.0));

        // Cell 4 spans cols 0..2: width = 65 + 135 + 4 = 204.
        let c4 = res.cells.iter().find(|c| c.id == 4).unwrap();
        assert!(approx(c4.rect.width, 204.0));
        assert_eq!((c4.row, c4.col), (2, 0));

        // No overlapping cells.
        for i in 0..res.cells.len() {
            for j in (i + 1)..res.cells.len() {
                assert!(!res.cells[i].rect.intersects(&res.cells[j].rect));
            }
        }
    }

    #[test]
    fn test_sticky_integrated_with_scroll_container() {
        let mut sc = ScrollContainer::new(
            400.0,
            300.0,
            400.0,
            1200.0,
            OverflowMode::Hidden,
            OverflowMode::Scroll,
        );
        sc.scroll_to(0.0, 250.0);

        let parent_cb = Rect::new(0.0, 100.0, 400.0, 500.0);
        let static_rect = Rect::new(0.0, 100.0, 400.0, 40.0);
        let mut input = PositionInput::new(
            Position::Sticky,
            static_rect,
            Insets::new(Some(12.0), None, None, None),
            parent_cb,
            Rect::new(0.0, 0.0, 400.0, 300.0),
        );
        input.scroll_viewport = Some(sc.visible_scrollport(0.0, 0.0));

        let resolved = resolve_positioned_rect(&input);
        assert_eq!(resolved, Rect::new(0.0, 262.0, 400.0, 40.0));
    }
}
