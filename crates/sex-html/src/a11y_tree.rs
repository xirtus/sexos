// SPDX-License-Identifier: GPL-3.0-only
//! Accessibility Tree builder, AccName 1.2 accessible name computation,
//! keyboard focus-order walker, live-region diff queue, and screen-reader serializers.

use crate::aria_roles::{parse_aria_props, resolve_role_in_dom, AriaLive, AriaProps, AriaRole};
use crate::dom::{Dom, Kind, NodeId};
use crate::style::{Display, Style};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

/// Index of a node in an [`A11yTree`].
pub type A11yNodeId = usize;

/// One semantic node in the Accessibility Tree.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yNode {
    pub id: A11yNodeId,
    pub dom_id: NodeId,
    pub role: AriaRole,
    pub name: String,
    pub description: String,
    pub props: AriaProps,
    /// True if reachable via sequential keyboard Tab navigation.
    pub focusable: bool,
    /// Parsed `tabindex` attribute if present.
    pub tabindex: Option<i32>,
    pub parent: Option<A11yNodeId>,
    pub children: Vec<A11yNodeId>,
}

/// The Accessibility Tree built from a [`Dom`] and optional computed [`Style`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct A11yTree {
    pub nodes: Vec<A11yNode>,
}

impl A11yTree {
    /// Root node index (`RootWebArea`).
    pub const ROOT: A11yNodeId = 0;

    /// Builds an [`A11yTree`] from a DOM arena and optional computed styles.
    ///
    /// Prunes `aria-hidden="true"`, HTML `hidden`, `display:none`, `visibility:hidden`,
    /// and non-rendered metadata subtrees while preserving semantic hierarchy.
    pub fn build_from_nodes(dom: &Dom, styles: Option<&[Option<Style>]>) -> Self {
        let mut tree = Self { nodes: Vec::new() };
        let root_name = document_title(dom);
        let root_id = tree.push_node(A11yNode {
            id: 0,
            dom_id: Dom::ROOT,
            role: AriaRole::RootWebArea,
            name: root_name,
            description: String::new(),
            props: AriaProps::default(),
            focusable: false,
            tabindex: None,
            parent: None,
            children: Vec::new(),
        });

        for &child in &dom.nodes[Dom::ROOT].children {
            tree.visit_dom_node(dom, styles, child, root_id);
        }

        tree
    }

    /// Convenience helper: parses `html`, computes styles at a default viewport,
    /// and builds the [`A11yTree`].
    pub fn from_html(html: &str) -> Self {
        let dom = crate::parse::parse(html);
        let computed = crate::styles(&dom, &[], 1280, 720);
        Self::build_from_nodes(&dom, Some(&computed))
    }

    fn push_node(&mut self, mut node: A11yNode) -> A11yNodeId {
        let id = self.nodes.len();
        node.id = id;
        let parent = node.parent;
        self.nodes.push(node);
        if let Some(p) = parent {
            self.nodes[p].children.push(id);
        }
        id
    }

    fn visit_dom_node(
        &mut self,
        dom: &Dom,
        styles: Option<&[Option<Style>]>,
        dom_id: NodeId,
        parent_a11y: A11yNodeId,
    ) {
        if dom_id >= dom.nodes.len() {
            return;
        }
        match &dom.nodes[dom_id].kind {
            Kind::Document => {
                for &child in &dom.nodes[dom_id].children {
                    self.visit_dom_node(dom, styles, child, parent_a11y);
                }
            }
            Kind::Text(raw) => {
                let text = normalize_ws(raw);
                if !text.is_empty() {
                    self.push_node(A11yNode {
                        id: 0,
                        dom_id,
                        role: AriaRole::StaticText,
                        name: text,
                        description: String::new(),
                        props: AriaProps::default(),
                        focusable: false,
                        tabindex: None,
                        parent: Some(parent_a11y),
                        children: Vec::new(),
                    });
                }
            }
            Kind::Element { tag, attrs } => {
                if is_pruned_subtree(dom, styles, dom_id, tag, attrs) {
                    return;
                }

                let role = resolve_role_in_dom(dom, dom_id);
                let props = parse_aria_props(tag, attrs, role);
                let tabindex = parse_tabindex(attrs);
                let focusable = is_keyboard_focusable(tag, attrs, &props, tabindex);

                // Presentational / none roles are unwrapped: omit node, promote children.
                if role.is_presentational() {
                    for &child in &dom.nodes[dom_id].children {
                        self.visit_dom_node(dom, styles, child, parent_a11y);
                    }
                    return;
                }

                let name = compute_accessible_name(dom, dom_id);
                let description = compute_accessible_description(dom, dom_id);

                // Unwrap bare structural wrappers (html/body/div/span) that carry no
                // semantic role, name, live region, ARIA state, or keyboard focusability.
                let is_transparent_wrapper = matches!(role, AriaRole::Generic | AriaRole::Document)
                    && name.is_empty()
                    && description.is_empty()
                    && !props.live.is_live()
                    && !has_notable_aria_state(&props)
                    && !focusable;

                if is_transparent_wrapper {
                    for &child in &dom.nodes[dom_id].children {
                        self.visit_dom_node(dom, styles, child, parent_a11y);
                    }
                    return;
                }

                let a11y_id = self.push_node(A11yNode {
                    id: 0,
                    dom_id,
                    role,
                    name,
                    description,
                    props,
                    focusable,
                    tabindex,
                    parent: Some(parent_a11y),
                    children: Vec::new(),
                });

                for &child in &dom.nodes[dom_id].children {
                    self.visit_dom_node(dom, styles, child, a11y_id);
                }
            }
        }
    }

    /// Returns the root `RootWebArea` node.
    pub fn root(&self) -> &A11yNode {
        &self.nodes[Self::ROOT]
    }

    /// Returns a node by its [`A11yNodeId`].
    pub fn get(&self, id: A11yNodeId) -> Option<&A11yNode> {
        self.nodes.get(id)
    }

    /// Finds the first accessibility node corresponding to `dom_id`.
    pub fn find_by_dom_id(&self, dom_id: NodeId) -> Option<&A11yNode> {
        self.nodes.iter().find(|n| n.dom_id == dom_id)
    }

    /// Returns all landmark node IDs in document order.
    pub fn landmarks(&self) -> Vec<A11yNodeId> {
        self.nodes
            .iter()
            .filter(|n| n.role.is_landmark())
            .map(|n| n.id)
            .collect()
    }

    /// Collects normalized visible text within the subtree rooted at `id`.
    pub fn subtree_text(&self, id: A11yNodeId) -> String {
        let mut parts = Vec::new();
        self.collect_subtree_text(id, &mut parts);
        normalize_ws(&parts.join(" "))
    }

    fn collect_subtree_text(&self, id: A11yNodeId, out: &mut Vec<String>) {
        let Some(node) = self.nodes.get(id) else {
            return;
        };
        if node.role == AriaRole::StaticText {
            if !node.name.is_empty() {
                out.push(node.name.clone());
            }
            return;
        }
        if node.children.is_empty() && !node.name.is_empty() {
            out.push(node.name.clone());
            return;
        }
        for &child in &node.children {
            self.collect_subtree_text(child, out);
        }
    }

    /// Serializes the accessibility tree into a compact, human- and screen-reader-friendly
    /// indented text outline.
    pub fn to_text_summary(&self) -> String {
        let mut out = String::new();
        self.write_text_node(Self::ROOT, 0, &mut out);
        out
    }

    fn write_text_node(&self, id: A11yNodeId, depth: usize, out: &mut String) {
        let node = &self.nodes[id];
        for _ in 0..depth {
            out.push_str("  ");
        }
        out.push_str(node.role.as_str());
        if let Some(level) = node.props.level {
            let _ = write!(out, "(level={})", level);
        }
        if !node.name.is_empty() {
            let _ = write!(out, " \"{}\"", escape_text(&node.name));
        }
        let mut flags = Vec::new();
        if node.props.disabled {
            flags.push(String::from("disabled"));
        }
        if let Some(exp) = node.props.expanded {
            flags.push(format!("expanded={}", exp));
        }
        if let Some(chk) = node.props.checked {
            flags.push(format!("checked={}", chk.as_str()));
        }
        if node.props.live.is_live() {
            flags.push(format!("live={}", node.props.live.as_str()));
        }
        if let Some(v) = node.props.valuenow {
            flags.push(format!("value={}", v));
        }
        if !node.description.is_empty() {
            flags.push(format!("desc=\"{}\"", escape_text(&node.description)));
        }
        if !flags.is_empty() {
            let _ = write!(out, " [{}]", flags.join(", "));
        }
        out.push('\n');
        for &child in &node.children {
            self.write_text_node(child, depth + 1, out);
        }
    }

    /// Serializes the accessibility tree into compact, valid JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json_node(Self::ROOT, &mut out);
        out
    }

    fn write_json_node(&self, id: A11yNodeId, out: &mut String) {
        let node = &self.nodes[id];
        out.push('{');
        let _ = write!(out, "\"id\":{},\"dom_id\":{},\"role\":", node.id, node.dom_id);
        write_json_str(node.role.as_str(), out);
        out.push_str(",\"name\":");
        write_json_str(&node.name, out);
        if !node.description.is_empty() {
            out.push_str(",\"description\":");
            write_json_str(&node.description, out);
        }
        if let Some(level) = node.props.level {
            let _ = write!(out, ",\"level\":{}", level);
        }
        if node.focusable {
            out.push_str(",\"focusable\":true");
        }
        if let Some(ti) = node.tabindex {
            let _ = write!(out, ",\"tabindex\":{}", ti);
        }
        if node.props.disabled {
            out.push_str(",\"disabled\":true");
        }
        if let Some(exp) = node.props.expanded {
            let _ = write!(out, ",\"expanded\":{}", exp);
        }
        if let Some(chk) = node.props.checked {
            out.push_str(",\"checked\":");
            write_json_str(chk.as_str(), out);
        }
        if node.props.live.is_live() {
            out.push_str(",\"live\":");
            write_json_str(node.props.live.as_str(), out);
        }
        if let Some(v) = node.props.valuenow {
            let _ = write!(out, ",\"valuenow\":{}", v);
        }
        if let Some(v) = node.props.valuemin {
            let _ = write!(out, ",\"valuemin\":{}", v);
        }
        if let Some(v) = node.props.valuemax {
            let _ = write!(out, ",\"valuemax\":{}", v);
        }
        out.push_str(",\"children\":[");
        for (idx, &child) in node.children.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            self.write_json_node(child, out);
        }
        out.push_str("]}");
    }
}

/// Sequential keyboard focus-order walker.
///
/// Orders focusable elements per HTML sequential focus navigation:
/// 1. Positive `tabindex` (`> 0`) in ascending numerical order (ties broken by DOM order).
/// 2. `tabindex="0"` and natively focusable elements without `tabindex`, in DOM order.
/// Skips `disabled` / `aria-disabled="true"` elements, negative `tabindex` (`< 0`),
/// and pruned/hidden subtrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusWalker {
    order: Vec<A11yNodeId>,
    cursor: Option<usize>,
}

impl FocusWalker {
    /// Builds a [`FocusWalker`] from an [`A11yTree`].
    pub fn new(tree: &A11yTree) -> Self {
        let mut positive: Vec<(i32, usize, A11yNodeId)> = Vec::new();
        let mut normal: Vec<A11yNodeId> = Vec::new();
        let mut seq = 0usize;

        collect_focus_candidates(tree, A11yTree::ROOT, &mut positive, &mut normal, &mut seq);

        // Stable ascending order by positive tabindex, then DOM encounter sequence.
        positive.sort_by_key(|&(tabindex, dom_seq, _)| (tabindex, dom_seq));

        let mut order = Vec::with_capacity(positive.len() + normal.len());
        order.extend(positive.into_iter().map(|(_, _, id)| id));
        order.extend(normal);

        Self {
            order,
            cursor: None,
        }
    }

    /// Full ordered slice of focusable [`A11yNodeId`]s.
    pub fn order(&self) -> &[A11yNodeId] {
        &self.order
    }

    /// Number of focusable elements.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// True if there are no focusable elements.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Currently focused node, if any.
    pub fn current(&self) -> Option<A11yNodeId> {
        self.cursor.and_then(|i| self.order.get(i).copied())
    }

    /// Advances focus forward by one step (Tab). Returns `None` past the end.
    pub fn next(&mut self) -> Option<A11yNodeId> {
        if self.order.is_empty() {
            return None;
        }
        let next_idx = match self.cursor {
            None => 0,
            Some(i) if i + 1 < self.order.len() => i + 1,
            Some(_) => return None,
        };
        self.cursor = Some(next_idx);
        Some(self.order[next_idx])
    }

    /// Moves focus backward by one step (Shift+Tab). Returns `None` before the start.
    pub fn prev(&mut self) -> Option<A11yNodeId> {
        if self.order.is_empty() {
            return None;
        }
        let prev_idx = match self.cursor {
            None => self.order.len() - 1,
            Some(0) => return None,
            Some(i) => i - 1,
        };
        self.cursor = Some(prev_idx);
        Some(self.order[prev_idx])
    }

    /// Advances focus forward, wrapping from the last element back to the first.
    pub fn next_wrapping(&mut self) -> Option<A11yNodeId> {
        if self.order.is_empty() {
            return None;
        }
        let next_idx = match self.cursor {
            None => 0,
            Some(i) => (i + 1) % self.order.len(),
        };
        self.cursor = Some(next_idx);
        Some(self.order[next_idx])
    }

    /// Moves focus backward, wrapping from the first element to the last.
    pub fn prev_wrapping(&mut self) -> Option<A11yNodeId> {
        if self.order.is_empty() {
            return None;
        }
        let prev_idx = match self.cursor {
            None | Some(0) => self.order.len() - 1,
            Some(i) => i - 1,
        };
        self.cursor = Some(prev_idx);
        Some(self.order[prev_idx])
    }

    /// Moves focus directly to `id` if it is in the focus order.
    pub fn focus(&mut self, id: A11yNodeId) -> bool {
        if let Some(pos) = self.order.iter().position(|&n| n == id) {
            self.cursor = Some(pos);
            true
        } else {
            false
        }
    }

    /// Clears the current focus cursor.
    pub fn reset(&mut self) {
        self.cursor = None;
    }
}

fn collect_focus_candidates(
    tree: &A11yTree,
    id: A11yNodeId,
    positive: &mut Vec<(i32, usize, A11yNodeId)>,
    normal: &mut Vec<A11yNodeId>,
    seq: &mut usize,
) {
    let node = &tree.nodes[id];
    if node.focusable && !node.props.disabled {
        match node.tabindex {
            Some(t) if t > 0 => {
                positive.push((t, *seq, id));
                *seq += 1;
            }
            Some(t) if t < 0 => {}
            _ => {
                normal.push(id);
                *seq += 1;
            }
        }
    }
    for &child in &node.children {
        collect_focus_candidates(tree, child, positive, normal, seq);
    }
}

/// A single screen-reader announcement produced by a live-region mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAnnouncement {
    pub dom_id: NodeId,
    pub a11y_id: A11yNodeId,
    pub politeness: AriaLive,
    pub role: AriaRole,
    pub text: String,
    pub atomic: bool,
}

/// Diff and priority announcement queue for ARIA live regions (`aria-live`, `alert`, `status`, `log`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveRegionDiff {
    queue: Vec<LiveAnnouncement>,
}

impl LiveRegionDiff {
    /// Diffs live regions between an `old` and `new` [`A11yTree`], queueing announcements
    /// for newly inserted or mutated live regions. `Assertive` announcements are prioritized
    /// ahead of `Polite` ones while preserving DOM order within each politeness level.
    pub fn diff(old: &A11yTree, new: &A11yTree) -> Self {
        let mut old_texts: BTreeMap<NodeId, String> = BTreeMap::new();
        for node in &old.nodes {
            if node.props.live.is_live() {
                old_texts.insert(node.dom_id, live_region_text(old, node.id));
            }
        }

        let mut announcements = Vec::new();
        for node in &new.nodes {
            if !node.props.live.is_live() {
                continue;
            }
            let new_text = live_region_text(new, node.id);
            if new_text.is_empty() {
                continue;
            }
            let changed_text = match old_texts.get(&node.dom_id) {
                None => Some(new_text),
                Some(prev) if prev == &new_text => None,
                Some(prev) => {
                    if !node.props.atomic && !prev.is_empty() && new_text.starts_with(prev.as_str()) {
                        let suffix = new_text[prev.len()..].trim();
                        if !suffix.is_empty() {
                            Some(String::from(suffix))
                        } else {
                            Some(new_text)
                        }
                    } else {
                        Some(new_text)
                    }
                }
            };

            if let Some(text) = changed_text {
                announcements.push(LiveAnnouncement {
                    dom_id: node.dom_id,
                    a11y_id: node.id,
                    politeness: node.props.live,
                    role: node.role,
                    text,
                    atomic: node.props.atomic,
                });
            }
        }

        // Prioritize Assertive before Polite, keeping relative DOM order (stable sort).
        announcements.sort_by(|a, b| b.politeness.cmp(&a.politeness));

        Self {
            queue: announcements,
        }
    }

    /// Pending announcements in priority order.
    pub fn announcements(&self) -> &[LiveAnnouncement] {
        &self.queue
    }

    /// Number of pending announcements.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// True if no live-region announcements are queued.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Pops the next highest-priority announcement from the front of the queue.
    pub fn pop_next(&mut self) -> Option<LiveAnnouncement> {
        if self.queue.is_empty() {
            None
        } else {
            Some(self.queue.remove(0))
        }
    }

    /// Drains all queued announcements in priority order.
    pub fn drain(&mut self) -> Vec<LiveAnnouncement> {
        core::mem::take(&mut self.queue)
    }
}

fn live_region_text(tree: &A11yTree, id: A11yNodeId) -> String {
    let sub = tree.subtree_text(id);
    if !sub.is_empty() {
        sub
    } else {
        tree.nodes[id].name.clone()
    }
}

// ---------------------------------------------------------------------------
// AccName 1.2 accessible name & description computation
// ---------------------------------------------------------------------------

/// Computes the AccName 1.2 accessible name for `id` in `dom`.
///
/// Precedence:
/// 1. `aria-labelledby` (IDREF list, cycle-safe, resolves even hidden targets)
/// 2. `aria-label`
/// 3. Native host-language label (`<label for>`, wrapping `<label>`, `alt`,
///    `<legend>`, `<figcaption>`, `<caption>`, button `<input value>`)
/// 4. `title` attribute (and `placeholder` fallback for text inputs)
/// 5. Descendant text content (for roles that support name-from-content)
pub fn compute_accessible_name(dom: &Dom, id: NodeId) -> String {
    let mut visited = BTreeSet::new();
    compute_name_inner(dom, id, false, &mut visited)
}

/// Computes the accessible description for `id` in `dom` via `aria-describedby`.
pub fn compute_accessible_description(dom: &Dom, id: NodeId) -> String {
    // Same contract as `compute_accessible_name`: an id outside the DOM has no description.
    if id >= dom.nodes.len() {
        return String::new();
    }
    let Some(raw) = dom.attr(id, "aria-describedby") else {
        return String::new();
    };
    let mut visited = BTreeSet::new();
    visited.insert(id);
    resolve_idrefs_name(dom, raw, &mut visited)
}

fn compute_name_inner(
    dom: &Dom,
    id: NodeId,
    from_reference: bool,
    visited: &mut BTreeSet<NodeId>,
) -> String {
    if id >= dom.nodes.len() || !visited.insert(id) {
        return String::new();
    }

    let result = match &dom.nodes[id].kind {
        Kind::Document => document_title(dom),
        Kind::Text(t) => normalize_ws(t),
        Kind::Element { tag, attrs } => {
            // 1. aria-labelledby (only when not already recursing from another aria-labelledby,
            //    per AccName 1.2 §4.3.1 step 2B).
            if !from_reference {
                if let Some(ids) = find_attr(attrs, "aria-labelledby") {
                    let labelled = resolve_idrefs_name(dom, ids, visited);
                    if !labelled.is_empty() {
                        visited.remove(&id);
                        return labelled;
                    }
                }
            }

            // 2. aria-label
            if let Some(label) = find_attr(attrs, "aria-label") {
                let norm = normalize_ws(label);
                if !norm.is_empty() {
                    visited.remove(&id);
                    return norm;
                }
            }

            // 3. Native host-language labeling (label[for], wrapping <label>, alt, legend,
            //    figcaption, caption, input[type=submit|reset|button] value).
            let native = compute_native_label(dom, id, tag, attrs, visited);
            if !native.is_empty() {
                visited.remove(&id);
                return native;
            }

            // 4. title attribute
            if let Some(title) = find_attr(attrs, "title") {
                let norm = normalize_ws(title);
                if !norm.is_empty() {
                    visited.remove(&id);
                    return norm;
                }
            }

            // 4b. placeholder fallback for text inputs / textarea
            if tag.eq_ignore_ascii_case("input") || tag.eq_ignore_ascii_case("textarea") {
                if let Some(ph) = find_attr(attrs, "placeholder") {
                    let norm = normalize_ws(ph);
                    if !norm.is_empty() {
                        visited.remove(&id);
                        return norm;
                    }
                }
            }

            // 5. Text content fallback (for roles supporting name-from-content, or
            //    when referenced via aria-labelledby / aria-describedby).
            let role = resolve_role_in_dom(dom, id);
            if from_reference || role.supports_name_from_content() {
                collect_name_from_contents(dom, id, visited)
            } else {
                String::new()
            }
        }
    };

    visited.remove(&id);
    result
}

fn resolve_idrefs_name(dom: &Dom, raw: &str, visited: &mut BTreeSet<NodeId>) -> String {
    let mut parts = Vec::new();
    for ref_id in raw.split_ascii_whitespace() {
        if let Some(target) = dom.by_id(Dom::ROOT, ref_id) {
            let text = compute_name_inner(dom, target, true, visited);
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    normalize_ws(&parts.join(" "))
}

fn compute_native_label(
    dom: &Dom,
    id: NodeId,
    tag: &str,
    attrs: &[(String, String)],
    visited: &mut BTreeSet<NodeId>,
) -> String {
    let lower = tag.to_ascii_lowercase();

    // <img alt>, <area alt>, <input type="image" alt>
    if lower == "img"
        || lower == "area"
        || (lower == "input"
            && find_attr(attrs, "type")
                .map_or(false, |t| t.eq_ignore_ascii_case("image")))
    {
        if let Some(alt) = find_attr(attrs, "alt") {
            let norm = normalize_ws(alt);
            if !norm.is_empty() {
                return norm;
            }
        }
    }

    // Labelable form controls: <label for="id"> or wrapping <label>.
    if is_labelable_control(&lower, attrs) {
        if let Some(el_id) = find_attr(attrs, "id") {
            if !el_id.is_empty() {
                let mut label_parts = Vec::new();
                for node_id in dom.descendants(Dom::ROOT) {
                    if dom.tag(node_id).map_or(false, |t| t.eq_ignore_ascii_case("label"))
                        && dom.attr(node_id, "for") == Some(el_id)
                    {
                        let text = collect_label_text(dom, node_id, id, visited);
                        if !text.is_empty() {
                            label_parts.push(text);
                        }
                    }
                }
                if !label_parts.is_empty() {
                    return normalize_ws(&label_parts.join(" "));
                }
            }
        }

        // Wrapping <label> ancestor.
        let mut cur = dom.nodes[id].parent;
        while let Some(p) = cur {
            if dom.tag(p).map_or(false, |t| t.eq_ignore_ascii_case("label")) {
                let text = collect_label_text(dom, p, id, visited);
                if !text.is_empty() {
                    return text;
                }
                break;
            }
            cur = dom.nodes[p].parent;
        }
    }

    // <input type="button|submit|reset" value="...">
    if lower == "input" {
        let ty = find_attr(attrs, "type")
            .map(|t| t.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ty.as_str(), "button" | "submit" | "reset") {
            if let Some(val) = find_attr(attrs, "value") {
                let norm = normalize_ws(val);
                if !norm.is_empty() {
                    return norm;
                }
            }
            if ty == "submit" {
                return String::from("Submit");
            }
            if ty == "reset" {
                return String::from("Reset");
            }
        }
    }

    // <fieldset> -> first <legend> child
    if lower == "fieldset" {
        for c in dom.element_children(id) {
            if dom.tag(c).map_or(false, |t| t.eq_ignore_ascii_case("legend")) {
                let text = collect_name_from_contents(dom, c, visited);
                if !text.is_empty() {
                    return text;
                }
                break;
            }
        }
    }

    // <figure> -> <figcaption> child
    if lower == "figure" {
        for c in dom.element_children(id) {
            if dom.tag(c).map_or(false, |t| t.eq_ignore_ascii_case("figcaption")) {
                let text = collect_name_from_contents(dom, c, visited);
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }

    // <table> -> <caption> child
    if lower == "table" {
        for c in dom.element_children(id) {
            if dom.tag(c).map_or(false, |t| t.eq_ignore_ascii_case("caption")) {
                let text = collect_name_from_contents(dom, c, visited);
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }

    String::new()
}

fn collect_label_text(
    dom: &Dom,
    label_id: NodeId,
    control_id: NodeId,
    visited: &mut BTreeSet<NodeId>,
) -> String {
    let mut parts = Vec::new();
    for &child in &dom.nodes[label_id].children {
        if child == control_id {
            continue;
        }
        collect_content_part(dom, child, Some(control_id), visited, &mut parts);
    }
    normalize_ws(&parts.join(" "))
}

fn collect_name_from_contents(
    dom: &Dom,
    id: NodeId,
    visited: &mut BTreeSet<NodeId>,
) -> String {
    let mut parts = Vec::new();
    for &child in &dom.nodes[id].children {
        collect_content_part(dom, child, None, visited, &mut parts);
    }
    normalize_ws(&parts.join(" "))
}

fn collect_content_part(
    dom: &Dom,
    id: NodeId,
    skip_id: Option<NodeId>,
    visited: &mut BTreeSet<NodeId>,
    out: &mut Vec<String>,
) {
    if Some(id) == skip_id || id >= dom.nodes.len() {
        return;
    }
    match &dom.nodes[id].kind {
        Kind::Text(t) => {
            let norm = normalize_ws(t);
            if !norm.is_empty() {
                out.push(norm);
            }
        }
        Kind::Element { tag, attrs } => {
            if is_pruned_subtree(dom, None, id, tag, attrs) {
                return;
            }
            // Embedded img/input with alt or aria-label contributes its name.
            if let Some(al) = find_attr(attrs, "aria-label") {
                let norm = normalize_ws(al);
                if !norm.is_empty() {
                    out.push(norm);
                    return;
                }
            }
            if tag.eq_ignore_ascii_case("img") {
                if let Some(alt) = find_attr(attrs, "alt") {
                    let norm = normalize_ws(alt);
                    if !norm.is_empty() {
                        out.push(norm);
                    }
                }
                return;
            }
            for &child in &dom.nodes[id].children {
                collect_content_part(dom, child, skip_id, visited, out);
            }
        }
        Kind::Document => {}
    }
}

// ---------------------------------------------------------------------------
// Helpers: pruning, focusability, formatting
// ---------------------------------------------------------------------------

fn is_pruned_subtree(
    _dom: &Dom,
    styles: Option<&[Option<Style>]>,
    dom_id: NodeId,
    tag: &str,
    attrs: &[(String, String)],
) -> bool {
    // Metadata / non-rendered tags
    if matches!(
        tag.to_ascii_lowercase().as_str(),
        "head" | "meta" | "link" | "style" | "script" | "title" | "base" | "template" | "noscript"
    ) {
        return true;
    }

    // <input type="hidden">
    if tag.eq_ignore_ascii_case("input")
        && find_attr(attrs, "type").map_or(false, |t| t.trim().eq_ignore_ascii_case("hidden"))
    {
        return true;
    }

    // HTML `hidden` attribute
    if find_attr(attrs, "hidden").is_some() {
        return true;
    }

    // `aria-hidden="true"`
    if find_attr(attrs, "aria-hidden")
        .map_or(false, |v| v.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }

    // Computed CSS `display: none` or `visibility: hidden`
    if let Some(style_slice) = styles {
        if let Some(Some(s)) = style_slice.get(dom_id) {
            if s.display == Display::None || s.hidden {
                return true;
            }
        }
    } else if let Some(inline_style) = find_attr(attrs, "style") {
        // Fallback inline style check when computed styles were not supplied.
        if inline_style_hides(inline_style) {
            return true;
        }
    }

    false
}

fn inline_style_hides(style_attr: &str) -> bool {
    let mut display_none = false;
    let mut visibility_hidden = false;
    for decl in style_attr.split(';') {
        let Some((prop, val)) = decl.split_once(':') else {
            continue;
        };
        let p = prop.trim().to_ascii_lowercase();
        let v = val
            .trim()
            .trim_end_matches("!important")
            .trim()
            .to_ascii_lowercase();
        if p == "display" {
            display_none = v == "none";
        } else if p == "visibility" {
            visibility_hidden = v == "hidden" || v == "collapse";
        }
    }
    display_none || visibility_hidden
}

fn is_labelable_control(lower_tag: &str, attrs: &[(String, String)]) -> bool {
    match lower_tag {
        "button" | "select" | "textarea" | "meter" | "output" | "progress" => true,
        "input" => !find_attr(attrs, "type")
            .map_or(false, |t| t.trim().eq_ignore_ascii_case("hidden")),
        _ => false,
    }
}

fn parse_tabindex(attrs: &[(String, String)]) -> Option<i32> {
    find_attr(attrs, "tabindex").and_then(|v| v.trim().parse::<i32>().ok())
}

fn is_natively_focusable(tag: &str, attrs: &[(String, String)]) -> bool {
    match tag.to_ascii_lowercase().as_str() {
        "a" | "area" => find_attr(attrs, "href").is_some(),
        "button" | "select" | "textarea" | "summary" | "iframe" => true,
        "input" => !find_attr(attrs, "type")
            .map_or(false, |t| t.trim().eq_ignore_ascii_case("hidden")),
        _ => find_attr(attrs, "contenteditable")
            .map_or(false, |v| !v.trim().eq_ignore_ascii_case("false")),
    }
}

fn is_keyboard_focusable(
    tag: &str,
    attrs: &[(String, String)],
    props: &AriaProps,
    tabindex: Option<i32>,
) -> bool {
    if props.disabled {
        return false;
    }
    match tabindex {
        Some(t) if t < 0 => false,
        Some(_) => true,
        None => is_natively_focusable(tag, attrs),
    }
}

fn has_notable_aria_state(props: &AriaProps) -> bool {
    props.expanded.is_some()
        || props.checked.is_some()
        || props.pressed.is_some()
        || props.selected.is_some()
        || props.disabled
        || props.invalid
        || props.modal
        || props.valuenow.is_some()
        || props.current.is_some()
}

fn document_title(dom: &Dom) -> String {
    if let Some(title_id) = dom.find("title") {
        normalize_ws(&dom.text_content(title_id))
    } else {
        String::new()
    }
}

fn find_attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn normalize_ws(s: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !out.is_empty() && !prev_ws {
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

fn escape_text(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aria_roles::TriState;
    use crate::parse::parse;

    #[test]
    fn accname_precedence_labelledby_label_native_title_content() {
        let html = r#"
            <span id="ext">External Label</span>
            <label for="inp_native">Native Label</label>
            <button id="b1" aria-labelledby="ext" aria-label="Aria" title="Title">Inner</button>
            <button id="b2" aria-label="Aria" title="Title">Inner</button>
            <input id="inp_native" type="text" title="Title" placeholder="PH">
            <img id="img1" alt="Company Logo" title="Ignored Title">
            <button id="b3" title="Tooltip Name">Inner</button>
            <button id="b4">  Click   Me  </button>
        "#;
        let dom = parse(html);

        // aria-labelledby > aria-label > title > text content
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "b1").unwrap()),
            "External Label"
        );
        // aria-label > title > text content
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "b2").unwrap()),
            "Aria"
        );
        // native <label for> > title > placeholder
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "inp_native").unwrap()),
            "Native Label"
        );
        // native alt > title
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "img1").unwrap()),
            "Company Logo"
        );
        // title > text content
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "b3").unwrap()),
            "Tooltip Name"
        );
        // normalized text content fallback
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "b4").unwrap()),
            "Click Me"
        );
    }

    #[test]
    fn accname_labelledby_resolves_hidden_target_and_prevents_cycles() {
        let html = r#"
            <span id="hid" style="display:none">Secret Heading</span>
            <div id="cyc1" aria-labelledby="cyc2">Loop</div>
            <div id="cyc2" aria-labelledby="cyc1">Loop2</div>
            <button id="btn" aria-labelledby="hid">Ignored</button>
        "#;
        let dom = parse(html);
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "btn").unwrap()),
            "Secret Heading"
        );
        // Cycle terminates safely without stack overflow.
        let _ = compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "cyc1").unwrap());
    }

    #[test]
    fn prunes_aria_hidden_display_none_and_visibility_hidden_subtrees() {
        let html = r#"
            <style>
                .gone { display: none; }
                .invis { visibility: hidden; }
            </style>
            <main>
                <h1>Visible Title</h1>
                <div aria-hidden="true"><button>Hidden ARIA</button></div>
                <div class="gone"><a href="/x">Hidden Display</a></div>
                <div class="invis"><button>Hidden Visibility</button></div>
                <div hidden><button>Hidden Attr</button></div>
                <button>Visible Action</button>
            </main>
        "#;
        let tree = A11yTree::from_html(html);
        let summary = tree.to_text_summary();
        assert!(summary.contains("Visible Title"), "summary={}", summary);
        assert!(summary.contains("Visible Action"), "summary={}", summary);
        assert!(!summary.contains("Hidden ARIA"), "summary={}", summary);
        assert!(!summary.contains("Hidden Display"), "summary={}", summary);
        assert!(!summary.contains("Hidden Visibility"), "summary={}", summary);
        assert!(!summary.contains("Hidden Attr"), "summary={}", summary);

        // Also verify inline style pruning when styles=None.
        let dom = parse(
            r#"<main><div style="display: none"><button>No</button></div><div style="visibility: hidden"><button>No2</button></div><button>Yes</button></main>"#,
        );
        let tree_no_styles = A11yTree::build_from_nodes(&dom, None);
        let text = tree_no_styles.to_text_summary();
        assert!(text.contains("Yes"));
        assert!(!text.contains("No"));
    }

    #[test]
    fn preserves_semantic_hierarchy_and_landmarks() {
        let html = r#"
            <title>Dashboard</title>
            <header><nav aria-label="Primary"><a href="/">Home</a></nav></header>
            <main>
                <div role="presentation"><h2>Section</h2></div>
                <ul><li>One</li><li>Two</li></ul>
            </main>
            <footer>Copyright</footer>
        "#;
        let tree = A11yTree::from_html(html);
        assert_eq!(tree.root().role, AriaRole::RootWebArea);
        assert_eq!(tree.root().name, "Dashboard");

        let landmark_roles: Vec<AriaRole> = tree
            .landmarks()
            .into_iter()
            .map(|id| tree.nodes[id].role)
            .collect();
        assert_eq!(
            landmark_roles,
            alloc::vec![
                AriaRole::Banner,
                AriaRole::Navigation,
                AriaRole::Main,
                AriaRole::ContentInfo
            ]
        );

        // Presentation wrapper was unwrapped so h2 is a direct child of main.
        let main_node = tree
            .nodes
            .iter()
            .find(|n| n.role == AriaRole::Main)
            .unwrap();
        let child_roles: Vec<AriaRole> = main_node
            .children
            .iter()
            .map(|&c| tree.nodes[c].role)
            .collect();
        assert_eq!(child_roles, alloc::vec![AriaRole::Heading, AriaRole::List]);
    }

    #[test]
    fn focus_walker_orders_positive_tabindex_then_zero_and_native_skips_disabled_and_neg1() {
        let html = r#"
            <button id="native1">Native 1</button>
            <button id="pos2" tabindex="2">Pos 2</button>
            <button id="neg" tabindex="-1">Skip Neg</button>
            <button id="dis" disabled>Skip Disabled</button>
            <div id="aria_dis" tabindex="0" aria-disabled="true">Skip Aria Disabled</div>
            <div id="pos1_a" tabindex="1">Pos 1A</div>
            <a id="zero" href="/a" tabindex="0">Zero</a>
            <div id="pos1_b" tabindex="1">Pos 1B</div>
            <input id="native2" type="text" aria-label="Search">
            <div aria-hidden="true"><button id="hid">Skip Hidden</button></div>
        "#;
        let dom = parse(html);
        let styles = crate::styles(&dom, &[], 1280, 720);
        let tree = A11yTree::build_from_nodes(&dom, Some(&styles));
        let mut walker = FocusWalker::new(&tree);

        let ordered_ids: Vec<&str> = walker
            .order()
            .iter()
            .map(|&id| dom.attr(tree.nodes[id].dom_id, "id").unwrap())
            .collect();
        assert_eq!(
            ordered_ids,
            alloc::vec!["pos1_a", "pos1_b", "pos2", "native1", "zero", "native2"]
        );

        // Step forward and backward through walker.
        assert_eq!(walker.current(), None);
        let first = walker.next().unwrap();
        assert_eq!(dom.attr(tree.nodes[first].dom_id, "id"), Some("pos1_a"));
        let second = walker.next().unwrap();
        assert_eq!(dom.attr(tree.nodes[second].dom_id, "id"), Some("pos1_b"));
        assert_eq!(walker.prev(), Some(first));
        assert_eq!(walker.prev(), None);
        // Wrapping backward from first wraps to last ("native2").
        let wrapped = walker.prev_wrapping().unwrap();
        assert_eq!(dom.attr(tree.nodes[wrapped].dom_id, "id"), Some("native2"));
        // Wrapping forward from last wraps back to first ("pos1_a").
        assert_eq!(walker.next_wrapping(), Some(first));
        assert!(walker.focus(second));
        assert_eq!(walker.current(), Some(second));
    }

    #[test]
    fn live_region_diff_prioritizes_assertive_and_detects_mutations() {
        let mut dom = parse(
            r#"
            <div id="status" aria-live="polite" aria-atomic="true">Ready</div>
            <div id="alert" role="alert"></div>
            <div id="log" aria-live="polite">Line 1</div>
            "#,
        );
        let old_tree = A11yTree::build_from_nodes(&dom, None);

        // Mutate polite status, assertive alert, and append to non-atomic log.
        let status_id = dom.by_id(Dom::ROOT, "status").unwrap();
        let alert_id = dom.by_id(Dom::ROOT, "alert").unwrap();
        let log_id = dom.by_id(Dom::ROOT, "log").unwrap();
        dom.set_text(status_id, "Saved 3 items");
        dom.set_text(alert_id, "Connection lost!");
        dom.set_text(log_id, "Line 1 Line 2");

        let new_tree = A11yTree::build_from_nodes(&dom, None);
        let mut diff = LiveRegionDiff::diff(&old_tree, &new_tree);

        assert_eq!(diff.len(), 3);
        // Assertive alert comes first.
        let a1 = diff.pop_next().unwrap();
        assert_eq!(a1.politeness, AriaLive::Assertive);
        assert_eq!(a1.role, AriaRole::Alert);
        assert_eq!(a1.text, "Connection lost!");

        // Polite atomic status announces full new text.
        let a2 = diff.pop_next().unwrap();
        assert_eq!(a2.politeness, AriaLive::Polite);
        assert_eq!(a2.text, "Saved 3 items");
        assert!(a2.atomic);

        // Non-atomic log announces incremental appended suffix.
        let a3 = diff.pop_next().unwrap();
        assert_eq!(a3.politeness, AriaLive::Polite);
        assert_eq!(a3.text, "Line 2");
        assert!(!a3.atomic);

        // Diffing identical trees produces no announcements.
        assert!(LiveRegionDiff::diff(&new_tree, &new_tree).is_empty());
    }

    #[test]
    fn screen_reader_text_and_json_serialization() {
        let html = r#"
            <main>
                <h1>Settings</h1>
                <input type="checkbox" checked aria-label='Dark "Mode"'>
                <button disabled aria-expanded="false" aria-describedby="hint">Save</button>
                <span id="hint">Persists preferences</span>
                <div role="slider" aria-label="Gain" aria-valuenow="75" aria-valuemin="0" aria-valuemax="100" tabindex="0"></div>
            </main>
        "#;
        let tree = A11yTree::from_html(html);

        let text = tree.to_text_summary();
        assert!(text.contains("heading(level=1) \"Settings\""), "text={}", text);
        assert!(text.contains("checkbox \"Dark \\\"Mode\\\"\" [checked=true]"), "text={}", text);
        assert!(text.contains("button \"Save\" [disabled, expanded=false, desc=\"Persists preferences\"]"), "text={}", text);
        assert!(text.contains("slider \"Gain\" [value=75]"), "text={}", text);

        let json = tree.to_json();
        assert!(json.starts_with("{\"id\":0,\"dom_id\":0,\"role\":\"rootWebArea\""));
        assert!(json.contains("\"role\":\"heading\",\"name\":\"Settings\",\"level\":1"));
        assert!(json.contains("\"role\":\"checkbox\",\"name\":\"Dark \\\"Mode\\\"\",\"focusable\":true,\"checked\":\"true\""));
        assert!(json.contains("\"role\":\"button\",\"name\":\"Save\",\"description\":\"Persists preferences\",\"disabled\":true,\"expanded\":false"));
        assert!(json.contains("\"role\":\"slider\",\"name\":\"Gain\",\"focusable\":true,\"tabindex\":0,\"valuenow\":75,\"valuemin\":0,\"valuemax\":100"));

        // Verify checkbox TriState parsed cleanly.
        let chk = tree
            .nodes
            .iter()
            .find(|n| n.role == AriaRole::Checkbox)
            .unwrap();
        assert_eq!(chk.props.checked, Some(TriState::True));
    }

    #[test]
    fn wrapping_label_fieldset_legend_and_table_caption_names() {
        let html = r#"
            <label>Accept terms <input id="chk" type="checkbox"></label>
            <fieldset id="fs"><legend>Shipping Address</legend></fieldset>
            <table id="tbl"><caption>Quarterly Revenue</caption><tr><th scope="row">Q1</th><td>100</td></tr></table>
        "#;
        let dom = parse(html);
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "chk").unwrap()),
            "Accept terms"
        );
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "fs").unwrap()),
            "Shipping Address"
        );
        assert_eq!(
            compute_accessible_name(&dom, dom.by_id(Dom::ROOT, "tbl").unwrap()),
            "Quarterly Revenue"
        );
        let tree = A11yTree::build_from_nodes(&dom, None);
        assert!(tree.nodes.iter().any(|n| n.role == AriaRole::RowHeader));
    }

    #[test]
    fn accessible_description_of_an_id_outside_the_dom_is_empty() {
        let dom = crate::parse::parse("<p aria-describedby=d>x</p><span id=d>help</span>");
        assert_eq!(compute_accessible_description(&dom, dom.nodes.len() + 3), "");
        assert_eq!(compute_accessible_name(&dom, dom.nodes.len() + 3), "");
    }
}
