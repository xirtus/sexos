// SPDX-License-Identifier: GPL-3.0-only
//! W3C Live DOM `MutationObserver`, `DomRange`, and `DomSelection` (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - [`MutationObserver`] & [`MutationObserverHub`]: W3C `MutationRecord` batching for
//!   `ChildList`, `Attributes`, and `CharacterData` mutations with `subtree`,
//!   `attribute_filter`, `attribute_old_value`, `character_data_old_value`,
//!   `take_records()`, `disconnect()`, and deterministic microtask delivery.
//! - [`DomRange`]: W3C Range with `set_start`, `set_end`, `collapse`,
//!   `compare_boundary_points`, `common_ancestor_container`, `extract_text`,
//!   and `delete_contents` across single-node and multi-node DOM spans.
//! - [`DomSelection`]: Direction-aware selection (`anchor` / `focus`) with
//!   multi-node range normalization, extension, text extraction, and deletion.

use crate::dom::{Dom, Kind, NodeId};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

// ===========================================================================
// 1. W3C MutationObserver & MutationRecord
// ===========================================================================

/// Kind of DOM mutation captured in a [`MutationRecord`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationType {
    /// Children were inserted into or removed from the target node.
    ChildList,
    /// An attribute on the target element was added, modified, or removed.
    Attributes,
    /// The text content of a `Kind::Text` node was modified.
    CharacterData,
}

/// Configuration dictionary passed to [`MutationObserver::observe`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MutationObserverInit {
    /// Observe additions and removals of direct children of the target.
    pub child_list: bool,
    /// Observe attribute changes on the target element.
    pub attributes: bool,
    /// Observe text changes on a character data (`Kind::Text`) target.
    pub character_data: bool,
    /// Extend observation to the entire descendant subtree of the target.
    pub subtree: bool,
    /// Record the previous attribute value in `MutationRecord::old_value`.
    pub attribute_old_value: bool,
    /// Record the previous text value in `MutationRecord::old_value`.
    pub character_data_old_value: bool,
    /// Optional whitelist of attribute names to observe.
    pub attribute_filter: Option<Vec<String>>,
}

impl MutationObserverInit {
    /// Creates an empty configuration; enable at least one of `child_list`,
    /// `attributes`, or `character_data`.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_child_list(mut self, enabled: bool) -> Self {
        self.child_list = enabled;
        self
    }

    pub fn with_attributes(mut self, enabled: bool) -> Self {
        self.attributes = enabled;
        self
    }

    pub fn with_character_data(mut self, enabled: bool) -> Self {
        self.character_data = enabled;
        self
    }

    pub fn with_subtree(mut self, enabled: bool) -> Self {
        self.subtree = enabled;
        self
    }

    pub fn with_attribute_old_value(mut self, enabled: bool) -> Self {
        self.attribute_old_value = enabled;
        if enabled {
            self.attributes = true;
        }
        self
    }

    pub fn with_character_data_old_value(mut self, enabled: bool) -> Self {
        self.character_data_old_value = enabled;
        if enabled {
            self.character_data = true;
        }
        self
    }

    pub fn with_attribute_filter<I, S>(mut self, attrs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.attribute_filter = Some(attrs.into_iter().map(Into::into).collect());
        self.attributes = true;
        self
    }

    /// Validates options per W3C DOM §4.3.2 (`MutationObserver.observe()`).
    pub fn validate(&self) -> Result<(), MutationObserverError> {
        if self.attribute_old_value && !self.attributes {
            return Err(MutationObserverError::InvalidOptions);
        }
        if self.attribute_filter.is_some() && !self.attributes {
            return Err(MutationObserverError::InvalidOptions);
        }
        if self.character_data_old_value && !self.character_data {
            return Err(MutationObserverError::InvalidOptions);
        }
        if !self.child_list && !self.attributes && !self.character_data {
            return Err(MutationObserverError::InvalidOptions);
        }
        Ok(())
    }

    fn matches_attribute(&self, attr_name: &str) -> bool {
        if !self.attributes {
            return false;
        }
        match &self.attribute_filter {
            Some(filter) => filter.iter().any(|allowed| allowed == attr_name),
            None => true,
        }
    }
}

/// Error returned when configuring a [`MutationObserver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationObserverError {
    /// Options violate W3C DOM §4.3.2 (e.g. none of `child_list`, `attributes`,
    /// or `character_data` is enabled, or `*_old_value`/`attribute_filter` is set
    /// while its parent flag is false).
    InvalidOptions,
    /// Observer ID does not exist in [`MutationObserverHub`].
    UnknownObserver,
}

/// A single batched DOM mutation record delivered to a [`MutationObserver`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutationRecord {
    pub mutation_type: MutationType,
    pub target: NodeId,
    pub added_nodes: Vec<NodeId>,
    pub removed_nodes: Vec<NodeId>,
    pub previous_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub attribute_name: Option<String>,
    pub attribute_namespace: Option<String>,
    pub old_value: Option<String>,
}

impl MutationRecord {
    /// Constructs a `ChildList` mutation record.
    pub fn child_list(
        target: NodeId,
        added_nodes: Vec<NodeId>,
        removed_nodes: Vec<NodeId>,
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    ) -> Self {
        Self {
            mutation_type: MutationType::ChildList,
            target,
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
            attribute_name: None,
            attribute_namespace: None,
            old_value: None,
        }
    }

    /// Constructs an `Attributes` mutation record.
    pub fn attribute(
        target: NodeId,
        attribute_name: impl Into<String>,
        old_value: Option<String>,
    ) -> Self {
        Self {
            mutation_type: MutationType::Attributes,
            target,
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
            previous_sibling: None,
            next_sibling: None,
            attribute_name: Some(attribute_name.into()),
            attribute_namespace: None,
            old_value,
        }
    }

    /// Constructs a `CharacterData` mutation record.
    pub fn character_data(target: NodeId, old_value: Option<String>) -> Self {
        Self {
            mutation_type: MutationType::CharacterData,
            target,
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
            previous_sibling: None,
            next_sibling: None,
            attribute_name: None,
            attribute_namespace: None,
            old_value,
        }
    }
}

/// Standalone W3C `MutationObserver` that batches matching [`MutationRecord`]s
/// for microtask delivery or synchronous retrieval via [`MutationObserver::take_records`].
#[derive(Clone, Debug, Default)]
pub struct MutationObserver {
    registrations: BTreeMap<NodeId, MutationObserverInit>,
    record_queue: Vec<MutationRecord>,
}

impl MutationObserver {
    /// Creates a new observer with no active target registrations.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `target` with `options`. Calling `observe` again for an
    /// already-observed `target` replaces its options per W3C DOM §4.3.2.
    pub fn observe(
        &mut self,
        target: NodeId,
        options: MutationObserverInit,
    ) -> Result<(), MutationObserverError> {
        options.validate()?;
        self.registrations.insert(target, options);
        Ok(())
    }

    /// Stops observing all targets and discards any queued undelivered records.
    pub fn disconnect(&mut self) {
        self.registrations.clear();
        self.record_queue.clear();
    }

    /// Drains and returns all pending [`MutationRecord`]s without invoking a callback.
    pub fn take_records(&mut self) -> Vec<MutationRecord> {
        core::mem::take(&mut self.record_queue)
    }

    /// Returns `true` if there are queued records awaiting delivery.
    pub fn has_pending_records(&self) -> bool {
        !self.record_queue.is_empty()
    }

    /// Number of queued records currently awaiting delivery.
    pub fn pending_count(&self) -> usize {
        self.record_queue.len()
    }

    /// Returns `true` if `target` is directly registered on this observer.
    pub fn is_observing(&self, target: NodeId) -> bool {
        self.registrations.contains_key(&target)
    }

    /// Evaluates whether a `ChildList` mutation on `target` matches any registration
    /// (direct or ancestor with `subtree: true`) and queues at most one record.
    pub fn queue_child_list(
        &mut self,
        dom: &Dom,
        target: NodeId,
        added_nodes: Vec<NodeId>,
        removed_nodes: Vec<NodeId>,
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    ) -> bool {
        if added_nodes.is_empty() && removed_nodes.is_empty() {
            return false;
        }
        let matched = self.any_matching_registration(dom, target, |opts| opts.child_list);
        if matched {
            self.record_queue.push(MutationRecord::child_list(
                target,
                added_nodes,
                removed_nodes,
                previous_sibling,
                next_sibling,
            ));
        }
        matched
    }

    /// Evaluates whether an `Attributes` mutation on `target` matches any registration
    /// (respecting `subtree`, `attribute_filter`, and `attribute_old_value`) and queues
    /// at most one record.
    pub fn queue_attribute(
        &mut self,
        dom: &Dom,
        target: NodeId,
        attr_name: &str,
        old_value: Option<&str>,
    ) -> bool {
        let mut matched = false;
        let mut wants_old_value = false;

        for (is_direct, opts) in self.matching_ancestors(dom, target) {
            if !is_direct && !opts.subtree {
                continue;
            }
            if opts.matches_attribute(attr_name) {
                matched = true;
                if opts.attribute_old_value {
                    wants_old_value = true;
                }
            }
        }

        if matched {
            self.record_queue.push(MutationRecord::attribute(
                target,
                attr_name,
                if wants_old_value {
                    old_value.map(String::from)
                } else {
                    None
                },
            ));
        }
        matched
    }

    /// Evaluates whether a `CharacterData` mutation on `target` matches any registration
    /// (respecting `subtree` and `character_data_old_value`) and queues at most one record.
    pub fn queue_character_data(
        &mut self,
        dom: &Dom,
        target: NodeId,
        old_value: Option<&str>,
    ) -> bool {
        let mut matched = false;
        let mut wants_old_value = false;

        for (is_direct, opts) in self.matching_ancestors(dom, target) {
            if !is_direct && !opts.subtree {
                continue;
            }
            if opts.character_data {
                matched = true;
                if opts.character_data_old_value {
                    wants_old_value = true;
                }
            }
        }

        if matched {
            self.record_queue.push(MutationRecord::character_data(
                target,
                if wants_old_value {
                    old_value.map(String::from)
                } else {
                    None
                },
            ));
        }
        matched
    }

    /// Delivers all currently queued records to `callback` if the queue is non-empty.
    /// Returns the number of records delivered.
    pub fn flush_to<F>(&mut self, mut callback: F) -> usize
    where
        F: FnMut(Vec<MutationRecord>),
    {
        if self.record_queue.is_empty() {
            return 0;
        }
        let records = core::mem::take(&mut self.record_queue);
        let count = records.len();
        callback(records);
        count
    }

    fn any_matching_registration<P>(&self, dom: &Dom, target: NodeId, pred: P) -> bool
    where
        P: Fn(&MutationObserverInit) -> bool,
    {
        for (is_direct, opts) in self.matching_ancestors(dom, target) {
            if (is_direct || opts.subtree) && pred(opts) {
                return true;
            }
        }
        false
    }

    /// Walks inclusive ancestors of `target` in `dom` and returns registered options
    /// along with whether the registration is directly on `target`.
    fn matching_ancestors<'a>(
        &'a self,
        dom: &Dom,
        target: NodeId,
    ) -> Vec<(bool, &'a MutationObserverInit)> {
        let mut out = Vec::new();
        if self.registrations.is_empty() || target >= dom.nodes.len() {
            return out;
        }
        let mut curr = Some(target);
        let mut is_direct = true;
        while let Some(node) = curr {
            if let Some(opts) = self.registrations.get(&node) {
                out.push((is_direct, opts));
            }
            curr = dom.nodes.get(node).and_then(|n| n.parent);
            is_direct = false;
        }
        out
    }
}

/// Opaque handle for an observer registered in [`MutationObserverHub`].
pub type ObserverId = usize;

struct RegisteredObserver {
    observer: MutationObserver,
    callback: Box<dyn FnMut(Vec<MutationRecord>)>,
}

/// Coordinates multiple [`MutationObserver`]s and delivers batched records
/// deterministically in observer-creation order during a microtask checkpoint.
#[derive(Default)]
pub struct MutationObserverHub {
    next_id: ObserverId,
    observers: BTreeMap<ObserverId, RegisteredObserver>,
    microtask_queued: bool,
}

impl MutationObserverHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new observer with its microtask delivery callback.
    pub fn register<F>(&mut self, callback: F) -> ObserverId
    where
        F: FnMut(Vec<MutationRecord>) + 'static,
    {
        self.next_id += 1;
        let id = self.next_id;
        self.observers.insert(
            id,
            RegisteredObserver {
                observer: MutationObserver::new(),
                callback: Box::new(callback),
            },
        );
        id
    }

    /// Configures `observer_id` to observe `target` with `options`.
    pub fn observe(
        &mut self,
        observer_id: ObserverId,
        target: NodeId,
        options: MutationObserverInit,
    ) -> Result<(), MutationObserverError> {
        let entry = self
            .observers
            .get_mut(&observer_id)
            .ok_or(MutationObserverError::UnknownObserver)?;
        entry.observer.observe(target, options)
    }

    /// Disconnects `observer_id`, clearing its targets and pending records.
    pub fn disconnect(&mut self, observer_id: ObserverId) -> bool {
        if let Some(entry) = self.observers.get_mut(&observer_id) {
            entry.observer.disconnect();
            true
        } else {
            false
        }
    }

    /// Drains and returns pending records for `observer_id` synchronously.
    pub fn take_records(&mut self, observer_id: ObserverId) -> Vec<MutationRecord> {
        self.observers
            .get_mut(&observer_id)
            .map(|e| e.observer.take_records())
            .unwrap_or_default()
    }

    /// Returns `true` if a microtask flush is scheduled.
    pub fn is_microtask_queued(&self) -> bool {
        self.microtask_queued
    }

    /// Notifies all matching observers of a `ChildList` mutation.
    pub fn notify_child_list(
        &mut self,
        dom: &Dom,
        target: NodeId,
        added_nodes: &[NodeId],
        removed_nodes: &[NodeId],
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    ) {
        for entry in self.observers.values_mut() {
            if entry.observer.queue_child_list(
                dom,
                target,
                added_nodes.to_vec(),
                removed_nodes.to_vec(),
                previous_sibling,
                next_sibling,
            ) {
                self.microtask_queued = true;
            }
        }
    }

    /// Notifies all matching observers of an `Attributes` mutation.
    pub fn notify_attribute(
        &mut self,
        dom: &Dom,
        target: NodeId,
        attr_name: &str,
        old_value: Option<&str>,
    ) {
        for entry in self.observers.values_mut() {
            if entry
                .observer
                .queue_attribute(dom, target, attr_name, old_value)
            {
                self.microtask_queued = true;
            }
        }
    }

    /// Notifies all matching observers of a `CharacterData` mutation.
    pub fn notify_character_data(&mut self, dom: &Dom, target: NodeId, old_value: Option<&str>) {
        for entry in self.observers.values_mut() {
            if entry
                .observer
                .queue_character_data(dom, target, old_value)
            {
                self.microtask_queued = true;
            }
        }
    }

    /// Helper: appends `child` to `parent` in `dom` and records the `ChildList` mutation.
    pub fn append_child(&mut self, dom: &mut Dom, parent: NodeId, child: NodeId) -> bool {
        let prev_sibling = dom.nodes.get(parent).and_then(|p| p.children.last().copied());
        if !dom.insert(parent, child, None) {
            return false;
        }
        self.notify_child_list(dom, parent, &[child], &[], prev_sibling, None);
        true
    }

    /// Helper: detaches `child` from its parent in `dom` and records the `ChildList` mutation.
    pub fn remove_child(&mut self, dom: &mut Dom, child: NodeId) -> bool {
        let Some(parent) = dom.nodes.get(child).and_then(|n| n.parent) else {
            return false;
        };
        let pos = dom.nodes[parent].children.iter().position(|&c| c == child);
        let prev_sibling = pos
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| dom.nodes[parent].children.get(i).copied());
        let next_sibling = pos.and_then(|i| dom.nodes[parent].children.get(i + 1).copied());
        dom.detach(child);
        self.notify_child_list(dom, parent, &[], &[child], prev_sibling, next_sibling);
        true
    }

    /// Helper: sets an attribute on `target` in `dom` and records the `Attributes` mutation.
    pub fn set_attribute(&mut self, dom: &mut Dom, target: NodeId, name: &str, value: &str) {
        if target >= dom.nodes.len() || !matches!(dom.nodes[target].kind, Kind::Element { .. }) {
            return;
        }
        let old = dom.attr(target, name).map(String::from);
        dom.set_attr(target, name, value);
        self.notify_attribute(dom, target, name, old.as_deref());
    }

    /// Helper: removes an attribute from `target` in `dom` and records the `Attributes` mutation
    /// if the attribute existed.
    pub fn remove_attribute(&mut self, dom: &mut Dom, target: NodeId, name: &str) {
        if target >= dom.nodes.len() {
            return;
        }
        let Some(old) = dom.attr(target, name).map(String::from) else {
            return;
        };
        dom.remove_attr(target, name);
        self.notify_attribute(dom, target, name, Some(old.as_str()));
    }

    /// Helper: replaces a `Kind::Text` node's data and records a `CharacterData` mutation.
    pub fn set_character_data(&mut self, dom: &mut Dom, target: NodeId, new_text: &str) {
        if target >= dom.nodes.len() {
            return;
        }
        let old = match &dom.nodes[target].kind {
            Kind::Text(s) => s.clone(),
            _ => return,
        };
        dom.set_text(target, new_text);
        self.notify_character_data(dom, target, Some(old.as_str()));
    }

    /// Executes the W3C "notify mutation observers" microtask checkpoint:
    /// delivers each observer's batched records in deterministic registration order.
    /// Returns the total number of [`MutationRecord`]s delivered.
    pub fn flush_microtasks(&mut self) -> usize {
        self.microtask_queued = false;
        let mut total_delivered = 0usize;
        for entry in self.observers.values_mut() {
            let records = entry.observer.take_records();
            if !records.is_empty() {
                total_delivered += records.len();
                (entry.callback)(records);
            }
        }
        total_delivered
    }
}

// ===========================================================================
// 2. W3C DomRange & DomSelection
// ===========================================================================

/// Errors returned by [`DomRange`] and [`DomSelection`] boundary operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeError {
    /// Target `NodeId` does not exist in the `Dom`.
    InvalidNode(NodeId),
    /// Offset exceeds the node's length (char count for `Text`, child count for `Element`/`Document`).
    IndexSizeError { node: NodeId, offset: usize, max: usize },
    /// The two ranges or boundary points do not share a common root tree.
    WrongDocumentError,
}

/// Which pair of boundary points to compare in [`DomRange::compare_boundary_points`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryCompare {
    /// Compare `self.start` to `other.start` (`Range.START_TO_START = 0`).
    StartToStart = 0,
    /// Compare `self.start` to `other.end` (`Range.START_TO_END = 1`).
    StartToEnd = 1,
    /// Compare `self.end` to `other.end` (`Range.END_TO_END = 2`).
    EndToEnd = 2,
    /// Compare `self.end` to `other.start` (`Range.END_TO_START = 3`).
    EndToStart = 3,
}

/// A DOM boundary point `(node, offset)`.
///
/// For `Kind::Text`, `offset` is a Unicode scalar (`char`) index in `0..=text.chars().count()`.
/// For `Kind::Element` and `Kind::Document`, `offset` is a child index in `0..=children.len()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundaryPoint {
    pub node: NodeId,
    pub offset: usize,
}

impl BoundaryPoint {
    pub const fn new(node: NodeId, offset: usize) -> Self {
        Self { node, offset }
    }
}

/// Returns the W3C DOM length of `node` (char count for `Text`, child count for containers).
pub fn node_length(dom: &Dom, node: NodeId) -> Option<usize> {
    let n = dom.nodes.get(node)?;
    Some(match &n.kind {
        Kind::Text(s) => s.chars().count(),
        Kind::Element { .. } | Kind::Document => n.children.len(),
    })
}

fn validate_boundary(dom: &Dom, bp: BoundaryPoint) -> Result<(), RangeError> {
    let max = node_length(dom, bp.node).ok_or(RangeError::InvalidNode(bp.node))?;
    if bp.offset > max {
        return Err(RangeError::IndexSizeError {
            node: bp.node,
            offset: bp.offset,
            max,
        });
    }
    Ok(())
}

/// Returns the ancestor chain from root down to `node` (inclusive).
fn root_path(dom: &Dom, mut node: NodeId) -> Vec<NodeId> {
    let mut path = Vec::new();
    while node < dom.nodes.len() {
        path.push(node);
        match dom.nodes[node].parent {
            Some(p) => node = p,
            None => break,
        }
    }
    path.reverse();
    path
}

fn child_index_in_parent(dom: &Dom, parent: NodeId, child: NodeId) -> Option<usize> {
    dom.nodes
        .get(parent)?
        .children
        .iter()
        .position(|&c| c == child)
}

/// Compares two [`BoundaryPoint`]s in W3C DOM §5.2 tree order.
pub fn compare_points(
    dom: &Dom,
    a: BoundaryPoint,
    b: BoundaryPoint,
) -> Result<Ordering, RangeError> {
    validate_boundary(dom, a)?;
    validate_boundary(dom, b)?;

    if a.node == b.node {
        return Ok(a.offset.cmp(&b.offset));
    }

    let path_a = root_path(dom, a.node);
    let path_b = root_path(dom, b.node);
    if path_a.first() != path_b.first() {
        return Err(RangeError::WrongDocumentError);
    }

    // Find the deepest common ancestor along both paths.
    let mut common = 0usize;
    while common + 1 < path_a.len()
        && common + 1 < path_b.len()
        && path_a[common + 1] == path_b[common + 1]
    {
        common += 1;
    }

    // Case 1: `a.node` is a strict ancestor of `b.node`.
    if common + 1 == path_a.len() {
        let child_towards_b = path_b[common + 1];
        let idx = child_index_in_parent(dom, a.node, child_towards_b)
            .ok_or(RangeError::WrongDocumentError)?;
        // Per W3C DOM §5.2: if a.offset <= idx, `a` is BEFORE `b`; else AFTER.
        return Ok(if a.offset <= idx {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }

    // Case 2: `b.node` is a strict ancestor of `a.node`.
    if common + 1 == path_b.len() {
        let child_towards_a = path_a[common + 1];
        let idx = child_index_in_parent(dom, b.node, child_towards_a)
            .ok_or(RangeError::WrongDocumentError)?;
        // Per W3C DOM §5.2: if b.offset <= idx, `b` is BEFORE `a` (so `a` > `b`); else `a` < `b`.
        return Ok(if b.offset <= idx {
            Ordering::Greater
        } else {
            Ordering::Less
        });
    }

    // Case 3: Neither is an ancestor of the other; compare sibling order under LCA.
    let lca = path_a[common];
    let idx_a =
        child_index_in_parent(dom, lca, path_a[common + 1]).ok_or(RangeError::WrongDocumentError)?;
    let idx_b =
        child_index_in_parent(dom, lca, path_b[common + 1]).ok_or(RangeError::WrongDocumentError)?;
    Ok(idx_a.cmp(&idx_b))
}

fn char_to_byte_index(s: &str, char_offset: usize) -> usize {
    if char_offset == 0 {
        return 0;
    }
    s.char_indices()
        .nth(char_offset)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(s.len())
}

/// W3C DOM `Range` representing a contiguous fragment of a [`Dom`] tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomRange {
    pub start_container: NodeId,
    pub start_offset: usize,
    pub end_container: NodeId,
    pub end_offset: usize,
}

impl DomRange {
    /// Creates a new collapsed range positioned at `(container, 0)`.
    pub const fn new(container: NodeId) -> Self {
        Self {
            start_container: container,
            start_offset: 0,
            end_container: container,
            end_offset: 0,
        }
    }

    /// Returns the start [`BoundaryPoint`].
    pub const fn start(&self) -> BoundaryPoint {
        BoundaryPoint::new(self.start_container, self.start_offset)
    }

    /// Returns the end [`BoundaryPoint`].
    pub const fn end(&self) -> BoundaryPoint {
        BoundaryPoint::new(self.end_container, self.end_offset)
    }

    /// Returns `true` when start and end boundary points are identical.
    pub const fn is_collapsed(&self) -> bool {
        self.start_container == self.end_container && self.start_offset == self.end_offset
    }

    /// Sets the start boundary point `(node, offset)`.
    ///
    /// Per W3C DOM §5.5: if the new start is after the current end (or in a different
    /// root tree), the range collapses to the new start.
    pub fn set_start(
        &mut self,
        dom: &Dom,
        node: NodeId,
        offset: usize,
    ) -> Result<(), RangeError> {
        let new_start = BoundaryPoint::new(node, offset);
        validate_boundary(dom, new_start)?;
        self.start_container = node;
        self.start_offset = offset;

        let should_collapse = match compare_points(dom, new_start, self.end()) {
            Ok(Ordering::Greater) | Err(_) => true,
            Ok(Ordering::Less | Ordering::Equal) => false,
        };
        if should_collapse {
            self.end_container = node;
            self.end_offset = offset;
        }
        Ok(())
    }

    /// Sets the end boundary point `(node, offset)`.
    ///
    /// Per W3C DOM §5.5: if the new end is before the current start (or in a different
    /// root tree), the range collapses to the new end.
    pub fn set_end(&mut self, dom: &Dom, node: NodeId, offset: usize) -> Result<(), RangeError> {
        let new_end = BoundaryPoint::new(node, offset);
        validate_boundary(dom, new_end)?;
        self.end_container = node;
        self.end_offset = offset;

        let should_collapse = match compare_points(dom, new_end, self.start()) {
            Ok(Ordering::Less) | Err(_) => true,
            Ok(Ordering::Greater | Ordering::Equal) => false,
        };
        if should_collapse {
            self.start_container = node;
            self.start_offset = offset;
        }
        Ok(())
    }

    /// Collapses the range to one of its boundary points (`true` -> start, `false` -> end).
    pub fn collapse(&mut self, to_start: bool) {
        if to_start {
            self.end_container = self.start_container;
            self.end_offset = self.start_offset;
        } else {
            self.start_container = self.end_container;
            self.start_offset = self.end_offset;
        }
    }

    /// Returns the deepest common inclusive ancestor of `start_container` and `end_container`.
    pub fn common_ancestor_container(&self, dom: &Dom) -> Option<NodeId> {
        if self.start_container >= dom.nodes.len() || self.end_container >= dom.nodes.len() {
            return None;
        }
        let path_a = root_path(dom, self.start_container);
        let path_b = root_path(dom, self.end_container);
        if path_a.first() != path_b.first() {
            return None;
        }
        let mut common = path_a[0];
        for (&a, &b) in path_a.iter().zip(path_b.iter()) {
            if a == b {
                common = a;
            } else {
                break;
            }
        }
        Some(common)
    }

    /// Compares a boundary point of `self` with a boundary point of `source_range`
    /// per W3C DOM `Range.compareBoundaryPoints(how, sourceRange)`.
    pub fn compare_boundary_points(
        &self,
        dom: &Dom,
        how: BoundaryCompare,
        source_range: &DomRange,
    ) -> Result<Ordering, RangeError> {
        let (this_pt, other_pt) = match how {
            BoundaryCompare::StartToStart => (self.start(), source_range.start()),
            BoundaryCompare::StartToEnd => (self.start(), source_range.end()),
            BoundaryCompare::EndToEnd => (self.end(), source_range.end()),
            BoundaryCompare::EndToStart => (self.end(), source_range.start()),
        };
        compare_points(dom, this_pt, other_pt)
    }

    /// Extracts the concatenated plain text covered by this range in document order.
    pub fn extract_text(&self, dom: &Dom) -> String {
        if self.is_collapsed() {
            return String::new();
        }
        let Some(ancestor) = self.common_ancestor_container(dom) else {
            return String::new();
        };

        // Fast path: single text node.
        if self.start_container == self.end_container {
            if let Kind::Text(s) = &dom.nodes[self.start_container].kind {
                let b0 = char_to_byte_index(s, self.start_offset);
                let b1 = char_to_byte_index(s, self.end_offset);
                return String::from(&s[b0..b1]);
            }
        }

        let start = self.start();
        let end = self.end();
        let mut out = String::new();

        for node in dom.descendants(ancestor) {
            let Kind::Text(s) = &dom.nodes[node].kind else {
                continue;
            };
            let len = s.chars().count();
            let node_start = BoundaryPoint::new(node, 0);
            let node_end = BoundaryPoint::new(node, len);

            // Skip text nodes completely before `start` or completely after `end`.
            let Ok(end_vs_start) = compare_points(dom, node_end, start) else {
                continue;
            };
            if end_vs_start != Ordering::Greater && node != self.start_container {
                continue;
            }
            let Ok(start_vs_end) = compare_points(dom, node_start, end) else {
                continue;
            };
            if start_vs_end != Ordering::Less && node != self.end_container {
                continue;
            }

            let c0 = if node == self.start_container {
                self.start_offset.min(len)
            } else {
                0
            };
            let c1 = if node == self.end_container {
                self.end_offset.min(len)
            } else {
                len
            };
            if c0 < c1 {
                let b0 = char_to_byte_index(s, c0);
                let b1 = char_to_byte_index(s, c1);
                out.push_str(&s[b0..b1]);
            }
        }

        out
    }

    /// Removes the contents covered by this range from `dom` and collapses the range
    /// to the deletion point, per W3C DOM `Range.deleteContents()`.
    pub fn delete_contents(&mut self, dom: &mut Dom) -> Result<(), RangeError> {
        validate_boundary(dom, self.start())?;
        validate_boundary(dom, self.end())?;

        if self.is_collapsed() {
            return Ok(());
        }

        // Case 1: Same container.
        if self.start_container == self.end_container {
            let node = self.start_container;
            match &mut dom.nodes[node].kind {
                Kind::Text(s) => {
                    let b0 = char_to_byte_index(s, self.start_offset);
                    let b1 = char_to_byte_index(s, self.end_offset);
                    s.replace_range(b0..b1, "");
                }
                Kind::Element { .. } | Kind::Document => {
                    let to_remove: Vec<NodeId> = dom.nodes[node].children
                        [self.start_offset..self.end_offset]
                        .to_vec();
                    for child in to_remove {
                        dom.detach(child);
                    }
                }
            }
            self.collapse(true);
            return Ok(());
        }

        // Case 2: Multi-node range.
        let ancestor = self
            .common_ancestor_container(dom)
            .ok_or(RangeError::WrongDocumentError)?;
        let start = self.start();
        let end = self.end();

        // Compute the post-deletion collapse point before mutating tree structure.
        let collapse_point = if dom.is_inclusive_ancestor(self.start_container, self.end_container)
        {
            start
        } else {
            // Find the highest ancestor of `start_container` that is a direct child of `ancestor`.
            let path_s = root_path(dom, self.start_container);
            let anc_pos = path_s.iter().position(|&n| n == ancestor).unwrap_or(0);
            if anc_pos + 1 < path_s.len() {
                let branch = path_s[anc_pos + 1];
                let idx = child_index_in_parent(dom, ancestor, branch).unwrap_or(0);
                BoundaryPoint::new(ancestor, idx + 1)
            } else {
                start
            }
        };

        // Identify all nodes strictly/fully contained in the range that should be detached.
        // We collect top-level contained nodes (whose parent is NOT itself fully contained).
        let mut to_detach: Vec<NodeId> = Vec::new();
        collect_fully_contained_nodes(dom, ancestor, start, end, &mut to_detach);

        // Truncate partially selected start text node (keep prefix `0..start_offset`).
        if let Kind::Text(s) = &mut dom.nodes[self.start_container].kind {
            let b0 = char_to_byte_index(s, self.start_offset);
            s.truncate(b0);
        }

        // Truncate partially selected end text node (keep suffix `end_offset..`).
        if let Kind::Text(s) = &mut dom.nodes[self.end_container].kind {
            let b1 = char_to_byte_index(s, self.end_offset);
            s.replace_range(..b1, "");
        }

        // Detach all fully contained subtrees.
        for node in to_detach {
            dom.detach(node);
        }

        // Clamp collapse_point offset to current length of collapse_point.node.
        let max_off = node_length(dom, collapse_point.node).unwrap_or(0);
        self.start_container = collapse_point.node;
        self.start_offset = collapse_point.offset.min(max_off);
        self.collapse(true);
        Ok(())
    }
}

/// Recursively collects the topmost nodes under `container` that are completely
/// contained within `[start, end]`.
fn collect_fully_contained_nodes(
    dom: &Dom,
    container: NodeId,
    start: BoundaryPoint,
    end: BoundaryPoint,
    out: &mut Vec<NodeId>,
) {
    let children = dom.nodes[container].children.clone();
    for (idx, child) in children.into_iter().enumerate() {
        let before_child = BoundaryPoint::new(container, idx);
        let after_child = BoundaryPoint::new(container, idx + 1);

        let Ok(start_cmp) = compare_points(dom, before_child, start) else {
            continue;
        };
        let Ok(end_cmp) = compare_points(dom, after_child, end) else {
            continue;
        };

        let starts_at_or_after = start_cmp != Ordering::Less;
        let ends_at_or_before = end_cmp != Ordering::Greater;

        // If `child` is completely within `[start, end]` and is neither boundary container itself,
        // detach it as a unit.
        if starts_at_or_after
            && ends_at_or_before
            && child != start.node
            && child != end.node
            && !dom.is_inclusive_ancestor(child, start.node)
            && !dom.is_inclusive_ancestor(child, end.node)
        {
            out.push(child);
            continue;
        }

        // Otherwise, if `child` overlaps the range, recurse into its children.
        let overlaps = matches!(compare_points(dom, after_child, start), Ok(Ordering::Greater))
            && matches!(compare_points(dom, before_child, end), Ok(Ordering::Less));
        if overlaps {
            collect_fully_contained_nodes(dom, child, start, end, out);
        }
    }
}

/// W3C `Selection` managing user/script text selection with direction-aware
/// `anchor` / `focus` endpoints and normalized forward [`DomRange`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DomSelection {
    pub anchor: Option<BoundaryPoint>,
    pub focus: Option<BoundaryPoint>,
    ranges: Vec<DomRange>,
}

impl DomSelection {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of ranges currently in the selection.
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Returns the range at `index`, if present.
    pub fn get_range_at(&self, index: usize) -> Option<&DomRange> {
        self.ranges.get(index)
    }

    /// Returns `true` if there is no selection or the active range is collapsed.
    pub fn is_collapsed(&self) -> bool {
        match self.ranges.first() {
            Some(r) => r.is_collapsed(),
            None => true,
        }
    }

    /// Returns `true` if `anchor` is strictly after `focus` in document order.
    pub fn is_backward(&self, dom: &Dom) -> bool {
        match (self.anchor, self.focus) {
            (Some(a), Some(f)) => matches!(compare_points(dom, a, f), Ok(Ordering::Greater)),
            _ => false,
        }
    }

    /// Sets the selection from `(anchor_node, anchor_offset)` to `(focus_node, focus_offset)`,
    /// automatically normalizing multi-node backward selections into a forward [`DomRange`].
    pub fn set_base_and_extent(
        &mut self,
        dom: &Dom,
        anchor_node: NodeId,
        anchor_offset: usize,
        focus_node: NodeId,
        focus_offset: usize,
    ) -> Result<(), RangeError> {
        let anchor = BoundaryPoint::new(anchor_node, anchor_offset);
        let focus = BoundaryPoint::new(focus_node, focus_offset);
        let ord = compare_points(dom, anchor, focus)?;

        let (start, end) = match ord {
            Ordering::Less | Ordering::Equal => (anchor, focus),
            Ordering::Greater => (focus, anchor),
        };

        let mut range = DomRange::new(start.node);
        range.set_start(dom, start.node, start.offset)?;
        range.set_end(dom, end.node, end.offset)?;

        self.anchor = Some(anchor);
        self.focus = Some(focus);
        self.ranges.clear();
        self.ranges.push(range);
        Ok(())
    }

    /// Adds a [`DomRange`] to the selection, setting `anchor`/`focus` if it is the first range.
    pub fn add_range(&mut self, dom: &Dom, range: DomRange) -> Result<(), RangeError> {
        validate_boundary(dom, range.start())?;
        validate_boundary(dom, range.end())?;
        if self.ranges.is_empty() {
            self.anchor = Some(range.start());
            self.focus = Some(range.end());
        }
        self.ranges.push(range);
        Ok(())
    }

    /// Collapses the selection to a single caret position `(node, offset)`.
    pub fn collapse(&mut self, dom: &Dom, node: NodeId, offset: usize) -> Result<(), RangeError> {
        self.set_base_and_extent(dom, node, offset, node, offset)
    }

    /// Moves `focus` to `(node, offset)` while keeping `anchor` fixed, re-normalizing the range.
    pub fn extend(&mut self, dom: &Dom, node: NodeId, offset: usize) -> Result<(), RangeError> {
        let anchor = self
            .anchor
            .unwrap_or_else(|| BoundaryPoint::new(node, offset));
        self.set_base_and_extent(dom, anchor.node, anchor.offset, node, offset)
    }

    /// Clears all ranges and resets `anchor` / `focus`.
    pub fn remove_all_ranges(&mut self) {
        self.ranges.clear();
        self.anchor = None;
        self.focus = None;
    }

    /// Extracts the concatenated text across all ranges in the selection.
    pub fn selected_text(&self, dom: &Dom) -> String {
        let mut out = String::new();
        for range in &self.ranges {
            out.push_str(&range.extract_text(dom));
        }
        out
    }

    /// Deletes the contents of the active selection range from `dom` and collapses the selection.
    pub fn delete_from_document(&mut self, dom: &mut Dom) -> Result<(), RangeError> {
        if let Some(range) = self.ranges.first_mut() {
            range.delete_contents(dom)?;
            let bp = range.start();
            self.anchor = Some(bp);
            self.focus = Some(bp);
        }
        Ok(())
    }
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Rc;
    use alloc::vec;
    use core::cell::RefCell;

    fn elem(tag: &str, attrs: &[(&str, &str)]) -> Kind {
        Kind::Element {
            tag: String::from(tag),
            attrs: attrs
                .iter()
                .map(|(k, v)| (String::from(*k), String::from(*v)))
                .collect(),
        }
    }

    #[test]
    fn mutation_observer_batches_subtree_filter_and_old_value_on_microtask_flush() {
        let mut dom = Dom::new();
        let root_div = dom.add(Dom::ROOT, elem("div", &[("id", "app")]));
        let child_span = dom.add(root_div, elem("span", &[("class", "idle"), ("data-x", "1")]));
        let text = dom.add(child_span, Kind::Text(String::from("hello")));

        let delivered: Rc<RefCell<Vec<Vec<MutationRecord>>>> = Rc::new(RefCell::new(Vec::new()));
        let mut hub = MutationObserverHub::new();

        let d_clone = Rc::clone(&delivered);
        let obs_id = hub.register(move |records| {
            d_clone.borrow_mut().push(records);
        });

        // Observe subtree for `class` attribute (with old value), childList, and characterData.
        hub.observe(
            obs_id,
            root_div,
            MutationObserverInit::new()
                .with_child_list(true)
                .with_subtree(true)
                .with_attribute_filter(["class"])
                .with_attribute_old_value(true)
                .with_character_data_old_value(true),
        )
        .unwrap();

        // 1. Filtered-out attribute (`data-x`) should NOT produce a record.
        hub.set_attribute(&mut dom, child_span, "data-x", "2");
        // 2. Observed attribute (`class`) SHOULD produce a record with old_value = Some("idle").
        hub.set_attribute(&mut dom, child_span, "class", "active");
        // 3. CharacterData change in subtree SHOULD produce a record with old_value = Some("hello").
        hub.set_character_data(&mut dom, text, "world");
        // 4. ChildList insertion in subtree SHOULD produce a record with previous_sibling.
        let badge = dom.create(elem("em", &[]));
        assert!(hub.append_child(&mut dom, child_span, badge));

        // Nothing delivered yet until microtask checkpoint!
        assert!(delivered.borrow().is_empty());
        assert!(hub.is_microtask_queued());

        let count = hub.flush_microtasks();
        assert_eq!(count, 3);
        assert!(!hub.is_microtask_queued());

        let batches = delivered.borrow();
        assert_eq!(batches.len(), 1);
        let recs = &batches[0];
        assert_eq!(recs.len(), 3);

        assert_eq!(recs[0].mutation_type, MutationType::Attributes);
        assert_eq!(recs[0].target, child_span);
        assert_eq!(recs[0].attribute_name.as_deref(), Some("class"));
        assert_eq!(recs[0].old_value.as_deref(), Some("idle"));

        assert_eq!(recs[1].mutation_type, MutationType::CharacterData);
        assert_eq!(recs[1].target, text);
        assert_eq!(recs[1].old_value.as_deref(), Some("hello"));

        assert_eq!(recs[2].mutation_type, MutationType::ChildList);
        assert_eq!(recs[2].target, child_span);
        assert_eq!(recs[2].added_nodes, vec![badge]);
        assert_eq!(recs[2].previous_sibling, Some(text));
        assert_eq!(recs[2].next_sibling, None);
    }

    #[test]
    fn mutation_observer_take_records_disconnect_and_deterministic_order() {
        let mut dom = Dom::new();
        let container = dom.add(Dom::ROOT, elem("section", &[]));

        let order: Rc<RefCell<Vec<(&'static str, usize)>>> = Rc::new(RefCell::new(Vec::new()));
        let mut hub = MutationObserverHub::new();

        let o1 = Rc::clone(&order);
        let id1 = hub.register(move |recs| o1.borrow_mut().push(("first", recs.len())));
        let o2 = Rc::clone(&order);
        let id2 = hub.register(move |recs| o2.borrow_mut().push(("second", recs.len())));
        let o3 = Rc::clone(&order);
        let id3 = hub.register(move |recs| o3.borrow_mut().push(("third", recs.len())));

        let init = MutationObserverInit::new().with_attributes(true);
        hub.observe(id1, container, init.clone()).unwrap();
        hub.observe(id2, container, init.clone()).unwrap();
        hub.observe(id3, container, init).unwrap();

        hub.set_attribute(&mut dom, container, "role", "main");
        hub.set_attribute(&mut dom, container, "aria-live", "polite");

        // `take_records()` on id2 drains its queue synchronously so microtask won't call it.
        let taken = hub.take_records(id2);
        assert_eq!(taken.len(), 2);
        assert!(hub.take_records(id2).is_empty());

        // `disconnect()` on id3 drops its pending records and stops future notifications.
        assert!(hub.disconnect(id3));

        // Microtask flush delivers only to `id1` in deterministic order.
        let delivered = hub.flush_microtasks();
        assert_eq!(delivered, 2);
        assert_eq!(*order.borrow(), vec![("first", 2)]);

        // Invalid options rejected per W3C DOM §4.3.2.
        assert_eq!(
            hub.observe(id1, container, MutationObserverInit::new()),
            Err(MutationObserverError::InvalidOptions)
        );
    }

    #[test]
    fn dom_range_boundary_comparison_extract_and_delete_multi_node() {
        let mut dom = Dom::new();
        let p = dom.add(Dom::ROOT, elem("p", &[]));
        let t1 = dom.add(p, Kind::Text(String::from("Hello ")));
        let strong = dom.add(p, elem("strong", &[]));
        let t2 = dom.add(strong, Kind::Text(String::from("brave")));
        let t3 = dom.add(p, Kind::Text(String::from(" new world!")));

        let mut r1 = DomRange::new(p);
        r1.set_start(&dom, t1, 3).unwrap(); // "lo "
        r1.set_end(&dom, t3, 4).unwrap(); // " new"

        assert!(!r1.is_collapsed());
        assert_eq!(r1.common_ancestor_container(&dom), Some(p));
        assert_eq!(r1.extract_text(&dom), "lo brave new");

        // Compare boundary points with a range inside `strong`.
        let mut r2 = DomRange::new(strong);
        r2.set_start(&dom, t2, 0).unwrap();
        r2.set_end(&dom, t2, 5).unwrap();
        assert_eq!(
            r1.compare_boundary_points(&dom, BoundaryCompare::StartToStart, &r2)
                .unwrap(),
            Ordering::Less
        );
        assert_eq!(
            r1.compare_boundary_points(&dom, BoundaryCompare::EndToEnd, &r2)
                .unwrap(),
            Ordering::Greater
        );

        // Delete contents: "lo ", <strong>brave</strong>, and " new" are removed.
        r1.delete_contents(&mut dom).unwrap();
        assert!(r1.is_collapsed());
        assert_eq!(dom.text_content(p), "Hel world!");
        // `strong` was fully contained and should be detached from `p`.
        assert!(!dom.nodes[p].children.contains(&strong));
    }

    #[test]
    fn dom_selection_normalizes_backward_multi_node_selection_and_deletes() {
        let mut dom = Dom::new();
        let div = dom.add(Dom::ROOT, elem("div", &[]));
        let a = dom.add(div, Kind::Text(String::from("Alpha ")));
        let b = dom.add(div, Kind::Text(String::from("Beta ")));
        let c = dom.add(div, Kind::Text(String::from("Gamma")));

        let mut sel = DomSelection::new();
        // Backward selection: anchor in `c` at 3 ("Gam"), focus in `a` at 2 ("pha ").
        sel.set_base_and_extent(&dom, c, 3, a, 2).unwrap();
        assert!(sel.is_backward(&dom));
        assert!(!sel.is_collapsed());
        assert_eq!(sel.range_count(), 1);

        let range = sel.get_range_at(0).unwrap();
        assert_eq!(range.start(), BoundaryPoint::new(a, 2));
        assert_eq!(range.end(), BoundaryPoint::new(c, 3));
        assert_eq!(sel.selected_text(&dom), "pha Beta Gam");

        // Extend forward to end of `c`.
        sel.extend(&dom, c, 5).unwrap();
        assert!(!sel.is_backward(&dom));
        assert_eq!(sel.selected_text(&dom), "ma");

        // Re-select backward across all three text nodes and delete from document.
        sel.set_base_and_extent(&dom, c, 3, a, 2).unwrap();
        sel.delete_from_document(&mut dom).unwrap();
        assert!(sel.is_collapsed());
        assert_eq!(dom.text_content(div), "Alma");
        assert!(!dom.nodes[div].children.contains(&b));
    }

    #[test]
    fn mutation_observer_deduplicates_ancestor_and_descendant_and_range_utf8_edge_cases() {
        let mut dom = Dom::new();
        let parent = dom.add(Dom::ROOT, elem("div", &[]));
        let child = dom.add(parent, elem("p", &[("data-k", "old")]));
        let utf8_text = dom.add(child, Kind::Text(String::from("café🦀ok")));

        // Single observer watches both `parent` (subtree, no oldValue) and `child` (with oldValue).
        let mut obs = MutationObserver::new();
        obs.observe(
            parent,
            MutationObserverInit::new()
                .with_attributes(true)
                .with_subtree(true),
        )
        .unwrap();
        obs.observe(
            child,
            MutationObserverInit::new().with_attribute_old_value(true),
        )
        .unwrap();

        assert!(obs.queue_attribute(&dom, child, "data-k", Some("old")));
        let recs = obs.take_records();
        // Must emit exactly ONE record (not two), preserving old_value = Some("old").
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].old_value.as_deref(), Some("old"));

        // UTF-8 char-indexed DomRange extraction & deletion.
        let mut range = DomRange::new(utf8_text);
        range.set_start(&dom, utf8_text, 3).unwrap(); // 'é'
        range.set_end(&dom, utf8_text, 5).unwrap(); // after '🦀'
        assert_eq!(range.extract_text(&dom), "é🦀");
        range.delete_contents(&mut dom).unwrap();
        assert_eq!(dom.text_content(utf8_text), "cafok");

        // Setting start after end collapses to start; out-of-bounds returns IndexSizeError.
        range.set_start(&dom, utf8_text, 4).unwrap();
        assert!(range.is_collapsed());
        assert_eq!(range.end(), BoundaryPoint::new(utf8_text, 4));
        assert!(matches!(
            range.set_end(&dom, utf8_text, 99),
            Err(RangeError::IndexSizeError { .. })
        ));
    }
}
