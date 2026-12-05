// SPDX-License-Identifier: GPL-3.0-only
//! Frame-reset bump layout arena with an O(N) flexbox solver and dirty-subtree skipping.
//!
//! Designed for high-refresh-rate UI frames (60–360 Hz): [`LayoutArena`] stores all
//! nodes in a contiguous flat `Vec<LayoutNode>` and computed geometry in a parallel
//! `Vec<Rect>` using intrusive sibling links (zero per-node child `Vec` allocations).
//!
//! - **Immediate / frame-reset mode:** call [`LayoutArena::reset`] at the start of each
//!   frame. `reset()` clears both vectors in O(1) while retaining their backing heap
//!   capacity, achieving zero heap allocations after warmup.
//! - **Retained / dirty-subtree mode:** keep the tree across frames, call
//!   [`LayoutArena::mark_dirty`] (or mutate a node via [`LayoutArena::set_style`] /
//!   [`LayoutArena::set_intrinsic_size`]) when a widget changes, and call
//!   [`LayoutArena::solve`]. Untouched subtrees whose assigned bounds have not changed
//!   are skipped in O(1).

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::geom::Rect;

/// Index handle for a node inside a [`LayoutArena`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArenaNodeId(pub u32);

impl ArenaNodeId {
    /// Returns the raw `usize` slot index in the arena.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Primary layout axis for a flex container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlexDirection {
    /// Lay children out left-to-right.
    Row,
    /// Lay children out top-to-bottom.
    #[default]
    Column,
}

/// Distribution of free space along the main axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JustifyContent {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Alignment of children along the cross axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlignItems {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

/// Four-sided padding in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeInsets {
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    pub const fn all(v: f32) -> Self {
        Self::new(v, v, v, v)
    }

    pub const fn xy(horizontal: f32, vertical: f32) -> Self {
        Self::new(vertical, horizontal, vertical, horizontal)
    }

    #[inline]
    pub fn horizontal(&self) -> f32 {
        self.left.max(0.0) + self.right.max(0.0)
    }

    #[inline]
    pub fn vertical(&self) -> f32 {
        self.top.max(0.0) + self.bottom.max(0.0)
    }
}

/// Flexbox style properties for a [`LayoutNode`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutStyle {
    pub direction: FlexDirection,
    pub justify: JustifyContent,
    pub align: AlignItems,
    pub padding: EdgeInsets,
    pub gap: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_width: f32,
    pub max_width: f32,
    pub min_height: f32,
    pub max_height: f32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Column,
            justify: JustifyContent::Start,
            align: AlignItems::Start,
            padding: EdgeInsets::ZERO,
            gap: 0.0,
            width: None,
            height: None,
            min_width: 0.0,
            max_width: f32::INFINITY,
            min_height: 0.0,
            max_height: f32::INFINITY,
            flex_grow: 0.0,
            flex_shrink: 0.0,
        }
    }
}

impl LayoutStyle {
    pub fn row() -> Self {
        Self {
            direction: FlexDirection::Row,
            ..Self::default()
        }
    }

    pub fn column() -> Self {
        Self {
            direction: FlexDirection::Column,
            ..Self::default()
        }
    }

    pub fn with_size(mut self, width: f32, height: f32) -> Self {
        self.width = Some(width);
        self.height = Some(height);
        self
    }

    pub fn with_width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn with_height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn with_min_size(mut self, min_width: f32, min_height: f32) -> Self {
        self.min_width = min_width;
        self.min_height = min_height;
        self
    }

    pub fn with_max_size(mut self, max_width: f32, max_height: f32) -> Self {
        self.max_width = max_width;
        self.max_height = max_height;
        self
    }

    pub fn with_padding(mut self, padding: EdgeInsets) -> Self {
        self.padding = padding;
        self
    }

    pub fn with_gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    pub fn with_justify(mut self, justify: JustifyContent) -> Self {
        self.justify = justify;
        self
    }

    pub fn with_align(mut self, align: AlignItems) -> Self {
        self.align = align;
        self
    }

    pub fn with_grow(mut self, flex_grow: f32) -> Self {
        self.flex_grow = flex_grow;
        self
    }

    pub fn with_shrink(mut self, flex_shrink: f32) -> Self {
        self.flex_shrink = flex_shrink;
        self
    }
}

/// A single node stored contiguously inside [`LayoutArena`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutNode {
    pub style: LayoutStyle,
    pub parent: Option<ArenaNodeId>,
    pub first_child: Option<ArenaNodeId>,
    pub last_child: Option<ArenaNodeId>,
    pub next_sibling: Option<ArenaNodeId>,
    pub child_count: u32,
    pub intrinsic_w: f32,
    pub intrinsic_h: f32,
    pub measured_w: f32,
    pub measured_h: f32,
    pub dirty: bool,
    pub last_bounds: Rect,
}

impl LayoutNode {
    fn new(style: LayoutStyle, intrinsic_w: f32, intrinsic_h: f32) -> Self {
        Self {
            style,
            parent: None,
            first_child: None,
            last_child: None,
            next_sibling: None,
            child_count: 0,
            intrinsic_w: sanitize_non_neg(intrinsic_w),
            intrinsic_h: sanitize_non_neg(intrinsic_h),
            measured_w: 0.0,
            measured_h: 0.0,
            dirty: true,
            last_bounds: Rect::new(f32::NAN, f32::NAN, f32::NAN, f32::NAN),
        }
    }
}

/// Telemetry returned by [`LayoutArena::solve`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SolveStats {
    /// Number of nodes whose layout geometry was freshly computed in this solve.
    pub solved_nodes: usize,
    /// Number of clean subtrees skipped in O(1) without descending into children.
    pub skipped_subtrees: usize,
}

/// Contiguous frame-reset layout arena with an O(N) flexbox solver.
#[derive(Clone, Debug, Default)]
pub struct LayoutArena {
    nodes: Vec<LayoutNode>,
    rects: Vec<Rect>,
    frame_count: u64,
}

impl LayoutArena {
    /// Creates an empty arena.
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            rects: Vec::new(),
            frame_count: 0,
        }
    }

    /// Creates an arena pre-allocated for `capacity` nodes to avoid initial growth.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(capacity),
            rects: Vec::with_capacity(capacity),
            frame_count: 0,
        }
    }

    /// Resets the arena in O(1) for a new frame while retaining backing allocations.
    ///
    /// Neither `nodes` nor `rects` frees its heap buffer, so subsequent frames with
    /// `<= capacity` nodes perform zero heap allocations.
    #[inline]
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.rects.clear();
        self.frame_count = self.frame_count.wrapping_add(1);
    }

    /// Number of nodes currently allocated in the arena.
    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if the arena has no nodes.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Current backing capacity of the contiguous node buffer.
    #[inline]
    pub fn nodes_capacity(&self) -> usize {
        self.nodes.capacity()
    }

    /// Current backing capacity of the contiguous rect buffer.
    #[inline]
    pub fn rects_capacity(&self) -> usize {
        self.rects.capacity()
    }

    /// Number of times [`LayoutArena::reset`] has been called.
    #[inline]
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Read-only slice of all nodes in allocation order.
    #[inline]
    pub fn nodes(&self) -> &[LayoutNode] {
        &self.nodes
    }

    /// Read-only slice of all solved rectangles in allocation order.
    #[inline]
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    /// Allocates a new container or leaf node with zero intrinsic size.
    #[inline]
    pub fn alloc(&mut self, style: LayoutStyle) -> ArenaNodeId {
        self.alloc_leaf(style, 0.0, 0.0)
    }

    /// Allocates a new node with explicit intrinsic (content) dimensions.
    pub fn alloc_leaf(
        &mut self,
        style: LayoutStyle,
        intrinsic_w: f32,
        intrinsic_h: f32,
    ) -> ArenaNodeId {
        let id = ArenaNodeId(self.nodes.len() as u32);
        self.nodes.push(LayoutNode::new(style, intrinsic_w, intrinsic_h));
        self.rects.push(Rect::ZERO);
        id
    }

    /// Appends `child` as the last child of `parent` in O(1) with zero allocation.
    ///
    /// Marks `parent` and its ancestors dirty.
    pub fn add_child(&mut self, parent: ArenaNodeId, child: ArenaNodeId) {
        let p_idx = parent.index();
        let c_idx = child.index();
        debug_assert!(p_idx < self.nodes.len());
        debug_assert!(c_idx < self.nodes.len());
        debug_assert!(p_idx != c_idx, "node cannot be its own parent");
        if p_idx >= self.nodes.len() || c_idx >= self.nodes.len() || p_idx == c_idx {
            return;
        }

        self.nodes[c_idx].parent = Some(parent);
        self.nodes[c_idx].next_sibling = None;

        if let Some(last) = self.nodes[p_idx].last_child {
            self.nodes[last.index()].next_sibling = Some(child);
        } else {
            self.nodes[p_idx].first_child = Some(child);
        }
        self.nodes[p_idx].last_child = Some(child);
        self.nodes[p_idx].child_count = self.nodes[p_idx].child_count.saturating_add(1);

        self.mark_dirty(parent);
    }

    /// Updates a node's style and marks it and its ancestors dirty if changed.
    pub fn set_style(&mut self, id: ArenaNodeId, style: LayoutStyle) {
        let idx = id.index();
        if let Some(node) = self.nodes.get_mut(idx) {
            if node.style != style {
                node.style = style;
                self.mark_dirty(id);
            }
        }
    }

    /// Updates a node's intrinsic content size and marks it and its ancestors dirty if changed.
    pub fn set_intrinsic_size(&mut self, id: ArenaNodeId, w: f32, h: f32) {
        let w = sanitize_non_neg(w);
        let h = sanitize_non_neg(h);
        let idx = id.index();
        if let Some(node) = self.nodes.get_mut(idx) {
            if node.intrinsic_w != w || node.intrinsic_h != h {
                node.intrinsic_w = w;
                node.intrinsic_h = h;
                self.mark_dirty(id);
            }
        }
    }

    /// Marks `id` and every ancestor up to the root as dirty so only affected
    /// subtrees are re-measured and re-solved.
    pub fn mark_dirty(&mut self, id: ArenaNodeId) {
        let mut cursor = Some(id);
        let mut hops = 0usize;
        let limit = self.nodes.len();
        while let Some(cur) = cursor {
            if hops >= limit {
                break;
            }
            hops += 1;
            let idx = cur.index();
            if idx >= self.nodes.len() {
                break;
            }
            if self.nodes[idx].dirty {
                // Ancestors are already dirty whenever a node is dirty, unless
                // a caller freshly linked a dirty child under a clean parent;
                // continue walking if parent is clean.
                if let Some(parent) = self.nodes[idx].parent {
                    if !self.nodes[parent.index()].dirty {
                        cursor = Some(parent);
                        continue;
                    }
                }
                break;
            }
            self.nodes[idx].dirty = true;
            cursor = self.nodes[idx].parent;
        }
    }

    /// Returns the solved [`Rect`] for `id`, or [`Rect::ZERO`] if out of bounds.
    #[inline]
    pub fn rect(&self, id: ArenaNodeId) -> Rect {
        self.rects.get(id.index()).copied().unwrap_or(Rect::ZERO)
    }

    /// Returns the node record for `id`.
    #[inline]
    pub fn node(&self, id: ArenaNodeId) -> Option<&LayoutNode> {
        self.nodes.get(id.index())
    }

    /// Solves layout for the subtree rooted at `root` within `viewport`.
    ///
    /// Runs an O(N) bottom-up intrinsic measurement pass (skipping clean subtrees)
    /// followed by an O(N) top-down flexbox placement pass (skipping clean subtrees
    /// whose assigned bounds match their previous solved bounds).
    pub fn solve(&mut self, root: ArenaNodeId, viewport: Rect) -> SolveStats {
        let mut stats = SolveStats::default();
        if root.index() >= self.nodes.len() {
            return stats;
        }
        self.measure_subtree(root);
        self.place_subtree(root, viewport, &mut stats);
        stats
    }

    fn measure_subtree(&mut self, id: ArenaNodeId) {
        let idx = id.index();
        if !self.nodes[idx].dirty {
            return;
        }

        let style = self.nodes[idx].style;
        let child_count = self.nodes[idx].child_count;

        if child_count == 0 {
            let raw_w = style.width.unwrap_or(self.nodes[idx].intrinsic_w);
            let raw_h = style.height.unwrap_or(self.nodes[idx].intrinsic_h);
            self.nodes[idx].measured_w = clamp_dim(raw_w, style.min_width, style.max_width);
            self.nodes[idx].measured_h = clamp_dim(raw_h, style.min_height, style.max_height);
            return;
        }

        let mut child_cursor = self.nodes[idx].first_child;
        let mut sum_main = 0.0f32;
        let mut max_cross = 0.0f32;

        while let Some(child_id) = child_cursor {
            self.measure_subtree(child_id);
            let c = self.nodes[child_id.index()];
            match style.direction {
                FlexDirection::Row => {
                    sum_main += c.measured_w;
                    max_cross = max_cross.max(c.measured_h);
                }
                FlexDirection::Column => {
                    sum_main += c.measured_h;
                    max_cross = max_cross.max(c.measured_w);
                }
            }
            child_cursor = c.next_sibling;
        }

        let gap_total = if child_count > 1 {
            sanitize_non_neg(style.gap) * (child_count - 1) as f32
        } else {
            0.0
        };
        let content_main = sum_main + gap_total;

        let (auto_w, auto_h) = match style.direction {
            FlexDirection::Row => (
                content_main + style.padding.horizontal(),
                max_cross + style.padding.vertical(),
            ),
            FlexDirection::Column => (
                max_cross + style.padding.horizontal(),
                content_main + style.padding.vertical(),
            ),
        };

        let raw_w = style.width.unwrap_or(auto_w);
        let raw_h = style.height.unwrap_or(auto_h);
        self.nodes[idx].measured_w = clamp_dim(raw_w, style.min_width, style.max_width);
        self.nodes[idx].measured_h = clamp_dim(raw_h, style.min_height, style.max_height);
    }

    fn place_subtree(&mut self, id: ArenaNodeId, assigned: Rect, stats: &mut SolveStats) {
        let idx = id.index();
        if !self.nodes[idx].dirty && rect_exact_eq(self.nodes[idx].last_bounds, assigned) {
            stats.skipped_subtrees += 1;
            return;
        }

        self.rects[idx] = assigned;
        self.nodes[idx].last_bounds = assigned;
        self.nodes[idx].dirty = false;
        stats.solved_nodes += 1;

        let child_count = self.nodes[idx].child_count;
        if child_count == 0 {
            return;
        }

        let style = self.nodes[idx].style;
        let pad_left = sanitize_non_neg(style.padding.left);
        let pad_top = sanitize_non_neg(style.padding.top);
        let inner_x = assigned.x + pad_left;
        let inner_y = assigned.y + pad_top;
        let inner_w = (assigned.w - style.padding.horizontal()).max(0.0);
        let inner_h = (assigned.h - style.padding.vertical()).max(0.0);

        let is_row = style.direction == FlexDirection::Row;
        let main_avail = if is_row { inner_w } else { inner_h };
        let cross_avail = if is_row { inner_h } else { inner_w };
        let gap = sanitize_non_neg(style.gap);
        let total_gap = if child_count > 1 {
            gap * (child_count - 1) as f32
        } else {
            0.0
        };

        // Pass 1 over direct children: compute base main size and flex grow/shrink weights.
        let mut used_main = 0.0f32;
        let mut total_grow = 0.0f32;
        let mut total_shrink_weight = 0.0f32;
        let mut child_cursor = self.nodes[idx].first_child;
        while let Some(child_id) = child_cursor {
            let c = self.nodes[child_id.index()];
            let base_main = child_base_main(&c, is_row);
            used_main += base_main;
            total_grow += sanitize_non_neg(c.style.flex_grow);
            total_shrink_weight += sanitize_non_neg(c.style.flex_shrink) * base_main;
            child_cursor = c.next_sibling;
        }

        let free_space = main_avail - used_main - total_gap;

        // Compute total main size after grow/shrink so justify offsets are exact even
        // when children hit min/max clamps.
        let mut resolved_total_main = 0.0f32;
        if (free_space > 0.0 && total_grow > 0.0) || (free_space < 0.0 && total_shrink_weight > 0.0)
        {
            let mut cursor = self.nodes[idx].first_child;
            while let Some(child_id) = cursor {
                let c = self.nodes[child_id.index()];
                resolved_total_main += child_resolved_main(
                    &c,
                    is_row,
                    free_space,
                    total_grow,
                    total_shrink_weight,
                );
                cursor = c.next_sibling;
            }
        } else {
            resolved_total_main = used_main;
        }

        let leftover = (main_avail - resolved_total_main - total_gap).max(0.0);
        let (mut main_cursor, extra_gap) = match style.justify {
            JustifyContent::Start => (0.0, 0.0),
            JustifyContent::Center => (leftover * 0.5, 0.0),
            JustifyContent::End => (leftover, 0.0),
            JustifyContent::SpaceBetween => {
                if child_count > 1 {
                    (0.0, leftover / (child_count - 1) as f32)
                } else {
                    (0.0, 0.0)
                }
            }
            JustifyContent::SpaceAround => {
                let slot = leftover / child_count as f32;
                (slot * 0.5, slot)
            }
            JustifyContent::SpaceEvenly => {
                let slot = leftover / (child_count + 1) as f32;
                (slot, slot)
            }
        };

        // Pass 2 over direct children: compute each child's Rect and recurse.
        let mut child_cursor = self.nodes[idx].first_child;
        while let Some(child_id) = child_cursor {
            let c = self.nodes[child_id.index()];
            let child_main = child_resolved_main(
                &c,
                is_row,
                free_space,
                total_grow,
                total_shrink_weight,
            );
            let child_cross = child_resolved_cross(&c, is_row, cross_avail, style.align);
            let cross_offset = match style.align {
                AlignItems::Start | AlignItems::Stretch => 0.0,
                AlignItems::Center => ((cross_avail - child_cross) * 0.5).max(0.0),
                AlignItems::End => (cross_avail - child_cross).max(0.0),
            };

            let child_rect = if is_row {
                Rect::new(
                    inner_x + main_cursor,
                    inner_y + cross_offset,
                    child_main,
                    child_cross,
                )
            } else {
                Rect::new(
                    inner_x + cross_offset,
                    inner_y + main_cursor,
                    child_cross,
                    child_main,
                )
            };

            self.place_subtree(child_id, child_rect, stats);
            main_cursor += child_main + gap + extra_gap;
            child_cursor = c.next_sibling;
        }
    }
}

#[inline]
fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

#[inline]
fn clamp_dim(val: f32, min: f32, max: f32) -> f32 {
    let min = sanitize_non_neg(min);
    let max = if max.is_nan() {
        f32::INFINITY
    } else {
        max.max(min)
    };
    let v = if val.is_finite() { val } else { min };
    v.clamp(min, max)
}

#[inline]
fn child_base_main(c: &LayoutNode, is_row: bool) -> f32 {
    if is_row {
        let raw = c.style.width.unwrap_or(c.measured_w);
        clamp_dim(raw, c.style.min_width, c.style.max_width)
    } else {
        let raw = c.style.height.unwrap_or(c.measured_h);
        clamp_dim(raw, c.style.min_height, c.style.max_height)
    }
}

#[inline]
fn child_resolved_main(
    c: &LayoutNode,
    is_row: bool,
    free_space: f32,
    total_grow: f32,
    total_shrink_weight: f32,
) -> f32 {
    let base = child_base_main(c, is_row);
    let adjusted = if free_space > 0.0 && total_grow > 0.0 {
        let g = sanitize_non_neg(c.style.flex_grow);
        base + free_space * (g / total_grow)
    } else if free_space < 0.0 && total_shrink_weight > 0.0 {
        let sw = sanitize_non_neg(c.style.flex_shrink) * base;
        base + free_space * (sw / total_shrink_weight)
    } else {
        base
    };
    if is_row {
        clamp_dim(adjusted, c.style.min_width, c.style.max_width)
    } else {
        clamp_dim(adjusted, c.style.min_height, c.style.max_height)
    }
}

#[inline]
fn child_resolved_cross(
    c: &LayoutNode,
    is_row: bool,
    cross_avail: f32,
    align: AlignItems,
) -> f32 {
    if is_row {
        let raw = match (align, c.style.height) {
            (AlignItems::Stretch, None) => cross_avail,
            (_, Some(h)) => h,
            (_, None) => c.measured_h,
        };
        clamp_dim(raw, c.style.min_height, c.style.max_height)
    } else {
        let raw = match (align, c.style.width) {
            (AlignItems::Stretch, None) => cross_avail,
            (_, Some(w)) => w,
            (_, None) => c.measured_w,
        };
        clamp_dim(raw, c.style.min_width, c.style.max_width)
    }
}

#[inline]
fn rect_exact_eq(a: Rect, b: Rect) -> bool {
    a.x == b.x && a.y == b.y && a.w == b.w && a.h == b.h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn frame_reset_reuses_backing_allocations_with_zero_reallocation() {
        let mut arena = LayoutArena::with_capacity(128);
        let initial_nodes_cap = arena.nodes_capacity();
        let initial_rects_cap = arena.rects_capacity();
        let initial_nodes_ptr = arena.nodes().as_ptr();
        let initial_rects_ptr = arena.rects().as_ptr();

        let viewport = Rect::new(0.0, 0.0, 1280.0, 720.0);

        for frame in 0..50 {
            arena.reset();
            assert_eq!(arena.len(), 0);
            assert!(arena.is_empty());

            let root = arena.alloc(
                LayoutStyle::column()
                    .with_padding(EdgeInsets::all(12.0))
                    .with_gap(8.0)
                    .with_align(AlignItems::Stretch),
            );
            for i in 0..64 {
                let child = arena.alloc_leaf(
                    LayoutStyle::row().with_height(24.0 + (i % 3) as f32),
                    100.0,
                    24.0,
                );
                arena.add_child(root, child);
            }
            let stats = arena.solve(root, viewport);
            assert_eq!(stats.solved_nodes, 65);
            assert_eq!(arena.frame_count(), (frame + 1) as u64);

            // Backing buffers must never reallocate across frames.
            assert_eq!(arena.nodes_capacity(), initial_nodes_cap);
            assert_eq!(arena.rects_capacity(), initial_rects_cap);
            assert_eq!(arena.nodes().as_ptr(), initial_nodes_ptr);
            assert_eq!(arena.rects().as_ptr(), initial_rects_ptr);
        }
    }

    #[test]
    fn flex_row_with_padding_gap_grow_and_align_stretch() {
        let mut arena = LayoutArena::new();
        let root = arena.alloc(
            LayoutStyle::row()
                .with_padding(EdgeInsets::xy(10.0, 5.0))
                .with_gap(10.0)
                .with_align(AlignItems::Stretch),
        );
        // Inner width = 400 - 20 = 380, inner height = 100 - 10 = 90.
        // 3 children -> 2 gaps = 20px. Fixed child = 60px. Free space = 300px.
        // Grow ratios 1.0 and 2.0 -> 100px and 200px.
        let fixed = arena.alloc_leaf(LayoutStyle::default().with_width(60.0), 60.0, 20.0);
        let grow1 = arena.alloc_leaf(LayoutStyle::default().with_grow(1.0), 0.0, 20.0);
        let grow2 = arena.alloc_leaf(LayoutStyle::default().with_grow(2.0), 0.0, 20.0);
        arena.add_child(root, fixed);
        arena.add_child(root, grow1);
        arena.add_child(root, grow2);

        arena.solve(root, Rect::new(0.0, 0.0, 400.0, 100.0));

        let r_fixed = arena.rect(fixed);
        let r_grow1 = arena.rect(grow1);
        let r_grow2 = arena.rect(grow2);

        assert!(approx(r_fixed.x, 10.0) && approx(r_fixed.y, 5.0));
        assert!(approx(r_fixed.w, 60.0) && approx(r_fixed.h, 90.0));

        assert!(approx(r_grow1.x, 80.0) && approx(r_grow1.y, 5.0));
        assert!(approx(r_grow1.w, 100.0) && approx(r_grow1.h, 90.0));

        assert!(approx(r_grow2.x, 190.0) && approx(r_grow2.y, 5.0));
        assert!(approx(r_grow2.w, 200.0) && approx(r_grow2.h, 90.0));
    }

    #[test]
    fn flex_column_justify_modes_and_cross_alignment() {
        let viewport = Rect::new(0.0, 0.0, 200.0, 200.0);

        // SpaceBetween with Center cross-axis alignment.
        let mut arena = LayoutArena::new();
        let root = arena.alloc(
            LayoutStyle::column()
                .with_justify(JustifyContent::SpaceBetween)
                .with_align(AlignItems::Center),
        );
        let a = arena.alloc_leaf(LayoutStyle::default().with_size(80.0, 30.0), 80.0, 30.0);
        let b = arena.alloc_leaf(LayoutStyle::default().with_size(120.0, 50.0), 120.0, 50.0);
        arena.add_child(root, a);
        arena.add_child(root, b);
        arena.solve(root, viewport);

        assert_eq!(arena.rect(a), Rect::new(60.0, 0.0, 80.0, 30.0));
        assert_eq!(arena.rect(b), Rect::new(40.0, 150.0, 120.0, 50.0));

        // Center with gap and End cross-axis alignment.
        arena.reset();
        let root = arena.alloc(
            LayoutStyle::column()
                .with_gap(10.0)
                .with_justify(JustifyContent::Center)
                .with_align(AlignItems::End),
        );
        let a = arena.alloc_leaf(LayoutStyle::default().with_size(50.0, 40.0), 50.0, 40.0);
        let b = arena.alloc_leaf(LayoutStyle::default().with_size(70.0, 50.0), 70.0, 50.0);
        arena.add_child(root, a);
        arena.add_child(root, b);
        arena.solve(root, viewport);

        // Total children + gap = 40 + 10 + 50 = 100 -> start at y = 50.
        assert_eq!(arena.rect(a), Rect::new(150.0, 50.0, 50.0, 40.0));
        assert_eq!(arena.rect(b), Rect::new(130.0, 100.0, 70.0, 50.0));
    }

    #[test]
    fn dirty_subtree_skipping_avoids_re_solving_clean_siblings() {
        let mut arena = LayoutArena::new();
        let root = arena.alloc(LayoutStyle::row().with_align(AlignItems::Stretch));

        // Left subtree (fixed 300px wide, 20 nested children).
        let left = arena.alloc(
            LayoutStyle::column()
                .with_width(300.0)
                .with_gap(4.0)
                .with_align(AlignItems::Stretch),
        );
        arena.add_child(root, left);
        for _ in 0..20 {
            let item = arena.alloc_leaf(LayoutStyle::default().with_height(20.0), 100.0, 20.0);
            arena.add_child(left, item);
        }

        // Right subtree (flex_grow = 1.0, 2 children).
        let right = arena.alloc(LayoutStyle::column().with_grow(1.0).with_gap(4.0));
        arena.add_child(root, right);
        let right_a = arena.alloc_leaf(LayoutStyle::default().with_size(100.0, 30.0), 100.0, 30.0);
        let right_b = arena.alloc_leaf(LayoutStyle::default().with_size(100.0, 30.0), 100.0, 30.0);
        arena.add_child(right, right_a);
        arena.add_child(right, right_b);

        let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);
        let first = arena.solve(root, viewport);
        assert_eq!(first.solved_nodes, 25);
        assert_eq!(first.skipped_subtrees, 0);

        // Solving again with nothing dirty skips the entire root in O(1).
        let clean = arena.solve(root, viewport);
        assert_eq!(clean.solved_nodes, 0);
        assert_eq!(clean.skipped_subtrees, 1);

        // Mutate only `right_a`; `left` (21 nodes) and `right_b` (if unchanged) are skipped.
        arena.set_style(right_a, LayoutStyle::default().with_size(120.0, 50.0));
        let partial = arena.solve(root, viewport);

        // `root`, `right`, `right_a`, and `right_b` (shifted y by +20px) are solved = 4 nodes;
        // `left` subtree (21 nodes) is skipped in 1 check!
        assert_eq!(partial.solved_nodes, 4);
        assert_eq!(partial.skipped_subtrees, 1);
        assert_eq!(arena.rect(right_a), Rect::new(300.0, 0.0, 120.0, 50.0));
        assert_eq!(arena.rect(right_b), Rect::new(300.0, 54.0, 100.0, 30.0));
    }

    #[test]
    fn nested_auto_sized_containers_measure_bottom_up_accurately() {
        let mut arena = LayoutArena::new();
        let root = arena.alloc(LayoutStyle::column().with_padding(EdgeInsets::all(10.0)));
        let inner = arena.alloc(
            LayoutStyle::row()
                .with_padding(EdgeInsets::all(5.0))
                .with_gap(6.0),
        );
        let l1 = arena.alloc_leaf(LayoutStyle::default(), 40.0, 20.0);
        let l2 = arena.alloc_leaf(LayoutStyle::default(), 30.0, 35.0);
        arena.add_child(inner, l1);
        arena.add_child(inner, l2);
        arena.add_child(root, inner);

        arena.solve(root, Rect::new(0.0, 0.0, 500.0, 500.0));

        // inner measured_w = 40 + 6 + 30 + 10 = 86, measured_h = max(20, 35) + 10 = 45.
        assert_eq!(arena.rect(inner), Rect::new(10.0, 10.0, 86.0, 45.0));
        assert_eq!(arena.rect(l1), Rect::new(15.0, 15.0, 40.0, 20.0));
        assert_eq!(arena.rect(l2), Rect::new(61.0, 15.0, 30.0, 35.0));
    }
}
