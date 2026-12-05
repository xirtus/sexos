// SPDX-License-Identifier: GPL-3.0-only
//! Wayland/CoreAnimation-inspired Retained SceneGraph & Exact Opaque Occlusion Culling
//! (`#![no_std]` + `alloc`).
//!
//! Maintains up to `MAX_SCENE_NODES` (64) retained compositor nodes with bounds,
//! optional clip rectangles, Z-ordering, opacity, glass-blur flags, visibility,
//! and dirty tracking.
//!
//! `SceneGraph::compile_visible_list(viewport)` performs front-to-back exact
//! axis-aligned rectangle subtraction against higher-Z opaque occluders (splitting
//! each partially occluded rectangle into at most 4 strictly non-overlapping
//! sub-rectangles per subtraction), completely dropping 100% occluded background
//! windows and wallpaper regions, then emits a minimal back-to-front list of
//! `CompositeOp`s alongside exact `OcclusionStats`.

use alloc::vec::Vec;

/// Maximum number of retained nodes in a `SceneGraph`.
pub const MAX_SCENE_NODES: usize = 64;

/// Opacity value representing a fully opaque surface.
pub const OPACITY_OPAQUE: u8 = 255;

/// Errors returned when mutating a `SceneGraph`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneGraphError {
    /// The scene graph already holds `MAX_SCENE_NODES` (64) active nodes.
    CapacityFull,
    /// A node with the same `id` already exists in the scene graph.
    DuplicateNodeId(u32),
}

/// Axis-aligned rectangle with signed origin and unsigned dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Creates a new rectangle.
    #[inline]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    /// Creates a rectangle from half-open `[x0, x1) x [y0, y1)` `i64` edges,
    /// returning `None` if empty or if coordinates cannot be represented.
    #[inline]
    pub const fn from_edges_i64(x0: i64, y0: i64, x1: i64, y1: i64) -> Option<Self> {
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        if x0 < i32::MIN as i64 || x0 > i32::MAX as i64 {
            return None;
        }
        if y0 < i32::MIN as i64 || y0 > i32::MAX as i64 {
            return None;
        }
        let w = x1 - x0;
        let h = y1 - y0;
        if w > u32::MAX as i64 || h > u32::MAX as i64 {
            return None;
        }
        Some(Self {
            x: x0 as i32,
            y: y0 as i32,
            width: w as u32,
            height: h as u32,
        })
    }

    /// Returns `true` if either dimension is zero.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Exclusive right edge (`x + width`) in overflow-safe `i64`.
    #[inline]
    pub const fn right(&self) -> i64 {
        self.x as i64 + self.width as i64
    }

    /// Exclusive bottom edge (`y + height`) in overflow-safe `i64`.
    #[inline]
    pub const fn bottom(&self) -> i64 {
        self.y as i64 + self.height as i64
    }

    /// Pixel area (`width * height`) in overflow-safe `u64`.
    #[inline]
    pub const fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    /// Returns the non-empty intersection of `self` and `other`, or `None` if disjoint.
    #[inline]
    pub const fn intersect(&self, other: &Self) -> Option<Self> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        let x0 = if self.x as i64 > other.x as i64 { self.x as i64 } else { other.x as i64 };
        let y0 = if self.y as i64 > other.y as i64 { self.y as i64 } else { other.y as i64 };
        let sr = self.right();
        let or = other.right();
        let x1 = if sr < or { sr } else { or };
        let sb = self.bottom();
        let ob = other.bottom();
        let y1 = if sb < ob { sb } else { ob };
        Self::from_edges_i64(x0, y0, x1, y1)
    }

    /// Returns `true` if `self` and `other` have a non-empty overlap.
    #[inline]
    pub const fn intersects(&self, other: &Self) -> bool {
        self.intersect(other).is_some()
    }

    /// Returns `true` if `self` completely contains `other`.
    #[inline]
    pub const fn contains(&self, other: &Self) -> bool {
        if other.is_empty() {
            return true;
        }
        if self.is_empty() {
            return false;
        }
        (self.x as i64) <= (other.x as i64)
            && (self.y as i64) <= (other.y as i64)
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    /// Exact rectangle subtraction `self \ occluder`.
    ///
    /// Returns up to 4 strictly non-overlapping sub-rectangles (Top, Bottom,
    /// Left, Right) whose disjoint union equals `self \ occluder`:
    /// - If `occluder` does not intersect `self`, returns `[self]`.
    /// - If `occluder` completely covers `self`, returns an empty `SubtractResult`.
    /// - Otherwise splits into 1..=4 pairwise-disjoint rectangles with exact area
    ///   conservation: `sum(parts.area) + area(self ∩ occluder) == self.area()`.
    pub const fn subtract(&self, occluder: &Self) -> SubtractResult {
        if self.is_empty() {
            return SubtractResult::EMPTY;
        }
        let Some(inter) = self.intersect(occluder) else {
            return SubtractResult::single(*self);
        };

        let bx0 = self.x as i64;
        let by0 = self.y as i64;
        let bx1 = self.right();
        let by1 = self.bottom();

        let ix0 = inter.x as i64;
        let iy0 = inter.y as i64;
        let ix1 = inter.right();
        let iy1 = inter.bottom();

        let mut parts = [Rect::new(0, 0, 0, 0); 4];
        let mut count = 0usize;

        // 1. Top strip: full width of `self`, above the intersection.
        if by0 < iy0 {
            if let Some(r) = Self::from_edges_i64(bx0, by0, bx1, iy0) {
                parts[count] = r;
                count += 1;
            }
        }
        // 2. Bottom strip: full width of `self`, below the intersection.
        if iy1 < by1 {
            if let Some(r) = Self::from_edges_i64(bx0, iy1, bx1, by1) {
                parts[count] = r;
                count += 1;
            }
        }
        // 3. Left strip: vertically bounded by [iy0, iy1), left of the intersection.
        if bx0 < ix0 {
            if let Some(r) = Self::from_edges_i64(bx0, iy0, ix0, iy1) {
                parts[count] = r;
                count += 1;
            }
        }
        // 4. Right strip: vertically bounded by [iy0, iy1), right of the intersection.
        if ix1 < bx1 {
            if let Some(r) = Self::from_edges_i64(ix1, iy0, bx1, iy1) {
                parts[count] = r;
                count += 1;
            }
        }

        SubtractResult { parts, count }
    }

    /// If `self` and `other` are adjacent along a shared edge with identical
    /// perpendicular span, returns their exact merged rectangle (zero wasted pixels).
    #[inline]
    pub const fn try_exact_merge(&self, other: &Self) -> Option<Self> {
        if self.is_empty() || other.is_empty() {
            return None;
        }
        // Same X span, touching in Y.
        if self.x == other.x && self.width == other.width {
            if self.bottom() == other.y as i64 {
                return Self::from_edges_i64(
                    self.x as i64,
                    self.y as i64,
                    self.right(),
                    other.bottom(),
                );
            }
            if other.bottom() == self.y as i64 {
                return Self::from_edges_i64(
                    other.x as i64,
                    other.y as i64,
                    other.right(),
                    self.bottom(),
                );
            }
        }
        // Same Y span, touching in X.
        if self.y == other.y && self.height == other.height {
            if self.right() == other.x as i64 {
                return Self::from_edges_i64(
                    self.x as i64,
                    self.y as i64,
                    other.right(),
                    self.bottom(),
                );
            }
            if other.right() == self.x as i64 {
                return Self::from_edges_i64(
                    other.x as i64,
                    other.y as i64,
                    self.right(),
                    other.bottom(),
                );
            }
        }
        None
    }
}

/// Fixed-capacity result of subtracting one rectangle from another (0..=4 sub-rects).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubtractResult {
    parts: [Rect; 4],
    count: usize,
}

impl SubtractResult {
    /// Empty subtraction result (base was 100% occluded).
    pub const EMPTY: Self = Self {
        parts: [Rect::new(0, 0, 0, 0); 4],
        count: 0,
    };

    /// Single-rectangle result (no overlap).
    #[inline]
    pub const fn single(r: Rect) -> Self {
        Self {
            parts: [r, Rect::new(0, 0, 0, 0), Rect::new(0, 0, 0, 0), Rect::new(0, 0, 0, 0)],
            count: 1,
        }
    }

    /// Returns the slice of 0..=4 non-overlapping remaining sub-rectangles.
    #[inline]
    pub fn as_slice(&self) -> &[Rect] {
        &self.parts[..self.count]
    }

    /// Number of remaining sub-rectangles (0..=4).
    #[inline]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` if 100% of the base rectangle was occluded.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// A single retained node in the compositor scene graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneNode {
    /// Unique node identifier within the `SceneGraph`.
    pub id: u32,
    /// Backing surface identifier owned by `sexdisplay`.
    pub surface_id: u64,
    /// Node geometry in compositor coordinates.
    pub bounds: Rect,
    /// Optional clip rectangle (e.g. parent scroll container or monitor bounds).
    pub clip: Option<Rect>,
    /// Stacking order: higher values are closer to the viewer (in front).
    pub z_order: i32,
    /// Surface opacity (`255` = fully opaque, `0` = fully transparent).
    pub opacity: u8,
    /// Whether this node requires a backdrop glass-blur pass.
    pub has_glass_blur: bool,
    /// Visibility flag (`false` hides the node from compositing and occlusion).
    pub visible: bool,
    /// Retained dirty flag indicating geometry or content changed since last commit.
    pub dirty: bool,
}

impl SceneNode {
    /// Creates a visible, dirty, opaque node with no clip or glass blur.
    #[inline]
    pub const fn new_opaque(id: u32, surface_id: u64, bounds: Rect, z_order: i32) -> Self {
        Self {
            id,
            surface_id,
            bounds,
            clip: None,
            z_order,
            opacity: OPACITY_OPAQUE,
            has_glass_blur: false,
            visible: true,
            dirty: true,
        }
    }

    /// Returns `true` if this node is an opaque occluder for lower-Z nodes.
    ///
    /// A node occludes what is behind it only when it is visible, fully opaque
    /// (`opacity == 255`), and does **not** require a backdrop glass blur
    /// (glass panels need underlying pixels to remain rendered for the blur pass).
    #[inline]
    pub const fn is_opaque_occluder(&self) -> bool {
        self.visible && self.opacity == OPACITY_OPAQUE && !self.has_glass_blur
    }

    /// Computes this node's effective visible rectangle clipped to its optional
    /// `clip` rect and the given `viewport`.
    #[inline]
    pub const fn clipped_rect(&self, viewport: &Rect) -> Option<Rect> {
        if !self.visible || self.opacity == 0 {
            return None;
        }
        let clipped = match self.clip {
            Some(c) => match self.bounds.intersect(&c) {
                Some(r) => r,
                None => return None,
            },
            None => self.bounds,
        };
        clipped.intersect(viewport)
    }
}

/// A single minimal back-to-front compositing operation emitted by `SceneGraph`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompositeOp {
    pub node_id: u32,
    pub surface_id: u64,
    pub visible_rect: Rect,
    pub opacity: u8,
    pub needs_blur: bool,
}

/// Exact occlusion culling telemetry for one `compile_visible_list` pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct OcclusionStats {
    /// Total clipped pixel area of all visible nodes before occlusion culling.
    pub total_area: u64,
    /// Total pixel area eliminated by higher-Z opaque occluders.
    pub culled_area: u64,
    /// Integer percentage of pixels culled (`0..=100`).
    pub cull_pct: u8,
    /// Number of visible nodes that were 100% occluded and completely dropped.
    pub nodes_fully_occluded: usize,
}

/// Retained compositor scene graph supporting up to `MAX_SCENE_NODES` (64) nodes.
#[derive(Clone, Debug)]
pub struct SceneGraph {
    nodes: [Option<SceneNode>; MAX_SCENE_NODES],
    len: usize,
    /// Set when a node leaves the graph (or is replaced): no node is left to
    /// carry a dirty flag, yet the pixels it covered must be redrawn.
    structure_dirty: bool,
}

impl Default for SceneGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneGraph {
    /// Creates an empty retained scene graph.
    pub const fn new() -> Self {
        Self {
            nodes: [None; MAX_SCENE_NODES],
            len: 0,
            structure_dirty: false,
        }
    }

    /// Number of active nodes currently retained in the graph.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no nodes are retained in the graph.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Removes all nodes from the scene graph.
    pub fn clear(&mut self) {
        for slot in &mut self.nodes {
            *slot = None;
        }
        self.len = 0;
        self.structure_dirty = true;
    }

    /// Inserts a new node. Fails with `DuplicateNodeId` if `node.id` is already
    /// present, or `CapacityFull` if 64 nodes are already stored.
    pub fn add_node(&mut self, node: SceneNode) -> Result<u32, SceneGraphError> {
        let mut free_slot = None;
        for (idx, slot) in self.nodes.iter().enumerate() {
            match slot {
                Some(existing) if existing.id == node.id => {
                    return Err(SceneGraphError::DuplicateNodeId(node.id));
                }
                None if free_slot.is_none() => {
                    free_slot = Some(idx);
                }
                _ => {}
            }
        }
        let Some(idx) = free_slot else {
            return Err(SceneGraphError::CapacityFull);
        };
        self.nodes[idx] = Some(node);
        self.len += 1;
        Ok(node.id)
    }

    /// Updates an existing node with matching `node.id`, or inserts it if absent.
    pub fn upsert_node(&mut self, node: SceneNode) -> Result<(), SceneGraphError> {
        let mut free_slot = None;
        for (idx, slot) in self.nodes.iter_mut().enumerate() {
            match slot {
                Some(existing) if existing.id == node.id => {
                    *existing = node;
                    self.structure_dirty = true;
                    return Ok(());
                }
                None if free_slot.is_none() => {
                    free_slot = Some(idx);
                }
                _ => {}
            }
        }
        let Some(idx) = free_slot else {
            return Err(SceneGraphError::CapacityFull);
        };
        self.nodes[idx] = Some(node);
        self.len += 1;
        Ok(())
    }

    /// Removes and returns the node with the given `id`, if present.
    pub fn remove_node(&mut self, id: u32) -> Option<SceneNode> {
        for slot in &mut self.nodes {
            if matches!(slot, Some(n) if n.id == id) {
                self.len -= 1;
                self.structure_dirty = true;
                return slot.take();
            }
        }
        None
    }

    /// Returns a shared reference to the node with the given `id`.
    pub fn get(&self, id: u32) -> Option<&SceneNode> {
        self.nodes.iter().flatten().find(|n| n.id == id)
    }

    /// Returns a mutable reference to the node with the given `id`.
    pub fn get_mut(&mut self, id: u32) -> Option<&mut SceneNode> {
        self.nodes.iter_mut().flatten().find(|n| n.id == id)
    }

    /// Updates a node's bounds and marks it dirty.
    pub fn set_bounds(&mut self, id: u32, bounds: Rect) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.bounds = bounds;
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Updates a node's clip rectangle and marks it dirty.
    pub fn set_clip(&mut self, id: u32, clip: Option<Rect>) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.clip = clip;
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Updates a node's Z-order and marks it dirty.
    pub fn set_z_order(&mut self, id: u32, z_order: i32) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.z_order = z_order;
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Updates a node's opacity and marks it dirty.
    pub fn set_opacity(&mut self, id: u32, opacity: u8) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.opacity = opacity;
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Updates a node's visibility flag and marks it dirty.
    pub fn set_visible(&mut self, id: u32, visible: bool) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.visible = visible;
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Marks a node dirty.
    pub fn mark_dirty(&mut self, id: u32) -> bool {
        if let Some(node) = self.get_mut(id) {
            node.dirty = true;
            true
        } else {
            false
        }
    }

    /// Clears the dirty flag on all retained nodes (e.g. after frame commit).
    pub fn clear_dirty(&mut self) {
        for node in self.nodes.iter_mut().flatten() {
            node.dirty = false;
        }
        self.structure_dirty = false;
    }

    /// Returns `true` if any retained node is marked dirty, or a node was
    /// removed or replaced since the last `clear_dirty`.
    pub fn any_dirty(&self) -> bool {
        self.structure_dirty || self.nodes.iter().flatten().any(|n| n.dirty)
    }

    /// Compiles the retained scene graph into a minimal back-to-front list of
    /// `CompositeOp`s clipped to `viewport`, using front-to-back exact opaque
    /// rectangle subtraction occlusion culling.
    ///
    /// Ordering semantics:
    /// - Higher `z_order` is in front of lower `z_order`.
    /// - Ties in `z_order` are broken deterministically by `id` (higher `id` in front).
    /// - Only nodes where `opacity == 255 && !has_glass_blur` occlude lower-Z nodes.
    /// - Translucent nodes (`opacity < 255`) and glass-blur nodes (`has_glass_blur == true`)
    ///   never occlude nodes behind them, preserving backdrop pixels for blending and blur.
    /// - Emitted `CompositeOp`s are ordered back-to-front for painter's-algorithm rendering.
    pub fn compile_visible_list(&self, viewport: Rect) -> (Vec<CompositeOp>, OcclusionStats) {
        if viewport.is_empty() || self.len == 0 {
            return (Vec::new(), OcclusionStats::default());
        }

        // Collect all visible, non-empty nodes clipped to `viewport`.
        let mut active: Vec<(SceneNode, Rect)> = Vec::with_capacity(self.len);
        for node in self.nodes.iter().flatten() {
            if let Some(clipped) = node.clipped_rect(&viewport) {
                active.push((*node, clipped));
            }
        }

        if active.is_empty() {
            return (Vec::new(), OcclusionStats::default());
        }

        // Sort front-to-back: descending (z_order, id).
        active.sort_unstable_by(|(a, _), (b, _)| {
            b.z_order.cmp(&a.z_order).then_with(|| b.id.cmp(&a.id))
        });

        let mut opaque_occluders: Vec<Rect> = Vec::with_capacity(active.len());
        let mut front_to_back_emitted: Vec<(SceneNode, Vec<Rect>)> = Vec::with_capacity(active.len());

        let mut total_area: u64 = 0;
        let mut culled_area: u64 = 0;
        let mut nodes_fully_occluded: usize = 0;

        let mut fragments: Vec<Rect> = Vec::new();
        let mut next_fragments: Vec<Rect> = Vec::new();

        for (node, clipped) in active {
            let node_area = clipped.area();
            total_area = total_area.saturating_add(node_area);

            fragments.clear();
            fragments.push(clipped);

            for occ in &opaque_occluders {
                if fragments.is_empty() {
                    break;
                }
                next_fragments.clear();
                for frag in &fragments {
                    let sub = frag.subtract(occ);
                    next_fragments.extend_from_slice(sub.as_slice());
                }
                core::mem::swap(&mut fragments, &mut next_fragments);
                if fragments.len() > 1 {
                    coalesce_exact(&mut fragments);
                }
            }

            if fragments.is_empty() {
                culled_area = culled_area.saturating_add(node_area);
                nodes_fully_occluded += 1;
                // Already 100% covered by earlier opaque occluders; no need to add to `opaque_occluders`.
                continue;
            }

            let visible_area: u64 = fragments.iter().map(|r| r.area()).sum();
            culled_area = culled_area.saturating_add(node_area.saturating_sub(visible_area));

            front_to_back_emitted.push((node, fragments.clone()));

            if node.is_opaque_occluder() {
                opaque_occluders.push(clipped);
            }
        }

        // Emit minimal back-to-front CompositeOp list.
        let op_count: usize = front_to_back_emitted.iter().map(|(_, frags)| frags.len()).sum();
        let mut ops = Vec::with_capacity(op_count);
        for (node, frags) in front_to_back_emitted.into_iter().rev() {
            for visible_rect in frags {
                ops.push(CompositeOp {
                    node_id: node.id,
                    surface_id: node.surface_id,
                    visible_rect,
                    opacity: node.opacity,
                    needs_blur: node.has_glass_blur,
                });
            }
        }

        let cull_pct = if total_area == 0 {
            0
        } else {
            ((culled_area as u128 * 100) / total_area as u128).min(100) as u8
        };

        let stats = OcclusionStats {
            total_area,
            culled_area,
            cull_pct,
            nodes_fully_occluded,
        };

        (ops, stats)
    }
}

/// Losslessly merges pairwise-disjoint collinear adjacent rectangles in-place
/// (zero added pixels, preserves exact disjoint coverage).
fn coalesce_exact(rects: &mut Vec<Rect>) {
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                if let Some(combined) = rects[i].try_exact_merge(&rects[j]) {
                    rects[i] = combined;
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT_1080P: Rect = Rect::new(0, 0, 1920, 1080);

    /// Helper: verifies that a slice of rectangles is strictly pairwise disjoint.
    fn assert_pairwise_disjoint(rects: &[Rect]) {
        for i in 0..rects.len() {
            assert!(!rects[i].is_empty(), "emitted empty rect at index {i}");
            for j in (i + 1)..rects.len() {
                assert!(
                    !rects[i].intersects(&rects[j]),
                    "rects {i} ({:?}) and {j} ({:?}) overlap",
                    rects[i],
                    rects[j]
                );
            }
        }
    }

    #[test]
    fn maximized_opaque_window_100_pct_occludes_background_and_wallpaper() {
        let mut graph = SceneGraph::new();
        // Wallpaper at Z = -100
        graph
            .add_node(SceneNode::new_opaque(1, 101, VIEWPORT_1080P, -100))
            .unwrap();
        // Two background windows at Z = 0 and Z = 5
        graph
            .add_node(SceneNode::new_opaque(2, 102, Rect::new(100, 100, 800, 600), 0))
            .unwrap();
        graph
            .add_node(SceneNode::new_opaque(3, 103, Rect::new(400, 200, 900, 700), 5))
            .unwrap();
        // Maximized opaque foreground window at Z = 10
        graph
            .add_node(SceneNode::new_opaque(4, 104, VIEWPORT_1080P, 10))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(VIEWPORT_1080P);

        // Only the maximized foreground window survives.
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].node_id, 4);
        assert_eq!(ops[0].surface_id, 104);
        assert_eq!(ops[0].visible_rect, VIEWPORT_1080P);
        assert_eq!(ops[0].opacity, OPACITY_OPAQUE);
        assert!(!ops[0].needs_blur);

        // All 3 lower-Z nodes are 100% occluded and dropped.
        assert_eq!(stats.nodes_fully_occluded, 3);
        let wp_area = VIEWPORT_1080P.area();
        let expected_culled = wp_area + 800 * 600 + 900 * 700;
        let expected_total = wp_area + expected_culled;
        assert_eq!(stats.total_area, expected_total);
        assert_eq!(stats.culled_area, expected_culled);
        assert_eq!(stats.cull_pct, ((expected_culled as u128 * 100) / expected_total as u128) as u8);
        assert!(stats.cull_pct >= 60);
    }

    #[test]
    fn partial_overlap_produces_exact_l_shaped_split() {
        let mut graph = SceneGraph::new();
        // Back window: [0, 200) x [0, 200) => area 40_000
        graph
            .add_node(SceneNode::new_opaque(1, 10, Rect::new(0, 0, 200, 200), 0))
            .unwrap();
        // Front opaque window overlapping bottom-right quadrant: [100, 300) x [100, 300)
        // Intersection with back window is [100, 200) x [100, 200) => area 10_000.
        graph
            .add_node(SceneNode::new_opaque(2, 20, Rect::new(100, 100, 200, 200), 10))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(0, 0, 400, 400));

        // Back window should split into exact 2-rect L-shape:
        //   Top strip:  [0, 200) x [0, 100)  (area 20_000)
        //   Left strip: [0, 100) x [100, 200) (area 10_000)
        // Plus front window: 1 rect [100, 300) x [100, 300) (area 40_000)
        assert_eq!(ops.len(), 3);
        // Back-to-front order: node 1's two L-shape rects come before node 2.
        assert_eq!(ops[0].node_id, 1);
        assert_eq!(ops[1].node_id, 1);
        assert_eq!(ops[2].node_id, 2);
        assert_eq!(ops[2].visible_rect, Rect::new(100, 100, 200, 200));

        let back_rects = [ops[0].visible_rect, ops[1].visible_rect];
        assert_pairwise_disjoint(&back_rects);
        assert!(back_rects.contains(&Rect::new(0, 0, 200, 100)));
        assert!(back_rects.contains(&Rect::new(0, 100, 100, 100)));

        let back_visible_area: u64 = back_rects.iter().map(|r| r.area()).sum();
        assert_eq!(back_visible_area, 30_000);
        assert_eq!(stats.total_area, 80_000);
        assert_eq!(stats.culled_area, 10_000);
        assert_eq!(stats.cull_pct, 12); // 10_000 / 80_000 = 12.5% -> 12
        assert_eq!(stats.nodes_fully_occluded, 0);
    }

    #[test]
    fn centered_opaque_window_splits_background_into_four_disjoint_strips() {
        let mut graph = SceneGraph::new();
        // Background: [0, 300) x [0, 300)
        graph
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, 300, 300), 0))
            .unwrap();
        // Centered opaque window: [100, 200) x [100, 200)
        graph
            .add_node(SceneNode::new_opaque(2, 2, Rect::new(100, 100, 100, 100), 5))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(0, 0, 300, 300));

        // 4 strips for background + 1 for centered window = 5 ops.
        assert_eq!(ops.len(), 5);
        let bg_rects: Vec<Rect> = ops
            .iter()
            .filter(|op| op.node_id == 1)
            .map(|op| op.visible_rect)
            .collect();
        assert_eq!(bg_rects.len(), 4);
        assert_pairwise_disjoint(&bg_rects);
        let bg_area: u64 = bg_rects.iter().map(|r| r.area()).sum();
        assert_eq!(bg_area, 90_000 - 10_000);
        assert_eq!(stats.culled_area, 10_000);
        assert_eq!(stats.nodes_fully_occluded, 0);
    }

    #[test]
    fn translucent_window_does_not_occlude_background() {
        let mut graph = SceneGraph::new();
        graph
            .add_node(SceneNode::new_opaque(1, 101, Rect::new(0, 0, 800, 600), 0))
            .unwrap();
        // Semi-transparent overlay (opacity = 180) covering the exact same rect.
        graph
            .add_node(SceneNode {
                id: 2,
                surface_id: 102,
                bounds: Rect::new(0, 0, 800, 600),
                clip: None,
                z_order: 10,
                opacity: 180,
                has_glass_blur: false,
                visible: true,
                dirty: true,
            })
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(VIEWPORT_1080P);

        assert_eq!(ops.len(), 2);
        // Back-to-front: opaque background first, translucent overlay second.
        assert_eq!(ops[0].node_id, 1);
        assert_eq!(ops[0].visible_rect, Rect::new(0, 0, 800, 600));
        assert_eq!(ops[0].opacity, 255);
        assert_eq!(ops[1].node_id, 2);
        assert_eq!(ops[1].visible_rect, Rect::new(0, 0, 800, 600));
        assert_eq!(ops[1].opacity, 180);

        assert_eq!(stats.culled_area, 0);
        assert_eq!(stats.cull_pct, 0);
        assert_eq!(stats.nodes_fully_occluded, 0);
    }

    #[test]
    fn glass_blur_panel_preserves_backdrop_and_is_occluded_by_higher_opaque() {
        let mut graph = SceneGraph::new();
        // Wallpaper at Z = -10
        graph
            .add_node(SceneNode::new_opaque(1, 10, Rect::new(0, 0, 1000, 800), -10))
            .unwrap();
        // Frosted-glass panel at Z = 5 (even with opacity = 255, has_glass_blur = true
        // must NOT occlude the wallpaper behind it so backdrop blur has pixels to sample).
        graph
            .add_node(SceneNode {
                id: 2,
                surface_id: 20,
                bounds: Rect::new(100, 100, 400, 300),
                clip: None,
                z_order: 5,
                opacity: 255,
                has_glass_blur: true,
                visible: true,
                dirty: true,
            })
            .unwrap();
        // Opaque dialog at Z = 20 covering the right half of the glass panel [300, 500) x [100, 400)
        graph
            .add_node(SceneNode::new_opaque(3, 30, Rect::new(300, 100, 200, 300), 20))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(0, 0, 1000, 800));

        // 1) Glass panel's visible region is only its left half [100, 300) x [100, 400),
        //    with `needs_blur == true`.
        let glass_ops: Vec<&CompositeOp> = ops.iter().filter(|op| op.node_id == 2).collect();
        assert_eq!(glass_ops.len(), 1);
        assert_eq!(glass_ops[0].visible_rect, Rect::new(100, 100, 200, 300));
        assert!(glass_ops[0].needs_blur);

        // 2) Wallpaper behind the unoccluded left half of the glass panel MUST remain visible,
        //    while the region behind the opaque dialog [300, 500) x [100, 400) IS culled.
        let wp_rects: Vec<Rect> = ops
            .iter()
            .filter(|op| op.node_id == 1)
            .map(|op| op.visible_rect)
            .collect();
        assert_pairwise_disjoint(&wp_rects);
        let wp_visible: u64 = wp_rects.iter().map(|r| r.area()).sum();
        assert_eq!(wp_visible, 1000 * 800 - 200 * 300);

        // 3) Back-to-front ordering: wallpaper (1) < glass (2) < opaque dialog (3).
        let first_glass = ops.iter().position(|op| op.node_id == 2).unwrap();
        let last_wp = ops.iter().rposition(|op| op.node_id == 1).unwrap();
        let dialog_pos = ops.iter().position(|op| op.node_id == 3).unwrap();
        assert!(last_wp < first_glass);
        assert!(first_glass < dialog_pos);

        // Culled area = dialog area removed from glass panel (60_000) + removed from wallpaper (60_000).
        assert_eq!(stats.culled_area, 120_000);
        assert_eq!(stats.nodes_fully_occluded, 0);
    }

    #[test]
    fn clip_rect_and_viewport_clamping_work_accurately() {
        let mut graph = SceneGraph::new();
        // Partially off-screen window with an explicit clip rect.
        graph
            .add_node(SceneNode {
                id: 1,
                surface_id: 1,
                bounds: Rect::new(-50, -50, 300, 300),
                clip: Some(Rect::new(0, 0, 200, 150)),
                z_order: 0,
                opacity: 255,
                has_glass_blur: false,
                visible: true,
                dirty: true,
            })
            .unwrap();
        // Hidden node should be ignored completely.
        graph
            .add_node(SceneNode {
                id: 2,
                surface_id: 2,
                bounds: Rect::new(0, 0, 1920, 1080),
                clip: None,
                z_order: 100,
                opacity: 255,
                has_glass_blur: false,
                visible: false,
                dirty: false,
            })
            .unwrap();
        // Zero-opacity node should be ignored completely.
        graph
            .add_node(SceneNode {
                id: 3,
                surface_id: 3,
                bounds: Rect::new(0, 0, 1920, 1080),
                clip: None,
                z_order: 101,
                opacity: 0,
                has_glass_blur: false,
                visible: true,
                dirty: false,
            })
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(20, 10, 100, 100));
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].node_id, 1);
        // bounds ∩ clip = [0, 200) x [0, 150); ∩ viewport [20, 120) x [10, 110) = [20, 120) x [10, 110).
        assert_eq!(ops[0].visible_rect, Rect::new(20, 10, 100, 100));
        assert_eq!(stats.total_area, 10_000);
        assert_eq!(stats.culled_area, 0);
        assert_eq!(stats.nodes_fully_occluded, 0);
    }

    #[test]
    fn capacity_64_nodes_dirty_tracking_and_removal() {
        let mut graph = SceneGraph::new();
        for i in 0..MAX_SCENE_NODES as u32 {
            graph
                .add_node(SceneNode::new_opaque(
                    i,
                    i as u64 + 1000,
                    Rect::new((i as i32) * 10, 0, 10, 100),
                    i as i32,
                ))
                .unwrap();
        }
        assert_eq!(graph.len(), MAX_SCENE_NODES);
        assert!(graph.any_dirty());

        // 65th node must fail with CapacityFull.
        assert_eq!(
            graph.add_node(SceneNode::new_opaque(999, 999, Rect::new(0, 0, 10, 10), 0)),
            Err(SceneGraphError::CapacityFull)
        );

        // Duplicate ID must fail with DuplicateNodeId.
        assert_eq!(
            graph.add_node(SceneNode::new_opaque(0, 1000, Rect::new(0, 0, 10, 10), 0)),
            Err(SceneGraphError::DuplicateNodeId(0))
        );

        // Clear dirty, mutate one node, verify dirty tracking.
        graph.clear_dirty();
        assert!(!graph.any_dirty());
        assert!(graph.set_z_order(5, 500));
        assert!(graph.any_dirty());
        assert!(graph.get(5).unwrap().dirty);

        // Remove and re-insert.
        let removed = graph.remove_node(5).unwrap();
        assert_eq!(removed.id, 5);
        assert_eq!(graph.len(), MAX_SCENE_NODES - 1);
        graph.upsert_node(removed).unwrap();
        assert_eq!(graph.len(), MAX_SCENE_NODES);

        let (ops, stats) = graph.compile_visible_list(VIEWPORT_1080P);
        assert_eq!(ops.len(), MAX_SCENE_NODES);
        assert_eq!(stats.culled_area, 0);
        // Node 5 was raised to z_order 500, so it must be emitted last (front-most).
        assert_eq!(ops.last().unwrap().node_id, 5);
    }

    #[test]
    fn multiple_opaque_occluders_coalesce_and_eliminate_hidden_window() {
        let mut graph = SceneGraph::new();
        // Background window: [0, 200) x [0, 100)
        graph
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, 200, 100), 0))
            .unwrap();
        // Left half occluder: [0, 100) x [0, 100)
        graph
            .add_node(SceneNode::new_opaque(2, 2, Rect::new(0, 0, 100, 100), 10))
            .unwrap();
        // Right half occluder: [100, 200) x [0, 100)
        graph
            .add_node(SceneNode::new_opaque(3, 3, Rect::new(100, 0, 100, 100), 10))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(0, 0, 200, 100));
        // Background window 1 is 100% occluded by the union of 2 and 3.
        assert_eq!(ops.len(), 2);
        assert!(ops.iter().all(|op| op.node_id != 1));
        assert_eq!(stats.nodes_fully_occluded, 1);
        assert_eq!(stats.culled_area, 20_000);
        assert_eq!(stats.total_area, 40_000);
        assert_eq!(stats.cull_pct, 50);
    }

    #[test]
    fn removing_or_clearing_nodes_marks_the_graph_dirty() {
        let mut g = SceneGraph::new();
        g.add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, 10, 10), 0)).unwrap();
        g.add_node(SceneNode::new_opaque(2, 2, Rect::new(5, 5, 10, 10), 1)).unwrap();
        g.clear_dirty();
        assert!(!g.any_dirty());
        assert!(g.remove_node(2).is_some());
        assert!(g.any_dirty());
        g.clear_dirty();
        assert!(g.remove_node(1).is_some());
        assert!(g.is_empty());
        assert!(g.any_dirty(), "removing the last node must still force a redraw");
        g.clear_dirty();
        g.clear();
        assert!(g.any_dirty());
    }

    #[test]
    fn equal_z_order_tie_breaks_deterministically_by_node_id() {
        let mut graph = SceneGraph::new();
        // Both nodes at z_order = 5 covering the same rect; higher id (20) is in front.
        graph
            .add_node(SceneNode::new_opaque(10, 100, Rect::new(0, 0, 100, 100), 5))
            .unwrap();
        graph
            .add_node(SceneNode::new_opaque(20, 200, Rect::new(0, 0, 100, 100), 5))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(Rect::new(0, 0, 100, 100));
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].node_id, 20);
        assert_eq!(stats.nodes_fully_occluded, 1);
        assert_eq!(stats.cull_pct, 50);
    }

    #[test]
    fn empty_viewport_and_offscreen_nodes_produce_empty_list() {
        let mut graph = SceneGraph::new();
        graph
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(-500, -500, 100, 100), 0))
            .unwrap();

        let (ops, stats) = graph.compile_visible_list(VIEWPORT_1080P);
        assert!(ops.is_empty());
        assert_eq!(stats, OcclusionStats::default());

        let (ops_empty_vp, stats_empty_vp) = graph.compile_visible_list(Rect::new(0, 0, 0, 1080));
        assert!(ops_empty_vp.is_empty());
        assert_eq!(stats_empty_vp, OcclusionStats::default());
    }
}
