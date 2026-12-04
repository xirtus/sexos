// SPDX-License-Identifier: GPL-3.0-only
//! W3C / WHATWG DOM Event Dispatch across light and shadow trees.
//!
//! Implements `#![no_std]` + `alloc` event propagation:
//! - Composed propagation path construction across `<slot>` projections and shadow boundaries
//! - Shadow-boundary retargeting of `event.target` (including nested shadow roots)
//! - `composed: true` vs `composed: false` shadow-boundary stopping
//! - `event.composed_path()` filtering for `Closed` shadow trees
//! - Three-phase execution: `Capturing` -> `AtTarget` -> `Bubbling`
//! - `stop_propagation()`, `stop_immediate_propagation()`, `prevent_default()`,
//!   plus `once` and `passive` listener semantics

use crate::dom::{Dom, NodeId};
use crate::shadow_dom::{ShadowDom, ShadowRootMode};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// W3C DOM Event propagation phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventPhase {
    /// Event is not currently being dispatched (`0`).
    None = 0,
    /// Descending from outermost root toward the target (`1`).
    Capturing = 1,
    /// Invoking listeners on the target (or retargeted shadow host) (`2`).
    AtTarget = 2,
    /// Ascending from target back toward the outermost root (`3`).
    Bubbling = 3,
}

/// A DOM event dispatched through [`EventDispatcher`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomEvent {
    /// Event type name (e.g. `"click"`, `"input"`, `"custom-select"`).
    pub event_type: String,
    /// Whether the event bubbles up through ancestor nodes.
    pub bubbles: bool,
    /// Whether `prevent_default()` can cancel the default action.
    pub cancelable: bool,
    /// Whether the event crosses shadow root boundaries into outer trees.
    pub composed: bool,
    /// Current retargeted `event.target` for the active listener's tree.
    pub target: Option<NodeId>,
    /// The node whose listeners are currently being invoked (`event.currentTarget`).
    pub current_target: Option<NodeId>,
    /// Current dispatch phase.
    pub event_phase: EventPhase,
    /// `true` if a non-passive listener called `prevent_default()` on a cancelable event.
    pub default_prevented: bool,
    /// `true` if `stop_propagation()` or `stop_immediate_propagation()` was called.
    pub propagation_stopped: bool,
    /// `true` if `stop_immediate_propagation()` was called.
    pub immediate_propagation_stopped: bool,
    /// `true` for user-agent generated events, `false` for synthetic script events.
    pub is_trusted: bool,
    /// Filtered `composedPath()` visible to the currently executing listener.
    composed_path_snapshot: Vec<NodeId>,
}

impl DomEvent {
    /// Creates a new synthetic [`DomEvent`].
    pub fn new(
        event_type: impl Into<String>,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
    ) -> Self {
        Self {
            event_type: event_type.into(),
            bubbles,
            cancelable,
            composed,
            target: None,
            current_target: None,
            event_phase: EventPhase::None,
            default_prevented: false,
            propagation_stopped: false,
            immediate_propagation_stopped: false,
            is_trusted: false,
            composed_path_snapshot: Vec::new(),
        }
    }

    /// Prevents further propagation to subsequent nodes in the path.
    /// Remaining listeners on the *same* `current_target` still run.
    pub fn stop_propagation(&mut self) {
        self.propagation_stopped = true;
    }

    /// Immediately halts all further listeners, including remaining listeners on
    /// the same `current_target`.
    pub fn stop_immediate_propagation(&mut self) {
        self.propagation_stopped = true;
        self.immediate_propagation_stopped = true;
    }

    /// Cancels the event's default action if `self.cancelable` is `true`.
    pub fn prevent_default(&mut self) {
        if self.cancelable {
            self.default_prevented = true;
        }
    }

    /// Returns the filtered `event.composedPath()` visible to the current listener.
    pub fn composed_path(&self) -> &[NodeId] {
        &self.composed_path_snapshot
    }
}

/// Options controlling event listener registration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListenerOptions {
    /// Listen during the capture phase instead of the bubble phase.
    pub capture: bool,
    /// Automatically remove the listener after its first invocation.
    pub once: bool,
    /// Listener promises not to cancel the event (`prevent_default()` is ignored).
    pub passive: bool,
}

impl ListenerOptions {
    pub const fn bubble() -> Self {
        Self {
            capture: false,
            once: false,
            passive: false,
        }
    }

    pub const fn capture() -> Self {
        Self {
            capture: true,
            once: false,
            passive: false,
        }
    }

    pub const fn with_once(mut self, once: bool) -> Self {
        self.once = once;
        self
    }

    pub const fn with_passive(mut self, passive: bool) -> Self {
        self.passive = passive;
        self
    }
}

/// Opaque handle returned by [`EventDispatcher::add_event_listener`].
pub type ListenerId = usize;

/// One node along the computed event propagation path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PropagationStep {
    /// The node at which listeners are invoked.
    pub node: NodeId,
    /// The retargeted `event.target` seen by listeners on `node`.
    pub retargeted_target: NodeId,
    /// `true` if `node` lives inside a `Closed` shadow tree.
    pub in_closed_shadow: bool,
}

/// Summary returned by [`EventDispatcher::dispatch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DispatchResult {
    /// Whether `default_prevented` was set by a non-passive listener.
    pub default_prevented: bool,
    /// Total number of listener callbacks invoked during dispatch.
    pub listeners_invoked: usize,
    /// The full bottom-up propagation path (`[target, ..., root]`).
    pub path: Vec<PropagationStep>,
}

/// WHATWG DOM §2.9 retargeting algorithm: retargets `target` against `current_target`.
///
/// Walks `a` upward across shadow hosts until `a` is either in the light document tree
/// or its enclosing shadow root is a shadow-including inclusive ancestor of `current_target`.
pub fn retarget(
    dom: &Dom,
    shadows: &ShadowDom,
    target: NodeId,
    current_target: NodeId,
) -> NodeId {
    let mut a = target;
    loop {
        let Some(sr) = shadows.shadow_root_of_node(dom, a) else {
            // `a` is in the light document tree; no further retargeting needed.
            return a;
        };
        if shadows.is_shadow_including_ancestor(dom, sr.root_node, current_target) {
            return a;
        }
        a = sr.host;
    }
}

/// Builds the bottom-up composed propagation path (`[target, ..., root]`) for an
/// event dispatched at `target`.
///
/// Respects:
/// - `<slot>` projection (light-DOM children assigned to a slot propagate through
///   the `<slot>` and its shadow tree ancestors up to the shadow root and host)
/// - `composed: true` (crosses shadow roots to their hosts all the way to `Dom::ROOT`)
/// - `composed: false` (stops at the shadow root that owns `target`, while still
///   allowing light-DOM nodes slotted into a shadow tree to propagate back to their
///   own light-DOM host and document)
pub fn build_propagation_path(
    dom: &Dom,
    shadows: &ShadowDom,
    target: NodeId,
    composed: bool,
) -> Vec<PropagationStep> {
    let mut raw_nodes = Vec::new();
    if target >= dom.nodes.len() {
        return Vec::new();
    }

    let target_root = shadows.tree_root(dom, target);
    let mut curr = target;

    loop {
        raw_nodes.push(curr);

        // 1. If `curr` is a shadow root container, decide whether to cross to its host.
        if let Some(sr) = shadows.shadow_root_by_root_node(curr) {
            if !composed && curr == target_root {
                // Non-composed event originating inside this shadow tree stops here.
                break;
            }
            curr = sr.host;
            continue;
        }

        // 2. If `curr` is a light-DOM child of a shadow host and assigned to a `<slot>`,
        //    the composed parent is that `<slot>` inside the host's shadow tree.
        if let Some(slot_id) = shadows.assigned_slot_internal(dom, curr) {
            curr = slot_id;
            continue;
        }

        // 3. Otherwise follow normal DOM parent pointer.
        match dom.nodes.get(curr).and_then(|n| n.parent) {
            Some(parent) => curr = parent,
            None => break,
        }
    }

    raw_nodes
        .into_iter()
        .map(|node| {
            let retargeted_target = retarget(dom, shadows, target, node);
            let in_closed_shadow = shadows
                .shadow_root_of_node(dom, node)
                .map_or(false, |sr| sr.mode == ShadowRootMode::Closed);
            PropagationStep {
                node,
                retargeted_target,
                in_closed_shadow,
            }
        })
        .collect()
}

/// Filters `full_path` to produce `event.composedPath()` as visible from `current_target`.
///
/// Nodes inside a [`ShadowRootMode::Closed`] shadow root are hidden unless that
/// shadow root is a shadow-including inclusive ancestor of `current_target`.
pub fn composed_path_for_listener(
    dom: &Dom,
    shadows: &ShadowDom,
    full_path: &[PropagationStep],
    current_target: NodeId,
) -> Vec<NodeId> {
    let mut visible = Vec::with_capacity(full_path.len());
    for step in full_path {
        if step.in_closed_shadow {
            if let Some(sr) = shadows.shadow_root_of_node(dom, step.node) {
                if !shadows.is_shadow_including_ancestor(dom, sr.root_node, current_target) {
                    continue;
                }
            }
        }
        visible.push(step.node);
    }
    visible
}

struct ListenerEntry {
    id: ListenerId,
    options: ListenerOptions,
    callback: Box<dyn FnMut(&mut DomEvent)>,
}

/// Manages registered DOM event listeners and executes W3C three-phase event dispatch.
#[derive(Default)]
pub struct EventDispatcher {
    next_id: ListenerId,
    listeners: BTreeMap<(NodeId, String), Vec<ListenerEntry>>,
}

impl EventDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an event listener on `node` for `event_type`.
    pub fn add_event_listener<F>(
        &mut self,
        node: NodeId,
        event_type: &str,
        options: ListenerOptions,
        callback: F,
    ) -> ListenerId
    where
        F: FnMut(&mut DomEvent) + 'static,
    {
        self.next_id += 1;
        let id = self.next_id;
        let key = (node, String::from(event_type));
        self.listeners.entry(key).or_default().push(ListenerEntry {
            id,
            options,
            callback: Box::new(callback),
        });
        id
    }

    /// Removes a previously registered listener by [`ListenerId`].
    /// Returns `true` if a listener was found and removed.
    pub fn remove_event_listener(&mut self, id: ListenerId) -> bool {
        for list in self.listeners.values_mut() {
            if let Some(pos) = list.iter().position(|e| e.id == id) {
                list.remove(pos);
                return true;
            }
        }
        false
    }

    /// Dispatches `event` at `target` across `dom` and `shadows`, executing
    /// capture -> target -> bubble listeners in W3C order.
    pub fn dispatch(
        &mut self,
        dom: &Dom,
        shadows: &ShadowDom,
        target: NodeId,
        event: &mut DomEvent,
    ) -> DispatchResult {
        event.propagation_stopped = false;
        event.immediate_propagation_stopped = false;
        event.default_prevented = false;

        let path = build_propagation_path(dom, shadows, target, event.composed);
        let mut listeners_invoked = 0usize;

        // Pass 1: Capture phase (outermost root -> target).
        for step in path.iter().rev() {
            if event.propagation_stopped {
                break;
            }
            let phase = if step.node == step.retargeted_target {
                EventPhase::AtTarget
            } else {
                EventPhase::Capturing
            };
            listeners_invoked +=
                self.invoke_at_step(dom, shadows, &path, *step, phase, true, event);
        }

        // Pass 2: Bubble phase (target -> outermost root).
        for step in path.iter() {
            if event.propagation_stopped {
                break;
            }
            let is_at_target = step.node == step.retargeted_target;
            if !is_at_target && !event.bubbles {
                continue;
            }
            let phase = if is_at_target {
                EventPhase::AtTarget
            } else {
                EventPhase::Bubbling
            };
            listeners_invoked +=
                self.invoke_at_step(dom, shadows, &path, *step, phase, false, event);
        }

        // Reset transient dispatch fields after completion.
        event.event_phase = EventPhase::None;
        event.current_target = None;
        event.composed_path_snapshot.clear();

        DispatchResult {
            default_prevented: event.default_prevented,
            listeners_invoked,
            path,
        }
    }

    fn invoke_at_step(
        &mut self,
        dom: &Dom,
        shadows: &ShadowDom,
        full_path: &[PropagationStep],
        step: PropagationStep,
        phase: EventPhase,
        want_capture: bool,
        event: &mut DomEvent,
    ) -> usize {
        let key = (step.node, event.event_type.clone());
        let Some(entries) = self.listeners.get_mut(&key) else {
            return 0;
        };

        event.target = Some(step.retargeted_target);
        event.current_target = Some(step.node);
        event.event_phase = phase;
        event.composed_path_snapshot =
            composed_path_for_listener(dom, shadows, full_path, step.node);

        let mut invoked = 0usize;
        let mut once_ids_to_remove: Vec<ListenerId> = Vec::new();

        for entry in entries.iter_mut() {
            if event.immediate_propagation_stopped {
                break;
            }
            if entry.options.capture != want_capture {
                continue;
            }
            if entry.options.once {
                once_ids_to_remove.push(entry.id);
            }

            let prev_default_prevented = event.default_prevented;
            (entry.callback)(event);
            if entry.options.passive {
                // Passive listeners cannot cancel default actions.
                event.default_prevented = prev_default_prevented;
            }
            invoked += 1;
        }

        if !once_ids_to_remove.is_empty() {
            entries.retain(|e| !once_ids_to_remove.contains(&e.id));
        }

        invoked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Kind;
    use crate::shadow_dom::{ShadowDom, ShadowRootMode};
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
    fn capture_target_bubble_order_and_phases() {
        let mut dom = Dom::new();
        let parent = dom.add(Dom::ROOT, elem("div", &[]));
        let child = dom.add(parent, elem("button", &[]));
        let shadows = ShadowDom::new();

        let log: Rc<RefCell<Vec<(&'static str, EventPhase, Option<NodeId>, Option<NodeId>)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let mut dispatcher = EventDispatcher::new();

        let record = |name: &'static str,
                      log: Rc<
            RefCell<Vec<(&'static str, EventPhase, Option<NodeId>, Option<NodeId>)>>,
        >| {
            move |e: &mut DomEvent| {
                log.borrow_mut()
                    .push((name, e.event_phase, e.target, e.current_target));
            }
        };

        dispatcher.add_event_listener(
            Dom::ROOT,
            "click",
            ListenerOptions::capture(),
            record("doc-cap", Rc::clone(&log)),
        );
        dispatcher.add_event_listener(
            parent,
            "click",
            ListenerOptions::capture(),
            record("parent-cap", Rc::clone(&log)),
        );
        dispatcher.add_event_listener(
            child,
            "click",
            ListenerOptions::capture(),
            record("child-cap", Rc::clone(&log)),
        );
        dispatcher.add_event_listener(
            child,
            "click",
            ListenerOptions::bubble(),
            record("child-bub", Rc::clone(&log)),
        );
        dispatcher.add_event_listener(
            parent,
            "click",
            ListenerOptions::bubble(),
            record("parent-bub", Rc::clone(&log)),
        );
        dispatcher.add_event_listener(
            Dom::ROOT,
            "click",
            ListenerOptions::bubble(),
            record("doc-bub", Rc::clone(&log)),
        );

        let mut ev = DomEvent::new("click", true, true, true);
        let res = dispatcher.dispatch(&dom, &shadows, child, &mut ev);
        assert_eq!(res.listeners_invoked, 6);
        assert_eq!(ev.event_phase, EventPhase::None);
        assert_eq!(ev.current_target, None);

        assert_eq!(
            *log.borrow(),
            vec![
                ("doc-cap", EventPhase::Capturing, Some(child), Some(Dom::ROOT)),
                ("parent-cap", EventPhase::Capturing, Some(child), Some(parent)),
                ("child-cap", EventPhase::AtTarget, Some(child), Some(child)),
                ("child-bub", EventPhase::AtTarget, Some(child), Some(child)),
                ("parent-bub", EventPhase::Bubbling, Some(child), Some(parent)),
                ("doc-bub", EventPhase::Bubbling, Some(child), Some(Dom::ROOT)),
            ]
        );
    }

    #[test]
    fn shadow_retargeting_and_nested_shadow_boundaries() {
        let mut dom = Dom::new();
        let outer_host = dom.add(Dom::ROOT, elem("ytd-app", &[]));
        let mut shadows = ShadowDom::new();

        let outer_sr = shadows
            .attach_shadow(&mut dom, outer_host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let inner_host = dom.add(outer_sr, elem("ytd-player", &[]));

        let inner_sr = shadows
            .attach_shadow(&mut dom, inner_host, ShadowRootMode::Closed)
            .unwrap()
            .root_node;
        let play_btn = dom.add(inner_sr, elem("button", &[]));

        let seen: Rc<RefCell<Vec<(NodeId, Option<NodeId>, EventPhase, Vec<NodeId>)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let mut dispatcher = EventDispatcher::new();

        for &node in &[play_btn, inner_sr, inner_host, outer_sr, outer_host, Dom::ROOT] {
            let seen_c = Rc::clone(&seen);
            dispatcher.add_event_listener(node, "click", ListenerOptions::bubble(), move |e| {
                seen_c.borrow_mut().push((
                    node,
                    e.target,
                    e.event_phase,
                    e.composed_path().to_vec(),
                ));
            });
        }

        let mut ev = DomEvent::new("click", true, true, true);
        dispatcher.dispatch(&dom, &shadows, play_btn, &mut ev);

        let records = seen.borrow();
        assert_eq!(records.len(), 6);

        // Inside inner closed shadow tree: sees `play_btn` as target, full path including inner_sr/play_btn.
        assert_eq!(records[0].0, play_btn);
        assert_eq!(records[0].1, Some(play_btn));
        assert_eq!(records[0].2, EventPhase::AtTarget);
        assert!(records[0].3.contains(&play_btn));
        assert!(records[0].3.contains(&inner_sr));

        assert_eq!(records[1].0, inner_sr);
        assert_eq!(records[1].1, Some(play_btn));
        assert_eq!(records[1].2, EventPhase::Bubbling);

        // At `inner_host` (in `outer_sr`): retargeted to `inner_host`, phase is AtTarget,
        // and closed `inner_sr`/`play_btn` are hidden from `composedPath()`.
        assert_eq!(records[2].0, inner_host);
        assert_eq!(records[2].1, Some(inner_host));
        assert_eq!(records[2].2, EventPhase::AtTarget);
        assert!(!records[2].3.contains(&play_btn));
        assert!(!records[2].3.contains(&inner_sr));
        assert!(records[2].3.contains(&inner_host));
        assert!(records[2].3.contains(&outer_sr));

        // At `outer_sr`: target is still `inner_host`.
        assert_eq!(records[3].0, outer_sr);
        assert_eq!(records[3].1, Some(inner_host));
        assert_eq!(records[3].2, EventPhase::Bubbling);

        // At `outer_host` (light DOM): retargeted to `outer_host`, phase is AtTarget.
        assert_eq!(records[4].0, outer_host);
        assert_eq!(records[4].1, Some(outer_host));
        assert_eq!(records[4].2, EventPhase::AtTarget);
        // `outer_sr` is Open so it stays in composedPath, while closed `inner_sr` is hidden.
        assert!(records[4].3.contains(&outer_sr));
        assert!(!records[4].3.contains(&inner_sr));

        // At `Dom::ROOT`: target is `outer_host`, phase is Bubbling.
        assert_eq!(records[5].0, Dom::ROOT);
        assert_eq!(records[5].1, Some(outer_host));
        assert_eq!(records[5].2, EventPhase::Bubbling);
    }

    #[test]
    fn composed_false_stops_at_shadow_boundary() {
        let mut dom = Dom::new();
        let host = dom.add(Dom::ROOT, elem("x-widget", &[]));
        let mut shadows = ShadowDom::new();
        let sr = shadows
            .attach_shadow(&mut dom, host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let inner = dom.add(sr, elem("span", &[]));

        let visited: Rc<RefCell<Vec<NodeId>>> = Rc::new(RefCell::new(Vec::new()));
        let mut dispatcher = EventDispatcher::new();

        for &node in &[inner, sr, host, Dom::ROOT] {
            let v = Rc::clone(&visited);
            dispatcher.add_event_listener(node, "slotchange", ListenerOptions::bubble(), move |_| {
                v.borrow_mut().push(node);
            });
        }

        // `composed: false` stops at `sr` and never reaches `host` or `Dom::ROOT`.
        let mut ev = DomEvent::new("slotchange", true, false, false);
        dispatcher.dispatch(&dom, &shadows, inner, &mut ev);
        assert_eq!(*visited.borrow(), vec![inner, sr]);
    }

    #[test]
    fn slotted_light_node_propagates_through_slot_even_when_composed_false() {
        let mut dom = Dom::new();
        let host = dom.add(Dom::ROOT, elem("x-panel", &[]));
        let light_btn = dom.add(host, elem("button", &[]));

        let mut shadows = ShadowDom::new();
        let sr = shadows
            .attach_shadow(&mut dom, host, ShadowRootMode::Open)
            .unwrap()
            .root_node;
        let slot = dom.add(sr, elem("slot", &[]));

        let visited: Rc<RefCell<Vec<(NodeId, Option<NodeId>)>>> = Rc::new(RefCell::new(Vec::new()));
        let mut dispatcher = EventDispatcher::new();
        for &node in &[light_btn, slot, sr, host, Dom::ROOT] {
            let v = Rc::clone(&visited);
            dispatcher.add_event_listener(node, "custom", ListenerOptions::bubble(), move |e| {
                v.borrow_mut().push((node, e.target));
            });
        }

        let mut ev = DomEvent::new("custom", true, false, false);
        dispatcher.dispatch(&dom, &shadows, light_btn, &mut ev);

        // Light-DOM target is NOT retargeted and crosses back to its own light-DOM host & document.
        assert_eq!(
            *visited.borrow(),
            vec![
                (light_btn, Some(light_btn)),
                (slot, Some(light_btn)),
                (sr, Some(light_btn)),
                (host, Some(light_btn)),
                (Dom::ROOT, Some(light_btn)),
            ]
        );
    }

    #[test]
    fn stop_propagation_stop_immediate_prevent_default_passive_and_once() {
        let mut dom = Dom::new();
        let parent = dom.add(Dom::ROOT, elem("div", &[]));
        let child = dom.add(parent, elem("a", &[]));
        let shadows = ShadowDom::new();

        // 1. `stop_propagation()` runs sibling listeners on same node, blocks parent.
        let calls: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let mut disp = EventDispatcher::new();
        {
            let c = Rc::clone(&calls);
            disp.add_event_listener(child, "click", ListenerOptions::bubble(), move |e| {
                c.borrow_mut().push("child-1");
                e.stop_propagation();
            });
        }
        {
            let c = Rc::clone(&calls);
            disp.add_event_listener(child, "click", ListenerOptions::bubble(), move |_| {
                c.borrow_mut().push("child-2");
            });
        }
        {
            let c = Rc::clone(&calls);
            disp.add_event_listener(parent, "click", ListenerOptions::bubble(), move |_| {
                c.borrow_mut().push("parent");
            });
        }
        let mut ev = DomEvent::new("click", true, true, true);
        disp.dispatch(&dom, &shadows, child, &mut ev);
        assert_eq!(*calls.borrow(), vec!["child-1", "child-2"]);

        // 2. `stop_immediate_propagation()` blocks even sibling listeners on the same node.
        let calls2: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let mut disp2 = EventDispatcher::new();
        {
            let c = Rc::clone(&calls2);
            disp2.add_event_listener(child, "click", ListenerOptions::bubble(), move |e| {
                c.borrow_mut().push("first");
                e.stop_immediate_propagation();
            });
        }
        {
            let c = Rc::clone(&calls2);
            disp2.add_event_listener(child, "click", ListenerOptions::bubble(), move |_| {
                c.borrow_mut().push("second");
            });
        }
        let mut ev2 = DomEvent::new("click", true, true, true);
        disp2.dispatch(&dom, &shadows, child, &mut ev2);
        assert_eq!(*calls2.borrow(), vec!["first"]);

        // 3. `passive: true` ignores `prevent_default()`, non-passive honors it, `once: true` fires once.
        let count: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
        let mut disp3 = EventDispatcher::new();
        disp3.add_event_listener(
            child,
            "wheel",
            ListenerOptions::bubble().with_passive(true),
            |e| {
                e.prevent_default();
            },
        );
        let mut ev_passive = DomEvent::new("wheel", true, true, true);
        let res_p = disp3.dispatch(&dom, &shadows, child, &mut ev_passive);
        assert!(!res_p.default_prevented);

        let c3 = Rc::clone(&count);
        disp3.add_event_listener(
            child,
            "wheel",
            ListenerOptions::bubble().with_once(true),
            move |e| {
                *c3.borrow_mut() += 1;
                e.prevent_default();
            },
        );
        let mut ev_once1 = DomEvent::new("wheel", true, true, true);
        let res1 = disp3.dispatch(&dom, &shadows, child, &mut ev_once1);
        assert!(res1.default_prevented);
        assert_eq!(*count.borrow(), 1);

        // Second dispatch: the `once` listener was removed, only passive remains.
        let mut ev_once2 = DomEvent::new("wheel", true, true, true);
        let res2 = disp3.dispatch(&dom, &shadows, child, &mut ev_once2);
        assert!(!res2.default_prevented);
        assert_eq!(*count.borrow(), 1);
    }

    #[test]
    fn non_bubbling_event_runs_at_target_but_skips_ancestor_bubble() {
        let mut dom = Dom::new();
        let parent = dom.add(Dom::ROOT, elem("div", &[]));
        let input = dom.add(parent, elem("input", &[]));
        let shadows = ShadowDom::new();

        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let mut disp = EventDispatcher::new();

        for (node, opts, label) in [
            (parent, ListenerOptions::capture(), "parent-cap"),
            (input, ListenerOptions::bubble(), "input-target"),
            (parent, ListenerOptions::bubble(), "parent-bub"),
        ] {
            let l = Rc::clone(&log);
            disp.add_event_listener(node, "focus", opts, move |_| {
                l.borrow_mut().push(label);
            });
        }

        let mut ev = DomEvent::new("focus", false, false, true);
        disp.dispatch(&dom, &shadows, input, &mut ev);
        assert_eq!(*log.borrow(), vec!["parent-cap", "input-target"]);
    }
}
