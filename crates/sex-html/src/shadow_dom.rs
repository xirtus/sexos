// SPDX-License-Identifier: GPL-3.0-only
//! Shadow DOM v1, Slot Distribution, CSS Scoping, and Custom Elements Registry.
//!
//! Implements the W3C / WHATWG Shadow DOM v1 and Custom Elements specifications
//! for `#![no_std]` + `alloc` environments:
//! - [`ShadowDom`] & [`ShadowRoot`] (`Open` / `Closed` encapsulation, host validation)
//! - [`SlotAssignment`] (named `<slot name="...">`, default `<slot>`, fallback content,
//!   nested slot flattening, and manual slot assignment)
//! - [`flatten_composed_tree`] & [`flatten_composed_tree_detailed`] (composed render tree)
//! - CSS style-scope encapsulation (`:host`, `:host(...)`, `:host-context(...)`, `::slotted(...)`)
//! - [`CustomElementsRegistry`] & [`CustomElementDef`] (name validation, upgrade & lifecycle
//!   reaction queues: `Upgrade`, `Connected`, `Disconnected`, `AttributeChanged`, `Adopted`)

use crate::dom::{Dom, Kind, NodeId};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Shadow DOM v1
// ---------------------------------------------------------------------------

/// Encapsulation mode of a [`ShadowRoot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowRootMode {
    /// Accessible to external scripts via `element.shadowRoot` and `event.composedPath()`.
    Open,
    /// Hidden from external scripts (`element.shadowRoot` returns `None`).
    Closed,
}

/// How light-DOM children are assigned to `<slot>` elements inside a shadow tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotAssignmentMode {
    /// Automatic assignment by matching `slot="..."` attributes to `<slot name="...">`.
    Named,
    /// Manual assignment via `slot.assign(...)`.
    Manual,
}

/// Options for [`ShadowDom::attach_shadow_with_options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowRootInit {
    pub mode: ShadowRootMode,
    pub delegates_focus: bool,
    pub slot_assignment: SlotAssignmentMode,
}

impl ShadowRootInit {
    pub const fn open() -> Self {
        Self {
            mode: ShadowRootMode::Open,
            delegates_focus: false,
            slot_assignment: SlotAssignmentMode::Named,
        }
    }

    pub const fn closed() -> Self {
        Self {
            mode: ShadowRootMode::Closed,
            delegates_focus: false,
            slot_assignment: SlotAssignmentMode::Named,
        }
    }
}

/// Error returned when attaching a shadow root fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShadowError {
    /// Target node does not exist or is not an element.
    NotAnElement(NodeId),
    /// Element tag is not permitted to host a shadow root per WHATWG DOM.
    InvalidHost(String),
    /// Element already has an attached shadow root.
    AlreadyHasShadowRoot(NodeId),
    /// Custom element disabled shadow root attachment via `disabledFeatures = ["shadow"]`.
    ShadowDisabled(String),
}

/// A shadow root attached to a host element in a [`Dom`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowRoot {
    /// The light-DOM host element to which this shadow root is attached.
    pub host: NodeId,
    /// The detached root node inside [`Dom`] that holds the shadow tree's children.
    pub root_node: NodeId,
    /// Open or Closed encapsulation mode.
    pub mode: ShadowRootMode,
    /// Whether focus is delegated to the first focusable element inside the shadow tree.
    pub delegates_focus: bool,
    /// Named (automatic) or Manual slot assignment mode.
    pub slot_assignment: SlotAssignmentMode,
    /// Adopted CSS stylesheets scoped exclusively to this shadow root.
    pub adopted_stylesheets: Vec<String>,
}

/// Built-in HTML elements permitted to host a shadow root per WHATWG DOM §4.9.
const BUILTIN_SHADOW_HOSTS: &[&str] = &[
    "article",
    "aside",
    "blockquote",
    "body",
    "div",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "main",
    "nav",
    "p",
    "section",
    "span",
];

/// Returns `true` if `tag` is permitted to host a shadow root: either a valid
/// autonomous custom element name (contains `-`) or one of the WHATWG built-in
/// shadow-hostable HTML tags.
pub fn is_valid_shadow_host_tag(tag: &str) -> bool {
    is_valid_custom_element_name(tag) || BUILTIN_SHADOW_HOSTS.contains(&tag)
}

/// Registry of all [`ShadowRoot`]s attached to elements in a [`Dom`].
#[derive(Clone, Debug, Default)]
pub struct ShadowDom {
    /// Map from host `NodeId` to its attached [`ShadowRoot`].
    by_host: BTreeMap<NodeId, ShadowRoot>,
    /// Reverse map from shadow `root_node` `NodeId` to host `NodeId`.
    by_root: BTreeMap<NodeId, NodeId>,
    /// Manual slot assignments: `slot_node -> Vec<light_child_node>`.
    manual_slots: BTreeMap<NodeId, Vec<NodeId>>,
}

impl ShadowDom {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches a new [`ShadowRoot`] with `mode` to `host`, creating a detached
    /// `<sx-shadow>` container node in `dom` to hold shadow children.
    pub fn attach_shadow(
        &mut self,
        dom: &mut Dom,
        host: NodeId,
        mode: ShadowRootMode,
    ) -> Result<&ShadowRoot, ShadowError> {
        let init = match mode {
            ShadowRootMode::Open => ShadowRootInit::open(),
            ShadowRootMode::Closed => ShadowRootInit::closed(),
        };
        self.attach_shadow_with_options(dom, host, init, None)
    }

    /// Attaches a new [`ShadowRoot`] with full [`ShadowRootInit`] options,
    /// optionally checking `registry` for `disabled_features: ["shadow"]`.
    pub fn attach_shadow_with_options(
        &mut self,
        dom: &mut Dom,
        host: NodeId,
        init: ShadowRootInit,
        registry: Option<&CustomElementsRegistry>,
    ) -> Result<&ShadowRoot, ShadowError> {
        if host >= dom.nodes.len() {
            return Err(ShadowError::NotAnElement(host));
        }
        let tag = match dom.tag(host) {
            Some(t) => String::from(t),
            None => return Err(ShadowError::NotAnElement(host)),
        };
        if !is_valid_shadow_host_tag(&tag) {
            return Err(ShadowError::InvalidHost(tag));
        }
        if self.by_host.contains_key(&host) {
            return Err(ShadowError::AlreadyHasShadowRoot(host));
        }
        if let Some(reg) = registry {
            if let Some(def) = reg.get(&tag) {
                if def.disabled_features.iter().any(|f| f == "shadow") {
                    return Err(ShadowError::ShadowDisabled(tag));
                }
            }
        }

        let root_node = dom.create(Kind::Element {
            tag: String::from("sx-shadow"),
            attrs: Vec::new(),
        });

        let sr = ShadowRoot {
            host,
            root_node,
            mode: init.mode,
            delegates_focus: init.delegates_focus,
            slot_assignment: init.slot_assignment,
            adopted_stylesheets: Vec::new(),
        };
        self.by_root.insert(root_node, host);
        self.by_host.insert(host, sr);
        Ok(self.by_host.get(&host).unwrap())
    }

    /// Public `element.shadowRoot` getter: returns `Some` ONLY for [`ShadowRootMode::Open`],
    /// and `None` for [`ShadowRootMode::Closed`] or non-hosts.
    pub fn public_shadow_root(&self, host: NodeId) -> Option<&ShadowRoot> {
        self.by_host
            .get(&host)
            .filter(|sr| sr.mode == ShadowRootMode::Open)
    }

    /// Internal engine accessor: returns the [`ShadowRoot`] regardless of Open/Closed mode.
    pub fn internal_shadow_root(&self, host: NodeId) -> Option<&ShadowRoot> {
        self.by_host.get(&host)
    }

    /// Mutable internal engine accessor for modifying adopted stylesheets, etc.
    pub fn internal_shadow_root_mut(&mut self, host: NodeId) -> Option<&mut ShadowRoot> {
        self.by_host.get_mut(&host)
    }

    /// Given a shadow root's `root_node`, returns its host element `NodeId`.
    pub fn host_of_shadow_root(&self, root_node: NodeId) -> Option<NodeId> {
        self.by_root.get(&root_node).copied()
    }

    /// Returns the [`ShadowRoot`] whose `root_node` equals `node`.
    pub fn shadow_root_by_root_node(&self, root_node: NodeId) -> Option<&ShadowRoot> {
        let host = self.by_root.get(&root_node)?;
        self.by_host.get(host)
    }

    /// Returns `true` if `node` is a shadow root container node.
    pub fn is_shadow_root(&self, node: NodeId) -> bool {
        self.by_root.contains_key(&node)
    }

    /// Returns the [`ShadowRoot`] that directly contains `node` (by walking up
    /// `dom` parents), or `None` if `node` is in the light document tree.
    pub fn shadow_root_of_node(&self, dom: &Dom, mut node: NodeId) -> Option<&ShadowRoot> {
        loop {
            if let Some(host) = self.by_root.get(&node) {
                return self.by_host.get(host);
            }
            match dom.nodes.get(node).and_then(|n| n.parent) {
                Some(p) => node = p,
                None => return None,
            }
        }
    }

    /// Returns the root of the tree containing `node`: either the enclosing
    /// shadow root's `root_node` or `Dom::ROOT` for the light document tree.
    pub fn tree_root(&self, dom: &Dom, node: NodeId) -> NodeId {
        self.shadow_root_of_node(dom, node)
            .map(|sr| sr.root_node)
            .unwrap_or(Dom::ROOT)
    }

    /// Returns `true` if `root_a` is a shadow-including inclusive ancestor of `node_b`.
    ///
    /// That is, `node_b` is inside `root_a`'s tree, or inside a nested shadow tree
    /// whose host is a shadow-including descendant of `root_a`.
    pub fn is_shadow_including_ancestor(
        &self,
        dom: &Dom,
        ancestor_root: NodeId,
        mut node: NodeId,
    ) -> bool {
        loop {
            let r = self.tree_root(dom, node);
            if r == ancestor_root {
                return true;
            }
            if let Some(host) = self.by_root.get(&r) {
                node = *host;
            } else {
                return false;
            }
        }
    }

    /// Manually assigns `nodes` to `slot_node` (used when the owning shadow root
    /// has [`SlotAssignmentMode::Manual`]).
    pub fn assign_manual_slot(&mut self, slot_node: NodeId, nodes: Vec<NodeId>) {
        self.manual_slots.insert(slot_node, nodes);
    }

    /// Computes the [`SlotAssignment`] for the shadow root attached to `host`.
    pub fn compute_slot_assignment(&self, dom: &Dom, host: NodeId) -> Option<SlotAssignment> {
        let sr = self.by_host.get(&host)?;
        Some(SlotAssignment::compute(dom, sr, &self.manual_slots))
    }

    /// Returns the `<slot>` assigned to a light-DOM `node` (internal engine view,
    /// works for both Open and Closed shadow roots).
    pub fn assigned_slot_internal(&self, dom: &Dom, node: NodeId) -> Option<NodeId> {
        let parent = dom.nodes.get(node)?.parent?;
        let assignment = self.compute_slot_assignment(dom, parent)?;
        assignment.slot_for_node(node)
    }

    /// Public `node.assignedSlot` getter: returns `None` if the parent host's
    /// shadow root is [`ShadowRootMode::Closed`].
    pub fn assigned_slot_public(&self, dom: &Dom, node: NodeId) -> Option<NodeId> {
        let parent = dom.nodes.get(node)?.parent?;
        let sr = self.by_host.get(&parent)?;
        if sr.mode == ShadowRootMode::Closed {
            return None;
        }
        let assignment = SlotAssignment::compute(dom, sr, &self.manual_slots);
        assignment.slot_for_node(node)
    }
}

// ---------------------------------------------------------------------------
// Slot Distribution
// ---------------------------------------------------------------------------

/// Computed mapping between `<slot>` elements in a shadow tree and the host's
/// light-DOM children.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotAssignment {
    /// Ordered list of all `<slot>` nodes found in the shadow tree (tree order).
    pub slots: Vec<NodeId>,
    /// Assigned light-DOM children for each `<slot>` node.
    pub assigned_by_slot: BTreeMap<NodeId, Vec<NodeId>>,
    /// Reverse lookup: light-DOM child `NodeId` -> assigned `<slot>` `NodeId`.
    pub slot_by_node: BTreeMap<NodeId, NodeId>,
}

impl SlotAssignment {
    /// Computes slot distribution for `sr` against `dom`.
    pub fn compute(
        dom: &Dom,
        sr: &ShadowRoot,
        manual_slots: &BTreeMap<NodeId, Vec<NodeId>>,
    ) -> Self {
        let mut slots = Vec::new();
        collect_slots_in_shadow_tree(dom, sr.root_node, &mut slots);

        let mut assigned_by_slot: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
        for &slot_id in &slots {
            assigned_by_slot.insert(slot_id, Vec::new());
        }
        let mut slot_by_node: BTreeMap<NodeId, NodeId> = BTreeMap::new();

        match sr.slot_assignment {
            SlotAssignmentMode::Named => {
                // First `<slot>` in tree order wins for each slot name.
                let mut first_slot_by_name: BTreeMap<String, NodeId> = BTreeMap::new();
                for &slot_id in &slots {
                    let name = dom.attr(slot_id, "name").unwrap_or("");
                    first_slot_by_name
                        .entry(String::from(name))
                        .or_insert(slot_id);
                }

                // Distribute direct light-DOM children of `sr.host`.
                if let Some(host_node) = dom.nodes.get(sr.host) {
                    for &child in &host_node.children {
                        let slot_name = match &dom.nodes[child].kind {
                            Kind::Element { .. } => dom.attr(child, "slot").unwrap_or(""),
                            Kind::Text(_) => "",
                            Kind::Document => continue,
                        };
                        if let Some(&slot_id) = first_slot_by_name.get(slot_name) {
                            assigned_by_slot.entry(slot_id).or_default().push(child);
                            slot_by_node.insert(child, slot_id);
                        }
                    }
                }
            }
            SlotAssignmentMode::Manual => {
                let host_children: BTreeSet<NodeId> = dom
                    .nodes
                    .get(sr.host)
                    .map(|n| n.children.iter().copied().collect())
                    .unwrap_or_default();
                let mut already_assigned: BTreeSet<NodeId> = BTreeSet::new();

                for &slot_id in &slots {
                    if let Some(requested) = manual_slots.get(&slot_id) {
                        for &child in requested {
                            if host_children.contains(&child) && already_assigned.insert(child) {
                                assigned_by_slot.entry(slot_id).or_default().push(child);
                                slot_by_node.insert(child, slot_id);
                            }
                        }
                    }
                }
            }
        }

        Self {
            slots,
            assigned_by_slot,
            slot_by_node,
        }
    }

    /// Direct light-DOM nodes assigned to `slot_id` (empty if fallback should be used).
    pub fn assigned_nodes(&self, slot_id: NodeId) -> &[NodeId] {
        self.assigned_by_slot
            .get(&slot_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// The `<slot>` node to which `light_node` is assigned, if any.
    pub fn slot_for_node(&self, light_node: NodeId) -> Option<NodeId> {
        self.slot_by_node.get(&light_node).copied()
    }

    /// Effective children rendered for `slot_id`: its assigned light-DOM nodes
    /// if non-empty, otherwise its fallback children inside the shadow tree.
    pub fn effective_children(&self, dom: &Dom, slot_id: NodeId) -> Vec<NodeId> {
        let assigned = self.assigned_nodes(slot_id);
        if !assigned.is_empty() {
            assigned.to_vec()
        } else {
            dom.nodes
                .get(slot_id)
                .map(|n| n.children.clone())
                .unwrap_or_default()
        }
    }
}

/// Collects all `<slot>` elements inside a single shadow tree in document order.
fn collect_slots_in_shadow_tree(dom: &Dom, node: NodeId, out: &mut Vec<NodeId>) {
    let Some(n) = dom.nodes.get(node) else {
        return;
    };
    for &child in &n.children {
        if dom.tag(child) == Some("slot") {
            out.push(child);
        }
        // Always traverse children (including nested fallback slots inside a slot).
        collect_slots_in_shadow_tree(dom, child, out);
    }
}

// ---------------------------------------------------------------------------
// Composed Render Tree Flattening
// ---------------------------------------------------------------------------

/// One entry in the flattened composed render tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposedNode {
    /// The `NodeId` in [`Dom`].
    pub node_id: NodeId,
    /// Nesting depth in the composed tree (`0` for top-level children of `root`).
    pub depth: usize,
    /// The tree root (`Dom::ROOT` or a shadow `root_node`) that owns this node.
    pub scope_root: NodeId,
    /// If this node was projected through a `<slot>`, that `<slot>`'s `NodeId`.
    pub via_slot: Option<NodeId>,
}

/// Flattens the composed render tree starting at `root` into a linear render order
/// of `NodeId`s, replacing shadow hosts' light subtrees with their shadow trees
/// and substituting `<slot>` elements with assigned light-DOM nodes (or fallback
/// content when unassigned).
pub fn flatten_composed_tree(dom: &Dom, shadows: &ShadowDom, root: NodeId) -> Vec<NodeId> {
    flatten_composed_tree_detailed(dom, shadows, root)
        .into_iter()
        .map(|entry| entry.node_id)
        .collect()
}

/// Like [`flatten_composed_tree`], but retains depth, owning style-scope root,
/// and slot projection metadata for each rendered node.
pub fn flatten_composed_tree_detailed(
    dom: &Dom,
    shadows: &ShadowDom,
    root: NodeId,
) -> Vec<ComposedNode> {
    let mut out = Vec::new();
    let mut slot_cache: BTreeMap<NodeId, SlotAssignment> = BTreeMap::new();
    if root >= dom.nodes.len() {
        return out;
    }
    if matches!(dom.nodes[root].kind, Kind::Document) || shadows.is_shadow_root(root) {
        let children = dom.nodes[root].children.clone();
        for child in children {
            flatten_node(dom, shadows, child, 0, None, &mut slot_cache, &mut out);
        }
    } else {
        flatten_node(dom, shadows, root, 0, None, &mut slot_cache, &mut out);
    }
    out
}

fn flatten_node(
    dom: &Dom,
    shadows: &ShadowDom,
    node: NodeId,
    depth: usize,
    via_slot: Option<NodeId>,
    slot_cache: &mut BTreeMap<NodeId, SlotAssignment>,
    out: &mut Vec<ComposedNode>,
) {
    if node >= dom.nodes.len() {
        return;
    }

    // `<slot>` elements are distribution points (display: contents) and are
    // replaced by their assigned light-DOM nodes or fallback content.
    if dom.tag(node) == Some("slot") {
        if let Some(sr) = shadows.shadow_root_of_node(dom, node) {
            let host = sr.host;
            let effective = {
                let assignment = slot_cache
                    .entry(host)
                    .or_insert_with(|| SlotAssignment::compute(dom, sr, &shadows.manual_slots));
                let assigned = assignment.assigned_nodes(node);
                if !assigned.is_empty() {
                    (assigned.to_vec(), true)
                } else {
                    (dom.nodes[node].children.clone(), false)
                }
            };
            let (children, is_assigned) = effective;
            let slot_marker = if is_assigned { Some(node) } else { via_slot };
            for child in children {
                flatten_node(dom, shadows, child, depth, slot_marker, slot_cache, out);
            }
            return;
        }
    }

    // Emit the node itself.
    let scope_root = shadows.tree_root(dom, node);
    out.push(ComposedNode {
        node_id: node,
        depth,
        scope_root,
        via_slot,
    });

    // If this node is a shadow host, traverse its shadow tree instead of its
    // light-DOM children (light-DOM children are only rendered if slotted).
    if let Some(sr) = shadows.internal_shadow_root(node) {
        let shadow_children = dom.nodes[sr.root_node].children.clone();
        for child in shadow_children {
            flatten_node(dom, shadows, child, depth + 1, None, slot_cache, out);
        }
        return;
    }

    // Normal element: traverse its DOM children.
    let children = dom.nodes[node].children.clone();
    for child in children {
        flatten_node(dom, shadows, child, depth + 1, None, slot_cache, out);
    }
}

// ---------------------------------------------------------------------------
// CSS Style-Scope Encapsulation
// ---------------------------------------------------------------------------

/// CSS Scoping selector category relative to a shadow boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopingSelector {
    /// Ordinary selector (e.g. `.btn`, `div > p`): scoped strictly to its own tree.
    Normal(String),
    /// `:host` or `:host(<compound>)`: matches only the owning shadow root's host.
    Host(Option<String>),
    /// `:host-context(<compound>)`: matches the owning shadow root's host if an
    /// ancestor (including the host) matches the inner selector.
    HostContext(String),
    /// `::slotted(<compound>)`: matches top-level light-DOM elements assigned to
    /// a `<slot>` owned by the shadow root.
    Slotted(String),
}

/// Parses a CSS selector string to classify shadow-boundary scoping pseudo-classes
/// (`:host`, `:host(...)`, `:host-context(...)`, `::slotted(...)`).
pub fn parse_scoping_selector(selector: &str) -> ScopingSelector {
    let trimmed = selector.trim();
    if trimmed == ":host" {
        return ScopingSelector::Host(None);
    }
    if let Some(rest) = trimmed.strip_prefix(":host(") {
        if let Some(inner) = rest.strip_suffix(')') {
            return ScopingSelector::Host(Some(String::from(inner.trim())));
        }
    }
    if let Some(rest) = trimmed.strip_prefix(":host-context(") {
        if let Some(inner) = rest.strip_suffix(')') {
            return ScopingSelector::HostContext(String::from(inner.trim()));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("::slotted(") {
        if let Some(inner) = rest.strip_suffix(')') {
            return ScopingSelector::Slotted(String::from(inner.trim()));
        }
    }
    ScopingSelector::Normal(String::from(trimmed))
}

/// Evaluates whether a CSS rule declared in `rule_scope` (`Dom::ROOT` for document
/// stylesheets, or `sr.root_node` for a shadow stylesheet) is permitted to match
/// `target` under CSS Scoping Level 1 encapsulation rules.
///
/// This enforces:
/// - Document rules (`Dom::ROOT`) cannot pierce into any shadow tree (open or closed).
/// - Shadow rules cannot leak out to the document, to the host (except via `:host` /
///   `:host-context`), to slotted light-DOM nodes (except top-level elements via
///   `::slotted`), or into nested inner shadow trees.
pub fn can_style_match(
    dom: &Dom,
    shadows: &ShadowDom,
    rule_scope: NodeId,
    target: NodeId,
    selector: &ScopingSelector,
) -> bool {
    if target >= dom.nodes.len() {
        return false;
    }

    match selector {
        ScopingSelector::Normal(_) => {
            // Strict tree-of-trees encapsulation: target must live in the exact same tree.
            shadows.tree_root(dom, target) == rule_scope
        }
        ScopingSelector::Host(_) | ScopingSelector::HostContext(_) => {
            // `:host` / `:host-context` only ever match the shadow root's own host element.
            match shadows.host_of_shadow_root(rule_scope) {
                Some(host) => host == target,
                None => false,
            }
        }
        ScopingSelector::Slotted(_) => {
            // `::slotted(...)` only matches top-level light-DOM *elements* assigned
            // to a `<slot>` inside `rule_scope`.
            if !matches!(dom.nodes[target].kind, Kind::Element { .. }) {
                return false;
            }
            let Some(host) = shadows.host_of_shadow_root(rule_scope) else {
                return false;
            };
            // Target must be a direct light-DOM child of `host` and assigned to a slot in `rule_scope`.
            if dom.nodes[target].parent != Some(host) {
                return false;
            }
            shadows
                .compute_slot_assignment(dom, host)
                .and_then(|a| a.slot_for_node(target))
                .is_some()
        }
    }
}

// ---------------------------------------------------------------------------
// Custom Elements Registry
// ---------------------------------------------------------------------------

/// Reserved hyphenated names prohibited for custom elements by WHATWG HTML §4.13.3.
const RESERVED_CUSTOM_ELEMENT_NAMES: &[&str] = &[
    "annotation-xml",
    "color-profile",
    "font-face",
    "font-face-src",
    "font-face-uri",
    "font-face-format",
    "font-face-name",
    "missing-glyph",
];

/// Validates a Potential Custom Element Name (PCEN) per WHATWG HTML §4.13.3.
///
/// Rules:
/// - Must start with an ASCII lowercase letter (`a..=z`).
/// - Must contain at least one hyphen (`-`).
/// - Must not contain ASCII uppercase letters (`A..=Z`).
/// - Remaining characters must be valid PCENChar.
/// - Must not be one of the 8 reserved hyphenated SVG/MathML names.
pub fn is_valid_custom_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }

    let mut has_hyphen = false;
    for ch in chars {
        if ch == '-' {
            has_hyphen = true;
            continue;
        }
        if !is_pcen_char(ch) {
            return false;
        }
    }

    if !has_hyphen {
        return false;
    }
    if RESERVED_CUSTOM_ELEMENT_NAMES.contains(&name) {
        return false;
    }
    true
}

fn is_pcen_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        ch,
        '-' | '.' | '_' | '0'..='9' | 'a'..='z'
    ) || matches!(
        cp,
        0x00B7
            | 0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x037D
            | 0x037F..=0x1FFF
            | 0x200C..=0x200D
            | 0x203F..=0x2040
            | 0x2070..=0x218F
            | 0x2C00..=0x2FEF
            | 0x3001..=0xD7FF
            | 0xF900..=0xFDCF
            | 0xFDF0..=0xFFFD
            | 0x10000..=0xEFFFF
    )
}

/// Error returned when registering a custom element fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CustomElementError {
    /// Name does not satisfy WHATWG Potential Custom Element Name rules.
    InvalidName(String),
    /// A custom element with this tag name is already registered.
    AlreadyDefined(String),
}

/// Upgrade state of an element node with respect to the [`CustomElementsRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomElementState {
    Undefined,
    Uncustomized,
    Custom,
    Failed,
}

/// Definition of a custom element registered in [`CustomElementsRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomElementDef {
    /// Validated custom element tag name (e.g. `"ytd-app"`, `"my-button"`).
    pub name: String,
    /// Attribute names that trigger `AttributeChanged` lifecycle reactions.
    pub observed_attributes: Vec<String>,
    /// Whether this custom element participates in HTML form submission/validation.
    pub form_associated: bool,
    /// Disabled built-in features (e.g. `"shadow"`, `"internals"`).
    pub disabled_features: Vec<String>,
}

impl CustomElementDef {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            observed_attributes: Vec::new(),
            form_associated: false,
            disabled_features: Vec::new(),
        }
    }

    pub fn with_observed_attributes<I, S>(mut self, attrs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.observed_attributes = attrs.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_disabled_features<I, S>(mut self, features: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.disabled_features = features.into_iter().map(Into::into).collect();
        self
    }
}

/// Lifecycle callback reaction queued for a custom element instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleReaction {
    /// Element is being upgraded to its defined custom element class.
    Upgrade { node: NodeId, tag: String },
    /// Element was inserted into a connected document (`connectedCallback`).
    Connected { node: NodeId, tag: String },
    /// Element was removed from a connected document (`disconnectedCallback`).
    Disconnected { node: NodeId, tag: String },
    /// An observed attribute was added, changed, or removed (`attributeChangedCallback`).
    AttributeChanged {
        node: NodeId,
        tag: String,
        name: String,
        old_value: Option<String>,
        new_value: Option<String>,
    },
    /// Element was moved to a new document (`adoptedCallback`).
    Adopted {
        node: NodeId,
        tag: String,
        old_document: NodeId,
        new_document: NodeId,
    },
}

/// Registry for Custom Elements (`window.customElements`) and their upgrade /
/// lifecycle reaction queues.
#[derive(Clone, Debug, Default)]
pub struct CustomElementsRegistry {
    definitions: BTreeMap<String, CustomElementDef>,
    states: BTreeMap<NodeId, CustomElementState>,
    reactions: Vec<LifecycleReaction>,
}

impl CustomElementsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new custom element definition after validating its tag name
    /// and ensuring no duplicate definition exists.
    pub fn define(&mut self, def: CustomElementDef) -> Result<(), CustomElementError> {
        if !is_valid_custom_element_name(&def.name) {
            return Err(CustomElementError::InvalidName(def.name));
        }
        if self.definitions.contains_key(&def.name) {
            return Err(CustomElementError::AlreadyDefined(def.name));
        }
        self.definitions.insert(def.name.clone(), def);
        Ok(())
    }

    /// Looks up a registered custom element definition by tag name.
    pub fn get(&self, name: &str) -> Option<&CustomElementDef> {
        self.definitions.get(name)
    }

    /// Returns `true` if a custom element with `name` has been defined.
    pub fn is_defined(&self, name: &str) -> bool {
        self.definitions.contains_key(name)
    }

    /// Returns the current [`CustomElementState`] of `node`.
    pub fn state(&self, node: NodeId) -> CustomElementState {
        self.states
            .get(&node)
            .copied()
            .unwrap_or(CustomElementState::Undefined)
    }

    /// Marks `node` as failed during upgrade (e.g. constructor threw an exception).
    pub fn mark_failed(&mut self, node: NodeId) {
        self.states.insert(node, CustomElementState::Failed);
    }

    /// Upgrades all matching custom elements in document order under `root`.
    ///
    /// For each newly upgraded element:
    /// 1. Transitions its state to [`CustomElementState::Custom`].
    /// 2. Queues [`LifecycleReaction::Upgrade`].
    /// 3. Queues [`LifecycleReaction::AttributeChanged`] for each currently present
    ///    observed attribute (with `old_value: None`).
    /// 4. If `node` is connected to `Dom::ROOT`, queues [`LifecycleReaction::Connected`].
    ///
    /// Returns the number of elements upgraded.
    pub fn upgrade_tree(&mut self, dom: &Dom, root: NodeId) -> usize {
        if root >= dom.nodes.len() {
            return 0;
        }
        let mut upgraded = 0;
        let nodes = dom.descendants(root);
        for node in nodes {
            if self.try_upgrade_node(dom, node) {
                upgraded += 1;
            }
        }
        upgraded
    }

    /// Attempts to upgrade a single `node`. Returns `true` if it was upgraded.
    pub fn try_upgrade_node(&mut self, dom: &Dom, node: NodeId) -> bool {
        if node >= dom.nodes.len() {
            return false;
        }
        if matches!(
            self.state(node),
            CustomElementState::Custom | CustomElementState::Failed
        ) {
            return false;
        }
        let Some(tag) = dom.tag(node) else {
            return false;
        };
        let Some(def) = self.definitions.get(tag).cloned() else {
            return false;
        };

        self.states.insert(node, CustomElementState::Custom);
        self.reactions.push(LifecycleReaction::Upgrade {
            node,
            tag: def.name.clone(),
        });

        // Queue initial attributeChangedCallback for each observed attribute present.
        if let Kind::Element { attrs, .. } = &dom.nodes[node].kind {
            for (attr_name, attr_val) in attrs {
                if def.observed_attributes.iter().any(|o| o == attr_name) {
                    self.reactions.push(LifecycleReaction::AttributeChanged {
                        node,
                        tag: def.name.clone(),
                        name: attr_name.clone(),
                        old_value: None,
                        new_value: Some(attr_val.clone()),
                    });
                }
            }
        }

        if dom.contains(Dom::ROOT, node) {
            self.reactions.push(LifecycleReaction::Connected {
                node,
                tag: def.name,
            });
        }
        true
    }

    /// Notifies the registry that `node` was connected to a document.
    /// If `node` is a defined custom element not yet upgraded, it is upgraded first.
    pub fn notify_connected(&mut self, dom: &Dom, node: NodeId) {
        if node >= dom.nodes.len() {
            return;
        }
        if self.state(node) == CustomElementState::Custom {
            if let Some(tag) = dom.tag(node) {
                self.reactions.push(LifecycleReaction::Connected {
                    node,
                    tag: String::from(tag),
                });
            }
        } else {
            self.try_upgrade_node(dom, node);
        }
    }

    /// Notifies the registry that `node` was disconnected from its document.
    pub fn notify_disconnected(&mut self, dom: &Dom, node: NodeId) {
        if node >= dom.nodes.len() {
            return;
        }
        if self.state(node) == CustomElementState::Custom {
            if let Some(tag) = dom.tag(node) {
                self.reactions.push(LifecycleReaction::Disconnected {
                    node,
                    tag: String::from(tag),
                });
            }
        }
    }

    /// Notifies the registry that an attribute on `node` was added, modified, or removed.
    /// Queues [`LifecycleReaction::AttributeChanged`] only if `node` is upgraded and
    /// `attr_name` is listed in its `observed_attributes`.
    pub fn notify_attribute_changed(
        &mut self,
        dom: &Dom,
        node: NodeId,
        attr_name: &str,
        old_value: Option<&str>,
        new_value: Option<&str>,
    ) {
        if node >= dom.nodes.len() || self.state(node) != CustomElementState::Custom {
            return;
        }
        let Some(tag) = dom.tag(node) else {
            return;
        };
        let Some(def) = self.definitions.get(tag) else {
            return;
        };
        if !def.observed_attributes.iter().any(|o| o == attr_name) {
            return;
        }
        self.reactions.push(LifecycleReaction::AttributeChanged {
            node,
            tag: String::from(tag),
            name: String::from(attr_name),
            old_value: old_value.map(String::from),
            new_value: new_value.map(String::from),
        });
    }

    /// Notifies the registry that `node` was adopted into a new document.
    pub fn notify_adopted(
        &mut self,
        dom: &Dom,
        node: NodeId,
        old_document: NodeId,
        new_document: NodeId,
    ) {
        if node >= dom.nodes.len() || self.state(node) != CustomElementState::Custom {
            return;
        }
        if let Some(tag) = dom.tag(node) {
            self.reactions.push(LifecycleReaction::Adopted {
                node,
                tag: String::from(tag),
                old_document,
                new_document,
            });
        }
    }

    /// Returns a read-only view of queued lifecycle reactions.
    pub fn pending_reactions(&self) -> &[LifecycleReaction] {
        &self.reactions
    }

    /// Drains and returns all queued lifecycle reactions in FIFO order.
    pub fn drain_reactions(&mut self) -> Vec<LifecycleReaction> {
        core::mem::take(&mut self.reactions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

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
    fn named_and_default_slot_distribution_with_fallback() {
        let mut dom = Dom::new();
        let host = dom.add(Dom::ROOT, elem("ytd-card", &[]));
        let light_header = dom.add(host, elem("h2", &[("slot", "header")]));
        dom.add_text(light_header, "Video Title");
        let light_body = dom.add(host, elem("p", &[]));
        dom.add_text(light_body, "Description");
        let light_unmatched = dom.add(host, elem("span", &[("slot", "nonexistent")]));
        dom.add_text(light_unmatched, "Hidden");

        let mut shadows = ShadowDom::new();
        let sr_root = shadows
            .attach_shadow(&mut dom, host, ShadowRootMode::Open)
            .unwrap()
            .root_node;

        let wrapper = dom.add(sr_root, elem("div", &[("class", "card")]));
        let slot_header = dom.add(wrapper, elem("slot", &[("name", "header")]));
        let header_fallback = dom.add(slot_header, elem("span", &[]));
        dom.add_text(header_fallback, "Default Header");

        let slot_default = dom.add(wrapper, elem("slot", &[]));
        let default_fallback = dom.add(slot_default, elem("em", &[]));
        dom.add_text(default_fallback, "Empty");

        let slot_footer = dom.add(wrapper, elem("slot", &[("name", "footer")]));
        let footer_fallback = dom.add(slot_footer, elem("small", &[]));
        dom.add_text(footer_fallback, "Fallback Footer");

        let assignment = shadows.compute_slot_assignment(&dom, host).unwrap();
        assert_eq!(assignment.assigned_nodes(slot_header), &[light_header]);
        assert_eq!(assignment.assigned_nodes(slot_default), &[light_body]);
        assert!(assignment.assigned_nodes(slot_footer).is_empty());
        assert_eq!(assignment.slot_for_node(light_unmatched), None);

        // Composed tree should render: host -> wrapper -> light_header (text) -> light_body (text) -> footer_fallback (text).
        // `light_unmatched`, `header_fallback`, `default_fallback`, `sr_root`, and `<slot>` elements must NOT appear.
        let flat = flatten_composed_tree(&dom, &shadows, Dom::ROOT);
        assert!(flat.contains(&host));
        assert!(flat.contains(&wrapper));
        assert!(flat.contains(&light_header));
        assert!(flat.contains(&light_body));
        assert!(flat.contains(&footer_fallback));

        assert!(!flat.contains(&sr_root));
        assert!(!flat.contains(&slot_header));
        assert!(!flat.contains(&slot_default));
        assert!(!flat.contains(&slot_footer));
        assert!(!flat.contains(&header_fallback));
        assert!(!flat.contains(&default_fallback));
        assert!(!flat.contains(&light_unmatched));

        // Verify exact render order of the key elements.
        let idx = |id: NodeId| flat.iter().position(|&n| n == id).unwrap();
        assert!(idx(host) < idx(wrapper));
        assert!(idx(wrapper) < idx(light_header));
        assert!(idx(light_header) < idx(light_body));
        assert!(idx(light_body) < idx(footer_fallback));
    }

    #[test]
    fn duplicate_slot_names_assign_only_to_first_slot_and_nested_reslotting_works() {
        let mut dom = Dom::new();
        let outer_host = dom.add(Dom::ROOT, elem("outer-comp", &[]));
        let light_item = dom.add(outer_host, elem("b", &[("slot", "item")]));

        let mut shadows = ShadowDom::new();
        let outer_sr = shadows
            .attach_shadow(&mut dom, outer_host, ShadowRootMode::Open)
            .unwrap()
            .root_node;

        let inner_host = dom.add(outer_sr, elem("inner-comp", &[]));
        // First slot with name="item" is a light child of `inner_host` (re-slotting!).
        let outer_slot_1 = dom.add(inner_host, elem("slot", &[("name", "item")]));
        // Second slot with name="item" gets no light nodes, so its fallback renders.
        let outer_slot_2 = dom.add(outer_sr, elem("slot", &[("name", "item")]));
        let dup_fallback = dom.add(outer_slot_2, elem("i", &[]));

        let inner_sr = shadows
            .attach_shadow(&mut dom, inner_host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let inner_box = dom.add(inner_sr, elem("section", &[]));
        let _inner_slot = dom.add(inner_box, elem("slot", &[]));

        let outer_assign = shadows.compute_slot_assignment(&dom, outer_host).unwrap();
        assert_eq!(outer_assign.assigned_nodes(outer_slot_1), &[light_item]);
        assert!(outer_assign.assigned_nodes(outer_slot_2).is_empty());

        let flat = flatten_composed_tree(&dom, &shadows, Dom::ROOT);
        assert_eq!(flat, vec![outer_host, inner_host, inner_box, light_item, dup_fallback]);
    }

    #[test]
    fn open_vs_closed_shadow_encapsulation_and_host_validation() {
        let mut dom = Dom::new();
        let open_host = dom.add(Dom::ROOT, elem("div", &[]));
        let closed_host = dom.add(Dom::ROOT, elem("ytd-app", &[]));
        let invalid_host = dom.add(Dom::ROOT, elem("input", &[]));
        let light_child_open = dom.add(open_host, elem("span", &[]));
        let light_child_closed = dom.add(closed_host, elem("span", &[]));

        let mut shadows = ShadowDom::new();

        // Invalid built-in host rejected.
        assert_eq!(
            shadows.attach_shadow(&mut dom, invalid_host, ShadowRootMode::Open),
            Err(ShadowError::InvalidHost(String::from("input")))
        );

        let open_sr = shadows
            .attach_shadow(&mut dom, open_host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let open_slot = dom.add(open_sr, elem("slot", &[]));

        let closed_sr = shadows
            .attach_shadow(&mut dom, closed_host, ShadowRootMode::Closed)
            .unwrap()
            .root_node;
        let closed_slot = dom.add(closed_sr, elem("slot", &[]));

        // Double attachment rejected.
        assert_eq!(
            shadows.attach_shadow(&mut dom, open_host, ShadowRootMode::Open),
            Err(ShadowError::AlreadyHasShadowRoot(open_host))
        );

        // Public vs internal shadowRoot visibility.
        assert!(shadows.public_shadow_root(open_host).is_some());
        assert!(shadows.public_shadow_root(closed_host).is_none());
        assert!(shadows.internal_shadow_root(closed_host).is_some());

        // Public vs internal assignedSlot visibility.
        assert_eq!(shadows.assigned_slot_public(&dom, light_child_open), Some(open_slot));
        assert_eq!(shadows.assigned_slot_public(&dom, light_child_closed), None);
        assert_eq!(shadows.assigned_slot_internal(&dom, light_child_closed), Some(closed_slot));
    }

    #[test]
    fn css_style_scope_encapsulation_host_and_slotted_boundaries() {
        let mut dom = Dom::new();
        let doc_div = dom.add(Dom::ROOT, elem("div", &[]));
        let host = dom.add(Dom::ROOT, elem("x-card", &[]));
        let slotted_el = dom.add(host, elem("p", &[("slot", "body")]));
        let slotted_grandchild = dom.add(slotted_el, elem("span", &[]));
        let unslotted_el = dom.add(host, elem("div", &[("slot", "missing")]));

        let mut shadows = ShadowDom::new();
        let sr = shadows
            .attach_shadow(&mut dom, host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let shadow_inner = dom.add(sr, elem("div", &[]));
        let _slot = dom.add(shadow_inner, elem("slot", &[("name", "body")]));

        let normal = parse_scoping_selector("div");
        let host_sel = parse_scoping_selector(":host");
        let host_fn = parse_scoping_selector(":host(.active)");
        let host_ctx = parse_scoping_selector(":host-context(.dark)");
        let slotted_sel = parse_scoping_selector("::slotted(p)");

        assert_eq!(host_sel, ScopingSelector::Host(None));
        assert_eq!(host_fn, ScopingSelector::Host(Some(String::from(".active"))));
        assert_eq!(host_ctx, ScopingSelector::HostContext(String::from(".dark")));
        assert_eq!(slotted_sel, ScopingSelector::Slotted(String::from("p")));

        // Document rule matches light DOM, never pierces into shadow tree.
        assert!(can_style_match(&dom, &shadows, Dom::ROOT, doc_div, &normal));
        assert!(can_style_match(&dom, &shadows, Dom::ROOT, host, &normal));
        assert!(can_style_match(&dom, &shadows, Dom::ROOT, slotted_el, &normal));
        assert!(!can_style_match(&dom, &shadows, Dom::ROOT, shadow_inner, &normal));
        assert!(!can_style_match(&dom, &shadows, Dom::ROOT, host, &host_sel));

        // Shadow normal rule matches shadow internals only — no leak to host, doc, or slotted light DOM.
        assert!(can_style_match(&dom, &shadows, sr, shadow_inner, &normal));
        assert!(!can_style_match(&dom, &shadows, sr, host, &normal));
        assert!(!can_style_match(&dom, &shadows, sr, doc_div, &normal));
        assert!(!can_style_match(&dom, &shadows, sr, slotted_el, &normal));

        // `:host` / `:host(...)` / `:host-context(...)` match only the host.
        assert!(can_style_match(&dom, &shadows, sr, host, &host_sel));
        assert!(can_style_match(&dom, &shadows, sr, host, &host_fn));
        assert!(can_style_match(&dom, &shadows, sr, host, &host_ctx));
        assert!(!can_style_match(&dom, &shadows, sr, shadow_inner, &host_sel));
        assert!(!can_style_match(&dom, &shadows, sr, doc_div, &host_sel));

        // `::slotted(...)` matches only top-level slotted elements, not grandchildren or unslotted nodes.
        assert!(can_style_match(&dom, &shadows, sr, slotted_el, &slotted_sel));
        assert!(!can_style_match(&dom, &shadows, sr, slotted_grandchild, &slotted_sel));
        assert!(!can_style_match(&dom, &shadows, sr, unslotted_el, &slotted_sel));
        assert!(!can_style_match(&dom, &shadows, sr, shadow_inner, &slotted_sel));
    }

    #[test]
    fn custom_element_name_validation_and_reserved_names() {
        // Valid names (including YouTube's `<ytd-app>`).
        assert!(is_valid_custom_element_name("ytd-app"));
        assert!(is_valid_custom_element_name("my-element"));
        assert!(is_valid_custom_element_name("a-"));
        assert!(is_valid_custom_element_name("x-foo.bar_2"));

        // Invalid names: missing hyphen, uppercase, bad leading char, empty.
        assert!(!is_valid_custom_element_name(""));
        assert!(!is_valid_custom_element_name("div"));
        assert!(!is_valid_custom_element_name("-leading-hyphen"));
        assert!(!is_valid_custom_element_name("1-digit-start"));
        assert!(!is_valid_custom_element_name("My-Element"));
        assert!(!is_valid_custom_element_name("bad name-here"));

        // Reserved hyphenated names per WHATWG HTML.
        for reserved in RESERVED_CUSTOM_ELEMENT_NAMES {
            assert!(
                !is_valid_custom_element_name(reserved),
                "expected reserved name `{reserved}` to be rejected"
            );
        }
    }

    #[test]
    fn custom_element_registry_upgrade_and_lifecycle_reactions() {
        let mut dom = Dom::new();
        let app = dom.add(
            Dom::ROOT,
            elem("ytd-app", &[("theme", "dark"), ("data-ignore", "1")]),
        );

        let mut reg = CustomElementsRegistry::new();
        assert_eq!(
            reg.define(CustomElementDef::new("font-face")),
            Err(CustomElementError::InvalidName(String::from("font-face")))
        );

        reg.define(
            CustomElementDef::new("ytd-app")
                .with_observed_attributes(["theme", "mini-guide"])
                .with_disabled_features(["shadow"]),
        )
        .unwrap();

        // Duplicate definition rejected.
        assert_eq!(
            reg.define(CustomElementDef::new("ytd-app")),
            Err(CustomElementError::AlreadyDefined(String::from("ytd-app")))
        );

        // Disabled shadow feature prevents attach_shadow when registry is consulted.
        let mut shadows = ShadowDom::new();
        assert_eq!(
            shadows.attach_shadow_with_options(
                &mut dom,
                app,
                ShadowRootInit::open(),
                Some(&reg)
            ),
            Err(ShadowError::ShadowDisabled(String::from("ytd-app")))
        );

        // Upgrade tree queues Upgrade -> initial AttributeChanged(theme) -> Connected.
        assert_eq!(reg.state(app), CustomElementState::Undefined);
        let count = reg.upgrade_tree(&dom, Dom::ROOT);
        assert_eq!(count, 1);
        assert_eq!(reg.state(app), CustomElementState::Custom);

        let reactions = reg.drain_reactions();
        assert_eq!(
            reactions,
            vec![
                LifecycleReaction::Upgrade {
                    node: app,
                    tag: String::from("ytd-app"),
                },
                LifecycleReaction::AttributeChanged {
                    node: app,
                    tag: String::from("ytd-app"),
                    name: String::from("theme"),
                    old_value: None,
                    new_value: Some(String::from("dark")),
                },
                LifecycleReaction::Connected {
                    node: app,
                    tag: String::from("ytd-app"),
                },
            ]
        );

        // Observed attribute mutation queues reaction; unobserved does not.
        reg.notify_attribute_changed(&dom, app, "theme", Some("dark"), Some("light"));
        reg.notify_attribute_changed(&dom, app, "unobserved", None, Some("x"));
        reg.notify_disconnected(&dom, app);
        reg.notify_adopted(&dom, app, Dom::ROOT, 99);

        let reactions2 = reg.drain_reactions();
        assert_eq!(
            reactions2,
            vec![
                LifecycleReaction::AttributeChanged {
                    node: app,
                    tag: String::from("ytd-app"),
                    name: String::from("theme"),
                    old_value: Some(String::from("dark")),
                    new_value: Some(String::from("light")),
                },
                LifecycleReaction::Disconnected {
                    node: app,
                    tag: String::from("ytd-app"),
                },
                LifecycleReaction::Adopted {
                    node: app,
                    tag: String::from("ytd-app"),
                    old_document: Dom::ROOT,
                    new_document: 99,
                },
            ]
        );
    }

    #[test]
    fn manual_slot_assignment_mode() {
        let mut dom = Dom::new();
        let host = dom.add(Dom::ROOT, elem("x-tabs", &[]));
        let tab1 = dom.add(host, elem("div", &[("slot", "ignored")]));
        let tab2 = dom.add(host, elem("div", &[]));

        let mut shadows = ShadowDom::new();
        let sr = shadows
            .attach_shadow_with_options(
                &mut dom,
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: true,
                    slot_assignment: SlotAssignmentMode::Manual,
                },
                None,
            )
            .unwrap()
            .root_node;
        let slot = dom.add(sr, elem("slot", &[]));

        // Initially unassigned in manual mode even though light children exist.
        let assign0 = shadows.compute_slot_assignment(&dom, host).unwrap();
        assert!(assign0.assigned_nodes(slot).is_empty());

        // Manually assign tab2 only.
        shadows.assign_manual_slot(slot, vec![tab2]);
        let assign1 = shadows.compute_slot_assignment(&dom, host).unwrap();
        assert_eq!(assign1.assigned_nodes(slot), &[tab2]);
        assert_eq!(assign1.slot_for_node(tab1), None);
        assert_eq!(assign1.slot_for_node(tab2), Some(slot));
    }
}
