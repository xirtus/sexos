// SPDX-License-Identifier: GPL-3.0-only
//! The SexOS web engine core: HTML in, positioned display list out.
//!
//! `parse` builds a [`dom::Dom`] from any input, `css` and `style` run the cascade,
//! `layout` produces a [`layout::Page`]: rectangles, text runs, images and list
//! markers at integer pixel positions, plus link rectangles and anchors. Drawing is
//! the caller's: it only needs to measure text ([`layout::Host`]). No `std`, no
//! floating point, no authority.
#![no_std]
extern crate alloc;

pub mod a11y_tree;
pub mod aria_roles;
pub mod cascade_layers;
pub mod container_queries;
pub mod css;
pub mod css4_selectors_funcs;
pub mod css_animations;
pub mod css_modern;
pub mod dom;
pub mod editing_forms;
pub mod event_dispatch;
pub mod flexbox_layout;
pub mod grid;
pub mod html5_tree_builder;
pub mod invalidation;
mod query;
pub mod layout;
pub mod mutation_range;
pub mod observers_raf;
pub mod parse;
pub mod shadow_dom;
pub mod stacking_scroll;
mod servo_color;
pub mod style;
pub mod url;

pub use a11y_tree::{
    compute_accessible_description, compute_accessible_name, A11yNode, A11yNodeId, A11yTree,
    FocusWalker, LiveAnnouncement, LiveRegionDiff,
};
pub use aria_roles::{
    implicit_heading_level, implicit_role, parse_aria_props, parse_explicit_role, resolve_role,
    resolve_role_in_dom, AriaLive, AriaProps, AriaRole, TriState,
};

pub use cascade_layers::{
    parse_subgrid_template, CascadeEntry, LayerId, LayerTree, ParentGridAxis, ResolvedSubgridAxis,
    Specificity, SubgridAxis, SubgridItemContribution, SubgridPlacement, SubgridTemplate,
    SubgridTrackResolver,
};
pub use container_queries::{
    parse_container_length, parse_container_names, CompareOp, ContainerCondition, ContainerContext,
    ContainerQuery, ContainerQueryError, ContainerType, ContainerUnit, ContainmentRequirement,
    Orientation, QueryValue, SizeDimension, SizeFeature, StyleQuery, WritingMode,
};
pub use css_animations::{
    classify_property_dirty_flags, AnimatedValue, AnimationId, AnimationTimeline, CssTransition,
    DirtyFlags, FillMode, IterationCount, Keyframe, KeyframeAnimation, KeyframeTrack,
    PlaybackDirection, Rgba, TimelineSample, Transform2d,
};
pub use css_modern::{
    eval_cubic_bezier, eval_keyframes, DomRect, IntersectionEntry, IntersectionObserver,
    KeyframeStop, KeyframeValue, Keyframes, ResizeBox, ResizeObserver, ResizeObserverEntry,
    StepPosition, TimingFunction, Transform, TransformOp, VarScope,
};
pub use event_dispatch::{
    build_propagation_path, composed_path_for_listener, retarget, DispatchResult, DomEvent,
    EventDispatcher, EventPhase, ListenerId, ListenerOptions, PropagationStep,
};
pub use grid::{
    expand_template, layout_grid, parse_track_list, repeat, repeat_list, AutoFlow, GridContainer,
    GridItem, GridLayout, GridLine, GridPlacement, PlacedItem, ResolvedTrack, TrackSize,
    TrackTemplate,
};
pub use invalidation::{classify_style_change, InvalidationKind, LayoutInvalidation};
pub use layout::{render, FontKey, Host, Item, Link, Page};
pub use mutation_range::{
    compare_points, node_length, BoundaryCompare, BoundaryPoint, DomRange, DomSelection,
    MutationObserver, MutationObserverError, MutationObserverHub, MutationObserverInit,
    MutationRecord, MutationType, ObserverId, RangeError,
};
pub use shadow_dom::{
    can_style_match, flatten_composed_tree, flatten_composed_tree_detailed,
    is_valid_custom_element_name, is_valid_shadow_host_tag, parse_scoping_selector, ComposedNode,
    CustomElementDef, CustomElementError, CustomElementState, CustomElementsRegistry,
    LifecycleReaction, ScopingSelector, ShadowDom, ShadowError, ShadowRoot, ShadowRootInit,
    ShadowRootMode, SlotAssignment, SlotAssignmentMode,
};

use alloc::vec::Vec;
use dom::{Dom, Kind};
use style::Style;

/// Computed style for every element (text nodes and the document get `None`).
/// `extra_css` are external sheets fetched for the page, applied before its `<style>`s.
pub fn styles(dom: &Dom, extra_css: &[&str], width: i32, height: i32) -> Vec<Option<Style>> {
    styles_at(dom, extra_css, width, height, 0, &mut Timeline::default()).0
}

/// When each element's CSS animation started, kept from one styling to the next.
#[derive(Default)]
pub struct Timeline {
    starts: alloc::collections::BTreeMap<(dom::NodeId, alloc::string::String), u64>,
    transitions: style::TransitionState,
    /// When animations found by the first styling start; the time of that styling if None.
    pub begun: Option<u64>,
    /// Style sheets parsed by the last styling, by (text hash, length, viewport width):
    /// a page's sheets rarely change between stylings, and parsing YouTube's 3 MB of
    /// CSS took ~70 ms of each one.
    parsed: Vec<(u64, usize, i32, alloc::rc::Rc<css::Sheet>)>,
}

fn sheet_hash(text: &str) -> u64 {
    let b = text.as_bytes();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut chunks = b.chunks_exact(8);
    for c in &mut chunks { h = (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x100_0000_01b3).rotate_left(29); }
    for &x in chunks.remainder() { h = (h ^ x as u64).wrapping_mul(0x100_0000_01b3); }
    h
}

impl Timeline {
    /// `text` parsed, from the last styling's sheets when it was among them.
    fn sheet(&self, text: &str, width: i32, kept: &mut Vec<(u64, usize, i32, alloc::rc::Rc<css::Sheet>)>) -> alloc::rc::Rc<css::Sheet> {
        let key = (sheet_hash(text), text.len(), width);
        let found = kept.iter().chain(self.parsed.iter()).find(|e| (e.0, e.1, e.2) == key).map(|e| e.3.clone());
        let sheet = found.unwrap_or_else(|| alloc::rc::Rc::new(css::parse_sheet(text, width)));
        if !kept.iter().any(|e| (e.0, e.1, e.2) == key) { kept.push((key.0, key.1, key.2, sheet.clone())); }
        sheet
    }
}

impl Timeline {
    /// Animations that apply when first styled count from `ms`.
    pub fn starting_at(ms: u64) -> Self { Timeline { starts: Default::default(), transitions: Default::default(), begun: Some(ms), parsed: Vec::new() } }
}

/// [`styles`] at `now_ms`, with CSS animations at that moment: each runs from when it
/// first applied to its element (as `timeline` remembers). The flag is true while an
/// animation is still running (style again soon).
pub fn styles_at(dom: &Dom, extra_css: &[&str], width: i32, height: i32, now_ms: u64, timeline: &mut Timeline) -> (Vec<Option<Style>>, bool) {
    let mut kept = Vec::new();
    let ua = timeline.sheet(style::USER_AGENT_CSS, width, &mut kept);
    let mut author: Vec<alloc::rc::Rc<css::Sheet>> = extra_css.iter().map(|c| timeline.sheet(c, width, &mut kept)).collect();
    for (text, media) in page_styles(dom) {
        if media.map_or(true, |m| css::media_matches(&m, width)) { author.push(timeline.sheet(&text, width, &mut kept)); }
    }
    // Adopted sheets carry their scope, so they are parsed each time.
    for (&root, text) in &dom.adopted_styles {
        let mut sheet = css::parse_sheet(text, width);
        sheet.scope = Some(root);
        author.push(alloc::rc::Rc::new(sheet));
    }
    timeline.parsed = kept;
    let mut sheets: Vec<&css::Sheet> = Vec::with_capacity(author.len() + 1);
    sheets.push(&ua);
    sheets.extend(author.iter().map(|s| &**s));
    let mut cascade = style::Cascade::new(sheets);
    cascade.now_ms = now_ms;
    cascade.start_default = timeline.begun.take().unwrap_or(now_ms);
    cascade.starts = core::cell::RefCell::new(core::mem::take(&mut timeline.starts));
    cascade.transitions_before = core::cell::RefCell::new(core::mem::take(&mut timeline.transitions));
    let mut out: Vec<Option<Style>> = alloc::vec![None; dom.nodes.len()];
    let root = Style::initial();
    let mut root_font = 16;
    // Document order: scripts may move nodes, so arena order is not tree order.
    let order = dom.descendants(Dom::ROOT);
    let _index = dom.index_for_matching(&order);
    for &id in &order {
        if !matches!(dom.nodes[id].kind, Kind::Element { .. }) { continue; }
        let parent = dom.nodes[id].parent.and_then(|p| out[p].as_ref()).unwrap_or(&root);
        let s = style::compute(dom, &cascade, id, parent, root_font, (width, height));
        if dom.tag(id) == Some("html") { root_font = s.font_size; }
        out[id] = Some(s);
    }
    // display:none hides the subtree; carry it down so layout can skip quickly.
    for &id in &order {
        if let Some(p) = dom.nodes[id].parent {
            if out[p].as_ref().map_or(false, |s| s.display == style::Display::None) {
                if let Some(s) = out[id].as_mut() { s.display = style::Display::None; }
            }
        }
    }
    timeline.starts = cascade.seen.take();
    timeline.transitions = cascade.transitions_after.take();
    (out, cascade.animating.get())
}

/// `<style>` contents with their `media` attribute.
fn page_styles(dom: &Dom) -> Vec<(alloc::string::String, Option<alloc::string::String>)> {
    dom.descendants(Dom::ROOT).into_iter().filter(|&i| dom.tag(i) == Some("style"))
        .map(|i| (dom.text_content(i), dom.attr(i, "media").map(alloc::string::String::from))).collect()
}

/// The `@font-face` rules of a style sheet's text (for the caller to fetch the fonts).
pub fn font_faces(css_text: &str, width: i32) -> Vec<css::FontFace> { css::parse_sheet(css_text, width).font_faces }

/// The `@font-face` rules in the page's own `<style>` elements.
pub fn page_font_faces(dom: &Dom, width: i32) -> Vec<css::FontFace> {
    page_styles(dom).into_iter().flat_map(|(t, _)| font_faces(&t, width)).collect()
}

/// `<link rel=stylesheet href=...>` addresses, in document order, for the caller to fetch.
pub fn stylesheet_links(dom: &Dom) -> Vec<&str> {
    dom.descendants(Dom::ROOT).into_iter().filter(|&i| dom.tag(i) == Some("link"))
        .filter(|&i| dom.attr(i, "rel").map_or(false, |r| r.to_ascii_lowercase().split_ascii_whitespace().any(|w| w == "stylesheet")))
        .filter(|&i| dom.attr(i, "media").map_or(true, |m| { let m = m.to_ascii_lowercase(); !m.contains("print") || m.contains("screen") || m.contains("all") }))
        .filter_map(|i| dom.attr(i, "href")).collect()
}

/// `<img src>` addresses, in document order.
pub fn image_sources(dom: &Dom) -> Vec<&str> {
    dom.descendants(Dom::ROOT).into_iter().filter(|&i| dom.tag(i) == Some("img")).filter_map(|i| dom.attr(i, "src")).collect()
}
