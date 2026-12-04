// SPDX-License-Identifier: GPL-3.0-only
//! Keyboard focus-ring & roving-tabindex navigation controller.
//!
//! [`FocusRingController`] manages:
//! - Linear Tab / Shift+Tab cycling (`Next` / `Prev`) with ARIA-style `tab_index` ordering
//!   and roving-tabindex groups (toolbars, tab strips, radio groups expose a single Tab stop
//!   while remembering their last active member).
//! - 2D spatial directional focus navigation (`Up`, `Down`, `Left`, `Right`) for grids,
//!   toolbars, TV, and keyboard-only power users.
//! - Nested modal focus-trap stack so dialogs keep Tab and arrow navigation contained until
//!   dismissed, automatically restoring focus to the triggering control on pop.
//! - Smooth spring-interpolated focus-ring bounding rectangle and corner radius powered by
//!   [`SpringAnimator`], including mid-flight velocity-preserving retargeting and
//!   [`SpringConfig::ReducedMotionInstant`] support.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::geom::Rect;
use crate::spring_anim::{SpringAnimator, SpringConfig};

/// Direction of keyboard focus movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusDirection {
    /// Forward Tab order.
    Next,
    /// Reverse Shift+Tab order.
    Prev,
    /// 2D spatial up.
    Up,
    /// 2D spatial down.
    Down,
    /// 2D spatial left.
    Left,
    /// 2D spatial right.
    Right,
}

impl FocusDirection {
    /// Returns `true` for 2D spatial arrow directions (`Up`, `Down`, `Left`, `Right`).
    #[inline]
    pub const fn is_spatial(self) -> bool {
        matches!(
            self,
            Self::Up | Self::Down | Self::Left | Self::Right
        )
    }
}

/// A focusable UI node registered with [`FocusRingController`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusNode {
    /// Unique identifier for the widget or control.
    pub id: u64,
    /// Screen- or window-space layout bounding rectangle.
    pub bounds: Rect,
    /// ARIA/HTML-style tab order:
    /// - `> 0`: visited first in ascending order
    /// - `0`: visited next in registration order
    /// - `< 0`: programmatically/spatially focusable, skipped by Tab (`Next`/`Prev`)
    pub tab_index: i32,
    /// Optional logical group ID (used for roving-tabindex groups or modal trap scopes).
    pub group_id: Option<u64>,
    /// Disabled nodes cannot receive focus.
    pub enabled: bool,
    /// Invisible nodes cannot receive focus.
    pub visible: bool,
    /// Corner radius (logical px) used to shape the animated focus ring.
    pub corner_radius: f32,
}

impl FocusNode {
    /// Creates an enabled, visible focus node with `tab_index = 0` and default corner radius.
    pub const fn new(id: u64, bounds: Rect) -> Self {
        Self {
            id,
            bounds,
            tab_index: 0,
            group_id: None,
            enabled: true,
            visible: true,
            corner_radius: 6.0,
        }
    }

    pub const fn with_tab_index(mut self, tab_index: i32) -> Self {
        self.tab_index = tab_index;
        self
    }

    pub const fn with_group(mut self, group_id: u64) -> Self {
        self.group_id = Some(group_id);
        self
    }

    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub const fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    pub const fn with_corner_radius(mut self, corner_radius: f32) -> Self {
        self.corner_radius = corner_radius;
        self
    }

    /// Returns `true` if this node is enabled, visible, and has non-empty bounds.
    #[inline]
    pub fn is_focusable(&self) -> bool {
        self.enabled && self.visible && !self.bounds.is_empty()
    }
}

/// Defines which nodes belong to a modal focus trap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusTrapScope {
    /// Traps focus to all focusable nodes whose `group_id == Some(group_id)`.
    Group(u64),
    /// Traps focus to an explicit list of node IDs.
    Nodes(Vec<u64>),
}

impl FocusTrapScope {
    fn contains(&self, node: &FocusNode) -> bool {
        match self {
            FocusTrapScope::Group(gid) => node.group_id == Some(*gid),
            FocusTrapScope::Nodes(ids) => ids.contains(&node.id),
        }
    }
}

#[derive(Clone, Debug)]
struct FocusTrapEntry {
    trap_id: u64,
    scope: FocusTrapScope,
    return_focus: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct RovingGroupState {
    group_id: u64,
    active_node: Option<u64>,
    wrap: bool,
}

/// Keyboard focus, roving-tabindex, modal focus-trap, and spring focus-ring controller.
#[derive(Clone, Debug)]
pub struct FocusRingController {
    nodes: Vec<FocusNode>,
    roving_groups: Vec<RovingGroupState>,
    trap_stack: Vec<FocusTrapEntry>,
    focused: Option<u64>,
    ring_outset: f32,
    ring_x: SpringAnimator,
    ring_y: SpringAnimator,
    ring_w: SpringAnimator,
    ring_h: SpringAnimator,
    ring_radius: SpringAnimator,
    ring_initialized: bool,
}

impl Default for FocusRingController {
    fn default() -> Self {
        Self::new(SpringConfig::Snappy)
    }
}

impl FocusRingController {
    /// Creates a new controller whose focus-ring geometry animates using `spring_config`.
    pub fn new(spring_config: SpringConfig) -> Self {
        Self {
            nodes: Vec::new(),
            roving_groups: Vec::new(),
            trap_stack: Vec::new(),
            focused: None,
            ring_outset: 0.0,
            ring_x: SpringAnimator::new(spring_config, 0.0),
            ring_y: SpringAnimator::new(spring_config, 0.0),
            ring_w: SpringAnimator::new(spring_config, 0.0),
            ring_h: SpringAnimator::new(spring_config, 0.0),
            ring_radius: SpringAnimator::new(spring_config, 0.0),
            ring_initialized: false,
        }
    }

    /// Configures an outward padding (logical px) applied around the focused node's bounds.
    pub fn with_ring_outset(mut self, outset: f32) -> Self {
        if outset.is_finite() && outset >= 0.0 {
            self.ring_outset = outset;
        }
        self
    }

    /// Updates the spring physics configuration (e.g. switching to
    /// [`SpringConfig::ReducedMotionInstant`] when reduced motion is enabled).
    pub fn set_spring_config(&mut self, config: SpringConfig) {
        self.ring_x.set_config(config);
        self.ring_y.set_config(config);
        self.ring_w.set_config(config);
        self.ring_h.set_config(config);
        self.ring_radius.set_config(config);
    }

    /// Registers a new focus node or replaces an existing node with the same `id`.
    pub fn register_node(&mut self, node: FocusNode) {
        if let Some(existing) = self.nodes.iter_mut().find(|n| n.id == node.id) {
            *existing = node;
            if self.focused == Some(node.id) {
                if node.is_focusable() {
                    self.retarget_ring(node.bounds, node.corner_radius, false);
                } else {
                    self.focused = None;
                    self.ring_initialized = false;
                }
            }
        } else {
            self.nodes.push(node);
        }
    }

    /// Replaces the entire node list (preserving focus if the focused node still exists).
    pub fn set_nodes(&mut self, nodes: Vec<FocusNode>) {
        self.nodes = nodes;
        if let Some(fid) = self.focused {
            if let Some(node) = self.find_node(fid).copied() {
                if node.is_focusable() && self.in_active_scope(&node) {
                    self.retarget_ring(node.bounds, node.corner_radius, false);
                    return;
                }
            }
            self.focused = None;
            self.ring_initialized = false;
        }
    }

    /// Updates the bounds of a registered node; smoothly retargets the focus ring if it is focused.
    pub fn update_node_bounds(&mut self, id: u64, bounds: Rect) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
            node.bounds = bounds;
            let radius = node.corner_radius;
            let focusable = node.is_focusable();
            if self.focused == Some(id) && focusable {
                self.retarget_ring(bounds, radius, false);
            }
        }
    }

    /// Removes a node by `id`. Clears focus if the removed node was focused.
    pub fn remove_node(&mut self, id: u64) {
        self.nodes.retain(|n| n.id != id);
        for rg in &mut self.roving_groups {
            if rg.active_node == Some(id) {
                rg.active_node = None;
            }
        }
        if self.focused == Some(id) {
            self.focused = None;
            self.ring_initialized = false;
        }
    }

    /// Marks `group_id` as a roving-tabindex group.
    ///
    /// A roving group occupies a single stop in Tab order (its remembered active member)
    /// while spatial arrow keys move between members inside the group.
    pub fn register_roving_group(&mut self, group_id: u64, wrap: bool) {
        if let Some(existing) = self
            .roving_groups
            .iter_mut()
            .find(|g| g.group_id == group_id)
        {
            existing.wrap = wrap;
        } else {
            self.roving_groups.push(RovingGroupState {
                group_id,
                active_node: None,
                wrap,
            });
        }
    }

    /// Returns the currently remembered active member of a roving group, if any.
    pub fn roving_active(&self, group_id: u64) -> Option<u64> {
        self.roving_groups
            .iter()
            .find(|g| g.group_id == group_id)
            .and_then(|g| g.active_node)
    }

    /// Returns the ID of the currently focused node, if any.
    #[inline]
    pub fn focused(&self) -> Option<u64> {
        self.focused
    }

    /// Programmatically focuses `id` if it is focusable and allowed by the active modal trap.
    /// Returns `true` if focus was set.
    pub fn focus(&mut self, id: u64) -> bool {
        let Some(node) = self.find_node(id).copied() else {
            return false;
        };
        if !node.is_focusable() || !self.in_active_scope(&node) {
            return false;
        }
        self.apply_focus(node);
        true
    }

    /// Clears keyboard focus.
    pub fn blur(&mut self) {
        self.focused = None;
        self.ring_initialized = false;
    }

    /// Pushes a modal focus trap onto the stack, saving the current focus for restoration
    /// when the trap is dismissed. Focuses the first focusable node inside the trap.
    pub fn push_trap(&mut self, trap_id: u64, scope: FocusTrapScope) -> Option<u64> {
        let return_focus = self.focused;
        self.trap_stack.push(FocusTrapEntry {
            trap_id,
            scope,
            return_focus,
        });

        let order = self.tab_order_ids();
        if let Some(&first_id) = order.first() {
            if let Some(node) = self.find_node(first_id).copied() {
                self.apply_focus(node);
                return Some(first_id);
            }
        }
        // Fallback: if all trap nodes have tab_index < 0, focus the first focusable one.
        if let Some(node) = self
            .nodes
            .iter()
            .find(|n| n.is_focusable() && self.in_active_scope(n))
            .copied()
        {
            self.apply_focus(node);
            return Some(node.id);
        }

        self.focused = None;
        self.ring_initialized = false;
        None
    }

    /// Convenience helper to push a group-scoped modal focus trap.
    pub fn push_group_trap(&mut self, trap_id: u64, group_id: u64) -> Option<u64> {
        self.push_trap(trap_id, FocusTrapScope::Group(group_id))
    }

    /// Convenience helper to push a node-list-scoped modal focus trap.
    pub fn push_nodes_trap(&mut self, trap_id: u64, node_ids: Vec<u64>) -> Option<u64> {
        self.push_trap(trap_id, FocusTrapScope::Nodes(node_ids))
    }

    /// Pops the topmost modal focus trap and restores focus to the previously focused control.
    /// Returns the popped `trap_id`, or `None` if the trap stack was empty.
    pub fn pop_trap(&mut self) -> Option<u64> {
        let entry = self.trap_stack.pop()?;
        self.restore_focus_after_pop(entry.return_focus);
        Some(entry.trap_id)
    }

    /// Pops a specific trap by `trap_id` (and any traps above it), restoring focus.
    pub fn pop_trap_by_id(&mut self, trap_id: u64) -> bool {
        let Some(pos) = self.trap_stack.iter().rposition(|t| t.trap_id == trap_id) else {
            return false;
        };
        let return_focus = self.trap_stack[pos].return_focus;
        self.trap_stack.truncate(pos);
        self.restore_focus_after_pop(return_focus);
        true
    }

    /// Number of active nested modal focus traps.
    #[inline]
    pub fn trap_depth(&self) -> usize {
        self.trap_stack.len()
    }

    /// ID of the currently active (topmost) modal focus trap, if any.
    #[inline]
    pub fn active_trap_id(&self) -> Option<u64> {
        self.trap_stack.last().map(|t| t.trap_id)
    }

    /// Moves focus according to `direction` and returns the newly focused node ID.
    pub fn navigate(&mut self, direction: FocusDirection) -> Option<u64> {
        match direction {
            FocusDirection::Next => self.navigate_linear(true),
            FocusDirection::Prev => self.navigate_linear(false),
            FocusDirection::Up
            | FocusDirection::Down
            | FocusDirection::Left
            | FocusDirection::Right => self.navigate_spatial(direction),
        }
    }

    /// Advances all focus-ring springs by `dt` seconds and returns the current
    /// interpolated bounding rectangle (or `None` when nothing is focused).
    pub fn step(&mut self, dt: f32) -> Option<Rect> {
        if !self.ring_initialized || self.focused.is_none() {
            return None;
        }
        let x = self.ring_x.step(dt);
        let y = self.ring_y.step(dt);
        let w = self.ring_w.step(dt).max(0.0);
        let h = self.ring_h.step(dt).max(0.0);
        self.ring_radius.step(dt);
        Some(Rect::new(x, y, w, h))
    }

    /// Returns the current interpolated focus-ring rectangle without advancing time.
    pub fn ring_rect(&self) -> Option<Rect> {
        if !self.ring_initialized || self.focused.is_none() {
            return None;
        }
        Some(Rect::new(
            self.ring_x.position(),
            self.ring_y.position(),
            self.ring_w.position().max(0.0),
            self.ring_h.position().max(0.0),
        ))
    }

    /// Returns the current interpolated focus-ring corner radius.
    #[inline]
    pub fn ring_radius(&self) -> f32 {
        self.ring_radius.position().max(0.0)
    }

    /// Returns `true` while any focus-ring spring is still in motion.
    #[inline]
    pub fn is_animating(&self) -> bool {
        self.ring_initialized
            && self.focused.is_some()
            && !(self.ring_x.is_settled()
                && self.ring_y.is_settled()
                && self.ring_w.is_settled()
                && self.ring_h.is_settled()
                && self.ring_radius.is_settled())
    }

    // --- Internal helpers ---

    fn find_node(&self, id: u64) -> Option<&FocusNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    fn in_active_scope(&self, node: &FocusNode) -> bool {
        match self.trap_stack.last() {
            Some(trap) => trap.scope.contains(node),
            None => true,
        }
    }

    fn is_roving_group(&self, group_id: u64) -> Option<RovingGroupState> {
        self.roving_groups
            .iter()
            .copied()
            .find(|g| g.group_id == group_id)
    }

    fn update_roving_active(&mut self, node: &FocusNode) {
        if let Some(gid) = node.group_id {
            if let Some(rg) = self.roving_groups.iter_mut().find(|g| g.group_id == gid) {
                rg.active_node = Some(node.id);
            }
        }
    }

    fn apply_focus(&mut self, node: FocusNode) {
        let snap = !self.ring_initialized || self.focused.is_none();
        self.focused = Some(node.id);
        self.update_roving_active(&node);
        self.retarget_ring(node.bounds, node.corner_radius, snap);
    }

    fn retarget_ring(&mut self, bounds: Rect, corner_radius: f32, snap: bool) {
        let out = self.ring_outset;
        let target = Rect::new(
            bounds.x - out,
            bounds.y - out,
            bounds.w + 2.0 * out,
            bounds.h + 2.0 * out,
        );
        let radius = (corner_radius + out).max(0.0);

        if snap {
            self.ring_x.snap_to(target.x);
            self.ring_y.snap_to(target.y);
            self.ring_w.snap_to(target.w);
            self.ring_h.snap_to(target.h);
            self.ring_radius.snap_to(radius);
            self.ring_initialized = true;
        } else {
            self.ring_x.set_target(target.x);
            self.ring_y.set_target(target.y);
            self.ring_w.set_target(target.w);
            self.ring_h.set_target(target.h);
            self.ring_radius.set_target(radius);
            self.ring_initialized = true;
        }
    }

    fn restore_focus_after_pop(&mut self, return_focus: Option<u64>) {
        if let Some(rf) = return_focus {
            if let Some(node) = self.find_node(rf).copied() {
                if node.is_focusable() && self.in_active_scope(&node) {
                    self.apply_focus(node);
                    return;
                }
            }
        }
        let order = self.tab_order_ids();
        if let Some(&first_id) = order.first() {
            if let Some(node) = self.find_node(first_id).copied() {
                self.apply_focus(node);
                return;
            }
        }
        self.focused = None;
        self.ring_initialized = false;
    }

    /// Computes the ordered list of Tab-stop node IDs in the active scope, collapsing each
    /// registered roving-tabindex group into its single active (or first focusable) member.
    fn tab_order_ids(&self) -> Vec<u64> {
        let mut eligible: Vec<(usize, &FocusNode)> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.is_focusable() && n.tab_index >= 0 && self.in_active_scope(n))
            .collect();

        // Positive tab_index ascending first, then tab_index == 0 in registration order.
        eligible.sort_by_key(|(idx, n)| {
            if n.tab_index > 0 {
                (0u8, n.tab_index, *idx)
            } else {
                (1u8, 0i32, *idx)
            }
        });

        let mut seen_roving: Vec<u64> = Vec::new();
        let mut out: Vec<u64> = Vec::new();

        for (_, node) in &eligible {
            if let Some(gid) = node.group_id {
                if let Some(rg) = self.is_roving_group(gid) {
                    if seen_roving.contains(&gid) {
                        continue;
                    }
                    seen_roving.push(gid);
                    // Pick the group's remembered active node if still focusable & in scope,
                    // otherwise pick this first eligible member.
                    let chosen = rg
                        .active_node
                        .and_then(|aid| {
                            eligible
                                .iter()
                                .find(|(_, n)| n.id == aid && n.group_id == Some(gid))
                                .map(|(_, n)| n.id)
                        })
                        .unwrap_or(node.id);
                    out.push(chosen);
                    continue;
                }
            }
            out.push(node.id);
        }

        out
    }

    fn navigate_linear(&mut self, forward: bool) -> Option<u64> {
        let order = self.tab_order_ids();
        if order.is_empty() {
            return None;
        }

        let next_id = match self.focused {
            None => {
                if forward {
                    order[0]
                } else {
                    *order.last()?
                }
            }
            Some(cur_id) => {
                if let Some(pos) = order.iter().position(|&id| id == cur_id) {
                    if forward {
                        order[(pos + 1) % order.len()]
                    } else {
                        order[(pos + order.len() - 1) % order.len()]
                    }
                } else if forward {
                    order[0]
                } else {
                    *order.last()?
                }
            }
        };

        let node = self.find_node(next_id).copied()?;
        self.apply_focus(node);
        Some(next_id)
    }

    fn navigate_spatial(&mut self, direction: FocusDirection) -> Option<u64> {
        let Some(cur_id) = self.focused else {
            return self.navigate_linear(true);
        };
        let Some(cur_node) = self.find_node(cur_id).copied() else {
            return self.navigate_linear(true);
        };

        // If currently inside a registered roving group, spatial arrows stay within that group.
        let roving_state = cur_node.group_id.and_then(|gid| self.is_roving_group(gid));

        let candidates: Vec<FocusNode> = self
            .nodes
            .iter()
            .copied()
            .filter(|n| {
                n.id != cur_id
                    && n.is_focusable()
                    && self.in_active_scope(n)
                    && match roving_state {
                        Some(rg) => n.group_id == Some(rg.group_id),
                        None => true,
                    }
            })
            .collect();

        if let Some(best) = best_spatial_candidate(cur_node.bounds, &candidates, direction) {
            self.apply_focus(best);
            return Some(best.id);
        }

        // If inside a wrapping roving group and at the edge, wrap around along the group's
        // opposite extreme in the requested direction.
        if let Some(rg) = roving_state {
            if rg.wrap && !candidates.is_empty() {
                if let Some(wrapped) =
                    wrap_spatial_candidate(cur_node.bounds, &candidates, direction)
                {
                    self.apply_focus(wrapped);
                    return Some(wrapped.id);
                }
            }
        }

        Some(cur_id)
    }
}

/// Picks the best 2D spatial neighbor of `src` in `direction` from `candidates`.
fn best_spatial_candidate(
    src: Rect,
    candidates: &[FocusNode],
    direction: FocusDirection,
) -> Option<FocusNode> {
    let sc = src.center();
    let mut best: Option<(f32, FocusNode)> = None;

    for &cand in candidates {
        let dst = cand.bounds;
        let dc = dst.center();

        let (primary_delta, primary_gap, ortho_delta, ortho_overlap) = match direction {
            FocusDirection::Right => {
                if dc.x <= sc.x + 1e-3 {
                    continue;
                }
                let gap = (dst.x - src.right()).max(0.0);
                let overlap = (src.bottom().min(dst.bottom()) - src.y.max(dst.y)).max(0.0);
                (dc.x - sc.x, gap, libm::fabsf(dc.y - sc.y), overlap)
            }
            FocusDirection::Left => {
                if dc.x >= sc.x - 1e-3 {
                    continue;
                }
                let gap = (src.x - dst.right()).max(0.0);
                let overlap = (src.bottom().min(dst.bottom()) - src.y.max(dst.y)).max(0.0);
                (sc.x - dc.x, gap, libm::fabsf(dc.y - sc.y), overlap)
            }
            FocusDirection::Down => {
                if dc.y <= sc.y + 1e-3 {
                    continue;
                }
                let gap = (dst.y - src.bottom()).max(0.0);
                let overlap = (src.right().min(dst.right()) - src.x.max(dst.x)).max(0.0);
                (dc.y - sc.y, gap, libm::fabsf(dc.x - sc.x), overlap)
            }
            FocusDirection::Up => {
                if dc.y >= sc.y - 1e-3 {
                    continue;
                }
                let gap = (src.y - dst.bottom()).max(0.0);
                let overlap = (src.right().min(dst.right()) - src.x.max(dst.x)).max(0.0);
                (sc.y - dc.y, gap, libm::fabsf(dc.x - sc.x), overlap)
            }
            FocusDirection::Next | FocusDirection::Prev => continue,
        };

        // Candidates sharing orthogonal projection overlap are strongly preferred over diagonals.
        let score = if ortho_overlap > 0.0 {
            primary_gap + primary_delta * 0.5 + ortho_delta * 0.75
        } else {
            primary_gap + primary_delta + ortho_delta * 3.0 + 250.0
        };

        let is_better = match best {
            None => true,
            Some((best_score, best_node)) => {
                score < best_score - 1e-4
                    || (libm::fabsf(score - best_score) <= 1e-4 && cand.id < best_node.id)
            }
        };
        if is_better {
            best = Some((score, cand));
        }
    }

    best.map(|(_, node)| node)
}

/// Wraps to the farthest opposite candidate in `direction` for wrapping roving groups.
fn wrap_spatial_candidate(
    src: Rect,
    candidates: &[FocusNode],
    direction: FocusDirection,
) -> Option<FocusNode> {
    let sc = src.center();
    let mut best: Option<(f32, FocusNode)> = None;

    for &cand in candidates {
        let dc = cand.bounds.center();
        let (primary_coord, ortho_delta) = match direction {
            FocusDirection::Right => (dc.x, libm::fabsf(dc.y - sc.y)),
            FocusDirection::Left => (-dc.x, libm::fabsf(dc.y - sc.y)),
            FocusDirection::Down => (dc.y, libm::fabsf(dc.x - sc.x)),
            FocusDirection::Up => (-dc.y, libm::fabsf(dc.x - sc.x)),
            FocusDirection::Next | FocusDirection::Prev => continue,
        };
        let score = primary_coord + ortho_delta * 4.0;
        let is_better = match best {
            None => true,
            Some((best_score, _)) => score < best_score,
        };
        if is_better {
            best = Some((score, cand));
        }
    }

    best.map(|(_, node)| node)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn roving_tabindex_cycles_as_single_tab_stop_and_remembers_active_member() {
        let mut ctrl = FocusRingController::new(SpringConfig::Snappy);
        let toolbar_group = 10;
        ctrl.register_roving_group(toolbar_group, true);

        // Header button -> Toolbar (3 roving buttons) -> Footer button
        ctrl.register_node(FocusNode::new(1, Rect::new(0.0, 0.0, 80.0, 32.0)));
        ctrl.register_node(
            FocusNode::new(2, Rect::new(0.0, 48.0, 60.0, 32.0)).with_group(toolbar_group),
        );
        ctrl.register_node(
            FocusNode::new(3, Rect::new(70.0, 48.0, 60.0, 32.0)).with_group(toolbar_group),
        );
        ctrl.register_node(
            FocusNode::new(4, Rect::new(140.0, 48.0, 60.0, 32.0)).with_group(toolbar_group),
        );
        ctrl.register_node(FocusNode::new(5, Rect::new(0.0, 96.0, 80.0, 32.0)));

        // Tab enters node 1, then toolbar's first item (2), then skips 3 & 4 to land on 5.
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(1));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(2));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(5));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(1));

        // Enter toolbar again and use Right arrow to move active member from 2 -> 3 -> 4 -> wrap to 2 -> 3.
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(2));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(3));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(4));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(2));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(3));
        assert_eq!(ctrl.roving_active(toolbar_group), Some(3));

        // Tab leaves toolbar to 5, Shift+Tab returns directly to remembered member 3!
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(5));
        assert_eq!(ctrl.navigate(FocusDirection::Prev), Some(3));
        assert_eq!(ctrl.navigate(FocusDirection::Prev), Some(1));
    }

    #[test]
    fn spatial_2d_arrow_navigation_traverses_grid_accurately() {
        let mut ctrl = FocusRingController::new(SpringConfig::Snappy);
        // 3x3 grid of 80x40 tiles with 20px gaps:
        //  1  2  3
        //  4  5  6
        //  7  8  9
        let mut id = 1u64;
        for row in 0..3 {
            for col in 0..3 {
                let rect = Rect::new(col as f32 * 100.0, row as f32 * 60.0, 80.0, 40.0);
                ctrl.register_node(FocusNode::new(id, rect));
                id += 1;
            }
        }

        // Disable center tile (5) to verify spatial jump skips disabled nodes.
        ctrl.register_node(FocusNode::new(5, Rect::new(100.0, 60.0, 80.0, 40.0)).with_enabled(false));

        assert!(ctrl.focus(1));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(2));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(3));
        assert_eq!(ctrl.navigate(FocusDirection::Down), Some(6));
        assert_eq!(ctrl.navigate(FocusDirection::Left), Some(4)); // skips disabled 5!
        assert_eq!(ctrl.navigate(FocusDirection::Down), Some(7));
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(8));
        assert_eq!(ctrl.navigate(FocusDirection::Up), Some(2)); // skips disabled 5!
        assert_eq!(ctrl.navigate(FocusDirection::Left), Some(1));
    }

    #[test]
    fn modal_focus_trap_stack_contains_tab_and_arrows_and_restores_focus() {
        let mut ctrl = FocusRingController::new(SpringConfig::Snappy);
        // Main document controls
        ctrl.register_node(FocusNode::new(1, Rect::new(10.0, 10.0, 80.0, 30.0)));
        ctrl.register_node(FocusNode::new(2, Rect::new(10.0, 50.0, 80.0, 30.0)));

        // Dialog A controls (group 100)
        ctrl.register_node(FocusNode::new(10, Rect::new(200.0, 100.0, 80.0, 30.0)).with_group(100));
        ctrl.register_node(FocusNode::new(11, Rect::new(290.0, 100.0, 80.0, 30.0)).with_group(100));

        // Nested confirmation Dialog B controls (explicit node IDs)
        ctrl.register_node(FocusNode::new(20, Rect::new(220.0, 160.0, 80.0, 30.0)));
        ctrl.register_node(FocusNode::new(21, Rect::new(310.0, 160.0, 80.0, 30.0)));

        assert!(ctrl.focus(2));
        assert_eq!(ctrl.trap_depth(), 0);

        // Push Dialog A trap: focus moves to 10; Tab and arrows stay inside {10, 11}.
        assert_eq!(ctrl.push_group_trap(100, 100), Some(10));
        assert_eq!(ctrl.trap_depth(), 1);
        assert_eq!(ctrl.active_trap_id(), Some(100));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(11));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(10));
        assert_eq!(ctrl.navigate(FocusDirection::Left), Some(10)); // cannot escape left to main doc!
        assert_eq!(ctrl.navigate(FocusDirection::Right), Some(11));
        assert!(!ctrl.focus(1)); // programmatic focus outside trap is rejected

        // Push nested Dialog B trap: focus moves to 20; Tab stays inside {20, 21}.
        assert_eq!(ctrl.push_nodes_trap(200, vec![20, 21]), Some(20));
        assert_eq!(ctrl.trap_depth(), 2);
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(21));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(20));

        // Pop Dialog B: restores focus to Dialog A's node 11.
        assert_eq!(ctrl.pop_trap(), Some(200));
        assert_eq!(ctrl.trap_depth(), 1);
        assert_eq!(ctrl.focused(), Some(11));

        // Pop Dialog A: restores focus to main document's node 2.
        assert_eq!(ctrl.pop_trap(), Some(100));
        assert_eq!(ctrl.trap_depth(), 0);
        assert_eq!(ctrl.focused(), Some(2));
    }

    #[test]
    fn spring_focus_ring_interpolates_smoothly_and_converges_to_target_bounds() {
        let mut ctrl = FocusRingController::new(SpringConfig::Snappy).with_ring_outset(2.0);
        let r1 = Rect::new(10.0, 20.0, 100.0, 36.0);
        let r2 = Rect::new(240.0, 140.0, 160.0, 48.0);
        ctrl.register_node(FocusNode::new(1, r1).with_corner_radius(6.0));
        ctrl.register_node(FocusNode::new(2, r2).with_corner_radius(12.0));

        // Initial focus snaps immediately without flying in from (0, 0, 0, 0).
        assert!(ctrl.focus(1));
        assert!(!ctrl.is_animating());
        assert_eq!(ctrl.ring_rect(), Some(Rect::new(8.0, 18.0, 104.0, 40.0)));
        assert_eq!(ctrl.ring_radius(), 8.0);

        // Moving to node 2 starts spring animation.
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(2));
        assert!(ctrl.is_animating());

        // Mid-flight step is strictly between r1 and r2.
        let mid = ctrl.step(1.0 / 60.0).expect("ring rect present");
        assert!(mid.x > 8.0 && mid.x < 238.0, "unexpected mid.x={}", mid.x);
        assert!(mid.y > 18.0 && mid.y < 138.0, "unexpected mid.y={}", mid.y);

        // Converges cleanly within 2 seconds at 120 Hz.
        for _ in 0..240 {
            ctrl.step(1.0 / 120.0);
            if !ctrl.is_animating() {
                break;
            }
        }
        assert!(!ctrl.is_animating(), "focus ring failed to converge");
        assert_eq!(ctrl.ring_rect(), Some(Rect::new(238.0, 138.0, 164.0, 52.0)));
        assert_eq!(ctrl.ring_radius(), 14.0);

        // Switching to ReducedMotionInstant snaps immediately on next focus move.
        ctrl.set_spring_config(SpringConfig::ReducedMotionInstant);
        assert_eq!(ctrl.navigate(FocusDirection::Prev), Some(1));
        assert!(!ctrl.is_animating());
        assert_eq!(ctrl.ring_rect(), Some(Rect::new(8.0, 18.0, 104.0, 40.0)));
    }

    #[test]
    fn positive_tab_index_precedes_zero_and_negative_is_skipped_by_tab() {
        let mut ctrl = FocusRingController::new(SpringConfig::ReducedMotionInstant);
        ctrl.register_node(FocusNode::new(1, Rect::new(0.0, 0.0, 40.0, 20.0)).with_tab_index(0));
        ctrl.register_node(FocusNode::new(2, Rect::new(50.0, 0.0, 40.0, 20.0)).with_tab_index(-1));
        ctrl.register_node(FocusNode::new(3, Rect::new(100.0, 0.0, 40.0, 20.0)).with_tab_index(2));
        ctrl.register_node(FocusNode::new(4, Rect::new(150.0, 0.0, 40.0, 20.0)).with_tab_index(1));

        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(4));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(3));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(1));
        assert_eq!(ctrl.navigate(FocusDirection::Next), Some(4));

        // Negative tab_index node is still programmatically focusable.
        assert!(ctrl.focus(2));
        assert_eq!(ctrl.focused(), Some(2));
    }
}
