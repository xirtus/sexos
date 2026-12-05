// SPDX-License-Identifier: GPL-3.0-only
//! Accessibility & Input Method Editor (IME) bridge (`#![no_std]` + `alloc`,
//! `#![forbid(unsafe_code)]`) for Kaleidoscope and Silk-Shell.
//!
//! Provides:
//! - **ARIA Live-Region Announcer** ([`LiveRegionAnnouncer`], [`AriaLive`]):
//!   manages `aria-live` (`Off` / `Polite` / `Assertive`) announcements with rapid
//!   duplicate suppression, `Assertive` preemption of queued `Polite` alerts,
//!   `aria-atomic` full-region vs incremental diff announcements, and bounded
//!   queue depth.
//! - **Focus Ring, Tab-Order & `inert` Modal Focus-Trap Manager** ([`FocusManager`],
//!   [`FocusableNode`]): implements HTML sequential focus navigation (`tabindex > 0`
//!   ascending followed by `tabindex == 0` in DOM order), skips `disabled`, `hidden`,
//!   `tabindex < 0`, and any descendant of an `inert` subtree, manages a modal
//!   `<dialog>` focus-trap stack with clean focus restoration, and evaluates the
//!   `:focus-visible` keyboard vs pointer heuristic.
//! - **IME Candidate Window Bridge** ([`ImeCandidateBridge`], [`CandidateList`],
//!   [`CaretAnchorRect`]): computes viewport-clamped candidate popup coordinates
//!   relative to the active text caret (flipping above the caret near the bottom
//!   edge), manages candidate paging/selection/commit, and emits structured
//!   [`ImeBridgeEvent`] records for Silk-Shell.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Default deduplication window in milliseconds for identical ARIA announcements.
pub const DEFAULT_DEDUP_WINDOW_MS: u64 = 500;

/// Default maximum number of pending ARIA announcements retained in the queue.
pub const DEFAULT_MAX_ANNOUNCEMENT_QUEUE: usize = 32;

/// Default number of IME candidates displayed per popup page.
pub const DEFAULT_IME_PAGE_SIZE: usize = 9;

/// Default vertical gap in pixels between the text caret and the IME popup.
pub const DEFAULT_IME_POPUP_GAP_PX: i32 = 4;

/// Default viewport edge margin in pixels for IME popup clamping.
pub const DEFAULT_IME_VIEWPORT_MARGIN_PX: i32 = 4;

// ===========================================================================
// 1. ARIA Live-Region Announcer
// ===========================================================================

/// ARIA `aria-live` politeness level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AriaLive {
    /// Updates are not announced to assistive technologies.
    #[default]
    Off,
    /// Updates are announced at the next graceful opportunity.
    Polite,
    /// Urgent updates immediately preempt any queued polite announcements.
    Assertive,
}

/// Stable identifier for a registered ARIA live region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiveRegionId(pub u64);

/// Configuration for an ARIA live region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveRegionConfig {
    pub id: LiveRegionId,
    pub politeness: AriaLive,
    /// Mirrors `aria-atomic`: when `true`, the entire region text is announced;
    /// when `false`, only the newly added/changed diff is announced.
    pub atomic: bool,
}

impl LiveRegionConfig {
    pub const fn new(id: LiveRegionId, politeness: AriaLive, atomic: bool) -> Self {
        Self {
            id,
            politeness,
            atomic,
        }
    }
}

/// A queued announcement ready for consumption by a screen reader or Silk-Shell bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub region_id: LiveRegionId,
    pub politeness: AriaLive,
    pub text: String,
    pub atomic: bool,
    pub timestamp_ms: u64,
    pub sequence: u64,
}

/// Result of submitting a live-region update or direct announcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnounceOutcome {
    /// Announcement was enqueued with the assigned monotonic sequence number.
    Enqueued {
        sequence: u64,
        preempted_polite: usize,
        dropped_oldest: bool,
    },
    /// Ignored because the region's politeness is [`AriaLive::Off`].
    IgnoredOff,
    /// Ignored because the effective announcement text was empty or unchanged.
    IgnoredEmpty,
    /// Suppressed because an identical announcement was emitted within the dedup window.
    Deduplicated,
}

/// Telemetry counters for [`LiveRegionAnnouncer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveRegionStats {
    pub total_enqueued: u64,
    pub total_deduplicated: u64,
    pub total_preempted_polite: u64,
    pub total_dropped_overflow: u64,
}

#[derive(Debug, Clone)]
struct LiveRegionState {
    config: LiveRegionConfig,
    last_snapshot: String,
}

#[derive(Debug, Clone)]
struct RecentAnnouncement {
    region_id: LiveRegionId,
    politeness: AriaLive,
    text: String,
    timestamp_ms: u64,
}

/// ARIA live-region announcement queue with deduplication, assertive preemption,
/// `aria-atomic` diffing, and bounded queue depth.
#[derive(Debug, Clone)]
pub struct LiveRegionAnnouncer {
    regions: BTreeMap<LiveRegionId, LiveRegionState>,
    queue: VecDeque<Announcement>,
    recent: VecDeque<RecentAnnouncement>,
    max_queue_depth: usize,
    dedup_window_ms: u64,
    next_sequence: u64,
    stats: LiveRegionStats,
}

impl Default for LiveRegionAnnouncer {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ANNOUNCEMENT_QUEUE, DEFAULT_DEDUP_WINDOW_MS)
    }
}

impl LiveRegionAnnouncer {
    /// Creates a new announcer with a bounded queue depth (clamped to at least 1)
    /// and a deduplication window in milliseconds.
    pub fn new(max_queue_depth: usize, dedup_window_ms: u64) -> Self {
        Self {
            regions: BTreeMap::new(),
            queue: VecDeque::new(),
            recent: VecDeque::new(),
            max_queue_depth: max_queue_depth.max(1),
            dedup_window_ms,
            next_sequence: 1,
            stats: LiveRegionStats::default(),
        }
    }

    /// Registers or updates an ARIA live region configuration.
    pub fn register_region(&mut self, config: LiveRegionConfig) {
        if let Some(existing) = self.regions.get_mut(&config.id) {
            existing.config = config;
        } else {
            self.regions.insert(
                config.id,
                LiveRegionState {
                    config,
                    last_snapshot: String::new(),
                },
            );
        }
    }

    /// Unregisters a live region and forgets its stored snapshot.
    pub fn unregister_region(&mut self, id: LiveRegionId) -> bool {
        self.regions.remove(&id).is_some()
    }

    /// Updates the text content of a registered live region, applying its
    /// `aria-live` politeness and `aria-atomic` full-vs-diff policy.
    pub fn update_region(
        &mut self,
        id: LiveRegionId,
        new_full_text: &str,
        timestamp_ms: u64,
    ) -> AnnounceOutcome {
        let Some(state) = self.regions.get_mut(&id) else {
            return AnnounceOutcome::IgnoredOff;
        };

        let config = state.config;
        let normalized_new = normalize_announcement_text(new_full_text);

        if config.politeness == AriaLive::Off {
            state.last_snapshot = normalized_new;
            return AnnounceOutcome::IgnoredOff;
        }

        let effective = if config.atomic {
            if normalized_new == state.last_snapshot {
                String::new()
            } else {
                normalized_new.clone()
            }
        } else {
            compute_incremental_diff(&state.last_snapshot, &normalized_new)
        };

        state.last_snapshot = normalized_new;

        if effective.is_empty() {
            return AnnounceOutcome::IgnoredEmpty;
        }

        self.enqueue_internal(id, config.politeness, config.atomic, effective, timestamp_ms)
    }

    /// Directly submits an announcement for a region (or ad-hoc `region_id`) without
    /// modifying any stored snapshot.
    pub fn announce(
        &mut self,
        region_id: LiveRegionId,
        politeness: AriaLive,
        atomic: bool,
        text: &str,
        timestamp_ms: u64,
    ) -> AnnounceOutcome {
        if politeness == AriaLive::Off {
            return AnnounceOutcome::IgnoredOff;
        }
        let normalized = normalize_announcement_text(text);
        if normalized.is_empty() {
            return AnnounceOutcome::IgnoredEmpty;
        }
        self.enqueue_internal(region_id, politeness, atomic, normalized, timestamp_ms)
    }

    /// Pops the next announcement in priority order (`Assertive` before `Polite`, FIFO within level).
    pub fn next_announcement(&mut self) -> Option<Announcement> {
        self.queue.pop_front()
    }

    /// Drains all currently queued announcements in delivery order.
    pub fn drain_announcements(&mut self) -> Vec<Announcement> {
        self.queue.drain(..).collect()
    }

    /// Returns the number of currently queued announcements.
    pub fn pending_len(&self) -> usize {
        self.queue.len()
    }

    /// Returns the configured maximum queue depth.
    pub fn max_queue_depth(&self) -> usize {
        self.max_queue_depth
    }

    /// Returns announcer telemetry counters.
    pub fn stats(&self) -> LiveRegionStats {
        self.stats
    }

    fn enqueue_internal(
        &mut self,
        region_id: LiveRegionId,
        politeness: AriaLive,
        atomic: bool,
        text: String,
        timestamp_ms: u64,
    ) -> AnnounceOutcome {
        // Prune expired dedup history entries.
        let window = self.dedup_window_ms;
        while let Some(front) = self.recent.front() {
            if timestamp_ms.saturating_sub(front.timestamp_ms) >= window {
                self.recent.pop_front();
            } else {
                break;
            }
        }

        // Check rapid duplicate within dedup window.
        let is_dup = self.recent.iter().any(|entry| {
            entry.region_id == region_id
                && entry.politeness == politeness
                && entry.text == text
                && timestamp_ms.saturating_sub(entry.timestamp_ms) < window
        });
        if is_dup {
            self.stats.total_deduplicated += 1;
            return AnnounceOutcome::Deduplicated;
        }

        // Assertive alerts preempt all currently queued Polite announcements.
        let mut preempted_polite = 0usize;
        if politeness == AriaLive::Assertive {
            let before = self.queue.len();
            self.queue.retain(|a| a.politeness != AriaLive::Polite);
            preempted_polite = before.saturating_sub(self.queue.len());
            self.stats.total_preempted_polite += preempted_polite as u64;
        }

        // Enforce queue depth cap: prefer dropping the oldest Polite entry first,
        // otherwise drop the oldest Assertive entry.
        let mut dropped_oldest = false;
        while self.queue.len() >= self.max_queue_depth {
            if let Some(pos) = self
                .queue
                .iter()
                .position(|a| a.politeness == AriaLive::Polite)
            {
                self.queue.remove(pos);
            } else {
                self.queue.pop_front();
            }
            dropped_oldest = true;
            self.stats.total_dropped_overflow += 1;
        }

        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);

        let announcement = Announcement {
            region_id,
            politeness,
            text: text.clone(),
            atomic,
            timestamp_ms,
            sequence,
        };

        // Keep Assertive entries ahead of Polite entries while preserving FIFO order.
        if politeness == AriaLive::Assertive {
            let insert_at = self
                .queue
                .iter()
                .position(|a| a.politeness != AriaLive::Assertive)
                .unwrap_or(self.queue.len());
            self.queue.insert(insert_at, announcement);
        } else {
            self.queue.push_back(announcement);
        }

        self.recent.push_back(RecentAnnouncement {
            region_id,
            politeness,
            text,
            timestamp_ms,
        });
        // Cap recent history to avoid unbounded growth during high-frequency bursts.
        let recent_cap = self.max_queue_depth.saturating_mul(4).max(32);
        while self.recent.len() > recent_cap {
            self.recent.pop_front();
        }

        self.stats.total_enqueued += 1;
        AnnounceOutcome::Enqueued {
            sequence,
            preempted_polite,
            dropped_oldest,
        }
    }
}

fn normalize_announcement_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Computes the newly added/modified substring between `previous` and `current`
/// for non-atomic (`aria-atomic="false"`) live regions.
fn compute_incremental_diff(previous: &str, current: &str) -> String {
    if current.is_empty() || previous == current {
        return String::new();
    }
    if previous.is_empty() {
        return current.to_string();
    }
    if let Some(suffix) = current.strip_prefix(previous) {
        return normalize_announcement_text(suffix);
    }
    if let Some(prefix) = current.strip_suffix(previous) {
        return normalize_announcement_text(prefix);
    }

    // Find longest common prefix and suffix on UTF-8 char boundaries.
    let mut prefix_bytes = 0usize;
    for (a, b) in previous.chars().zip(current.chars()) {
        if a == b {
            prefix_bytes += a.len_utf8();
        } else {
            break;
        }
    }

    let prev_rem = &previous[prefix_bytes..];
    let curr_rem = &current[prefix_bytes..];

    let mut suffix_bytes = 0usize;
    for (a, b) in prev_rem.chars().rev().zip(curr_rem.chars().rev()) {
        if a == b {
            suffix_bytes += a.len_utf8();
        } else {
            break;
        }
    }

    let end = curr_rem.len().saturating_sub(suffix_bytes);
    normalize_announcement_text(&curr_rem[..end])
}

// ===========================================================================
// 2. Focus Ring, Tab-Order & `inert` Modal Focus-Trap Manager
// ===========================================================================

/// Unique DOM node identifier used by [`FocusManager`].
pub type NodeId = u64;

/// Semantic element kind used for `:focus-visible` ring heuristics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ElementKind {
    #[default]
    Generic,
    Button,
    Link,
    /// Editable text controls (`<input type="text">`, `<textarea>`, `contenteditable`).
    TextInput,
    CheckboxOrRadio,
    Select,
    CustomFocusable,
    Dialog,
}

impl ElementKind {
    /// Per CSS Selectors Level 4 `:focus-visible`, pointer clicks on text inputs
    /// still display a focus ring, whereas pointer clicks on buttons/links suppress it.
    pub const fn requires_focus_ring_on_pointer(self) -> bool {
        matches!(self, Self::TextInput)
    }
}

/// Input modality that triggered a focus transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusModality {
    Keyboard,
    Pointer,
    Programmatic,
}

/// Descriptor for a DOM node registered with [`FocusManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusableNode {
    pub id: NodeId,
    /// Optional parent node ID used to propagate `inert`/`hidden` subtrees and
    /// determine modal `<dialog>` containment.
    pub parent_id: Option<NodeId>,
    /// Monotonic DOM tree order (smaller = earlier in document).
    pub dom_order: usize,
    pub kind: ElementKind,
    /// HTML `tabindex`:
    /// - `> 0`: sequential focusable, ordered ascending before `0`.
    /// - `== 0`: sequential focusable, ordered by `dom_order`.
    /// - `< 0`: skipped during sequential Tab navigation, but programmatically focusable.
    pub tabindex: i32,
    pub disabled: bool,
    pub hidden: bool,
    pub inert: bool,
}

impl FocusableNode {
    pub const fn new(id: NodeId, dom_order: usize, kind: ElementKind, tabindex: i32) -> Self {
        Self {
            id,
            parent_id: None,
            dom_order,
            kind,
            tabindex,
            disabled: false,
            hidden: false,
            inert: false,
        }
    }

    pub const fn with_parent(mut self, parent_id: NodeId) -> Self {
        self.parent_id = Some(parent_id);
        self
    }

    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn with_hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    pub const fn with_inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }
}

/// Snapshot of the active focus state and `:focus-visible` ring visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusRingState {
    pub focused_node: Option<NodeId>,
    pub focus_visible: bool,
    pub last_modality: Option<FocusModality>,
}

/// Errors returned by [`FocusManager`] operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusError {
    NodeNotFound(NodeId),
    NotFocusable(NodeId),
    OutsideActiveTrap {
        node_id: NodeId,
        trap_container: NodeId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FocusTrapEntry {
    container_id: NodeId,
    restore_focus_to: Option<NodeId>,
    restore_focus_visible: bool,
}

/// Manages HTML sequential Tab focus navigation, `inert` subtree exclusion,
/// modal `<dialog>` focus-trap stacks, and `:focus-visible` heuristics.
#[derive(Debug, Clone, Default)]
pub struct FocusManager {
    nodes: BTreeMap<NodeId, FocusableNode>,
    focused_node: Option<NodeId>,
    focus_visible: bool,
    last_modality: Option<FocusModality>,
    trap_stack: Vec<FocusTrapEntry>,
}

impl FocusManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or updates a node in the focus tree.
    pub fn upsert_node(&mut self, node: FocusableNode) {
        self.nodes.insert(node.id, node);
    }

    /// Removes a node from the focus tree. If it was focused, clears focus.
    pub fn remove_node(&mut self, id: NodeId) -> Option<FocusableNode> {
        let removed = self.nodes.remove(&id);
        if self.focused_node == Some(id) {
            self.focused_node = None;
            self.focus_visible = false;
        }
        removed
    }

    /// Updates a node's `inert` attribute. If the currently focused node becomes
    /// inert, clears focus.
    pub fn set_inert(&mut self, id: NodeId, inert: bool) -> bool {
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        node.inert = inert;
        if let Some(focused) = self.focused_node {
            if !self.is_node_focusable(focused) {
                self.focused_node = None;
                self.focus_visible = false;
            }
        }
        true
    }

    /// Updates a node's `disabled` attribute.
    pub fn set_disabled(&mut self, id: NodeId, disabled: bool) -> bool {
        let Some(node) = self.nodes.get_mut(&id) else {
            return false;
        };
        node.disabled = disabled;
        if let Some(focused) = self.focused_node {
            if !self.is_node_focusable(focused) {
                self.focused_node = None;
                self.focus_visible = false;
            }
        }
        true
    }

    /// Returns the currently focused node ID, if any.
    pub fn focused_node(&self) -> Option<NodeId> {
        self.focused_node
    }

    /// Returns whether the `:focus-visible` focus ring should be painted.
    pub fn is_focus_visible(&self) -> bool {
        self.focused_node.is_some() && self.focus_visible
    }

    /// Returns the full [`FocusRingState`] snapshot.
    pub fn ring_state(&self) -> FocusRingState {
        FocusRingState {
            focused_node: self.focused_node,
            focus_visible: self.is_focus_visible(),
            last_modality: self.last_modality,
        }
    }

    /// Returns the active modal focus trap container ID, if any.
    pub fn active_trap(&self) -> Option<NodeId> {
        self.trap_stack.last().map(|entry| entry.container_id)
    }

    /// Returns the number of nested modal focus traps currently active.
    pub fn trap_depth(&self) -> usize {
        self.trap_stack.len()
    }

    /// Returns `true` if `id` or any of its ancestors is marked `inert`.
    pub fn is_effectively_inert(&self, id: NodeId) -> bool {
        self.any_ancestor_matches(id, |n| n.inert)
    }

    /// Returns `true` if `id` or any of its ancestors is marked `hidden`.
    pub fn is_effectively_hidden(&self, id: NodeId) -> bool {
        self.any_ancestor_matches(id, |n| n.hidden)
    }

    /// Returns `true` if `id` is `container_id` itself or a descendant of `container_id`.
    pub fn is_in_subtree(&self, id: NodeId, container_id: NodeId) -> bool {
        self.any_ancestor_matches(id, |n| n.id == container_id)
    }

    /// Computes the ordered list of sequentially tab-focusable node IDs in the
    /// active scope (either the full document or the topmost modal focus trap).
    ///
    /// Order follows HTML sequential focus navigation:
    /// 1. `tabindex > 0` sorted ascending by `(tabindex, dom_order)`
    /// 2. `tabindex == 0` sorted ascending by `dom_order`
    ///
    /// Excludes `disabled`, `hidden`, `tabindex < 0`, and any node inside an `inert` subtree.
    pub fn tab_order(&self) -> Vec<NodeId> {
        let active_trap = self.active_trap();
        let mut positive: Vec<(i32, usize, NodeId)> = Vec::new();
        let mut zero: Vec<(usize, NodeId)> = Vec::new();

        for node in self.nodes.values() {
            if node.tabindex < 0 || node.disabled {
                continue;
            }
            if self.is_effectively_hidden(node.id) || self.is_effectively_inert(node.id) {
                continue;
            }
            if let Some(trap_root) = active_trap {
                if !self.is_in_subtree(node.id, trap_root) {
                    continue;
                }
            }
            if node.tabindex > 0 {
                positive.push((node.tabindex, node.dom_order, node.id));
            } else {
                zero.push((node.dom_order, node.id));
            }
        }

        positive.sort_unstable_by_key(|&(tab, dom, id)| (tab, dom, id));
        zero.sort_unstable_by_key(|&(dom, id)| (dom, id));

        let mut order = Vec::with_capacity(positive.len() + zero.len());
        for (_, _, id) in positive {
            order.push(id);
        }
        for (_, id) in zero {
            order.push(id);
        }
        order
    }

    /// Moves focus forward to the next element in sequential Tab order (wrapping around).
    /// Always triggers `:focus-visible = true`.
    pub fn tab_next(&mut self) -> Option<NodeId> {
        let order = self.tab_order();
        if order.is_empty() {
            self.clear_focus();
            return None;
        }
        let next = match self
            .focused_node
            .and_then(|cur| order.iter().position(|&id| id == cur))
        {
            Some(idx) => order[(idx + 1) % order.len()],
            None => order[0],
        };
        self.apply_focus(next, FocusModality::Keyboard);
        Some(next)
    }

    /// Moves focus backward (Shift+Tab) to the previous element in sequential Tab order
    /// (wrapping from the first element to the last). Always triggers `:focus-visible = true`.
    pub fn tab_prev(&mut self) -> Option<NodeId> {
        let order = self.tab_order();
        if order.is_empty() {
            self.clear_focus();
            return None;
        }
        let prev = match self
            .focused_node
            .and_then(|cur| order.iter().position(|&id| id == cur))
        {
            Some(idx) => order[(idx + order.len() - 1) % order.len()],
            None => order[order.len() - 1],
        };
        self.apply_focus(prev, FocusModality::Keyboard);
        Some(prev)
    }

    /// Focuses a specific node using the given input modality.
    ///
    /// Programmatic focus (`FocusModality::Programmatic`) and pointer focus allow
    /// `tabindex < 0` nodes (such as `<div tabindex="-1">`), while still rejecting
    /// `disabled`, `hidden`, `inert`, or nodes outside an active modal focus trap.
    pub fn focus_node(&mut self, id: NodeId, modality: FocusModality) -> Result<FocusRingState, FocusError> {
        if !self.nodes.contains_key(&id) {
            return Err(FocusError::NodeNotFound(id));
        }
        if !self.is_node_focusable(id) {
            return Err(FocusError::NotFocusable(id));
        }
        if let Some(trap_root) = self.active_trap() {
            if !self.is_in_subtree(id, trap_root) {
                return Err(FocusError::OutsideActiveTrap {
                    node_id: id,
                    trap_container: trap_root,
                });
            }
        }
        self.apply_focus(id, modality);
        Ok(self.ring_state())
    }

    /// Clears the current focus.
    pub fn clear_focus(&mut self) {
        self.focused_node = None;
        self.focus_visible = false;
    }

    /// Pushes a modal `<dialog>` focus trap onto the stack, saving the previously
    /// focused element for restoration on [`Self::pop_focus_trap`].
    ///
    /// Moves initial focus to `initial_focus` if provided and valid inside `dialog_id`,
    /// otherwise to the first tab-order element inside `dialog_id`, or to `dialog_id`
    /// itself if it is focusable.
    pub fn push_focus_trap(
        &mut self,
        dialog_id: NodeId,
        initial_focus: Option<NodeId>,
    ) -> Result<Option<NodeId>, FocusError> {
        if !self.nodes.contains_key(&dialog_id) {
            return Err(FocusError::NodeNotFound(dialog_id));
        }
        if self.is_effectively_hidden(dialog_id) || self.is_effectively_inert(dialog_id) {
            return Err(FocusError::NotFocusable(dialog_id));
        }

        let entry = FocusTrapEntry {
            container_id: dialog_id,
            restore_focus_to: self.focused_node,
            restore_focus_visible: self.is_focus_visible(),
        };
        self.trap_stack.push(entry);

        // Choose initial focus inside the modal trap.
        let chosen = if let Some(target) = initial_focus {
            if self.is_in_subtree(target, dialog_id) && self.is_node_focusable(target) {
                Some(target)
            } else {
                None
            }
        } else {
            None
        }
        .or_else(|| self.tab_order().into_iter().next())
        .or_else(|| {
            if self.is_node_focusable(dialog_id) {
                Some(dialog_id)
            } else {
                None
            }
        });

        match chosen {
            Some(target) => {
                self.apply_focus(target, FocusModality::Programmatic);
                Ok(Some(target))
            }
            None => {
                self.clear_focus();
                Ok(None)
            }
        }
    }

    /// Pops the topmost modal focus trap and cleanly restores focus to the element
    /// that was focused before the trap was pushed (if it is still focusable and
    /// permitted by any outer active trap).
    pub fn pop_focus_trap(&mut self) -> Option<NodeId> {
        let entry = self.trap_stack.pop()?;
        if let Some(prev_id) = entry.restore_focus_to {
            let in_outer_trap = self
                .active_trap()
                .map(|outer| self.is_in_subtree(prev_id, outer))
                .unwrap_or(true);
            if in_outer_trap && self.is_node_focusable(prev_id) {
                self.focused_node = Some(prev_id);
                self.focus_visible = entry.restore_focus_visible;
                return Some(prev_id);
            }
        }
        self.clear_focus();
        None
    }

    fn is_node_focusable(&self, id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&id) else {
            return false;
        };
        if node.disabled {
            return false;
        }
        if self.is_effectively_hidden(id) || self.is_effectively_inert(id) {
            return false;
        }
        // Generic non-interactive containers without an explicit tabindex >= -1
        // or interactive role: allow any node whose tabindex >= 0, or any node
        // explicitly participating in programmatic focus (tabindex == -1).
        // Reject only if it's a pure Generic container with tabindex < -1.
        node.kind != ElementKind::Generic || node.tabindex >= -1
    }

    fn any_ancestor_matches<F>(&self, start_id: NodeId, pred: F) -> bool
    where
        F: Fn(&FocusableNode) -> bool,
    {
        let mut current = Some(start_id);
        // Bound traversal to node count to remain safe even if a caller constructs a parent cycle.
        let mut remaining = self.nodes.len();
        while let Some(id) = current {
            let Some(node) = self.nodes.get(&id) else {
                break;
            };
            if pred(node) {
                return true;
            }
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            current = node.parent_id;
        }
        false
    }

    fn apply_focus(&mut self, id: NodeId, modality: FocusModality) {
        let kind = self
            .nodes
            .get(&id)
            .map(|n| n.kind)
            .unwrap_or(ElementKind::Generic);
        let visible = match modality {
            FocusModality::Keyboard => true,
            FocusModality::Pointer => kind.requires_focus_ring_on_pointer(),
            FocusModality::Programmatic => {
                kind.requires_focus_ring_on_pointer()
                    || matches!(self.last_modality, Some(FocusModality::Keyboard))
            }
        };
        self.focused_node = Some(id);
        self.focus_visible = visible;
        self.last_modality = Some(modality);
    }
}

// ===========================================================================
// 3. IME Candidate Window Bridge
// ===========================================================================

/// Viewport dimensions in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewportSize {
    pub width: i32,
    pub height: i32,
}

impl ViewportSize {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

/// Active text caret bounding rectangle in viewport-relative logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaretAnchorRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl CaretAnchorRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Dimensions of the IME candidate popup window in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupSize {
    pub width: i32,
    pub height: i32,
}

impl PopupSize {
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

/// Whether the IME candidate popup was placed below or flipped above the caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupPlacement {
    BelowCaret,
    AboveCaret,
}

/// Computed viewport-clamped candidate popup rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidatePopupRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub placement: PopupPlacement,
}

/// A single IME conversion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImeCandidate {
    pub text: String,
    pub annotation: Option<String>,
}

impl ImeCandidate {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            annotation: None,
        }
    }

    pub fn with_annotation(text: impl Into<String>, annotation: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            annotation: Some(annotation.into()),
        }
    }
}

/// Paginated list of IME conversion candidates and active selection state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateList {
    candidates: Vec<ImeCandidate>,
    selected_index: usize,
    page_size: usize,
}

impl Default for CandidateList {
    fn default() -> Self {
        Self::new(Vec::new(), DEFAULT_IME_PAGE_SIZE)
    }
}

impl CandidateList {
    pub fn new(candidates: Vec<ImeCandidate>, page_size: usize) -> Self {
        Self {
            candidates,
            selected_index: 0,
            page_size: page_size.max(1),
        }
    }

    pub fn from_strings(items: &[&str], page_size: usize) -> Self {
        let candidates = items.iter().map(|&s| ImeCandidate::new(s)).collect();
        Self::new(candidates, page_size)
    }

    pub fn len(&self) -> usize {
        self.candidates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    pub fn selected(&self) -> Option<&ImeCandidate> {
        self.candidates.get(self.selected_index)
    }

    pub fn get(&self, index: usize) -> Option<&ImeCandidate> {
        self.candidates.get(index)
    }

    pub fn page_index(&self) -> usize {
        if self.candidates.is_empty() {
            0
        } else {
            self.selected_index / self.page_size
        }
    }

    pub fn page_count(&self) -> usize {
        if self.candidates.is_empty() {
            0
        } else {
            self.candidates.len().div_ceil(self.page_size)
        }
    }

    pub fn current_page(&self) -> &[ImeCandidate] {
        if self.candidates.is_empty() {
            return &[];
        }
        let start = self.page_index() * self.page_size;
        let end = (start + self.page_size).min(self.candidates.len());
        &self.candidates[start..end]
    }

    /// Advances selection to the next candidate, wrapping to index 0 at the end.
    pub fn next_candidate(&mut self) -> Option<usize> {
        if self.candidates.is_empty() {
            return None;
        }
        self.selected_index = (self.selected_index + 1) % self.candidates.len();
        Some(self.selected_index)
    }

    /// Moves selection to the previous candidate, wrapping to the last item from index 0.
    pub fn prev_candidate(&mut self) -> Option<usize> {
        if self.candidates.is_empty() {
            return None;
        }
        self.selected_index =
            (self.selected_index + self.candidates.len() - 1) % self.candidates.len();
        Some(self.selected_index)
    }

    /// Advances selection to the first item of the next candidate page (wrapping).
    pub fn next_page(&mut self) -> Option<usize> {
        let pages = self.page_count();
        if pages == 0 {
            return None;
        }
        let next_page = (self.page_index() + 1) % pages;
        self.selected_index = next_page * self.page_size;
        Some(self.selected_index)
    }

    /// Moves selection to the first item of the previous candidate page (wrapping).
    pub fn prev_page(&mut self) -> Option<usize> {
        let pages = self.page_count();
        if pages == 0 {
            return None;
        }
        let prev_page = (self.page_index() + pages - 1) % pages;
        self.selected_index = prev_page * self.page_size;
        Some(self.selected_index)
    }

    /// Selects a specific candidate index if in bounds.
    pub fn select_index(&mut self, index: usize) -> Option<usize> {
        if index < self.candidates.len() {
            self.selected_index = index;
            Some(index)
        } else {
            None
        }
    }
}

/// Lifecycle state of an active IME composition session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImeCompositionState {
    #[default]
    Idle,
    Composing,
}

/// Structured events emitted by [`ImeCandidateBridge`] for Silk-Shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeBridgeEvent {
    CompositionStarted {
        caret: CaretAnchorRect,
    },
    PreeditUpdated {
        text: String,
        cursor_utf8: usize,
    },
    CandidatesUpdated {
        popup_rect: CandidatePopupRect,
        page_index: usize,
        page_count: usize,
        selected_index: usize,
        page_items: Vec<String>,
    },
    CandidateCommitted {
        index: usize,
        text: String,
    },
    CompositionCancelled,
    PopupHidden,
}

/// Computes viewport-clamped IME candidate popup placement relative to the active
/// text caret, tracks candidate selection/commit, and emits structured bridge events
/// for Silk-Shell.
#[derive(Debug, Clone)]
pub struct ImeCandidateBridge {
    viewport: ViewportSize,
    caret: CaretAnchorRect,
    popup_size: PopupSize,
    gap_px: i32,
    margin_px: i32,
    state: ImeCompositionState,
    preedit: String,
    preedit_cursor: usize,
    candidates: CandidateList,
    events: VecDeque<ImeBridgeEvent>,
}

impl ImeCandidateBridge {
    pub fn new(viewport: ViewportSize, popup_size: PopupSize) -> Self {
        Self {
            viewport,
            caret: CaretAnchorRect::default(),
            popup_size,
            gap_px: DEFAULT_IME_POPUP_GAP_PX,
            margin_px: DEFAULT_IME_VIEWPORT_MARGIN_PX,
            state: ImeCompositionState::Idle,
            preedit: String::new(),
            preedit_cursor: 0,
            candidates: CandidateList::default(),
            events: VecDeque::new(),
        }
    }

    pub fn with_spacing(mut self, gap_px: i32, margin_px: i32) -> Self {
        self.gap_px = gap_px.max(0);
        self.margin_px = margin_px.max(0);
        self
    }

    pub fn state(&self) -> ImeCompositionState {
        self.state
    }

    pub fn caret(&self) -> CaretAnchorRect {
        self.caret
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn candidates(&self) -> &CandidateList {
        &self.candidates
    }

    pub fn set_viewport(&mut self, viewport: ViewportSize) {
        self.viewport = viewport;
        if self.state == ImeCompositionState::Composing && !self.candidates.is_empty() {
            self.emit_candidates_updated();
        }
    }

    pub fn set_popup_size(&mut self, popup_size: PopupSize) {
        self.popup_size = popup_size;
        if self.state == ImeCompositionState::Composing && !self.candidates.is_empty() {
            self.emit_candidates_updated();
        }
    }

    /// Starts a new IME composition session anchored to `caret`.
    pub fn start_composition(&mut self, caret: CaretAnchorRect) {
        self.caret = caret;
        self.state = ImeCompositionState::Composing;
        self.preedit.clear();
        self.preedit_cursor = 0;
        self.candidates = CandidateList::default();
        self.events
            .push_back(ImeBridgeEvent::CompositionStarted { caret });
    }

    /// Updates the caret anchor rectangle (for example, as preedit text grows or scrolls).
    pub fn update_caret(&mut self, caret: CaretAnchorRect) {
        self.caret = caret;
        if self.state == ImeCompositionState::Composing && !self.candidates.is_empty() {
            self.emit_candidates_updated();
        }
    }

    /// Updates the active preedit (underlined composition) string and UTF-8 cursor byte offset.
    pub fn update_preedit(&mut self, text: impl Into<String>, cursor_utf8: usize) {
        let text = text.into();
        let clamped_cursor = clamp_to_char_boundary(&text, cursor_utf8);
        self.preedit = text.clone();
        self.preedit_cursor = clamped_cursor;
        if self.state == ImeCompositionState::Idle {
            self.state = ImeCompositionState::Composing;
        }
        self.events.push_back(ImeBridgeEvent::PreeditUpdated {
            text,
            cursor_utf8: clamped_cursor,
        });
    }

    /// Replaces the candidate list and emits a [`ImeBridgeEvent::CandidatesUpdated`]
    /// event (or [`ImeBridgeEvent::PopupHidden`] if empty).
    pub fn set_candidates(&mut self, candidates: CandidateList) {
        self.candidates = candidates;
        if self.candidates.is_empty() {
            self.events.push_back(ImeBridgeEvent::PopupHidden);
        } else {
            if self.state == ImeCompositionState::Idle {
                self.state = ImeCompositionState::Composing;
            }
            self.emit_candidates_updated();
        }
    }

    /// Advances to the next IME candidate and emits an updated popup event.
    pub fn next_candidate(&mut self) -> Option<usize> {
        let idx = self.candidates.next_candidate()?;
        self.emit_candidates_updated();
        Some(idx)
    }

    /// Moves to the previous IME candidate and emits an updated popup event.
    pub fn prev_candidate(&mut self) -> Option<usize> {
        let idx = self.candidates.prev_candidate()?;
        self.emit_candidates_updated();
        Some(idx)
    }

    /// Commits the candidate at `index`, ends the composition session, and emits
    /// [`ImeBridgeEvent::CandidateCommitted`] followed by [`ImeBridgeEvent::PopupHidden`].
    pub fn commit_index(&mut self, index: usize) -> Option<String> {
        let committed = self.candidates.get(index)?.text.clone();
        self.state = ImeCompositionState::Idle;
        self.preedit.clear();
        self.preedit_cursor = 0;
        self.candidates = CandidateList::default();
        self.events.push_back(ImeBridgeEvent::CandidateCommitted {
            index,
            text: committed.clone(),
        });
        self.events.push_back(ImeBridgeEvent::PopupHidden);
        Some(committed)
    }

    /// Commits the currently selected candidate.
    pub fn commit_selected(&mut self) -> Option<String> {
        let idx = self.candidates.selected_index();
        self.commit_index(idx)
    }

    /// Cancels the active composition session and hides the candidate popup.
    pub fn cancel_composition(&mut self) {
        self.state = ImeCompositionState::Idle;
        self.preedit.clear();
        self.preedit_cursor = 0;
        self.candidates = CandidateList::default();
        self.events.push_back(ImeBridgeEvent::CompositionCancelled);
        self.events.push_back(ImeBridgeEvent::PopupHidden);
    }

    /// Drains all pending [`ImeBridgeEvent`]s for dispatch to Silk-Shell.
    pub fn drain_events(&mut self) -> Vec<ImeBridgeEvent> {
        self.events.drain(..).collect()
    }

    /// Computes the viewport-clamped candidate popup rectangle relative to the
    /// active text caret.
    ///
    /// Places the popup below the caret when it fits within the viewport; flips
    /// above the caret when placing it below would overflow the bottom edge; and
    /// clamps both axes within the viewport bounds.
    pub fn compute_popup_rect(&self) -> CandidatePopupRect {
        let vw = self.viewport.width.max(0);
        let vh = self.viewport.height.max(0);
        let pw = self.popup_size.width.max(0).min(vw);
        let ph = self.popup_size.height.max(0).min(vh);

        // Horizontal clamping within [margin, vw - pw - margin], gracefully degrading
        // to [0, vw - pw] if margins exceed remaining slack.
        let min_x = if pw.saturating_add(self.margin_px.saturating_mul(2)) <= vw {
            self.margin_px
        } else {
            0
        };
        let max_x = vw.saturating_sub(pw).saturating_sub(min_x).max(min_x);
        let x = self.caret.x.clamp(min_x, max_x);

        let min_y = if ph.saturating_add(self.margin_px.saturating_mul(2)) <= vh {
            self.margin_px
        } else {
            0
        };
        let max_y = vh.saturating_sub(ph).saturating_sub(min_y).max(min_y);

        let below_y = self
            .caret
            .y
            .saturating_add(self.caret.height)
            .saturating_add(self.gap_px);
        let above_y = self
            .caret
            .y
            .saturating_sub(self.gap_px)
            .saturating_sub(ph);

        let fits_below = below_y.saturating_add(ph).saturating_add(min_y) <= vh;
        let fits_above = above_y >= min_y;

        let (y, placement) = if fits_below {
            (below_y.clamp(min_y, max_y), PopupPlacement::BelowCaret)
        } else if fits_above {
            (above_y.clamp(min_y, max_y), PopupPlacement::AboveCaret)
        } else {
            // Neither side fits cleanly; pick the side with more vertical headroom
            // and clamp to the viewport.
            let space_above = self.caret.y.saturating_sub(self.gap_px);
            let space_below = vh.saturating_sub(below_y);
            if space_above > space_below {
                (above_y.clamp(min_y, max_y), PopupPlacement::AboveCaret)
            } else {
                (below_y.clamp(min_y, max_y), PopupPlacement::BelowCaret)
            }
        };

        CandidatePopupRect {
            x,
            y,
            width: pw,
            height: ph,
            placement,
        }
    }

    fn emit_candidates_updated(&mut self) {
        let popup_rect = self.compute_popup_rect();
        let page_items = self
            .candidates
            .current_page()
            .iter()
            .map(|c| c.text.clone())
            .collect();
        self.events.push_back(ImeBridgeEvent::CandidatesUpdated {
            popup_rect,
            page_index: self.candidates.page_index(),
            page_count: self.candidates.page_count(),
            selected_index: self.candidates.selected_index(),
            page_items,
        });
    }
}

fn clamp_to_char_boundary(s: &str, mut byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    while byte_idx > 0 && !s.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // -----------------------------------------------------------------------
    // ARIA Live-Region Announcer Tests
    // -----------------------------------------------------------------------

    #[test]
    fn assertive_preempts_queued_polite_announcements() {
        let mut announcer = LiveRegionAnnouncer::default();
        let status = LiveRegionId(1);
        let alert = LiveRegionId(2);
        announcer.register_region(LiveRegionConfig::new(status, AriaLive::Polite, true));
        announcer.register_region(LiveRegionConfig::new(alert, AriaLive::Assertive, true));

        assert!(matches!(
            announcer.update_region(status, "Saving draft...", 100),
            AnnounceOutcome::Enqueued {
                preempted_polite: 0,
                ..
            }
        ));
        assert!(matches!(
            announcer.update_region(status, "Draft saved.", 200),
            AnnounceOutcome::Enqueued {
                preempted_polite: 0,
                ..
            }
        ));
        assert_eq!(announcer.pending_len(), 2);

        // Assertive alert must clear both queued polite items.
        assert!(matches!(
            announcer.update_region(alert, "Connection lost!", 300),
            AnnounceOutcome::Enqueued {
                preempted_polite: 2,
                ..
            }
        ));

        let drained = announcer.drain_announcements();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].politeness, AriaLive::Assertive);
        assert_eq!(drained[0].text, "Connection lost!");
        assert_eq!(announcer.stats().total_preempted_polite, 2);
    }

    #[test]
    fn rapid_identical_announcements_are_deduplicated_until_window_expires() {
        let mut announcer = LiveRegionAnnouncer::new(16, 500);
        let region = LiveRegionId(10);

        assert!(matches!(
            announcer.announce(region, AriaLive::Polite, true, "3 results found", 1000),
            AnnounceOutcome::Enqueued { .. }
        ));
        // Identical announcement within 500 ms window is deduplicated.
        assert_eq!(
            announcer.announce(region, AriaLive::Polite, true, "  3   results found ", 1250),
            AnnounceOutcome::Deduplicated
        );
        assert_eq!(announcer.pending_len(), 1);
        assert_eq!(announcer.stats().total_deduplicated, 1);

        // After the 500 ms window elapses, the same text is accepted again.
        assert!(matches!(
            announcer.announce(region, AriaLive::Polite, true, "3 results found", 1500),
            AnnounceOutcome::Enqueued { .. }
        ));
        assert_eq!(announcer.pending_len(), 2);
    }

    #[test]
    fn aria_atomic_full_region_vs_incremental_diff_and_off() {
        let mut announcer = LiveRegionAnnouncer::default();
        let atomic_region = LiveRegionId(1);
        let diff_region = LiveRegionId(2);
        let off_region = LiveRegionId(3);

        announcer.register_region(LiveRegionConfig::new(atomic_region, AriaLive::Polite, true));
        announcer.register_region(LiveRegionConfig::new(diff_region, AriaLive::Polite, false));
        announcer.register_region(LiveRegionConfig::new(off_region, AriaLive::Off, true));

        assert_eq!(
            announcer.update_region(off_region, "Silent update", 10),
            AnnounceOutcome::IgnoredOff
        );

        // Atomic region announces full text on every change.
        announcer.update_region(atomic_region, "Items: 1", 20);
        announcer.update_region(atomic_region, "Items: 2", 30);

        // Non-atomic region announces only the appended diff.
        announcer.update_region(diff_region, "Chat:", 40);
        announcer.update_region(diff_region, "Chat: Alice joined", 50);

        let texts: Vec<String> = announcer
            .drain_announcements()
            .into_iter()
            .map(|a| a.text)
            .collect();
        assert_eq!(
            texts,
            vec!["Items: 1", "Items: 2", "Chat:", "Alice joined"]
        );
    }

    #[test]
    fn live_region_queue_depth_cap_evicts_oldest_entries() {
        let mut announcer = LiveRegionAnnouncer::new(3, 500);
        let r = LiveRegionId(7);

        announcer.announce(r, AriaLive::Polite, true, "one", 10);
        announcer.announce(r, AriaLive::Polite, true, "two", 20);
        announcer.announce(r, AriaLive::Polite, true, "three", 30);
        let outcome = announcer.announce(r, AriaLive::Polite, true, "four", 40);
        assert!(matches!(
            outcome,
            AnnounceOutcome::Enqueued {
                dropped_oldest: true,
                ..
            }
        ));

        let texts: Vec<String> = announcer
            .drain_announcements()
            .into_iter()
            .map(|a| a.text)
            .collect();
        assert_eq!(texts, vec!["two", "three", "four"]);
        assert_eq!(announcer.stats().total_dropped_overflow, 1);
    }

    // -----------------------------------------------------------------------
    // Focus Ring, Tab-Order & `inert` Modal Focus-Trap Tests
    // -----------------------------------------------------------------------

    #[test]
    fn tabindex_orders_positive_ascending_then_zero_in_dom_order() {
        let mut fm = FocusManager::new();
        fm.upsert_node(FocusableNode::new(1, 0, ElementKind::Button, 0));
        fm.upsert_node(FocusableNode::new(2, 1, ElementKind::Button, 3));
        fm.upsert_node(FocusableNode::new(3, 2, ElementKind::Button, 1));
        fm.upsert_node(FocusableNode::new(4, 3, ElementKind::Link, 0));
        fm.upsert_node(FocusableNode::new(5, 4, ElementKind::TextInput, 1));

        // Positive tabindex ascending (ties broken by dom_order), then tabindex == 0 in dom_order.
        assert_eq!(fm.tab_order(), vec![3, 5, 2, 1, 4]);

        // Tabbing through all 5 wraps back to the first.
        assert_eq!(fm.tab_next(), Some(3));
        assert_eq!(fm.tab_next(), Some(5));
        assert_eq!(fm.tab_next(), Some(2));
        assert_eq!(fm.tab_next(), Some(1));
        assert_eq!(fm.tab_next(), Some(4));
        assert_eq!(fm.tab_next(), Some(3));
    }

    #[test]
    fn skips_disabled_hidden_negative_tabindex_and_inert_descendants() {
        let mut fm = FocusManager::new();
        // Normal focusable button
        fm.upsert_node(FocusableNode::new(1, 0, ElementKind::Button, 0));
        // Disabled button
        fm.upsert_node(FocusableNode::new(2, 1, ElementKind::Button, 0).with_disabled(true));
        // Hidden button
        fm.upsert_node(FocusableNode::new(3, 2, ElementKind::Button, 0).with_hidden(true));
        // Programmatic-only node (tabindex = -1)
        fm.upsert_node(FocusableNode::new(4, 3, ElementKind::CustomFocusable, -1));
        // Inert container -> child -> grandchild (all descendants must be skipped!)
        fm.upsert_node(FocusableNode::new(10, 4, ElementKind::Generic, -1).with_inert(true));
        fm.upsert_node(FocusableNode::new(11, 5, ElementKind::Button, 0).with_parent(10));
        fm.upsert_node(FocusableNode::new(12, 6, ElementKind::TextInput, 1).with_parent(11));
        // Another valid focusable node after the inert subtree
        fm.upsert_node(FocusableNode::new(20, 7, ElementKind::Link, 0));

        assert_eq!(fm.tab_order(), vec![1, 20]);

        // tabindex = -1 IS allowed programmatically, while inert descendant is rejected.
        assert!(fm.focus_node(4, FocusModality::Programmatic).is_ok());
        assert_eq!(
            fm.focus_node(12, FocusModality::Programmatic),
            Err(FocusError::NotFocusable(12))
        );
        assert!(fm.is_effectively_inert(12));
    }

    #[test]
    fn shift_tab_reverse_wraps_from_first_to_last() {
        let mut fm = FocusManager::new();
        fm.upsert_node(FocusableNode::new(10, 0, ElementKind::Button, 0));
        fm.upsert_node(FocusableNode::new(20, 1, ElementKind::Link, 0));
        fm.upsert_node(FocusableNode::new(30, 2, ElementKind::TextInput, 0));

        // First Shift+Tab from unfocused lands on the last element.
        assert_eq!(fm.tab_prev(), Some(30));
        assert_eq!(fm.tab_prev(), Some(20));
        assert_eq!(fm.tab_prev(), Some(10));
        // Shift+Tab on first element wraps around to last.
        assert_eq!(fm.tab_prev(), Some(30));
        assert!(fm.is_focus_visible());
    }

    #[test]
    fn modal_focus_trap_push_pop_restores_previous_focus_and_supports_nesting() {
        let mut fm = FocusManager::new();
        // Background page controls
        fm.upsert_node(FocusableNode::new(1, 0, ElementKind::Button, 0));
        fm.upsert_node(FocusableNode::new(2, 1, ElementKind::Button, 0));

        // First modal dialog
        fm.upsert_node(FocusableNode::new(100, 2, ElementKind::Dialog, -1));
        fm.upsert_node(FocusableNode::new(101, 3, ElementKind::TextInput, 0).with_parent(100));
        fm.upsert_node(FocusableNode::new(102, 4, ElementKind::Button, 0).with_parent(100));

        // Nested confirmation modal dialog
        fm.upsert_node(FocusableNode::new(200, 5, ElementKind::Dialog, -1));
        fm.upsert_node(FocusableNode::new(201, 6, ElementKind::Button, 0).with_parent(200));

        // User tabs to background button 2 and opens dialog 100.
        fm.tab_next();
        assert_eq!(fm.tab_next(), Some(2));
        assert!(fm.is_focus_visible());

        assert_eq!(fm.push_focus_trap(100, None), Ok(Some(101)));
        assert_eq!(fm.trap_depth(), 1);
        assert_eq!(fm.tab_order(), vec![101, 102]);

        // Tabbing stays strictly trapped inside dialog 100.
        assert_eq!(fm.tab_next(), Some(102));
        assert_eq!(fm.tab_next(), Some(101));
        // Background node 1 cannot be focused while trapped.
        assert_eq!(
            fm.focus_node(1, FocusModality::Pointer),
            Err(FocusError::OutsideActiveTrap {
                node_id: 1,
                trap_container: 100,
            })
        );

        // Open nested modal 200.
        assert_eq!(fm.push_focus_trap(200, Some(201)), Ok(Some(201)));
        assert_eq!(fm.trap_depth(), 2);
        assert_eq!(fm.tab_order(), vec![201]);

        // Pop nested modal -> restores focus to 101 inside dialog 100.
        assert_eq!(fm.pop_focus_trap(), Some(101));
        assert_eq!(fm.trap_depth(), 1);

        // Pop outer modal -> restores focus (and focus-visible ring) to background button 2.
        assert_eq!(fm.pop_focus_trap(), Some(2));
        assert_eq!(fm.trap_depth(), 0);
        assert_eq!(fm.focused_node(), Some(2));
        assert!(fm.is_focus_visible());
    }

    #[test]
    fn focus_visible_heuristic_keyboard_vs_pointer_on_button_and_text_input() {
        let mut fm = FocusManager::new();
        fm.upsert_node(FocusableNode::new(1, 0, ElementKind::Button, 0));
        fm.upsert_node(FocusableNode::new(2, 1, ElementKind::TextInput, 0));

        // Pointer click on button suppresses :focus-visible ring.
        let state = fm.focus_node(1, FocusModality::Pointer).unwrap();
        assert_eq!(state.focused_node, Some(1));
        assert!(!state.focus_visible);

        // Pointer click on text input keeps :focus-visible ring visible.
        let state = fm.focus_node(2, FocusModality::Pointer).unwrap();
        assert_eq!(state.focused_node, Some(2));
        assert!(state.focus_visible);

        // Keyboard Tab onto button shows :focus-visible ring.
        assert_eq!(fm.tab_next(), Some(1));
        assert!(fm.is_focus_visible());
    }

    // -----------------------------------------------------------------------
    // IME Candidate Window Bridge Tests
    // -----------------------------------------------------------------------

    #[test]
    fn ime_popup_places_below_caret_when_room_available() {
        let mut bridge = ImeCandidateBridge::new(
            ViewportSize::new(800, 600),
            PopupSize::new(220, 180),
        );
        bridge.start_composition(CaretAnchorRect::new(100, 120, 2, 20));

        let rect = bridge.compute_popup_rect();
        assert_eq!(rect.placement, PopupPlacement::BelowCaret);
        assert_eq!(rect.x, 100);
        // 120 (caret.y) + 20 (caret.height) + 4 (gap) = 144
        assert_eq!(rect.y, 144);
        assert_eq!(rect.width, 220);
        assert_eq!(rect.height, 180);
    }

    #[test]
    fn ime_popup_flips_above_caret_near_bottom_edge_and_clamps_right_edge() {
        let mut bridge = ImeCandidateBridge::new(
            ViewportSize::new(800, 600),
            PopupSize::new(240, 180),
        );
        // Caret near bottom-right corner: below would overflow 600px height and 800px width.
        bridge.start_composition(CaretAnchorRect::new(700, 520, 2, 22));

        let rect = bridge.compute_popup_rect();
        assert_eq!(rect.placement, PopupPlacement::AboveCaret);
        // Clamped horizontally: 800 - 240 - 4 (margin) = 556
        assert_eq!(rect.x, 556);
        // Flipped above caret: 520 - 4 (gap) - 180 (popup height) = 336
        assert_eq!(rect.y, 336);
        assert!(rect.x + rect.width <= 800);
        assert!(rect.y >= 4);
    }

    #[test]
    fn ime_candidate_navigation_paging_and_commit_emits_silk_shell_events() {
        let mut bridge = ImeCandidateBridge::new(
            ViewportSize::new(1024, 768),
            PopupSize::new(200, 140),
        );
        bridge.start_composition(CaretAnchorRect::new(40, 80, 2, 18));
        bridge.update_preedit("nihao", 5);
        bridge.set_candidates(CandidateList::from_strings(
            &["你好", "拟好", "泥好", "逆好", "尼好"],
            3,
        ));

        // Page 0: ["你好", "拟好", "泥好"], selected 0 -> advance across page boundary.
        assert_eq!(bridge.next_candidate(), Some(1));
        assert_eq!(bridge.next_candidate(), Some(2));
        assert_eq!(bridge.next_candidate(), Some(3));
        assert_eq!(bridge.candidates().page_index(), 1);
        assert_eq!(bridge.candidates().page_count(), 2);

        // Prev candidate steps back to index 2 on page 0.
        assert_eq!(bridge.prev_candidate(), Some(2));
        assert_eq!(bridge.candidates().page_index(), 0);

        // Commit index 0 ("你好").
        assert_eq!(bridge.commit_index(0), Some("你好".to_string()));
        assert_eq!(bridge.state(), ImeCompositionState::Idle);
        assert!(bridge.candidates().is_empty());

        let events = bridge.drain_events();
        assert!(matches!(
            events.first(),
            Some(ImeBridgeEvent::CompositionStarted { .. })
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            ImeBridgeEvent::PreeditUpdated { text, cursor_utf8: 5 } if text == "nihao"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            ImeBridgeEvent::CandidatesUpdated {
                page_index: 1,
                page_count: 2,
                selected_index: 3,
                page_items,
                ..
            } if page_items == &vec!["逆好".to_string(), "尼好".to_string()]
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            ImeBridgeEvent::CandidateCommitted { index: 0, text } if text == "你好"
        )));
        assert_eq!(events.last(), Some(&ImeBridgeEvent::PopupHidden));
    }
}
