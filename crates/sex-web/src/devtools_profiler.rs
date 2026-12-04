// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope DevTools Inspector, JS Debugger, Flamegraph & Heap Diff Profiler,
//! Network Waterfall / HAR 1.2 Exporter, and WebGPU/WebGL2 Frame Inspector
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Provides five zero-dependency diagnostic subsystems:
//! 1. **Live DOM & CSS Box-Model Inspector** ([`DomInspector`], [`BoxModelMetrics`],
//!    [`MatchedRule`]): content/padding/border/margin box geometry, CSS cascade
//!    ordering (layer, specificity, `!important`, inline, source order) with
//!    overridden-property strike-through flags, and live property edit + revert.
//! 2. **JS Breakpoint Debugger** ([`JsDebugger`], [`Breakpoint`], [`CallFrame`],
//!    [`StepMode`]): line & conditional breakpoints, pause-on-exception modes,
//!    call-stack & local-variable inspection, and deterministic `Continue` /
//!    `StepOver` / `StepInto` / `StepOut` transitions.
//! 3. **CPU Flamegraph & Heap Snapshot Diff Profiler** ([`CpuFlamegraph`],
//!    [`SampleFrame`], [`HeapSnapshot`], [`HeapDiff`]): folded stack aggregation
//!    with `self_us` / `total_us` & hot-function ranking, plus snapshot diffing
//!    by constructor & retaining-size delta to pinpoint memory leaks.
//! 4. **Network Waterfall & HAR 1.2 Exporter** ([`NetworkWaterfall`],
//!    [`NetTimingEntry`], [`export_har_json`]): DNS/TCP/TLS/TTFB/Download timing
//!    waterfall, cache hit/miss tracking, and RFC 8259-escaped HAR 1.2 JSON
//!    export with `Authorization` and `Cookie` headers redacted by default.
//! 5. **WebGPU / WebGL2 Frame Inspector** ([`GpuFrameInspector`],
//!    [`GpuDrawRecord`]): per-frame draw/dispatch capture, vertex/instance
//!    accounting, bound pipeline & bind-group tracking, and redundant-bind /
//!    overdraw hotspot diagnostics.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt::Write as _;

// ===========================================================================
// 1. Live DOM & CSS Box-Model Inspector
// ===========================================================================

/// Axis-aligned rectangle in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl BoxRect {
    /// Creates a new rectangle.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Expands this rectangle outward by the given edge thicknesses.
    pub fn expand(self, edges: EdgeSizes) -> Self {
        Self {
            x: self.x - edges.left,
            y: self.y - edges.top,
            width: self.width + edges.left + edges.right,
            height: self.height + edges.top + edges.bottom,
        }
    }

    /// Shrinks this rectangle inward by the given edge thicknesses (clamped at 0).
    pub fn inset(self, edges: EdgeSizes) -> Self {
        let w = self.width - edges.left - edges.right;
        let h = self.height - edges.top - edges.bottom;
        Self {
            x: self.x + edges.left,
            y: self.y + edges.top,
            width: if w > 0.0 { w } else { 0.0 },
            height: if h > 0.0 { h } else { 0.0 },
        }
    }
}

/// Four-sided edge thicknesses (top, right, bottom, left) in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeSizes {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl EdgeSizes {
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

    pub const fn uniform(v: f32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }
}

/// Complete CSS Box Model geometry for an inspected DOM element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxModelMetrics {
    pub content: BoxRect,
    pub padding: BoxRect,
    pub border: BoxRect,
    pub margin: BoxRect,
    pub padding_edges: EdgeSizes,
    pub border_edges: EdgeSizes,
    pub margin_edges: EdgeSizes,
}

impl BoxModelMetrics {
    /// Computes padding, border, and margin box rects outward from a content box.
    pub fn from_content_box(
        content: BoxRect,
        padding_edges: EdgeSizes,
        border_edges: EdgeSizes,
        margin_edges: EdgeSizes,
    ) -> Self {
        let padding = content.expand(padding_edges);
        let border = padding.expand(border_edges);
        let margin = border.expand(margin_edges);
        Self {
            content,
            padding,
            border,
            margin,
            padding_edges,
            border_edges,
            margin_edges,
        }
    }

    /// Computes content, padding, and margin box rects from a `border-box` rect.
    pub fn from_border_box(
        border: BoxRect,
        padding_edges: EdgeSizes,
        border_edges: EdgeSizes,
        margin_edges: EdgeSizes,
    ) -> Self {
        let padding = border.inset(border_edges);
        let content = padding.inset(padding_edges);
        let margin = border.expand(margin_edges);
        Self {
            content,
            padding,
            border,
            margin,
            padding_edges,
            border_edges,
            margin_edges,
        }
    }

    /// Total occupied width including margins.
    pub fn total_width(&self) -> f32 {
        self.margin.width
    }

    /// Total occupied height including margins.
    pub fn total_height(&self) -> f32 {
        self.margin.height
    }
}

/// CSS selector specificity `(id, class_attr_pseudo, type_pseudo_element)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity {
    pub ids: u16,
    pub classes: u16,
    pub tags: u16,
}

impl Specificity {
    pub const ZERO: Self = Self {
        ids: 0,
        classes: 0,
        tags: 0,
    };

    pub const fn new(ids: u16, classes: u16, tags: u16) -> Self {
        Self { ids, classes, tags }
    }
}

/// Single CSS property declaration inside a matched rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssDeclaration {
    pub property: String,
    pub value: String,
    pub important: bool,
    pub disabled: bool,
    /// Set to `true` by the inspector when a higher-priority declaration wins.
    pub overridden: bool,
}

impl CssDeclaration {
    pub fn new(property: &str, value: &str, important: bool) -> Self {
        Self {
            property: property.to_ascii_lowercase(),
            value: value.to_string(),
            important,
            disabled: false,
            overridden: false,
        }
    }
}

/// A CSS rule matched against a DOM element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchedRule {
    pub rule_id: u32,
    pub selector: String,
    pub specificity: Specificity,
    /// Cascade `@layer` rank (`u16::MAX` for unlayered author rules, which beat
    /// layered rules in normal declarations; lower layers have smaller rank).
    pub layer_order: u16,
    /// Inline `style="..."` rules beat author stylesheet rules.
    pub is_inline: bool,
    /// Document/stylesheet source order (higher = later in document).
    pub source_order: u32,
    pub declarations: Vec<CssDeclaration>,
}

/// Saved snapshot of a rule's declarations prior to live DevTools edits.
#[derive(Clone, Debug)]
struct RuleEditBaseline {
    rule_id: u32,
    original_declarations: Vec<CssDeclaration>,
}

/// Inspected DOM element node stored inside [`DomInspector`].
#[derive(Clone, Debug)]
pub struct DomNodeEntry {
    pub node_id: u64,
    pub tag_name: String,
    pub id_attr: Option<String>,
    pub classes: Vec<String>,
    pub children: Vec<u64>,
    pub box_model: BoxModelMetrics,
    pub rules: Vec<MatchedRule>,
    edit_baselines: Vec<RuleEditBaseline>,
}

/// Error returned by [`DomInspector`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectorError {
    NodeNotFound(u64),
    RuleNotFound(u32),
    PropertyNotFound(String),
}

/// Live DOM & CSS Box-Model Inspector.
#[derive(Clone, Debug, Default)]
pub struct DomInspector {
    nodes: BTreeMap<u64, DomNodeEntry>,
    selected_node: Option<u64>,
}

impl DomInspector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a DOM node in the inspector and computes cascade overrides.
    pub fn register_node(
        &mut self,
        node_id: u64,
        tag_name: &str,
        id_attr: Option<&str>,
        classes: Vec<String>,
        children: Vec<u64>,
        box_model: BoxModelMetrics,
        rules: Vec<MatchedRule>,
    ) {
        let mut entry = DomNodeEntry {
            node_id,
            tag_name: tag_name.to_ascii_lowercase(),
            id_attr: id_attr.map(ToString::to_string),
            classes,
            children,
            box_model,
            rules,
            edit_baselines: Vec::new(),
        };
        recompute_cascade(&mut entry.rules);
        self.nodes.insert(node_id, entry);
    }

    /// Selects a node as the active DevTools inspection target.
    pub fn select_node(&mut self, node_id: u64) -> Result<(), InspectorError> {
        if !self.nodes.contains_key(&node_id) {
            return Err(InspectorError::NodeNotFound(node_id));
        }
        self.selected_node = Some(node_id);
        Ok(())
    }

    /// Returns the currently selected node ID, if any.
    pub fn selected_node(&self) -> Option<u64> {
        self.selected_node
    }

    /// Returns the box-model metrics for a node.
    pub fn box_model(&self, node_id: u64) -> Result<BoxModelMetrics, InspectorError> {
        self.nodes
            .get(&node_id)
            .map(|n| n.box_model)
            .ok_or(InspectorError::NodeNotFound(node_id))
    }

    /// Returns matched CSS rules ordered highest-priority first, with `overridden`
    /// flags computed for every declaration.
    pub fn matched_rules(&self, node_id: u64) -> Result<&[MatchedRule], InspectorError> {
        self.nodes
            .get(&node_id)
            .map(|n| n.rules.as_slice())
            .ok_or(InspectorError::NodeNotFound(node_id))
    }

    /// Returns the winning computed style map (`property -> value`) for a node.
    pub fn computed_styles(
        &self,
        node_id: u64,
    ) -> Result<BTreeMap<String, String>, InspectorError> {
        let node = self
            .nodes
            .get(&node_id)
            .ok_or(InspectorError::NodeNotFound(node_id))?;
        let mut out = BTreeMap::new();
        for rule in &node.rules {
            for decl in &rule.declarations {
                if !decl.disabled && !decl.overridden {
                    out.insert(decl.property.clone(), decl.value.clone());
                }
            }
        }
        Ok(out)
    }

    /// Live-edits (or inserts) a CSS property on a matched rule, saving a revert
    /// baseline on first edit and recomputing cascade override flags immediately.
    pub fn edit_property(
        &mut self,
        node_id: u64,
        rule_id: u32,
        property: &str,
        new_value: &str,
        important: bool,
    ) -> Result<(), InspectorError> {
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or(InspectorError::NodeNotFound(node_id))?;
        let rule_idx = node
            .rules
            .iter()
            .position(|r| r.rule_id == rule_id)
            .ok_or(InspectorError::RuleNotFound(rule_id))?;

        if !node.edit_baselines.iter().any(|b| b.rule_id == rule_id) {
            node.edit_baselines.push(RuleEditBaseline {
                rule_id,
                original_declarations: node.rules[rule_idx].declarations.clone(),
            });
        }

        let prop_lower = property.to_ascii_lowercase();
        let decls = &mut node.rules[rule_idx].declarations;
        if let Some(existing) = decls.iter_mut().find(|d| d.property == prop_lower) {
            existing.value = new_value.to_string();
            existing.important = important;
            existing.disabled = false;
        } else {
            decls.push(CssDeclaration::new(&prop_lower, new_value, important));
        }

        recompute_cascade(&mut node.rules);
        Ok(())
    }

    /// Toggles a declaration's disabled state (equivalent to DevTools checkbox)
    /// and recomputes overrides.
    pub fn set_property_disabled(
        &mut self,
        node_id: u64,
        rule_id: u32,
        property: &str,
        disabled: bool,
    ) -> Result<(), InspectorError> {
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or(InspectorError::NodeNotFound(node_id))?;
        let rule_idx = node
            .rules
            .iter()
            .position(|r| r.rule_id == rule_id)
            .ok_or(InspectorError::RuleNotFound(rule_id))?;

        if !node.edit_baselines.iter().any(|b| b.rule_id == rule_id) {
            node.edit_baselines.push(RuleEditBaseline {
                rule_id,
                original_declarations: node.rules[rule_idx].declarations.clone(),
            });
        }

        let prop_lower = property.to_ascii_lowercase();
        let decl = node.rules[rule_idx]
            .declarations
            .iter_mut()
            .find(|d| d.property == prop_lower)
            .ok_or(InspectorError::PropertyNotFound(prop_lower))?;
        decl.disabled = disabled;

        recompute_cascade(&mut node.rules);
        Ok(())
    }

    /// Reverts all live edits on a specific rule back to its original declarations.
    pub fn revert_rule(&mut self, node_id: u64, rule_id: u32) -> Result<bool, InspectorError> {
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or(InspectorError::NodeNotFound(node_id))?;
        let Some(base_pos) = node
            .edit_baselines
            .iter()
            .position(|b| b.rule_id == rule_id)
        else {
            if !node.rules.iter().any(|r| r.rule_id == rule_id) {
                return Err(InspectorError::RuleNotFound(rule_id));
            }
            return Ok(false);
        };
        let baseline = node.edit_baselines.remove(base_pos);
        if let Some(rule) = node.rules.iter_mut().find(|r| r.rule_id == rule_id) {
            rule.declarations = baseline.original_declarations;
        }
        recompute_cascade(&mut node.rules);
        Ok(true)
    }

    /// Reverts all live edits on every rule of `node_id`.
    pub fn revert_all(&mut self, node_id: u64) -> Result<usize, InspectorError> {
        let node = self
            .nodes
            .get_mut(&node_id)
            .ok_or(InspectorError::NodeNotFound(node_id))?;
        let baselines = core::mem::take(&mut node.edit_baselines);
        let count = baselines.len();
        for baseline in baselines {
            if let Some(rule) = node.rules.iter_mut().find(|r| r.rule_id == baseline.rule_id) {
                rule.declarations = baseline.original_declarations;
            }
        }
        recompute_cascade(&mut node.rules);
        Ok(count)
    }
}

/// Cascade priority key for a single CSS declaration (higher wins).
fn decl_cascade_key(
    is_inline: bool,
    layer_order: u16,
    specificity: Specificity,
    source_order: u32,
    important: bool,
    decl_index: usize,
) -> (bool, bool, u16, Specificity, u32, usize) {
    let effective_layer = if important {
        u16::MAX - layer_order
    } else {
        layer_order
    };
    (important, is_inline, effective_layer, specificity, source_order, decl_index)
}

/// Sorts rules highest-priority first (inline, layer, specificity, source order)
/// and marks every losing declaration with `overridden = true`.
fn recompute_cascade(rules: &mut [MatchedRule]) {
    rules.sort_by(|a, b| {
        let ka = (a.is_inline, a.layer_order, a.specificity, a.source_order);
        let kb = (b.is_inline, b.layer_order, b.specificity, b.source_order);
        kb.cmp(&ka)
    });

    let mut winners: BTreeMap<String, (bool, bool, u16, Specificity, u32, usize)> = BTreeMap::new();
    for rule in rules.iter() {
        for (idx, decl) in rule.declarations.iter().enumerate() {
            if decl.disabled {
                continue;
            }
            let key = decl_cascade_key(
                rule.is_inline,
                rule.layer_order,
                rule.specificity,
                rule.source_order,
                decl.important,
                idx,
            );
            match winners.get(&decl.property) {
                Some(best) if *best >= key => {}
                _ => {
                    winners.insert(decl.property.clone(), key);
                }
            }
        }
    }

    for rule in rules.iter_mut() {
        let (inl, layer, spec, ord) = (
            rule.is_inline,
            rule.layer_order,
            rule.specificity,
            rule.source_order,
        );
        for (idx, decl) in rule.declarations.iter_mut().enumerate() {
            if decl.disabled {
                decl.overridden = false;
                continue;
            }
            let key = decl_cascade_key(inl, layer, spec, ord, decl.important, idx);
            decl.overridden = winners.get(&decl.property).copied().map_or(false, |b| b > key);
        }
    }
}

// ===========================================================================
// 2. JS Breakpoint Debugger
// ===========================================================================

/// Stepping transition requested when resuming a paused JS execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepMode {
    Continue,
    StepOver,
    StepInto,
    StepOut,
}

/// Exception pause policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExceptionPauseMode {
    None,
    Uncaught,
    All,
}

/// Reason why the JS debugger paused execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PauseReason {
    Breakpoint(u32),
    Step(StepMode),
    Exception { message: String, uncaught: bool },
    DebuggerStatement,
}

/// Current execution state of [`JsDebugger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugState {
    Running,
    Paused(PauseReason),
}

/// Lightweight inspected JS value stored in a [`CallFrame`]'s local scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsDebugValue {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    ObjectSummary(String),
}

/// Breakpoint registered with [`JsDebugger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub id: u32,
    pub script_id: String,
    pub line: u32,
    pub column: Option<u32>,
    pub condition: Option<String>,
    pub enabled: bool,
    pub hit_count: u32,
}

/// Single frame on the JS debugger call stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFrame {
    pub frame_id: u32,
    pub function_name: String,
    pub script_id: String,
    pub line: u32,
    pub column: u32,
    pub locals: BTreeMap<String, JsDebugValue>,
}

impl CallFrame {
    pub fn new(frame_id: u32, function_name: &str, script_id: &str, line: u32, column: u32) -> Self {
        Self {
            frame_id,
            function_name: function_name.to_string(),
            script_id: script_id.to_string(),
            line,
            column,
            locals: BTreeMap::new(),
        }
    }

    pub fn with_local(mut self, name: &str, value: JsDebugValue) -> Self {
        self.locals.insert(name.to_string(), value);
        self
    }
}

/// Pending step target tracked while running after `resume(...)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingStep {
    mode: StepMode,
    target_depth: usize,
}

/// Deterministic JavaScript breakpoint & stepping debugger.
#[derive(Clone, Debug)]
pub struct JsDebugger {
    next_bp_id: u32,
    next_frame_id: u32,
    breakpoints: Vec<Breakpoint>,
    call_stack: Vec<CallFrame>,
    state: DebugState,
    exception_mode: ExceptionPauseMode,
    pending_step: Option<PendingStep>,
}

impl Default for JsDebugger {
    fn default() -> Self {
        Self::new()
    }
}

impl JsDebugger {
    pub fn new() -> Self {
        Self {
            next_bp_id: 1,
            next_frame_id: 1,
            breakpoints: Vec::new(),
            call_stack: Vec::new(),
            state: DebugState::Running,
            exception_mode: ExceptionPauseMode::None,
            pending_step: None,
        }
    }

    /// Registers a line or conditional breakpoint and returns its ID.
    pub fn set_breakpoint(
        &mut self,
        script_id: &str,
        line: u32,
        column: Option<u32>,
        condition: Option<&str>,
    ) -> u32 {
        let id = self.next_bp_id;
        self.next_bp_id = self.next_bp_id.saturating_add(1);
        self.breakpoints.push(Breakpoint {
            id,
            script_id: script_id.to_string(),
            line,
            column,
            condition: condition.map(ToString::to_string),
            enabled: true,
            hit_count: 0,
        });
        id
    }

    /// Removes a breakpoint by ID.
    pub fn remove_breakpoint(&mut self, bp_id: u32) -> bool {
        if let Some(pos) = self.breakpoints.iter().position(|b| b.id == bp_id) {
            self.breakpoints.remove(pos);
            true
        } else {
            false
        }
    }

    /// Enables or disables an existing breakpoint.
    pub fn set_breakpoint_enabled(&mut self, bp_id: u32, enabled: bool) -> bool {
        if let Some(bp) = self.breakpoints.iter_mut().find(|b| b.id == bp_id) {
            bp.enabled = enabled;
            true
        } else {
            false
        }
    }

    /// Configures pause-on-exception behavior.
    pub fn set_pause_on_exceptions(&mut self, mode: ExceptionPauseMode) {
        self.exception_mode = mode;
    }

    pub fn pause_on_exceptions(&self) -> ExceptionPauseMode {
        self.exception_mode
    }

    pub fn breakpoints(&self) -> &[Breakpoint] {
        &self.breakpoints
    }

    pub fn state(&self) -> &DebugState {
        &self.state
    }

    /// Returns the call stack ordered from oldest (index 0) to top/current frame.
    pub fn call_stack(&self) -> &[CallFrame] {
        &self.call_stack
    }

    /// Returns the locals of the frame at `depth_from_top` (`0` = current top frame).
    pub fn inspect_locals(&self, depth_from_top: usize) -> Option<&BTreeMap<String, JsDebugValue>> {
        let idx = self.call_stack.len().checked_sub(1 + depth_from_top)?;
        Some(&self.call_stack[idx].locals)
    }

    /// Pushes a new JS call frame onto the stack and returns its frame ID.
    pub fn push_frame(
        &mut self,
        function_name: &str,
        script_id: &str,
        line: u32,
        column: u32,
    ) -> u32 {
        let frame_id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.saturating_add(1);
        self.call_stack.push(CallFrame::new(
            frame_id,
            function_name,
            script_id,
            line,
            column,
        ));
        frame_id
    }

    /// Sets or updates a local variable in the current top call frame.
    pub fn set_local(&mut self, name: &str, value: JsDebugValue) -> bool {
        if let Some(top) = self.call_stack.last_mut() {
            top.locals.insert(name.to_string(), value);
            true
        } else {
            false
        }
    }

    /// Pops the current top call frame.
    pub fn pop_frame(&mut self) -> Option<CallFrame> {
        self.call_stack.pop()
    }

    /// Resumes execution from a paused state with the requested [`StepMode`].
    pub fn resume(&mut self, mode: StepMode) {
        let depth = self.call_stack.len();
        self.pending_step = match mode {
            StepMode::Continue => None,
            StepMode::StepInto => Some(PendingStep {
                mode,
                target_depth: usize::MAX,
            }),
            StepMode::StepOver => Some(PendingStep {
                mode,
                target_depth: depth,
            }),
            StepMode::StepOut => Some(PendingStep {
                mode,
                target_depth: depth.saturating_sub(1),
            }),
        };
        self.state = DebugState::Running;
    }

    /// Notifies the debugger that execution reached a statement at `(script_id, line, column)`.
    /// Updates the top call frame location and returns the new [`DebugState`].
    pub fn on_statement(&mut self, script_id: &str, line: u32, column: u32) -> &DebugState {
        if let Some(top) = self.call_stack.last_mut() {
            top.script_id = script_id.to_string();
            top.line = line;
            top.column = column;
        }

        // 1. Check breakpoints first (enabled, matching script/line/optional column, condition true).
        let top_locals = self.call_stack.last().map(|f| &f.locals);
        for bp in &mut self.breakpoints {
            if !bp.enabled || bp.script_id != script_id || bp.line != line {
                continue;
            }
            if let Some(col) = bp.column {
                if col != column {
                    continue;
                }
            }
            let cond_ok = match &bp.condition {
                None => true,
                Some(expr) => eval_condition(expr, top_locals),
            };
            if cond_ok {
                bp.hit_count = bp.hit_count.saturating_add(1);
                self.pending_step = None;
                self.state = DebugState::Paused(PauseReason::Breakpoint(bp.id));
                return &self.state;
            }
        }

        // 2. Check pending step transition.
        if let Some(step) = self.pending_step {
            let depth = self.call_stack.len();
            let should_pause = match step.mode {
                StepMode::Continue => false,
                StepMode::StepInto => true,
                StepMode::StepOver => depth <= step.target_depth,
                StepMode::StepOut => depth <= step.target_depth,
            };
            if should_pause {
                self.pending_step = None;
                self.state = DebugState::Paused(PauseReason::Step(step.mode));
                return &self.state;
            }
        }

        &self.state
    }

    /// Notifies the debugger of a thrown JS exception.
    pub fn on_exception(&mut self, message: &str, uncaught: bool) -> &DebugState {
        let should_pause = match self.exception_mode {
            ExceptionPauseMode::None => false,
            ExceptionPauseMode::Uncaught => uncaught,
            ExceptionPauseMode::All => true,
        };
        if should_pause {
            self.pending_step = None;
            self.state = DebugState::Paused(PauseReason::Exception {
                message: message.to_string(),
                uncaught,
            });
        }
        &self.state
    }

    /// Notifies the debugger of an explicit JS `debugger;` statement.
    pub fn on_debugger_statement(&mut self) -> &DebugState {
        self.pending_step = None;
        self.state = DebugState::Paused(PauseReason::DebuggerStatement);
        &self.state
    }
}

/// Evaluates simple deterministic breakpoint condition expressions against a frame's locals:
/// supports `"true"`, `"false"`, `<ident>`, and `<ident> (==|!=|<|<=|>|>=) <literal>`.
fn eval_condition(expr: &str, locals: Option<&BTreeMap<String, JsDebugValue>>) -> bool {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed == "true" {
        return true;
    }
    if trimmed == "false" {
        return false;
    }
    let Some(map) = locals else {
        return false;
    };

    for op in ["==", "!=", "<=", ">=", "<", ">"] {
        if let Some((lhs, rhs)) = trimmed.split_once(op) {
            let Some(val) = map.get(lhs.trim()) else {
                return false;
            };
            let rhs = rhs.trim();
            return compare_debug_value(val, op, rhs);
        }
    }

    // Bare identifier truthiness.
    match map.get(trimmed) {
        Some(JsDebugValue::Bool(b)) => *b,
        Some(JsDebugValue::Int(n)) => *n != 0,
        Some(JsDebugValue::Str(s)) => !s.is_empty(),
        Some(JsDebugValue::ObjectSummary(_)) => true,
        _ => false,
    }
}

fn compare_debug_value(val: &JsDebugValue, op: &str, rhs: &str) -> bool {
    match val {
        JsDebugValue::Int(n) => {
            let Ok(r) = rhs.parse::<i64>() else {
                return false;
            };
            match op {
                "==" => *n == r,
                "!=" => *n != r,
                "<" => *n < r,
                "<=" => *n <= r,
                ">" => *n > r,
                ">=" => *n >= r,
                _ => false,
            }
        }
        JsDebugValue::Bool(b) => {
            let r = match rhs {
                "true" => true,
                "false" => false,
                _ => return false,
            };
            match op {
                "==" => *b == r,
                "!=" => *b != r,
                _ => false,
            }
        }
        JsDebugValue::Str(s) => {
            let unquoted = rhs
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| rhs.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .unwrap_or(rhs);
            match op {
                "==" => s == unquoted,
                "!=" => s != unquoted,
                _ => false,
            }
        }
        JsDebugValue::Null => match op {
            "==" => rhs == "null",
            "!=" => rhs != "null",
            _ => false,
        },
        JsDebugValue::Undefined => match op {
            "==" => rhs == "undefined",
            "!=" => rhs != "undefined",
            _ => false,
        },
        JsDebugValue::ObjectSummary(_) => false,
    }
}

// ===========================================================================
// 3. CPU Flamegraph & Heap Snapshot Diff Profiler
// ===========================================================================

/// Single stack frame captured in a CPU profiler sample.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SampleFrame {
    pub function_name: String,
    pub script_id: String,
    pub line: u32,
}

impl SampleFrame {
    pub fn new(function_name: &str, script_id: &str, line: u32) -> Self {
        Self {
            function_name: function_name.to_string(),
            script_id: script_id.to_string(),
            line,
        }
    }
}

/// Node in the aggregated CPU flamegraph call tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlameNode {
    pub frame: SampleFrame,
    pub self_us: u64,
    pub total_us: u64,
    pub sample_count: u64,
    pub children: Vec<FlameNode>,
}

impl FlameNode {
    fn new(frame: SampleFrame) -> Self {
        Self {
            frame,
            self_us: 0,
            total_us: 0,
            sample_count: 0,
            children: Vec::new(),
        }
    }

    fn insert_stack(&mut self, rest: &[SampleFrame], duration_us: u64) {
        self.total_us = self.total_us.saturating_add(duration_us);
        self.sample_count = self.sample_count.saturating_add(1);
        if let Some((next, tail)) = rest.split_first() {
            if let Some(child) = self.children.iter_mut().find(|c| &c.frame == next) {
                child.insert_stack(tail, duration_us);
            } else {
                let mut child = FlameNode::new(next.clone());
                child.insert_stack(tail, duration_us);
                self.children.push(child);
            }
        } else {
            self.self_us = self.self_us.saturating_add(duration_us);
        }
    }
}

/// Aggregated hot-function ranking entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotFunctionEntry {
    pub function_name: String,
    pub script_id: String,
    pub line: u32,
    pub self_us: u64,
    pub total_us: u64,
    /// Self time percentage in basis points (`10_000` = 100.00%).
    pub self_pct_bps: u16,
    /// Total (inclusive) time percentage in basis points (`10_000` = 100.00%).
    pub total_pct_bps: u16,
    pub sample_count: u64,
}

/// CPU sampling profiler that aggregates stack traces into a flamegraph.
#[derive(Clone, Debug, Default)]
pub struct CpuFlamegraph {
    roots: Vec<FlameNode>,
    total_us: u64,
    total_samples: u64,
    /// Folded stack string (`"root;mid;leaf"`) -> accumulated `self_us`.
    folded: BTreeMap<String, u64>,
}

impl CpuFlamegraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one stack sample ordered bottom-to-top (`[root, ..., leaf]`).
    pub fn record_sample(&mut self, stack: &[SampleFrame], duration_us: u64) {
        let Some((first, rest)) = stack.split_first() else {
            return;
        };
        self.total_us = self.total_us.saturating_add(duration_us);
        self.total_samples = self.total_samples.saturating_add(1);

        if let Some(root) = self.roots.iter_mut().find(|r| &r.frame == first) {
            root.insert_stack(rest, duration_us);
        } else {
            let mut root = FlameNode::new(first.clone());
            root.insert_stack(rest, duration_us);
            self.roots.push(root);
        }

        let mut folded_key = String::new();
        for (i, frame) in stack.iter().enumerate() {
            if i > 0 {
                folded_key.push(';');
            }
            folded_key.push_str(&frame.function_name);
        }
        let acc = self.folded.entry(folded_key).or_insert(0);
        *acc = acc.saturating_add(duration_us);
    }

    pub fn roots(&self) -> &[FlameNode] {
        &self.roots
    }

    pub fn total_us(&self) -> u64 {
        self.total_us
    }

    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    /// Returns folded stack entries (`"a;b;c"`, `duration_us`) suitable for
    /// standard flamegraph visualization tools.
    pub fn folded_stacks(&self) -> Vec<(String, u64)> {
        self.folded
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    /// Computes hot-function ranking across the entire flamegraph, aggregating
    /// recursive or multi-call-site occurrences of the same [`SampleFrame`] and
    /// sorting by `self_us` descending (tie-breaking by `total_us` desc, name asc).
    pub fn hot_functions(&self) -> Vec<HotFunctionEntry> {
        // Map SampleFrame -> (self_us, total_us, sample_count).
        // For recursion, only count inclusive total_us for the outermost occurrence
        // on a path so total_us never double-counts recursive frames.
        let mut agg: BTreeMap<SampleFrame, (u64, u64, u64)> = BTreeMap::new();
        let mut active_ancestors: Vec<SampleFrame> = Vec::new();
        for root in &self.roots {
            collect_hot_functions(root, &mut active_ancestors, &mut agg);
        }

        let denom = self.total_us.max(1);
        let mut entries: Vec<HotFunctionEntry> = agg
            .into_iter()
            .map(|(frame, (self_us, total_us, sample_count))| HotFunctionEntry {
                function_name: frame.function_name,
                script_id: frame.script_id,
                line: frame.line,
                self_us,
                total_us,
                self_pct_bps: ((self_us.saturating_mul(10_000)) / denom).min(10_000) as u16,
                total_pct_bps: ((total_us.saturating_mul(10_000)) / denom).min(10_000) as u16,
                sample_count,
            })
            .collect();

        entries.sort_by(|a, b| {
            b.self_us
                .cmp(&a.self_us)
                .then_with(|| b.total_us.cmp(&a.total_us))
                .then_with(|| a.function_name.cmp(&b.function_name))
        });
        entries
    }
}

fn collect_hot_functions(
    node: &FlameNode,
    ancestors: &mut Vec<SampleFrame>,
    agg: &mut BTreeMap<SampleFrame, (u64, u64, u64)>,
) {
    let is_recursive = ancestors.iter().any(|a| a == &node.frame);
    let entry = agg.entry(node.frame.clone()).or_insert((0, 0, 0));
    entry.0 = entry.0.saturating_add(node.self_us);
    if !is_recursive {
        entry.1 = entry.1.saturating_add(node.total_us);
    }
    entry.2 = entry.2.saturating_add(node.sample_count);

    ancestors.push(node.frame.clone());
    for child in &node.children {
        collect_hot_functions(child, ancestors, agg);
    }
    ancestors.pop();
}

/// Single JS heap allocation recorded in a [`HeapSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapObject {
    pub id: u64,
    pub constructor: String,
    pub shallow_bytes: u64,
    pub retained_bytes: u64,
}

impl HeapObject {
    pub fn new(id: u64, constructor: &str, shallow_bytes: u64, retained_bytes: u64) -> Self {
        Self {
            id,
            constructor: constructor.to_string(),
            shallow_bytes,
            retained_bytes,
        }
    }
}

/// Per-constructor delta produced by [`HeapSnapshot::diff`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstructorDiff {
    pub constructor: String,
    pub before_count: usize,
    pub after_count: usize,
    pub added_count: usize,
    pub freed_count: usize,
    pub count_delta: i64,
    pub shallow_delta_bytes: i64,
    pub retained_delta_bytes: i64,
    pub leaked_object_ids: Vec<u64>,
}

/// Diff between a baseline [`HeapSnapshot`] and a later [`HeapSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapDiff {
    pub before_timestamp_ms: u64,
    pub after_timestamp_ms: u64,
    pub total_shallow_delta_bytes: i64,
    pub total_retained_delta_bytes: i64,
    /// Sorted by `retained_delta_bytes` descending so leaks appear first.
    pub by_constructor: Vec<ConstructorDiff>,
}

impl HeapDiff {
    /// Returns constructors whose net retained size grew by at least `min_retained_delta_bytes`.
    pub fn suspected_leaks(&self, min_retained_delta_bytes: i64) -> Vec<&ConstructorDiff> {
        self.by_constructor
            .iter()
            .filter(|c| c.retained_delta_bytes >= min_retained_delta_bytes && c.count_delta > 0)
            .collect()
    }
}

/// Point-in-time JS heap snapshot.
#[derive(Clone, Debug, Default)]
pub struct HeapSnapshot {
    pub timestamp_ms: u64,
    objects: BTreeMap<u64, HeapObject>,
}

impl HeapSnapshot {
    pub fn new(timestamp_ms: u64) -> Self {
        Self {
            timestamp_ms,
            objects: BTreeMap::new(),
        }
    }

    pub fn add_object(&mut self, obj: HeapObject) {
        self.objects.insert(obj.id, obj);
    }

    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    pub fn total_shallow_bytes(&self) -> u64 {
        self.objects.values().map(|o| o.shallow_bytes).sum()
    }

    pub fn total_retained_bytes(&self) -> u64 {
        self.objects.values().map(|o| o.retained_bytes).sum()
    }

    /// Diffs `self` (baseline) against `after` (later snapshot) to pinpoint
    /// memory leaks by constructor and retaining-size delta.
    pub fn diff(&self, after: &HeapSnapshot) -> HeapDiff {
        let mut by_ctor: BTreeMap<String, ConstructorDiff> = BTreeMap::new();

        for (id, obj) in &self.objects {
            let entry = by_ctor
                .entry(obj.constructor.clone())
                .or_insert_with(|| ConstructorDiff {
                    constructor: obj.constructor.clone(),
                    before_count: 0,
                    after_count: 0,
                    added_count: 0,
                    freed_count: 0,
                    count_delta: 0,
                    shallow_delta_bytes: 0,
                    retained_delta_bytes: 0,
                    leaked_object_ids: Vec::new(),
                });
            entry.before_count += 1;
            entry.shallow_delta_bytes -= obj.shallow_bytes as i64;
            entry.retained_delta_bytes -= obj.retained_bytes as i64;
            if !after.objects.contains_key(id) {
                entry.freed_count += 1;
            }
        }

        for (id, obj) in &after.objects {
            let entry = by_ctor
                .entry(obj.constructor.clone())
                .or_insert_with(|| ConstructorDiff {
                    constructor: obj.constructor.clone(),
                    before_count: 0,
                    after_count: 0,
                    added_count: 0,
                    freed_count: 0,
                    count_delta: 0,
                    shallow_delta_bytes: 0,
                    retained_delta_bytes: 0,
                    leaked_object_ids: Vec::new(),
                });
            entry.after_count += 1;
            entry.shallow_delta_bytes += obj.shallow_bytes as i64;
            entry.retained_delta_bytes += obj.retained_bytes as i64;
            if !self.objects.contains_key(id) {
                entry.added_count += 1;
                entry.leaked_object_ids.push(*id);
            }
        }

        let mut list: Vec<ConstructorDiff> = by_ctor
            .into_values()
            .map(|mut c| {
                c.count_delta = c.after_count as i64 - c.before_count as i64;
                c
            })
            .collect();

        list.sort_by(|a, b| {
            b.retained_delta_bytes
                .cmp(&a.retained_delta_bytes)
                .then_with(|| b.shallow_delta_bytes.cmp(&a.shallow_delta_bytes))
                .then_with(|| a.constructor.cmp(&b.constructor))
        });

        let total_shallow_delta_bytes =
            after.total_shallow_bytes() as i64 - self.total_shallow_bytes() as i64;
        let total_retained_delta_bytes =
            after.total_retained_bytes() as i64 - self.total_retained_bytes() as i64;

        HeapDiff {
            before_timestamp_ms: self.timestamp_ms,
            after_timestamp_ms: after.timestamp_ms,
            total_shallow_delta_bytes,
            total_retained_delta_bytes,
            by_constructor: list,
        }
    }
}

// ===========================================================================
// 4. Network Waterfall & HAR 1.2 Exporter
// ===========================================================================

/// HTTP cache disposition for a network waterfall entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    Miss,
    HitMemory,
    HitDisk,
    Revalidated304,
}

impl CacheStatus {
    pub fn is_hit(self) -> bool {
        !matches!(self, Self::Miss)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Miss => "miss",
            Self::HitMemory => "hit-memory",
            Self::HitDisk => "hit-disk",
            Self::Revalidated304 => "revalidated-304",
        }
    }
}

/// HTTP header key/value pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
}

impl HttpHeader {
    pub fn new(name: &str, value: &str) -> Self {
        Self {
            name: name.to_string(),
            value: value.to_string(),
        }
    }
}

/// Timing & metadata record for a single HTTP request in the network waterfall.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetTimingEntry {
    pub id: u64,
    pub url: String,
    pub method: String,
    /// Request start timestamp in Unix milliseconds.
    pub started_at_ms: u64,
    /// Queued / stalled duration in microseconds.
    pub blocked_us: u64,
    /// DNS lookup duration in microseconds.
    pub dns_us: u64,
    /// TCP connect duration in microseconds.
    pub tcp_us: u64,
    /// TLS handshake duration in microseconds.
    pub tls_us: u64,
    /// Time to first byte (server wait) in microseconds.
    pub ttfb_us: u64,
    /// Content download (receive) duration in microseconds.
    pub download_us: u64,
    pub status: u16,
    pub status_text: String,
    pub mime_type: String,
    pub request_headers: Vec<HttpHeader>,
    pub response_headers: Vec<HttpHeader>,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub cache_status: CacheStatus,
}

impl NetTimingEntry {
    /// Total request duration in microseconds across all waterfall phases.
    pub fn total_us(&self) -> u64 {
        self.blocked_us
            .saturating_add(self.dns_us)
            .saturating_add(self.tcp_us)
            .saturating_add(self.tls_us)
            .saturating_add(self.ttfb_us)
            .saturating_add(self.download_us)
    }
}

/// Placeholder value used when redacting sensitive HAR headers.
pub const HAR_REDACTED_VALUE: &str = "[REDACTED]";

/// Network waterfall recorder and HAR 1.2 exporter.
#[derive(Clone, Debug)]
pub struct NetworkWaterfall {
    pub creator_name: String,
    pub creator_version: String,
    entries: Vec<NetTimingEntry>,
}

impl Default for NetworkWaterfall {
    fn default() -> Self {
        Self::new("Kaleidoscope DevTools", "1.0")
    }
}

impl NetworkWaterfall {
    pub fn new(creator_name: &str, creator_version: &str) -> Self {
        Self {
            creator_name: creator_name.to_string(),
            creator_version: creator_version.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn record(&mut self, entry: NetTimingEntry) {
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[NetTimingEntry] {
        &self.entries
    }

    /// Total response payload bytes transferred (excluding memory/disk cache hits).
    pub fn total_wire_bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| matches!(e.cache_status, CacheStatus::Miss))
            .map(|e| e.response_bytes)
            .sum()
    }

    /// Cache hit ratio in basis points (`10_000` = 100.00%).
    pub fn cache_hit_ratio_bps(&self) -> u16 {
        if self.entries.is_empty() {
            return 0;
        }
        let hits = self.entries.iter().filter(|e| e.cache_status.is_hit()).count() as u64;
        ((hits * 10_000) / self.entries.len() as u64) as u16
    }

    /// Exports valid HAR 1.2 JSON with `Authorization` and `Cookie` headers
    /// redacted by default.
    pub fn export_har_json(&self) -> String {
        export_har_json_with_redaction(self, true)
    }
}

/// Exports a [`NetworkWaterfall`] as valid HAR 1.2 JSON with `Authorization` and
/// `Cookie` (plus `Proxy-Authorization` and `Set-Cookie`) redacted by default.
pub fn export_har_json(waterfall: &NetworkWaterfall) -> String {
    export_har_json_with_redaction(waterfall, true)
}

/// Exports a [`NetworkWaterfall`] as HAR 1.2 JSON with configurable sensitive header redaction.
pub fn export_har_json_with_redaction(
    waterfall: &NetworkWaterfall,
    redact_sensitive_headers: bool,
) -> String {
    let mut out = String::new();
    out.push_str("{\"log\":{\"version\":\"1.2\",\"creator\":{\"name\":");
    push_json_str(&mut out, &waterfall.creator_name);
    out.push_str(",\"version\":");
    push_json_str(&mut out, &waterfall.creator_version);
    out.push_str("},\"entries\":[");

    for (idx, e) in waterfall.entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"startedDateTime\":");
        let iso = format_unix_ms_iso8601(e.started_at_ms);
        push_json_str(&mut out, &iso);
        out.push_str(",\"time\":");
        push_us_as_ms(&mut out, e.total_us());

        // request
        out.push_str(",\"request\":{\"method\":");
        push_json_str(&mut out, &e.method);
        out.push_str(",\"url\":");
        push_json_str(&mut out, &e.url);
        out.push_str(",\"httpVersion\":\"HTTP/2.0\",\"cookies\":[],\"headers\":[");
        push_har_headers(&mut out, &e.request_headers, redact_sensitive_headers);
        out.push_str("],\"queryString\":[],\"headersSize\":-1,\"bodySize\":");
        let _ = write!(out, "{}", e.request_bytes);
        out.push('}');

        // response
        out.push_str(",\"response\":{\"status\":");
        let _ = write!(out, "{}", e.status);
        out.push_str(",\"statusText\":");
        push_json_str(&mut out, &e.status_text);
        out.push_str(",\"httpVersion\":\"HTTP/2.0\",\"cookies\":[],\"headers\":[");
        push_har_headers(&mut out, &e.response_headers, redact_sensitive_headers);
        out.push_str("],\"content\":{\"size\":");
        let _ = write!(out, "{}", e.response_bytes);
        out.push_str(",\"mimeType\":");
        push_json_str(&mut out, &e.mime_type);
        out.push_str("},\"redirectURL\":\"\",\"headersSize\":-1,\"bodySize\":");
        let _ = write!(out, "{}", e.response_bytes);
        out.push('}');

        // cache
        out.push_str(",\"cache\":");
        if e.cache_status.is_hit() {
            out.push_str("{\"beforeRequest\":{\"hitCount\":1,\"comment\":");
            push_json_str(&mut out, e.cache_status.as_str());
            out.push_str("}}");
        } else {
            out.push_str("{}");
        }

        // timings (HAR 1.2 fields in ms)
        out.push_str(",\"timings\":{\"blocked\":");
        push_us_as_ms(&mut out, e.blocked_us);
        out.push_str(",\"dns\":");
        push_us_as_ms(&mut out, e.dns_us);
        out.push_str(",\"connect\":");
        push_us_as_ms(&mut out, e.tcp_us.saturating_add(e.tls_us));
        out.push_str(",\"ssl\":");
        push_us_as_ms(&mut out, e.tls_us);
        out.push_str(",\"send\":0,\"wait\":");
        push_us_as_ms(&mut out, e.ttfb_us);
        out.push_str(",\"receive\":");
        push_us_as_ms(&mut out, e.download_us);
        out.push_str("}}");
    }

    out.push_str("]}}");
    out
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("set-cookie")
}

fn push_har_headers(out: &mut String, headers: &[HttpHeader], redact: bool) {
    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        push_json_str(out, &h.name);
        out.push_str(",\"value\":");
        if redact && is_sensitive_header(&h.name) {
            push_json_str(out, HAR_REDACTED_VALUE);
        } else {
            push_json_str(out, &h.value);
        }
        out.push('}');
    }
}

fn push_us_as_ms(out: &mut String, us: u64) {
    let whole = us / 1_000;
    let frac = us % 1_000;
    if frac == 0 {
        let _ = write!(out, "{}", whole);
    } else {
        let _ = write!(out, "{}.{:03}", whole, frac);
    }
}

/// RFC 8259 JSON string escaping.
fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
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

/// Converts Unix epoch milliseconds to an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
fn format_unix_ms_iso8601(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let rem_ms = ms % 1_000;
    let secs_of_day = total_secs % 86_400;
    let days = (total_secs / 86_400) as i64;

    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, m, d, hour, minute, second, rem_ms
    )
}

// ===========================================================================
// 5. WebGPU / WebGL2 Frame Inspector
// ===========================================================================

/// Graphics API targeted by a captured frame record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuApi {
    WebGpu,
    WebGl2,
}

/// Kind of GPU draw or compute dispatch command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuCallKind {
    Draw,
    DrawIndexed,
    DrawIndirect,
    ComputeDispatch,
}

/// Captured per-draw or per-dispatch record inside a GPU frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDrawRecord {
    pub call_index: u32,
    pub api: GpuApi,
    pub kind: GpuCallKind,
    pub pass_label: String,
    pub pipeline_id: u64,
    pub bind_group_ids: Vec<u64>,
    pub vertex_count: u32,
    pub instance_count: u32,
    pub workgroups: [u32; 3],
    /// Estimated fraction of the render target covered by this draw in basis points
    /// (`10_000` = 100% of viewport). Used to detect overdraw hotspots.
    pub viewport_coverage_bps: u16,
    pub gpu_time_us: u64,
    /// True if the application issued an explicit `setPipeline`/`useProgram` before this call.
    pub explicit_pipeline_bind: bool,
    /// True if the application issued explicit `setBindGroup`/texture binds before this call.
    pub explicit_bind_group_rebind: bool,
}

/// Performance warning raised by [`GpuFrameInspector`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuDiagnostic {
    RedundantPipelineBind {
        call_index: u32,
        pipeline_id: u64,
    },
    RedundantBindGroupBind {
        call_index: u32,
        slot: usize,
        bind_group_id: u64,
    },
    OverdrawHotspot {
        pass_label: String,
        cumulative_coverage_bps: u32,
        draw_count: u32,
    },
    EmptyDrawCall {
        call_index: u32,
    },
}

/// Completed frame summary produced by [`GpuFrameInspector::end_frame`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuFrameSummary {
    pub frame_id: u64,
    pub draw_calls: u32,
    pub compute_dispatches: u32,
    pub total_vertices: u64,
    pub total_instances: u64,
    pub total_gpu_time_us: u64,
    pub records: Vec<GpuDrawRecord>,
    pub diagnostics: Vec<GpuDiagnostic>,
}

/// Default overdraw threshold: 2.5x viewport coverage (`25_000` bps).
pub const DEFAULT_OVERDRAW_THRESHOLD_BPS: u32 = 25_000;

/// WebGPU / WebGL2 per-frame draw & state-redundancy inspector.
#[derive(Clone, Debug)]
pub struct GpuFrameInspector {
    overdraw_threshold_bps: u32,
    active_frame_id: Option<u64>,
    records: Vec<GpuDrawRecord>,
    last_completed: Option<GpuFrameSummary>,
}

impl Default for GpuFrameInspector {
    fn default() -> Self {
        Self::new(DEFAULT_OVERDRAW_THRESHOLD_BPS)
    }
}

impl GpuFrameInspector {
    pub fn new(overdraw_threshold_bps: u32) -> Self {
        Self {
            overdraw_threshold_bps,
            active_frame_id: None,
            records: Vec::new(),
            last_completed: None,
        }
    }

    /// Starts capturing a new GPU frame.
    pub fn begin_frame(&mut self, frame_id: u64) {
        self.active_frame_id = Some(frame_id);
        self.records.clear();
    }

    /// Records a draw or compute dispatch call inside the active frame.
    pub fn record_call(&mut self, mut record: GpuDrawRecord) {
        if self.active_frame_id.is_none() {
            self.active_frame_id = Some(0);
        }
        record.call_index = self.records.len() as u32;
        self.records.push(record);
    }

    /// Finalizes the active frame, analyzes redundant pipeline/bind-group state
    /// binds and per-pass overdraw hotspots, and returns the [`GpuFrameSummary`].
    pub fn end_frame(&mut self) -> GpuFrameSummary {
        let frame_id = self.active_frame_id.take().unwrap_or(0);
        let records = core::mem::take(&mut self.records);

        let mut draw_calls: u32 = 0;
        let mut compute_dispatches: u32 = 0;
        let mut total_vertices: u64 = 0;
        let mut total_instances: u64 = 0;
        let mut total_gpu_time_us: u64 = 0;
        let mut diagnostics: Vec<GpuDiagnostic> = Vec::new();

        let mut current_pass: Option<&str> = None;
        let mut bound_pipeline: Option<u64> = None;
        let mut bound_groups: Vec<Option<u64>> = Vec::new();
        let mut pass_overdraw: BTreeMap<String, (u32, u32)> = BTreeMap::new();

        for rec in &records {
            total_gpu_time_us = total_gpu_time_us.saturating_add(rec.gpu_time_us);

            // Reset tracked pipeline/bind-group state when entering a new render/compute pass.
            if current_pass != Some(rec.pass_label.as_str()) {
                current_pass = Some(rec.pass_label.as_str());
                bound_pipeline = None;
                bound_groups.clear();
            }

            if rec.explicit_pipeline_bind && bound_pipeline == Some(rec.pipeline_id) {
                diagnostics.push(GpuDiagnostic::RedundantPipelineBind {
                    call_index: rec.call_index,
                    pipeline_id: rec.pipeline_id,
                });
            }
            bound_pipeline = Some(rec.pipeline_id);

            if rec.explicit_bind_group_rebind {
                for (slot, &bg_id) in rec.bind_group_ids.iter().enumerate() {
                    if bound_groups.get(slot).copied().flatten() == Some(bg_id) {
                        diagnostics.push(GpuDiagnostic::RedundantBindGroupBind {
                            call_index: rec.call_index,
                            slot,
                            bind_group_id: bg_id,
                        });
                    }
                }
            }
            if bound_groups.len() < rec.bind_group_ids.len() {
                bound_groups.resize(rec.bind_group_ids.len(), None);
            }
            for (slot, &bg_id) in rec.bind_group_ids.iter().enumerate() {
                bound_groups[slot] = Some(bg_id);
            }

            match rec.kind {
                GpuCallKind::ComputeDispatch => {
                    compute_dispatches = compute_dispatches.saturating_add(1);
                    if rec.workgroups == [0, 0, 0] {
                        diagnostics.push(GpuDiagnostic::EmptyDrawCall {
                            call_index: rec.call_index,
                        });
                    }
                }
                GpuCallKind::Draw | GpuCallKind::DrawIndexed | GpuCallKind::DrawIndirect => {
                    draw_calls = draw_calls.saturating_add(1);
                    let instances = rec.instance_count.max(1) as u64;
                    total_vertices =
                        total_vertices.saturating_add((rec.vertex_count as u64) * instances);
                    total_instances = total_instances.saturating_add(rec.instance_count as u64);

                    if rec.kind != GpuCallKind::DrawIndirect
                        && (rec.vertex_count == 0 || rec.instance_count == 0)
                    {
                        diagnostics.push(GpuDiagnostic::EmptyDrawCall {
                            call_index: rec.call_index,
                        });
                    }

                    let entry = pass_overdraw
                        .entry(rec.pass_label.clone())
                        .or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(rec.viewport_coverage_bps as u32);
                    entry.1 = entry.1.saturating_add(1);
                }
            }
        }

        for (pass_label, (cov, count)) in pass_overdraw {
            if cov > self.overdraw_threshold_bps {
                diagnostics.push(GpuDiagnostic::OverdrawHotspot {
                    pass_label,
                    cumulative_coverage_bps: cov,
                    draw_count: count,
                });
            }
        }

        // Deterministic ordering: diagnostics are already in call_index order, followed by
        // lexicographically sorted pass overdraw hotspots.
        let summary = GpuFrameSummary {
            frame_id,
            draw_calls,
            compute_dispatches,
            total_vertices,
            total_instances,
            total_gpu_time_us,
            records,
            diagnostics,
        };
        self.last_completed = Some(summary.clone());
        summary
    }

    pub fn last_completed_frame(&self) -> Option<&GpuFrameSummary> {
        self.last_completed.as_ref()
    }
}

/// Helper to compare two `f32` values within an epsilon (for `no_std` tests/callers).
pub fn approx_eq_f32(a: f32, b: f32, eps: f32) -> bool {
    let diff = a - b;
    let abs = if diff < 0.0 { -diff } else { diff };
    abs <= eps
}

/// Helper for deterministic Ordering of `f32` values (treating NaN as less than everything).
pub fn cmp_f32_total(a: f32, b: f32) -> Ordering {
    a.total_cmp(&b)
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_box_model() -> BoxModelMetrics {
        BoxModelMetrics::from_content_box(
            BoxRect::new(100.0, 50.0, 200.0, 80.0),
            EdgeSizes::new(10.0, 12.0, 10.0, 12.0),
            EdgeSizes::uniform(2.0),
            EdgeSizes::new(8.0, 16.0, 8.0, 16.0),
        )
    }

    #[test]
    fn test_box_model_content_and_border_box_geometry() {
        let bm = sample_box_model();
        // padding = content expanded by (10,12,10,12) -> x=88, y=40, w=224, h=100
        assert!(approx_eq_f32(bm.padding.x, 88.0, 1e-4));
        assert!(approx_eq_f32(bm.padding.y, 40.0, 1e-4));
        assert!(approx_eq_f32(bm.padding.width, 224.0, 1e-4));
        assert!(approx_eq_f32(bm.padding.height, 100.0, 1e-4));
        // border = padding expanded by 2 -> x=86, y=38, w=228, h=104
        assert!(approx_eq_f32(bm.border.x, 86.0, 1e-4));
        assert!(approx_eq_f32(bm.border.width, 228.0, 1e-4));
        assert!(approx_eq_f32(bm.border.height, 104.0, 1e-4));
        // margin = border expanded by (8,16,8,16) -> x=70, y=30, w=260, h=120
        assert!(approx_eq_f32(bm.total_width(), 260.0, 1e-4));
        assert!(approx_eq_f32(bm.total_height(), 120.0, 1e-4));

        // Round-trip from border-box matches content-box exactly.
        let roundtrip = BoxModelMetrics::from_border_box(
            bm.border,
            bm.padding_edges,
            bm.border_edges,
            bm.margin_edges,
        );
        assert_eq!(roundtrip.content, bm.content);
        assert_eq!(roundtrip.margin, bm.margin);
    }

    #[test]
    fn test_css_cascade_specificity_layers_and_overridden_flags() {
        let mut inspector = DomInspector::new();
        let rules = vec![
            MatchedRule {
                rule_id: 1,
                selector: "div.card".to_string(),
                specificity: Specificity::new(0, 1, 1),
                layer_order: 1, // @layer base
                is_inline: false,
                source_order: 1,
                declarations: vec![
                    CssDeclaration::new("color", "gray", false),
                    CssDeclaration::new("display", "block", true), // !important in earlier layer beats later layer!
                ],
            },
            MatchedRule {
                rule_id: 2,
                selector: "#hero.card".to_string(),
                specificity: Specificity::new(1, 1, 0),
                layer_order: 2, // @layer theme
                is_inline: false,
                source_order: 2,
                declarations: vec![
                    CssDeclaration::new("color", "navy", false),
                    CssDeclaration::new("display", "flex", true),
                    CssDeclaration::new("padding", "12px", false),
                ],
            },
            MatchedRule {
                rule_id: 3,
                selector: "element.style".to_string(),
                specificity: Specificity::ZERO,
                layer_order: u16::MAX,
                is_inline: true,
                source_order: 3,
                declarations: vec![CssDeclaration::new("color", "crimson", false)],
            },
        ];

        inspector.register_node(
            42,
            "div",
            Some("hero"),
            vec!["card".to_string()],
            Vec::new(),
            sample_box_model(),
            rules,
        );
        inspector.select_node(42).unwrap();
        assert_eq!(inspector.selected_node(), Some(42));

        let computed = inspector.computed_styles(42).unwrap();
        assert_eq!(computed.get("color").map(String::as_str), Some("crimson"));
        assert_eq!(computed.get("display").map(String::as_str), Some("block"));
        assert_eq!(computed.get("padding").map(String::as_str), Some("12px"));

        // Verify rule ordering (inline first, then layer 2, then layer 1) and strike-through flags.
        let matched = inspector.matched_rules(42).unwrap();
        assert_eq!(matched[0].rule_id, 3);
        assert!(!matched[0].declarations[0].overridden); // inline color wins

        assert_eq!(matched[1].rule_id, 2);
        assert!(matched[1].declarations[0].overridden); // color: navy overridden by inline
        assert!(matched[1].declarations[1].overridden); // display: flex !important overridden by earlier layer !important
        assert!(!matched[1].declarations[2].overridden); // padding wins

        assert_eq!(matched[2].rule_id, 1);
        assert!(matched[2].declarations[0].overridden); // color: gray overridden
        assert!(!matched[2].declarations[1].overridden); // display: block !important wins
    }

    #[test]
    fn test_dom_inspector_live_edit_disable_and_revert() {
        let mut inspector = DomInspector::new();
        let rules = vec![
            MatchedRule {
                rule_id: 10,
                selector: ".btn".to_string(),
                specificity: Specificity::new(0, 1, 0),
                layer_order: u16::MAX,
                is_inline: false,
                source_order: 1,
                declarations: vec![CssDeclaration::new("background", "blue", false)],
            },
            MatchedRule {
                rule_id: 20,
                selector: "#submit".to_string(),
                specificity: Specificity::new(1, 0, 0),
                layer_order: u16::MAX,
                is_inline: false,
                source_order: 2,
                declarations: vec![CssDeclaration::new("background", "green", false)],
            },
        ];

        inspector.register_node(
            7,
            "button",
            Some("submit"),
            vec!["btn".to_string()],
            Vec::new(),
            sample_box_model(),
            rules,
        );
        assert_eq!(
            inspector.computed_styles(7).unwrap().get("background").map(String::as_str),
            Some("green")
        );

        // Live edit lower-specificity rule with !important -> takes over.
        inspector
            .edit_property(7, 10, "background", "orange", true)
            .unwrap();
        assert_eq!(
            inspector.computed_styles(7).unwrap().get("background").map(String::as_str),
            Some("orange")
        );

        // Disable the edited property -> falls back to #submit green.
        inspector
            .set_property_disabled(7, 10, "background", true)
            .unwrap();
        assert_eq!(
            inspector.computed_styles(7).unwrap().get("background").map(String::as_str),
            Some("green")
        );

        // Revert rule 10 -> restores original non-important blue (overridden by #submit green).
        assert!(inspector.revert_rule(7, 10).unwrap());
        let matched = inspector.matched_rules(7).unwrap();
        let r10 = matched.iter().find(|r| r.rule_id == 10).unwrap();
        assert_eq!(r10.declarations[0].value, "blue");
        assert!(!r10.declarations[0].important);
        assert!(!r10.declarations[0].disabled);
        assert!(r10.declarations[0].overridden);
    }

    #[test]
    fn test_js_debugger_conditional_breakpoint_and_call_stack_inspection() {
        let mut dbg = JsDebugger::new();
        let bp_id = dbg.set_breakpoint("app.js", 42, None, Some("count >= 3"));

        dbg.push_frame("main", "app.js", 10, 0);
        dbg.set_local("env", JsDebugValue::Str("prod".to_string()));
        dbg.push_frame("processLoop", "app.js", 40, 2);

        // count == 1 -> condition false, stays running.
        dbg.set_local("count", JsDebugValue::Int(1));
        assert_eq!(*dbg.on_statement("app.js", 42, 4), DebugState::Running);
        assert_eq!(dbg.breakpoints()[0].hit_count, 0);

        // count == 3 -> condition true, pauses on breakpoint.
        dbg.set_local("count", JsDebugValue::Int(3));
        assert_eq!(
            *dbg.on_statement("app.js", 42, 4),
            DebugState::Paused(PauseReason::Breakpoint(bp_id))
        );
        assert_eq!(dbg.breakpoints()[0].hit_count, 1);

        // Inspect both top frame and caller frame locals.
        assert_eq!(dbg.call_stack().len(), 2);
        assert_eq!(
            dbg.inspect_locals(0).unwrap().get("count"),
            Some(&JsDebugValue::Int(3))
        );
        assert_eq!(
            dbg.inspect_locals(1).unwrap().get("env"),
            Some(&JsDebugValue::Str("prod".to_string()))
        );
    }

    #[test]
    fn test_js_debugger_step_over_step_into_step_out_transitions() {
        let mut dbg = JsDebugger::new();
        let bp = dbg.set_breakpoint("main.js", 5, None, None);

        dbg.push_frame("outer", "main.js", 1, 0);
        assert_eq!(
            *dbg.on_statement("main.js", 5, 0),
            DebugState::Paused(PauseReason::Breakpoint(bp))
        );

        // StepOver skips statements inside inner() call (depth 2) and pauses back in outer (depth 1).
        dbg.resume(StepMode::StepOver);
        dbg.push_frame("inner", "main.js", 20, 0);
        assert_eq!(*dbg.on_statement("main.js", 21, 0), DebugState::Running);
        assert_eq!(*dbg.on_statement("main.js", 22, 0), DebugState::Running);
        dbg.pop_frame();
        assert_eq!(
            *dbg.on_statement("main.js", 6, 0),
            DebugState::Paused(PauseReason::Step(StepMode::StepOver))
        );

        // StepInto pauses immediately inside helper() at depth 2.
        dbg.resume(StepMode::StepInto);
        dbg.push_frame("helper", "main.js", 30, 0);
        assert_eq!(
            *dbg.on_statement("main.js", 31, 0),
            DebugState::Paused(PauseReason::Step(StepMode::StepInto))
        );

        // StepOut skips remaining lines in helper() and pauses back in outer().
        dbg.resume(StepMode::StepOut);
        assert_eq!(*dbg.on_statement("main.js", 32, 0), DebugState::Running);
        dbg.pop_frame();
        assert_eq!(
            *dbg.on_statement("main.js", 7, 0),
            DebugState::Paused(PauseReason::Step(StepMode::StepOut))
        );
    }

    #[test]
    fn test_js_debugger_pause_on_exceptions() {
        let mut dbg = JsDebugger::new();
        dbg.set_pause_on_exceptions(ExceptionPauseMode::Uncaught);

        // Caught exception does not pause in Uncaught mode.
        assert_eq!(
            *dbg.on_exception("TypeError: caught", false),
            DebugState::Running
        );
        // Uncaught exception pauses.
        assert_eq!(
            *dbg.on_exception("ReferenceError: boom", true),
            DebugState::Paused(PauseReason::Exception {
                message: "ReferenceError: boom".to_string(),
                uncaught: true,
            })
        );

        // All mode pauses even on caught exceptions.
        dbg.resume(StepMode::Continue);
        dbg.set_pause_on_exceptions(ExceptionPauseMode::All);
        assert_eq!(
            *dbg.on_exception("SyntaxError: caught", false),
            DebugState::Paused(PauseReason::Exception {
                message: "SyntaxError: caught".to_string(),
                uncaught: false,
            })
        );
    }

    #[test]
    fn test_cpu_flamegraph_self_vs_total_and_hot_functions() {
        let mut fg = CpuFlamegraph::new();
        let main = SampleFrame::new("main", "app.js", 1);
        let render = SampleFrame::new("render", "app.js", 20);
        let layout = SampleFrame::new("layout", "app.js", 40);
        let paint = SampleFrame::new("paint", "app.js", 60);

        // 500 us in main -> render -> layout
        fg.record_sample(&[main.clone(), render.clone(), layout.clone()], 500);
        // 300 us in main -> render -> paint
        fg.record_sample(&[main.clone(), render.clone(), paint.clone()], 300);
        // 200 us directly in main -> render (self time in render)
        fg.record_sample(&[main.clone(), render.clone()], 200);

        assert_eq!(fg.total_us(), 1_000);
        assert_eq!(fg.total_samples(), 3);

        let folded = fg.folded_stacks();
        assert_eq!(
            folded,
            vec![
                ("main;render".to_string(), 200),
                ("main;render;layout".to_string(), 500),
                ("main;render;paint".to_string(), 300),
            ]
        );

        let hot = fg.hot_functions();
        assert_eq!(hot[0].function_name, "layout");
        assert_eq!(hot[0].self_us, 500);
        assert_eq!(hot[0].total_us, 500);
        assert_eq!(hot[0].self_pct_bps, 5_000);

        assert_eq!(hot[1].function_name, "paint");
        assert_eq!(hot[1].self_us, 300);
        assert_eq!(hot[1].total_us, 300);

        assert_eq!(hot[2].function_name, "render");
        assert_eq!(hot[2].self_us, 200);
        assert_eq!(hot[2].total_us, 1_000);
        assert_eq!(hot[2].total_pct_bps, 10_000);

        assert_eq!(hot[3].function_name, "main");
        assert_eq!(hot[3].self_us, 0);
        assert_eq!(hot[3].total_us, 1_000);
    }

    #[test]
    fn test_heap_snapshot_diff_detects_leaks_by_constructor() {
        let mut before = HeapSnapshot::new(1_000);
        before.add_object(HeapObject::new(1, "DOMNode", 128, 512));
        before.add_object(HeapObject::new(2, "TempBuffer", 4_096, 4_096));

        let mut after = HeapSnapshot::new(6_000);
        after.add_object(HeapObject::new(1, "DOMNode", 128, 512));
        // TempBuffer #2 was freed; two new DetachedListener objects leaked!
        after.add_object(HeapObject::new(3, "DetachedListener", 256, 32_768));
        after.add_object(HeapObject::new(4, "DetachedListener", 256, 32_768));

        let diff = before.diff(&after);
        assert_eq!(diff.before_timestamp_ms, 1_000);
        assert_eq!(diff.after_timestamp_ms, 6_000);
        assert_eq!(diff.total_retained_delta_bytes, 65_536 - 4_096);

        // Largest retained growth comes first.
        assert_eq!(diff.by_constructor[0].constructor, "DetachedListener");
        assert_eq!(diff.by_constructor[0].added_count, 2);
        assert_eq!(diff.by_constructor[0].count_delta, 2);
        assert_eq!(diff.by_constructor[0].retained_delta_bytes, 65_536);
        assert_eq!(diff.by_constructor[0].leaked_object_ids, vec![3, 4]);

        let leaks = diff.suspected_leaks(10_000);
        assert_eq!(leaks.len(), 1);
        assert_eq!(leaks[0].constructor, "DetachedListener");
    }

    #[test]
    fn test_network_waterfall_har_1_2_export_redacts_auth_and_cookie() {
        let mut wf = NetworkWaterfall::default();
        wf.record(NetTimingEntry {
            id: 1,
            url: "https://api.example.com/v1/profile?tab=\"main\"".to_string(),
            method: "GET".to_string(),
            started_at_ms: 1_700_000_000_123,
            blocked_us: 1_000,
            dns_us: 4_500,
            tcp_us: 8_000,
            tls_us: 12_000,
            ttfb_us: 45_250,
            download_us: 10_000,
            status: 200,
            status_text: "OK".to_string(),
            mime_type: "application/json".to_string(),
            request_headers: vec![
                HttpHeader::new("Authorization", "Bearer super-secret-jwt-token"),
                HttpHeader::new("Cookie", "sid=secret_session_999"),
                HttpHeader::new("Accept", "application/json"),
            ],
            response_headers: vec![
                HttpHeader::new("Content-Type", "application/json"),
                HttpHeader::new("Set-Cookie", "sid=rotated_secret"),
            ],
            request_bytes: 0,
            response_bytes: 2_048,
            cache_status: CacheStatus::Miss,
        });
        wf.record(NetTimingEntry {
            id: 2,
            url: "https://cdn.example.com/app.js".to_string(),
            method: "GET".to_string(),
            started_at_ms: 1_700_000_000_200,
            blocked_us: 0,
            dns_us: 0,
            tcp_us: 0,
            tls_us: 0,
            ttfb_us: 500,
            download_us: 500,
            status: 200,
            status_text: "OK".to_string(),
            mime_type: "application/javascript".to_string(),
            request_headers: vec![],
            response_headers: vec![],
            request_bytes: 0,
            response_bytes: 65_536,
            cache_status: CacheStatus::HitMemory,
        });

        assert_eq!(wf.total_wire_bytes(), 2_048);
        assert_eq!(wf.cache_hit_ratio_bps(), 5_000);

        let har = export_har_json(&wf);
        assert!(har.starts_with("{\"log\":{\"version\":\"1.2\""));
        assert!(har.contains("\"mimeType\":\"application/json\""));
        assert!(har.contains("\"dns\":4.500"));
        assert!(har.contains("\"wait\":45.250"));
        assert!(har.contains("\"hit-memory\""));
        // Escaped quote in URL preserved as valid JSON.
        assert!(har.contains("?tab=\\\"main\\\""));
        // Sensitive headers MUST be redacted!
        assert!(!har.contains("super-secret-jwt-token"));
        assert!(!har.contains("secret_session_999"));
        assert!(!har.contains("rotated_secret"));
        assert!(har.contains("\"name\":\"Authorization\",\"value\":\"[REDACTED]\""));
        assert!(har.contains("\"name\":\"Cookie\",\"value\":\"[REDACTED]\""));
        assert!(har.contains("\"name\":\"Accept\",\"value\":\"application/json\""));
    }

    #[test]
    fn test_gpu_frame_inspector_draw_capture_redundant_binds_and_overdraw() {
        let mut gpu = GpuFrameInspector::new(20_000); // 2.0x overdraw threshold
        gpu.begin_frame(17);

        // Draw 0: initial bind of pipeline 100 and bind groups [1, 2]
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGpu,
            kind: GpuCallKind::DrawIndexed,
            pass_label: "main-opaque".to_string(),
            pipeline_id: 100,
            bind_group_ids: vec![1, 2],
            vertex_count: 3_000,
            instance_count: 2,
            workgroups: [0, 0, 0],
            viewport_coverage_bps: 9_000,
            gpu_time_us: 120,
            explicit_pipeline_bind: true,
            explicit_bind_group_rebind: true,
        });

        // Draw 1: redundantly rebinds same pipeline 100 and slot 0 bind group 1
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGpu,
            kind: GpuCallKind::DrawIndexed,
            pass_label: "main-opaque".to_string(),
            pipeline_id: 100,
            bind_group_ids: vec![1, 3],
            vertex_count: 1_500,
            instance_count: 1,
            workgroups: [0, 0, 0],
            viewport_coverage_bps: 8_000,
            gpu_time_us: 80,
            explicit_pipeline_bind: true,
            explicit_bind_group_rebind: true,
        });

        // Draw 2: pushes pass coverage to 25_000 bps (> 20_000 threshold -> overdraw hotspot)
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGpu,
            kind: GpuCallKind::Draw,
            pass_label: "main-opaque".to_string(),
            pipeline_id: 200,
            bind_group_ids: vec![4],
            vertex_count: 6,
            instance_count: 1,
            workgroups: [0, 0, 0],
            viewport_coverage_bps: 8_000,
            gpu_time_us: 50,
            explicit_pipeline_bind: true,
            explicit_bind_group_rebind: false,
        });

        // Compute pass: resets pass state, so reusing pipeline 200 in a new pass is NOT redundant.
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGpu,
            kind: GpuCallKind::ComputeDispatch,
            pass_label: "post-blur".to_string(),
            pipeline_id: 200,
            bind_group_ids: vec![4],
            vertex_count: 0,
            instance_count: 0,
            workgroups: [16, 16, 1],
            viewport_coverage_bps: 0,
            gpu_time_us: 40,
            explicit_pipeline_bind: true,
            explicit_bind_group_rebind: true,
        });

        let summary = gpu.end_frame();
        assert_eq!(summary.frame_id, 17);
        assert_eq!(summary.draw_calls, 3);
        assert_eq!(summary.compute_dispatches, 1);
        assert_eq!(summary.total_vertices, 3_000 * 2 + 1_500 + 6);
        assert_eq!(summary.total_gpu_time_us, 290);

        assert!(summary
            .diagnostics
            .contains(&GpuDiagnostic::RedundantPipelineBind {
                call_index: 1,
                pipeline_id: 100,
            }));
        assert!(summary
            .diagnostics
            .contains(&GpuDiagnostic::RedundantBindGroupBind {
                call_index: 1,
                slot: 0,
                bind_group_id: 1,
            }));
        assert!(summary
            .diagnostics
            .contains(&GpuDiagnostic::OverdrawHotspot {
                pass_label: "main-opaque".to_string(),
                cumulative_coverage_bps: 25_000,
                draw_count: 3,
            }));
        assert_eq!(summary.diagnostics.len(), 3);
    }

    #[test]
    fn test_cpu_flamegraph_recursive_total_us_no_double_count() {
        let mut fg = CpuFlamegraph::new();
        let fib = SampleFrame::new("fib", "math.js", 3);
        fg.record_sample(&[fib.clone(), fib.clone(), fib.clone()], 400);

        let hot = fg.hot_functions();
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].self_us, 400);
        // Inclusive total_us must be 400, not 1_200!
        assert_eq!(hot[0].total_us, 400);
        assert_eq!(hot[0].total_pct_bps, 10_000);
    }

    #[test]
    fn test_gpu_inspector_flags_empty_draw_and_dispatch() {
        let mut gpu = GpuFrameInspector::default();
        gpu.begin_frame(1);
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGl2,
            kind: GpuCallKind::Draw,
            pass_label: "ui".to_string(),
            pipeline_id: 1,
            bind_group_ids: vec![],
            vertex_count: 0,
            instance_count: 1,
            workgroups: [0, 0, 0],
            viewport_coverage_bps: 0,
            gpu_time_us: 1,
            explicit_pipeline_bind: false,
            explicit_bind_group_rebind: false,
        });
        gpu.record_call(GpuDrawRecord {
            call_index: 0,
            api: GpuApi::WebGpu,
            kind: GpuCallKind::ComputeDispatch,
            pass_label: "sim".to_string(),
            pipeline_id: 2,
            bind_group_ids: vec![],
            vertex_count: 0,
            instance_count: 0,
            workgroups: [0, 0, 0],
            viewport_coverage_bps: 0,
            gpu_time_us: 1,
            explicit_pipeline_bind: false,
            explicit_bind_group_rebind: false,
        });
        let summary = gpu.end_frame();
        assert_eq!(
            summary.diagnostics,
            vec![
                GpuDiagnostic::EmptyDrawCall { call_index: 0 },
                GpuDiagnostic::EmptyDrawCall { call_index: 1 },
            ]
        );
    }
}
