// SPDX-License-Identifier: GPL-3.0-only
//! Live Studio Color Grading & Scopes UI Controller for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` interactive controller unifying:
//! - [`crate::node_color_grade::ColorGradeGraph`]: interactive node creation, wiring,
//!   bypass, removal, 3-way Lift/Gamma/Gain primary wheels, HSL qualifier, elliptical
//!   power-window, Adobe `.cube` 3D LUT loading, undo/redo [`GradeSnapshot`] history,
//!   and A/B split-screen wipe compare (`before_after_split`).
//! - [`crate::video_scopes`]: live [`LumaWaveform`], [`RgbParade`], and
//!   [`CbCrVectorscope`] analysis over the graded frame with `Rec.709` / `Rec.2020`
//!   color-space toggle and broadcast gamut-violation HUD alert badge.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::node_color_grade::{
    ColorGradeGraph, ColorNode, GraphError, HslQualifier, Lut3d, LutParseError, NodeId,
    NodeTopology, PowerWindow, PrimaryWheels,
};
use crate::video_scopes::{
    CbCrVectorscope, ColorSpace, LumaWaveform, RgbParade, ScopeError,
};

/// Default maximum number of undo/redo [`GradeSnapshot`] states retained.
pub const DEFAULT_MAX_HISTORY: usize = 64;

/// Default chroma radius limit in Cb/Cr space for 8-bit broadcast-safe HUD alerts.
pub const DEFAULT_MAX_SAFE_CHROMA: f32 = 0.45;

/// Errors returned by [`StudioColorUi`] actions and live render/scope analysis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColorUiError {
    /// Underlying node graph validation or evaluation error.
    Graph(GraphError),
    /// Adobe `.cube` 3D LUT parsing error.
    LutParse(LutParseError),
    /// Broadcast scope calculation error.
    Scope(ScopeError),
    /// Referenced node ID does not exist in the controller's graph.
    NodeNotFound(NodeId),
    /// Node cannot be removed because a Parallel or Layer node depends on it.
    CannotRemoveReferencedNode { node: NodeId, dependent: NodeId },
    /// Frame buffer length did not match `width * height * 4`.
    InvalidFrameBuffer { expected: usize, actual: usize },
}

impl From<GraphError> for ColorUiError {
    fn from(err: GraphError) -> Self {
        Self::Graph(err)
    }
}

impl From<LutParseError> for ColorUiError {
    fn from(err: LutParseError) -> Self {
        Self::LutParse(err)
    }
}

impl From<ScopeError> for ColorUiError {
    fn from(err: ScopeError) -> Self {
        Self::Scope(err)
    }
}

/// Active live video scope view mode in the Splicy color-grading HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeViewMode {
    /// Horizontal luma waveform (`0..100 IRE` + sub-black/super-white headroom).
    #[default]
    LumaWaveform,
    /// Side-by-side Red, Green, and Blue channel parade.
    RgbParade,
    /// 2D Cb/Cr vectorscope with Rec.709/Rec.2020 targets and skin-tone I-line.
    CbCrVectorscope,
    /// Multi-scope quad view computing all three scopes simultaneously.
    AllScopes,
}

impl ScopeViewMode {
    /// Short HUD label for the active scope mode.
    pub const fn label(self) -> &'static str {
        match self {
            ScopeViewMode::LumaWaveform => "Luma Waveform",
            ScopeViewMode::RgbParade => "RGB Parade",
            ScopeViewMode::CbCrVectorscope => "CbCr Vectorscope",
            ScopeViewMode::AllScopes => "All Scopes",
        }
    }

    /// Cycles to the next scope view mode.
    pub const fn next(self) -> Self {
        match self {
            ScopeViewMode::LumaWaveform => ScopeViewMode::RgbParade,
            ScopeViewMode::RgbParade => ScopeViewMode::CbCrVectorscope,
            ScopeViewMode::CbCrVectorscope => ScopeViewMode::AllScopes,
            ScopeViewMode::AllScopes => ScopeViewMode::LumaWaveform,
        }
    }
}

/// Resolution and broadcast-safe alert thresholds for live scope analysis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScopeConfig {
    pub waveform_columns: usize,
    pub waveform_bins: usize,
    pub parade_columns_per_channel: usize,
    pub parade_bins: usize,
    pub vectorscope_resolution: usize,
    /// Maximum broadcast-safe chroma radius `sqrt(Cb^2 + Cr^2)` before flagging chroma overshoot.
    pub max_safe_chroma: f32,
    /// Minimum fraction of flagged pixels to trigger [`GamutAlertSeverity::Warning`].
    pub warning_ratio_threshold: f32,
    /// Minimum fraction of flagged pixels to trigger [`GamutAlertSeverity::Critical`].
    pub critical_ratio_threshold: f32,
}

impl Default for ScopeConfig {
    fn default() -> Self {
        Self {
            waveform_columns: 64,
            waveform_bins: 64,
            parade_columns_per_channel: 32,
            parade_bins: 64,
            vectorscope_resolution: 64,
            max_safe_chroma: DEFAULT_MAX_SAFE_CHROMA,
            warning_ratio_threshold: 0.005,
            critical_ratio_threshold: 0.05,
        }
    }
}

/// Severity level of the live broadcast gamut-violation HUD alert badge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GamutAlertSeverity {
    /// All pixels are within broadcast gamut and chroma/clip limits.
    #[default]
    Clean,
    /// Minor highlight/shadow clipping or chroma overshoot detected.
    Warning,
    /// Significant gamut violation, super-white/sub-black excursion, or heavy clipping.
    Critical,
}

/// Live HUD badge summarizing broadcast gamut and clipping status over the graded frame.
#[derive(Clone, Debug, PartialEq)]
pub struct GamutAlertBadge {
    pub severity: GamutAlertSeverity,
    pub color_space: ColorSpace,
    /// Out-of-gamut pixels reported directly by [`CbCrVectorscope::gamut_violations`].
    pub vectorscope_gamut_violations: u64,
    /// Pixels below `0.0 IRE` (sub-black).
    pub sub_black_pixels: u64,
    /// Pixels above `100.0 IRE` (super-white).
    pub super_white_pixels: u64,
    /// 8-bit pixels hitting peak ceiling (`255` on any RGB channel).
    pub clipped_white_pixels: u64,
    /// 8-bit pixels crushed to hard black (`[0, 0, 0]`).
    pub crushed_black_pixels: u64,
    /// Pixels whose chroma radius `sqrt(Cb^2 + Cr^2)` exceeds `ScopeConfig::max_safe_chroma`.
    pub chroma_overshoot_pixels: u64,
    /// Maximum chroma radius observed in the frame.
    pub max_chroma: f32,
    /// Fraction of pixels flagged with any gamut/clip/overshoot issue in `[0.0, 1.0]`.
    pub violation_ratio: f32,
    /// Total pixels inspected.
    pub total_pixels: u64,
    /// Ready-to-render HUD badge text.
    pub label: String,
}

impl GamutAlertBadge {
    /// Returns `true` when the badge is in a [`GamutAlertSeverity::Warning`] or
    /// [`GamutAlertSeverity::Critical`] state.
    #[inline]
    pub const fn is_alert(&self) -> bool {
        !matches!(self.severity, GamutAlertSeverity::Clean)
    }
}

/// Live scope telemetry produced for the current graded frame.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeFrameData {
    pub mode: ScopeViewMode,
    pub color_space: ColorSpace,
    pub waveform: Option<LumaWaveform>,
    pub parade: Option<RgbParade>,
    pub vectorscope: Option<CbCrVectorscope>,
    pub gamut_badge: GamutAlertBadge,
}

/// Immutable undo/redo snapshot of the color grading graph state.
#[derive(Clone, Debug, PartialEq)]
pub struct GradeSnapshot {
    pub graph: ColorGradeGraph,
    pub node_ids: Vec<NodeId>,
    pub selected_node: Option<NodeId>,
    pub global_bypass: bool,
    pub description: String,
}

/// Interactive UI action dispatched to [`StudioColorUi`].
#[derive(Clone, Debug, PartialEq)]
pub enum ColorUiAction {
    /// Adds a new [`NodeTopology::Source`] node.
    AddSourceNode { label: String },
    /// Adds a new [`NodeTopology::Serial`] node wired to `input` (`None` reads raw source).
    AddSerialNode { label: String, input: Option<NodeId> },
    /// Adds a new [`NodeTopology::Parallel`] mixer blending weighted upstream branches.
    AddParallelNode {
        label: String,
        inputs: Vec<(NodeId, f32)>,
    },
    /// Adds a new [`NodeTopology::Layer`] mixer compositing `top` over `base`.
    AddLayerNode {
        label: String,
        base: NodeId,
        top: NodeId,
        opacity: f32,
    },
    /// Rewires an existing node into a [`NodeTopology::Serial`] topology.
    ConnectSerial { node: NodeId, input: Option<NodeId> },
    /// Rewires an existing node into a [`NodeTopology::Parallel`] topology.
    ConnectParallel {
        node: NodeId,
        inputs: Vec<(NodeId, f32)>,
    },
    /// Rewires an existing node into a [`NodeTopology::Layer`] topology.
    ConnectLayer {
        node: NodeId,
        base: NodeId,
        top: NodeId,
        opacity: f32,
    },
    /// Sets the terminal output node of the graph.
    SetOutputNode { node: NodeId },
    /// Updates the currently selected node in the UI inspector.
    SelectNode { node: Option<NodeId> },
    /// Toggles bypass (`enabled = !enabled`) on a single node.
    ToggleBypassNode { node: NodeId },
    /// Explicitly sets bypass (`bypassed == true` disables the node).
    SetBypassNode { node: NodeId, bypassed: bool },
    /// Toggles global bypass across the entire grade graph.
    ToggleGlobalBypass,
    /// Removes a node from the graph, rewiring any serial downstream dependents.
    RemoveNode { node: NodeId },
    /// Renames a node's display label.
    RenameNode { node: NodeId, label: String },
    /// Replaces all primary wheel parameters on `node`.
    SetPrimaryWheels { node: NodeId, wheels: PrimaryWheels },
    /// Adjusts the 3-way Lift (shadows) RGB offset on `node`.
    AdjustLift { node: NodeId, lift: [f32; 3] },
    /// Adjusts the 3-way Gamma (midtones) RGB exponent on `node`.
    AdjustGamma { node: NodeId, gamma: [f32; 3] },
    /// Adjusts the 3-way Gain (highlights) RGB multiplier on `node`.
    AdjustGain { node: NodeId, gain: [f32; 3] },
    /// Adjusts exposure (EV), contrast, and contrast pivot on `node`.
    AdjustExposureContrast {
        node: NodeId,
        exposure_ev: f32,
        contrast: f32,
        pivot: f32,
    },
    /// Adjusts white-balance temperature, tint, and saturation on `node`.
    AdjustBalanceSaturation {
        node: NodeId,
        temperature: f32,
        tint: f32,
        saturation: f32,
    },
    /// Sets a node's key/mix output gain in `[0.0, 1.0]`.
    SetNodeMix { node: NodeId, mix: f32 },
    /// Resets `node`'s primary wheels back to neutral identity.
    ResetPrimaryWheels { node: NodeId },
    /// Sets or clears a node's secondary [`HslQualifier`].
    SetHslQualifier {
        node: NodeId,
        qualifier: Option<HslQualifier>,
    },
    /// Sets or clears a node's elliptical [`PowerWindow`].
    SetPowerWindow {
        node: NodeId,
        window: Option<PowerWindow>,
    },
    /// Parses and attaches an Adobe `.cube` 3D LUT to `node`.
    LoadCubeLut { node: NodeId, cube_text: String },
    /// Clears any attached 3D LUT from `node`.
    ClearLut { node: NodeId },
    /// Sets the A/B split-screen wipe position in `[0.0, 1.0]` (`0.0` = full graded,
    /// `0.5` = left 50% ungraded / right 50% graded, `1.0` = full ungraded).
    SetBeforeAfterSplit { split: f32 },
    /// Switches the active live video scope mode.
    SetScopeMode { mode: ScopeViewMode },
    /// Cycles to the next live video scope mode.
    CycleScopeMode,
    /// Switches the video scopes color matrix (`Rec.709` or `Rec.2020`).
    SetColorSpace { color_space: ColorSpace },
    /// Toggles the video scopes color matrix between `Rec.709` and `Rec.2020`.
    ToggleColorSpace,
    /// Steps backward one [`GradeSnapshot`] in undo history.
    Undo,
    /// Steps forward one [`GradeSnapshot`] in redo history.
    Redo,
}

/// Summary returned after dispatching a [`ColorUiAction`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorUiResponse {
    pub created_node: Option<NodeId>,
    pub selected_node: Option<NodeId>,
    pub graph_changed: bool,
    pub scopes_invalidated: bool,
    pub history_index: usize,
    pub history_len: usize,
}

/// Output of rendering a live frame through the color graph, A/B wipe compare, and scopes.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedColorFrame {
    pub width: u32,
    pub height: u32,
    /// Display buffer with A/B split-screen wipe applied (left = ungraded, right = graded).
    pub display_rgba: Vec<u8>,
    /// Full graded RGBA8 buffer (analyzed by live scopes).
    pub graded_rgba: Vec<u8>,
    /// Pixel column X where the A/B wipe divider sits (`0..=width`).
    pub split_column_x: usize,
    /// Live scope readout and broadcast gamut alert badge over `graded_rgba`.
    pub scopes: ScopeFrameData,
}

/// Live Studio Color Grading & Scopes UI Controller for Splicy.
#[derive(Clone, Debug)]
pub struct StudioColorUi {
    graph: ColorGradeGraph,
    node_ids: Vec<NodeId>,
    next_node_id: NodeId,
    selected_node: Option<NodeId>,
    global_bypass: bool,
    /// A/B split-screen wipe position in `[0.0, 1.0]`.
    /// Left of `before_after_split` shows the ungraded source; right shows the graded output.
    pub before_after_split: f32,
    scope_mode: ScopeViewMode,
    color_space: ColorSpace,
    scope_config: ScopeConfig,
    history: Vec<GradeSnapshot>,
    history_cursor: usize,
    max_history: usize,
    last_scopes: Option<ScopeFrameData>,
}

impl Default for StudioColorUi {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioColorUi {
    /// Creates a new color grading UI controller with an empty pass-through graph.
    pub fn new() -> Self {
        let graph = ColorGradeGraph::new();
        let initial = GradeSnapshot {
            graph: graph.clone(),
            node_ids: Vec::new(),
            selected_node: None,
            global_bypass: false,
            description: String::from("Initial grade"),
        };
        Self {
            graph,
            node_ids: Vec::new(),
            next_node_id: 1,
            selected_node: None,
            global_bypass: false,
            before_after_split: 0.0,
            scope_mode: ScopeViewMode::LumaWaveform,
            color_space: ColorSpace::Rec709,
            scope_config: ScopeConfig::default(),
            history: vec![initial],
            history_cursor: 0,
            max_history: DEFAULT_MAX_HISTORY,
            last_scopes: None,
        }
    }

    /// Creates a controller pre-populated with a single `"Primary"` serial node wired as output.
    pub fn with_default_primary() -> Self {
        let mut ui = Self::new();
        let mut graph = ColorGradeGraph::new();
        let _ = graph.add_node(ColorNode::serial(1, "Primary", None));
        let _ = graph.set_output(1);
        ui.graph = graph.clone();
        ui.node_ids = vec![1];
        ui.next_node_id = 2;
        ui.selected_node = Some(1);
        ui.history = vec![GradeSnapshot {
            graph,
            node_ids: vec![1],
            selected_node: Some(1),
            global_bypass: false,
            description: String::from("Initial Primary node"),
        }];
        ui.history_cursor = 0;
        ui
    }

    /// Configures scope grid resolutions and broadcast gamut alert thresholds.
    pub fn with_scope_config(mut self, config: ScopeConfig) -> Self {
        self.scope_config = config;
        self
    }

    /// Returns a reference to the live [`ColorGradeGraph`].
    #[inline]
    pub fn graph(&self) -> &ColorGradeGraph {
        &self.graph
    }

    /// Returns the ordered list of active node IDs in the graph.
    #[inline]
    pub fn node_ids(&self) -> &[NodeId] {
        &self.node_ids
    }

    /// Returns the currently selected node ID in the inspector, if any.
    #[inline]
    pub fn selected_node(&self) -> Option<NodeId> {
        self.selected_node
    }

    /// Returns `true` when global grade bypass is active.
    #[inline]
    pub const fn global_bypass(&self) -> bool {
        self.global_bypass
    }

    /// Returns the current A/B split-screen wipe position in `[0.0, 1.0]`.
    #[inline]
    pub const fn before_after_split(&self) -> f32 {
        self.before_after_split
    }

    /// Returns the active [`ScopeViewMode`].
    #[inline]
    pub const fn scope_mode(&self) -> ScopeViewMode {
        self.scope_mode
    }

    /// Returns the active scope [`ColorSpace`] (`Rec709` or `Rec2020`).
    #[inline]
    pub const fn color_space(&self) -> ColorSpace {
        self.color_space
    }

    /// Returns the active [`ScopeConfig`].
    #[inline]
    pub const fn scope_config(&self) -> &ScopeConfig {
        &self.scope_config
    }

    /// Returns `true` if [`ColorUiAction::Undo`] can step backward.
    #[inline]
    pub const fn can_undo(&self) -> bool {
        self.history_cursor > 0
    }

    /// Returns `true` if [`ColorUiAction::Redo`] can step forward.
    #[inline]
    pub fn can_redo(&self) -> bool {
        self.history_cursor + 1 < self.history.len()
    }

    /// Returns all stored [`GradeSnapshot`] entries.
    #[inline]
    pub fn history(&self) -> &[GradeSnapshot] {
        &self.history
    }

    /// Returns the active index into [`StudioColorUi::history`].
    #[inline]
    pub const fn history_cursor(&self) -> usize {
        self.history_cursor
    }

    /// Returns the most recently computed [`ScopeFrameData`], if any.
    #[inline]
    pub fn last_scopes(&self) -> Option<&ScopeFrameData> {
        self.last_scopes.as_ref()
    }

    /// Dispatches an interactive [`ColorUiAction`] to update the color graph, viewer, or scopes.
    pub fn dispatch(&mut self, action: ColorUiAction) -> Result<ColorUiResponse, ColorUiError> {
        match action {
            ColorUiAction::AddSourceNode { label } => {
                let id = self.allocate_node_id();
                let desc = format!("Add source node \"{}\"", label);
                let mut candidate = self.graph.clone();
                candidate.add_node(ColorNode::source(id, label))?;
                if candidate.output_node().is_none() {
                    candidate.set_output(id)?;
                }
                candidate.validate()?;
                self.graph = candidate;
                self.node_ids.push(id);
                self.selected_node = Some(id);
                self.commit_snapshot(desc);
                self.last_scopes = None;
                Ok(self.response(Some(id), true, true))
            }

            ColorUiAction::AddSerialNode { label, input } => {
                let id = self.allocate_node_id();
                let desc = format!("Add serial node \"{}\"", label);
                let mut candidate = self.graph.clone();
                candidate.add_node(ColorNode::serial(id, label, input))?;
                if candidate.output_node().is_none() || candidate.output_node() == input {
                    candidate.set_output(id)?;
                }
                candidate.validate()?;
                self.graph = candidate;
                self.node_ids.push(id);
                self.selected_node = Some(id);
                self.commit_snapshot(desc);
                self.last_scopes = None;
                Ok(self.response(Some(id), true, true))
            }

            ColorUiAction::AddParallelNode { label, inputs } => {
                let id = self.allocate_node_id();
                let desc = format!("Add parallel node \"{}\"", label);
                let mut candidate = self.graph.clone();
                candidate.add_node(ColorNode::parallel(id, label, inputs))?;
                candidate.set_output(id)?;
                candidate.validate()?;
                self.graph = candidate;
                self.node_ids.push(id);
                self.selected_node = Some(id);
                self.commit_snapshot(desc);
                self.last_scopes = None;
                Ok(self.response(Some(id), true, true))
            }

            ColorUiAction::AddLayerNode {
                label,
                base,
                top,
                opacity,
            } => {
                let id = self.allocate_node_id();
                let desc = format!("Add layer node \"{}\"", label);
                let mut candidate = self.graph.clone();
                candidate.add_node(ColorNode::layer(id, label, base, top, clamp01(opacity)))?;
                candidate.set_output(id)?;
                candidate.validate()?;
                self.graph = candidate;
                self.node_ids.push(id);
                self.selected_node = Some(id);
                self.commit_snapshot(desc);
                self.last_scopes = None;
                Ok(self.response(Some(id), true, true))
            }

            ColorUiAction::ConnectSerial { node, input } => {
                let mut candidate = self.graph.clone();
                let target = candidate
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.topology = NodeTopology::Serial { input };
                candidate.validate()?;
                self.graph = candidate;
                self.commit_snapshot(format!("Connect serial node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::ConnectParallel { node, inputs } => {
                let mut candidate = self.graph.clone();
                let target = candidate
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.topology = NodeTopology::Parallel { inputs };
                candidate.validate()?;
                self.graph = candidate;
                self.commit_snapshot(format!("Connect parallel node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::ConnectLayer {
                node,
                base,
                top,
                opacity,
            } => {
                let mut candidate = self.graph.clone();
                let target = candidate
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.topology = NodeTopology::Layer {
                    base,
                    top,
                    opacity: clamp01(opacity),
                };
                candidate.validate()?;
                self.graph = candidate;
                self.commit_snapshot(format!("Connect layer node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetOutputNode { node } => {
                let mut candidate = self.graph.clone();
                candidate.set_output(node)?;
                candidate.validate()?;
                self.graph = candidate;
                self.commit_snapshot(format!("Set output node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SelectNode { node } => {
                if let Some(id) = node {
                    if self.graph.get_node(id).is_none() {
                        return Err(ColorUiError::NodeNotFound(id));
                    }
                }
                self.selected_node = node;
                Ok(self.response(None, false, false))
            }

            ColorUiAction::ToggleBypassNode { node } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.enabled = !target.enabled;
                let state = if target.enabled { "Enable" } else { "Bypass" };
                self.commit_snapshot(format!("{} node {}", state, node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetBypassNode { node, bypassed } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.enabled = !bypassed;
                let state = if bypassed { "Bypass" } else { "Enable" };
                self.commit_snapshot(format!("{} node {}", state, node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::ToggleGlobalBypass => {
                self.global_bypass = !self.global_bypass;
                let state = if self.global_bypass {
                    "Enable global bypass"
                } else {
                    "Disable global bypass"
                };
                self.commit_snapshot(String::from(state));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::RemoveNode { node } => {
                self.remove_node_internal(node)?;
                self.commit_snapshot(format!("Remove node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::RenameNode { node, label } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.label = label.clone();
                self.commit_snapshot(format!("Rename node {} to \"{}\"", node, label));
                Ok(self.response(None, true, false))
            }

            ColorUiAction::SetPrimaryWheels { node, wheels } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary = wheels;
                self.commit_snapshot(format!("Set primary wheels on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::AdjustLift { node, lift } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary.lift = lift;
                self.commit_snapshot(format!("Adjust lift on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::AdjustGamma { node, gamma } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary.gamma = gamma;
                self.commit_snapshot(format!("Adjust gamma on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::AdjustGain { node, gain } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary.gain = gain;
                self.commit_snapshot(format!("Adjust gain on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::AdjustExposureContrast {
                node,
                exposure_ev,
                contrast,
                pivot,
            } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary.exposure_ev = exposure_ev;
                target.primary.contrast = contrast;
                target.primary.pivot = pivot;
                self.commit_snapshot(format!("Adjust exposure/contrast on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::AdjustBalanceSaturation {
                node,
                temperature,
                tint,
                saturation,
            } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary.temperature = temperature;
                target.primary.tint = tint;
                target.primary.saturation = saturation;
                self.commit_snapshot(format!("Adjust balance/saturation on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetNodeMix { node, mix } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.mix = clamp01(mix);
                self.commit_snapshot(format!("Set mix on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::ResetPrimaryWheels { node } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.primary = PrimaryWheels::default();
                self.commit_snapshot(format!("Reset primary wheels on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetHslQualifier { node, qualifier } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                let action_name = if qualifier.is_some() { "Set" } else { "Clear" };
                target.qualifier = qualifier;
                self.commit_snapshot(format!("{} HSL qualifier on node {}", action_name, node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetPowerWindow { node, window } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                let action_name = if window.is_some() { "Set" } else { "Clear" };
                target.power_window = window;
                self.commit_snapshot(format!("{} power window on node {}", action_name, node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::LoadCubeLut { node, cube_text } => {
                let lut = Lut3d::parse_cube(&cube_text)?;
                let title = lut
                    .title
                    .clone()
                    .unwrap_or_else(|| String::from("3D LUT"));
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.lut3d = Some(lut);
                self.commit_snapshot(format!("Load LUT \"{}\" on node {}", title, node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::ClearLut { node } => {
                let target = self
                    .graph
                    .get_node_mut(node)
                    .ok_or(ColorUiError::NodeNotFound(node))?;
                target.lut3d = None;
                self.commit_snapshot(format!("Clear LUT on node {}", node));
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::SetBeforeAfterSplit { split } => {
                self.before_after_split = clamp01(split);
                Ok(self.response(None, false, false))
            }

            ColorUiAction::SetScopeMode { mode } => {
                self.scope_mode = mode;
                self.last_scopes = None;
                Ok(self.response(None, false, true))
            }

            ColorUiAction::CycleScopeMode => {
                self.scope_mode = self.scope_mode.next();
                self.last_scopes = None;
                Ok(self.response(None, false, true))
            }

            ColorUiAction::SetColorSpace { color_space } => {
                self.color_space = color_space;
                self.last_scopes = None;
                Ok(self.response(None, false, true))
            }

            ColorUiAction::ToggleColorSpace => {
                self.color_space = match self.color_space {
                    ColorSpace::Rec709 => ColorSpace::Rec2020,
                    ColorSpace::Rec2020 => ColorSpace::Rec709,
                };
                self.last_scopes = None;
                Ok(self.response(None, false, true))
            }

            ColorUiAction::Undo => {
                if self.history_cursor == 0 {
                    return Ok(self.response(None, false, false));
                }
                self.history_cursor -= 1;
                self.restore_from_cursor();
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }

            ColorUiAction::Redo => {
                if self.history_cursor + 1 >= self.history.len() {
                    return Ok(self.response(None, false, false));
                }
                self.history_cursor += 1;
                self.restore_from_cursor();
                self.last_scopes = None;
                Ok(self.response(None, true, true))
            }
        }
    }

    /// Evaluates the live [`ColorGradeGraph`] on `source_rgba`, produces the A/B split-screen
    /// display buffer (`left = ungraded`, `right = graded`), and runs the active live video
    /// scopes + broadcast gamut-violation HUD alert badge over the graded frame.
    pub fn render_and_analyze_rgba8(
        &mut self,
        source_rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<RenderedColorFrame, ColorUiError> {
        let w = width as usize;
        let h = height as usize;
        let expected = w.saturating_mul(h).saturating_mul(4);
        if source_rgba.len() != expected {
            return Err(ColorUiError::InvalidFrameBuffer {
                expected,
                actual: source_rgba.len(),
            });
        }

        let mut graded_rgba = source_rgba.to_vec();
        if !self.global_bypass {
            self.graph
                .evaluate_frame_rgba8(&mut graded_rgba, width, height)?;
        }

        let split_ratio = clamp01(self.before_after_split);
        let split_column_x = if split_ratio <= 0.0 {
            0
        } else if split_ratio >= 1.0 {
            w
        } else {
            ((w as f32 * split_ratio + 0.5) as usize).min(w)
        };

        let mut display_rgba = graded_rgba.clone();
        if split_column_x > 0 && w > 0 && h > 0 {
            let left_bytes = split_column_x * 4;
            let row_stride = w * 4;
            for y in 0..h {
                let row_start = y * row_stride;
                display_rgba[row_start..row_start + left_bytes]
                    .copy_from_slice(&source_rgba[row_start..row_start + left_bytes]);
            }
        }

        let scopes = self.analyze_graded_rgba8(&graded_rgba, width, height)?;
        Ok(RenderedColorFrame {
            width,
            height,
            display_rgba,
            graded_rgba,
            split_column_x,
            scopes,
        })
    }

    /// Computes the active live video scope(s) and broadcast gamut-violation HUD alert badge
    /// directly over an `RGBA8888` graded frame.
    pub fn analyze_graded_rgba8(
        &mut self,
        graded_rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<ScopeFrameData, ColorUiError> {
        let cfg = self.scope_config;
        let cs = self.color_space;

        let waveform = match self.scope_mode {
            ScopeViewMode::LumaWaveform | ScopeViewMode::AllScopes => Some(
                LumaWaveform::from_rgba8(
                    graded_rgba,
                    width,
                    height,
                    cfg.waveform_columns,
                    cfg.waveform_bins,
                    cs,
                )?,
            ),
            _ => None,
        };

        let parade = match self.scope_mode {
            ScopeViewMode::RgbParade | ScopeViewMode::AllScopes => Some(RgbParade::from_rgba8(
                graded_rgba,
                width,
                height,
                cfg.parade_columns_per_channel,
                cfg.parade_bins,
            )?),
            _ => None,
        };

        // Always compute vectorscope telemetry when needed for either display or gamut HUD badge.
        let vec_scope = CbCrVectorscope::from_rgba8(
            graded_rgba,
            width,
            height,
            cfg.vectorscope_resolution,
            cs,
        )?;

        let gamut_badge = compute_rgba8_gamut_badge(
            graded_rgba,
            cs,
            &vec_scope,
            waveform.as_ref(),
            &cfg,
        );

        let vectorscope = match self.scope_mode {
            ScopeViewMode::CbCrVectorscope | ScopeViewMode::AllScopes => Some(vec_scope),
            _ => None,
        };

        let data = ScopeFrameData {
            mode: self.scope_mode,
            color_space: cs,
            waveform,
            parade,
            vectorscope,
            gamut_badge,
        };
        self.last_scopes = Some(data.clone());
        Ok(data)
    }

    /// Computes live video scope(s) and broadcast gamut-violation HUD alert badge over a
    /// wide-range linear/scene `f32` RGB frame (surfaces sub-black `< 0 IRE`, super-white
    /// `> 100 IRE`, and out-of-gamut RGB/CbCr violations directly).
    pub fn analyze_linear_rgb(
        &mut self,
        rgb_pixels: &[[f32; 3]],
        width: u32,
        height: u32,
    ) -> Result<ScopeFrameData, ColorUiError> {
        let cfg = self.scope_config;
        let cs = self.color_space;

        let wf = LumaWaveform::from_linear_rgb(
            rgb_pixels,
            width,
            height,
            cfg.waveform_columns,
            cfg.waveform_bins,
            cs,
        )?;

        let parade = match self.scope_mode {
            ScopeViewMode::RgbParade | ScopeViewMode::AllScopes => {
                Some(RgbParade::from_linear_rgb(
                    rgb_pixels,
                    width,
                    height,
                    cfg.parade_columns_per_channel,
                    cfg.parade_bins,
                )?)
            }
            _ => None,
        };

        let vs = CbCrVectorscope::from_linear_rgb(
            rgb_pixels,
            width,
            height,
            cfg.vectorscope_resolution,
            cs,
        )?;

        let gamut_badge = compute_linear_gamut_badge(cs, &vs, &wf, &cfg);

        let waveform = match self.scope_mode {
            ScopeViewMode::LumaWaveform | ScopeViewMode::AllScopes => Some(wf),
            _ => None,
        };
        let vectorscope = match self.scope_mode {
            ScopeViewMode::CbCrVectorscope | ScopeViewMode::AllScopes => Some(vs),
            _ => None,
        };

        let data = ScopeFrameData {
            mode: self.scope_mode,
            color_space: cs,
            waveform,
            parade,
            vectorscope,
            gamut_badge,
        };
        self.last_scopes = Some(data.clone());
        Ok(data)
    }

    fn allocate_node_id(&mut self) -> NodeId {
        let mut id = self.next_node_id;
        while self.graph.get_node(id).is_some() {
            id = id.saturating_add(1);
        }
        self.next_node_id = id.saturating_add(1);
        id
    }

    fn remove_node_internal(&mut self, remove_id: NodeId) -> Result<(), ColorUiError> {
        let removed_node = self
            .graph
            .get_node(remove_id)
            .ok_or(ColorUiError::NodeNotFound(remove_id))?;

        let fallback_upstream = match &removed_node.topology {
            NodeTopology::Serial { input } => *input,
            NodeTopology::Source => None,
            NodeTopology::Parallel { inputs } => inputs.first().map(|(id, _)| *id),
            NodeTopology::Layer { base, .. } => Some(*base),
        };

        let mut remaining_ids = Vec::with_capacity(self.node_ids.len().saturating_sub(1));
        let mut rebuilt = ColorGradeGraph::new();

        for &id in &self.node_ids {
            if id == remove_id {
                continue;
            }
            let Some(orig) = self.graph.get_node(id) else {
                continue;
            };
            let mut cloned = orig.clone();
            match &mut cloned.topology {
                NodeTopology::Source => {}
                NodeTopology::Serial { input } => {
                    if *input == Some(remove_id) {
                        *input = fallback_upstream;
                    }
                }
                NodeTopology::Parallel { inputs } => {
                    let had_ref = inputs.iter().any(|(dep, _)| *dep == remove_id);
                    if had_ref {
                        inputs.retain(|(dep, _)| *dep != remove_id);
                        if inputs.is_empty() {
                            return Err(ColorUiError::CannotRemoveReferencedNode {
                                node: remove_id,
                                dependent: id,
                            });
                        }
                    }
                }
                NodeTopology::Layer { base, top, .. } => {
                    if *base == remove_id || *top == remove_id {
                        return Err(ColorUiError::CannotRemoveReferencedNode {
                            node: remove_id,
                            dependent: id,
                        });
                    }
                }
            }
            rebuilt.add_node(cloned)?;
            remaining_ids.push(id);
        }

        if let Some(out_id) = self.graph.output_node() {
            if out_id == remove_id {
                if let Some(up) = fallback_upstream {
                    if rebuilt.get_node(up).is_some() {
                        rebuilt.set_output(up)?;
                    }
                }
            } else if rebuilt.get_node(out_id).is_some() {
                rebuilt.set_output(out_id)?;
            }
        }

        rebuilt.validate()?;
        self.graph = rebuilt;
        self.node_ids = remaining_ids;
        if self.selected_node == Some(remove_id) {
            self.selected_node = fallback_upstream
                .filter(|id| self.graph.get_node(*id).is_some())
                .or_else(|| self.node_ids.last().copied());
        }
        Ok(())
    }

    fn commit_snapshot(&mut self, description: String) {
        self.history.truncate(self.history_cursor + 1);
        self.history.push(GradeSnapshot {
            graph: self.graph.clone(),
            node_ids: self.node_ids.clone(),
            selected_node: self.selected_node,
            global_bypass: self.global_bypass,
            description,
        });
        if self.history.len() > self.max_history {
            self.history.remove(0);
        }
        self.history_cursor = self.history.len().saturating_sub(1);
    }

    fn restore_from_cursor(&mut self) {
        if let Some(snap) = self.history.get(self.history_cursor).cloned() {
            self.graph = snap.graph;
            self.node_ids = snap.node_ids;
            self.selected_node = snap.selected_node;
            self.global_bypass = snap.global_bypass;
        }
    }

    fn response(
        &self,
        created_node: Option<NodeId>,
        graph_changed: bool,
        scopes_invalidated: bool,
    ) -> ColorUiResponse {
        ColorUiResponse {
            created_node,
            selected_node: self.selected_node,
            graph_changed,
            scopes_invalidated,
            history_index: self.history_cursor,
            history_len: self.history.len(),
        }
    }
}

// ---------------------------------------------------------------------------
// Internal gamut HUD & pure `no_std` math helpers
// ---------------------------------------------------------------------------

fn color_space_name(cs: ColorSpace) -> &'static str {
    match cs {
        ColorSpace::Rec709 => "Rec.709",
        ColorSpace::Rec2020 => "Rec.2020",
    }
}

fn compute_rgba8_gamut_badge(
    rgba: &[u8],
    color_space: ColorSpace,
    vectorscope: &CbCrVectorscope,
    waveform: Option<&LumaWaveform>,
    cfg: &ScopeConfig,
) -> GamutAlertBadge {
    let mut clipped_white = 0u64;
    let mut crushed_black = 0u64;
    let mut chroma_overshoot = 0u64;
    let mut flagged_pixels = 0u64;
    let max_safe_sq = cfg.max_safe_chroma * cfg.max_safe_chroma;

    for px in rgba.chunks_exact(4) {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let is_clip = r == 255 || g == 255 || b == 255;
        let is_crush = r == 0 && g == 0 && b == 0;
        let rgb = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
        let (_, cb, cr) = color_space.rgb_to_ycbcr(rgb);
        let is_overshoot = (cb * cb + cr * cr) > max_safe_sq;

        if is_clip {
            clipped_white += 1;
        }
        if is_crush {
            crushed_black += 1;
        }
        if is_overshoot {
            chroma_overshoot += 1;
        }
        if is_clip || is_overshoot {
            flagged_pixels += 1;
        }
    }

    let total = vectorscope.total_pixels;
    let combined_flagged = flagged_pixels.max(vectorscope.gamut_violations);
    let ratio = if total == 0 {
        0.0
    } else {
        combined_flagged as f32 / total as f32
    };

    let sub_black = waveform.map(|w| w.sub_black_pixels).unwrap_or(0);
    let super_white = waveform.map(|w| w.super_white_pixels).unwrap_or(0);

    let severity = if vectorscope.gamut_violations > 0 || ratio >= cfg.critical_ratio_threshold {
        GamutAlertSeverity::Critical
    } else if combined_flagged > 0 && ratio >= cfg.warning_ratio_threshold {
        GamutAlertSeverity::Warning
    } else {
        GamutAlertSeverity::Clean
    };

    let cs_name = color_space_name(color_space);
    let label = match severity {
        GamutAlertSeverity::Clean => format!("GAMUT OK ({})", cs_name),
        GamutAlertSeverity::Warning => format!(
            "GAMUT WARN: {} clip / {} chroma ({})",
            clipped_white, chroma_overshoot, cs_name
        ),
        GamutAlertSeverity::Critical => format!(
            "GAMUT ALERT: {} clip / {} chroma / {} oog ({})",
            clipped_white, chroma_overshoot, vectorscope.gamut_violations, cs_name
        ),
    };

    GamutAlertBadge {
        severity,
        color_space,
        vectorscope_gamut_violations: vectorscope.gamut_violations,
        sub_black_pixels: sub_black,
        super_white_pixels: super_white,
        clipped_white_pixels: clipped_white,
        crushed_black_pixels: crushed_black,
        chroma_overshoot_pixels: chroma_overshoot,
        max_chroma: vectorscope.max_chroma,
        violation_ratio: ratio,
        total_pixels: total,
        label,
    }
}

fn compute_linear_gamut_badge(
    color_space: ColorSpace,
    vectorscope: &CbCrVectorscope,
    waveform: &LumaWaveform,
    cfg: &ScopeConfig,
) -> GamutAlertBadge {
    let total = vectorscope.total_pixels;
    let flagged = vectorscope
        .gamut_violations
        .max(waveform.sub_black_pixels + waveform.super_white_pixels);
    let ratio = if total == 0 {
        0.0
    } else {
        flagged as f32 / total as f32
    };

    let severity = if vectorscope.gamut_violations > 0
        || waveform.sub_black_pixels > 0
        || waveform.super_white_pixels > 0
    {
        if ratio >= cfg.critical_ratio_threshold || vectorscope.gamut_violations > 0 {
            GamutAlertSeverity::Critical
        } else {
            GamutAlertSeverity::Warning
        }
    } else {
        GamutAlertSeverity::Clean
    };

    let cs_name = color_space_name(color_space);
    let label = match severity {
        GamutAlertSeverity::Clean => format!("GAMUT OK ({})", cs_name),
        GamutAlertSeverity::Warning => format!(
            "GAMUT WARN: {} sub / {} super ({})",
            waveform.sub_black_pixels, waveform.super_white_pixels, cs_name
        ),
        GamutAlertSeverity::Critical => format!(
            "GAMUT ALERT: {} oog / {} super ({})",
            vectorscope.gamut_violations, waveform.super_white_pixels, cs_name
        ),
    };

    GamutAlertBadge {
        severity,
        color_space,
        vectorscope_gamut_violations: vectorscope.gamut_violations,
        sub_black_pixels: waveform.sub_black_pixels,
        super_white_pixels: waveform.super_white_pixels,
        clipped_white_pixels: waveform.super_white_pixels,
        crushed_black_pixels: waveform.sub_black_pixels,
        chroma_overshoot_pixels: if vectorscope.max_chroma > cfg.max_safe_chroma {
            vectorscope.gamut_violations.max(1)
        } else {
            0
        },
        max_chroma: vectorscope.max_chroma,
        violation_ratio: ratio,
        total_pixels: total,
        label,
    }
}

#[inline]
fn clamp01(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        x
    }
}

// ---------------------------------------------------------------------------
// Unit Tests (>= 8 thorough tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let count = (w as usize) * (h as usize);
        let mut out = Vec::with_capacity(count * 4);
        for _ in 0..count {
            out.extend_from_slice(&rgba);
        }
        out
    }

    fn channel_swap_cube_lut() -> String {
        // 2x2x2 Adobe .cube LUT that swaps Red and Blue channels (R -> B, B -> R).
        // Order: R varies fastest, then G, then B.
        String::from(
            r#"TITLE "SwapRB"
LUT_3D_SIZE 2
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 1.0 1.0 1.0
0.0 0.0 0.0
0.0 0.0 1.0
0.0 1.0 0.0
0.0 1.0 1.0
1.0 0.0 0.0
1.0 0.0 1.0
1.0 1.0 0.0
1.0 1.0 1.0
"#,
        )
    }

    #[test]
    fn live_node_creation_wiring_bypass_and_removal() {
        let mut ui = StudioColorUi::new();

        // Create Serial node 1 (Exposure +1 EV) -> Serial node 2 (Desaturate)
        let r1 = ui
            .dispatch(ColorUiAction::AddSerialNode {
                label: "Exposure".to_string(),
                input: None,
            })
            .unwrap();
        let n1 = r1.created_node.unwrap();
        ui.dispatch(ColorUiAction::AdjustExposureContrast {
            node: n1,
            exposure_ev: 1.0,
            contrast: 1.0,
            pivot: 0.5,
        })
        .unwrap();

        let r2 = ui
            .dispatch(ColorUiAction::AddSerialNode {
                label: "Mono".to_string(),
                input: Some(n1),
            })
            .unwrap();
        let n2 = r2.created_node.unwrap();
        ui.dispatch(ColorUiAction::AdjustBalanceSaturation {
            node: n2,
            temperature: 0.0,
            tint: 0.0,
            saturation: 0.0,
        })
        .unwrap();

        assert_eq!(ui.graph().output_node(), Some(n2));
        assert_eq!(ui.node_ids(), &[n1, n2]);

        // Evaluate colored pixel: red-tinted midtone becomes grayscale after n2.
        let src = solid_rgba(4, 4, [100, 40, 20, 255]);
        let rendered = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert_eq!(rendered.graded_rgba[0], rendered.graded_rgba[1]);
        assert_eq!(rendered.graded_rgba[1], rendered.graded_rgba[2]);
        assert!(rendered.graded_rgba[0] > 80);

        // Bypass node 2: color returns while exposure from node 1 stays active.
        ui.dispatch(ColorUiAction::ToggleBypassNode { node: n2 })
            .unwrap();
        let bypassed = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert!(bypassed.graded_rgba[0] > bypassed.graded_rgba[1] + 50);

        // Cycle wiring attempt (n1 -> n2 while n2 -> n1) must be rejected atomically.
        let cycle_err = ui.dispatch(ColorUiAction::ConnectSerial {
            node: n1,
            input: Some(n2),
        });
        assert!(matches!(
            cycle_err,
            Err(ColorUiError::Graph(GraphError::CycleDetected(_)))
        ));

        // Remove node 1: node 2 rewires to source (None), leaving [n2] valid.
        ui.dispatch(ColorUiAction::RemoveNode { node: n1 }).unwrap();
        assert_eq!(ui.node_ids(), &[n2]);
        assert_eq!(
            ui.graph().get_node(n2).unwrap().topology,
            NodeTopology::Serial { input: None }
        );
    }

    #[test]
    fn parallel_and_layer_nodes_blend_and_guard_removal() {
        let mut ui = StudioColorUi::new();
        let src_node = ui
            .dispatch(ColorUiAction::AddSourceNode {
                label: "Source".to_string(),
            })
            .unwrap()
            .created_node
            .unwrap();

        let warm = ui
            .dispatch(ColorUiAction::AddSerialNode {
                label: "Warm".to_string(),
                input: Some(src_node),
            })
            .unwrap()
            .created_node
            .unwrap();
        ui.dispatch(ColorUiAction::AdjustGain {
            node: warm,
            gain: [1.5, 1.0, 0.5],
        })
        .unwrap();

        let cool = ui
            .dispatch(ColorUiAction::AddSerialNode {
                label: "Cool".to_string(),
                input: Some(src_node),
            })
            .unwrap()
            .created_node
            .unwrap();
        ui.dispatch(ColorUiAction::AdjustGain {
            node: cool,
            gain: [0.5, 1.0, 1.5],
        })
        .unwrap();

        // Equal parallel blend of Warm and Cool cancels back to neutral gray.
        let par = ui
            .dispatch(ColorUiAction::AddParallelNode {
                label: "ParMix".to_string(),
                inputs: vec![(warm, 1.0), (cool, 1.0)],
            })
            .unwrap()
            .created_node
            .unwrap();
        assert_eq!(ui.graph().output_node(), Some(par));

        let src = solid_rgba(4, 4, [128, 128, 128, 255]);
        let par_frame = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert!((par_frame.graded_rgba[0] as i32 - par_frame.graded_rgba[2] as i32).abs() <= 2);

        // Layer mixer compositing `cool` over `warm` at 50% opacity.
        let layer = ui
            .dispatch(ColorUiAction::AddLayerNode {
                label: "LayerMix".to_string(),
                base: warm,
                top: cool,
                opacity: 0.5,
            })
            .unwrap()
            .created_node
            .unwrap();
        assert_eq!(ui.graph().output_node(), Some(layer));

        // Removing a node referenced by a Layer node must fail safely.
        let err = ui.dispatch(ColorUiAction::RemoveNode { node: warm });
        assert!(matches!(
            err,
            Err(ColorUiError::CannotRemoveReferencedNode {
                node,
                dependent
            }) if node == warm && dependent == layer
        ));
    }

    #[test]
    fn three_way_wheels_and_cube_lut_application() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();

        // Adjust Lift, Gamma, Gain on Primary node.
        ui.dispatch(ColorUiAction::AdjustLift {
            node: n1,
            lift: [0.05, 0.0, 0.0],
        })
        .unwrap();
        ui.dispatch(ColorUiAction::AdjustGamma {
            node: n1,
            gamma: [1.2, 1.0, 0.9],
        })
        .unwrap();
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [1.1, 1.0, 0.8],
        })
        .unwrap();

        let src = solid_rgba(4, 4, [120, 120, 120, 255]);
        let before_lut = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        // Warm grade: R > G > B.
        assert!(before_lut.graded_rgba[0] > before_lut.graded_rgba[1]);
        assert!(before_lut.graded_rgba[1] > before_lut.graded_rgba[2]);

        // Load .cube 3D LUT swapping Red and Blue channels.
        ui.dispatch(ColorUiAction::LoadCubeLut {
            node: n1,
            cube_text: channel_swap_cube_lut(),
        })
        .unwrap();
        let after_lut = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        // After R<->B swap: B > G > R, matching previous R/B values within rounding.
        assert!(after_lut.graded_rgba[2] > after_lut.graded_rgba[1]);
        assert!(after_lut.graded_rgba[1] > after_lut.graded_rgba[0]);
        assert!((after_lut.graded_rgba[2] as i32 - before_lut.graded_rgba[0] as i32).abs() <= 1);
        assert!((after_lut.graded_rgba[0] as i32 - before_lut.graded_rgba[2] as i32).abs() <= 1);

        // Invalid .cube text returns LutParseError without clearing the existing LUT.
        let bad_lut = ui.dispatch(ColorUiAction::LoadCubeLut {
            node: n1,
            cube_text: "LUT_1D_SIZE 16\n".to_string(),
        });
        assert!(matches!(
            bad_lut,
            Err(ColorUiError::LutParse(LutParseError::Unsupported1dLut))
        ));
        assert!(ui.graph().get_node(n1).unwrap().lut3d.is_some());
    }

    #[test]
    fn hsl_qualifier_and_power_window_mask_grade_locally() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();

        // Strong brightness boost restricted to center elliptical power window & red hues.
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [1.8, 1.8, 1.8],
        })
        .unwrap();
        ui.dispatch(ColorUiAction::SetHslQualifier {
            node: n1,
            qualifier: Some(HslQualifier {
                hue_center_deg: 0.0,
                hue_width_deg: 30.0,
                hue_softness_deg: 5.0,
                sat_min: 0.4,
                sat_max: 1.0,
                sat_softness: 0.05,
                luma_min: 0.1,
                luma_max: 0.9,
                luma_softness: 0.05,
                invert: false,
            }),
        })
        .unwrap();
        ui.dispatch(ColorUiAction::SetPowerWindow {
            node: n1,
            window: Some(PowerWindow {
                center_x: 0.5,
                center_y: 0.5,
                rx: 0.25,
                ry: 0.25,
                rotation_deg: 0.0,
                feather: 0.05,
                invert: false,
            }),
        })
        .unwrap();

        // 8x8 frame filled with saturated red [140, 20, 20].
        let src = solid_rgba(8, 8, [140, 20, 20, 255]);
        let frame = ui.render_and_analyze_rgba8(&src, 8, 8).unwrap();

        // Center pixel (4, 4) is inside window + matches red qualifier -> boosted.
        let center_idx = (4 * 8 + 4) * 4;
        // Corner pixel (0, 0) is outside window -> untouched.
        let corner_idx = 0;
        assert!(frame.graded_rgba[center_idx] > 200);
        assert_eq!(frame.graded_rgba[corner_idx], 140);
    }

    #[test]
    fn ab_split_screen_render_left_ungraded_right_graded() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [2.0, 0.5, 0.5],
        })
        .unwrap();
        ui.dispatch(ColorUiAction::SetBeforeAfterSplit { split: 0.5 })
            .unwrap();
        assert!((ui.before_after_split() - 0.5).abs() < 1e-6);

        let src = solid_rgba(8, 4, [100, 100, 100, 255]);
        let frame = ui.render_and_analyze_rgba8(&src, 8, 4).unwrap();
        assert_eq!(frame.split_column_x, 4);

        for y in 0..4 {
            for x in 0..8 {
                let idx = (y * 8 + x) * 4;
                if x < 4 {
                    // Left half: ungraded source.
                    assert_eq!(&frame.display_rgba[idx..idx + 4], &[100, 100, 100, 255]);
                } else {
                    // Right half: graded (R doubled to ~200, G/B halved to ~50).
                    assert!(frame.display_rgba[idx] >= 195);
                    assert!(frame.display_rgba[idx + 1] <= 55);
                    assert!(frame.display_rgba[idx + 2] <= 55);
                }
            }
        }
    }

    #[test]
    fn live_scope_switching_rec709_rec2020_toggle_and_gamut_alert() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();

        // Neutral broadcast-safe mid-gray frame -> GAMUT OK.
        let safe_src = solid_rgba(8, 4, [128, 128, 128, 255]);
        let safe_frame = ui.render_and_analyze_rgba8(&safe_src, 8, 4).unwrap();
        assert_eq!(safe_frame.scopes.mode, ScopeViewMode::LumaWaveform);
        assert_eq!(safe_frame.scopes.color_space, ColorSpace::Rec709);
        assert!(safe_frame.scopes.waveform.is_some());
        assert!(safe_frame.scopes.parade.is_none());
        assert!(safe_frame.scopes.vectorscope.is_none());
        assert!(!safe_frame.scopes.gamut_badge.is_alert());
        assert!(safe_frame.scopes.gamut_badge.label.contains("GAMUT OK"));

        // Switch to RGB Parade.
        ui.dispatch(ColorUiAction::SetScopeMode {
            mode: ScopeViewMode::RgbParade,
        })
        .unwrap();
        let parade_frame = ui.render_and_analyze_rgba8(&safe_src, 8, 4).unwrap();
        assert!(parade_frame.scopes.parade.is_some());
        assert!(parade_frame.scopes.waveform.is_none());

        // Toggle color space to Rec.2020 and switch to CbCrVectorscope.
        ui.dispatch(ColorUiAction::ToggleColorSpace).unwrap();
        ui.dispatch(ColorUiAction::SetScopeMode {
            mode: ScopeViewMode::CbCrVectorscope,
        })
        .unwrap();
        assert_eq!(ui.color_space(), ColorSpace::Rec2020);

        // Push Red gain to clip & saturate -> triggers broadcast gamut/clip HUD alert badge!
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [3.0, 0.0, 0.0],
        })
        .unwrap();
        let hot_frame = ui.render_and_analyze_rgba8(&safe_src, 8, 4).unwrap();
        assert_eq!(hot_frame.scopes.color_space, ColorSpace::Rec2020);
        assert!(hot_frame.scopes.vectorscope.is_some());
        assert!(hot_frame.scopes.gamut_badge.is_alert());
        assert_eq!(
            hot_frame.scopes.gamut_badge.severity,
            GamutAlertSeverity::Critical
        );
        assert_eq!(hot_frame.scopes.gamut_badge.clipped_white_pixels, 32);
        assert_eq!(hot_frame.scopes.gamut_badge.chroma_overshoot_pixels, 32);
        assert!(hot_frame.scopes.gamut_badge.label.contains("Rec.2020"));
    }

    #[test]
    fn linear_rgb_scope_analysis_surfaces_gamut_and_ire_headroom_alerts() {
        let mut ui = StudioColorUi::new();
        ui.dispatch(ColorUiAction::SetScopeMode {
            mode: ScopeViewMode::AllScopes,
        })
        .unwrap();

        // 4x2 linear frame with super-white [1.35, 0.1, 0.1] and sub-black [-0.1, -0.1, -0.1].
        let mut pixels = vec![[0.5_f32, 0.5, 0.5]; 8];
        pixels[0] = [1.35, 0.1, 0.1];
        pixels[1] = [-0.1, -0.1, -0.1];

        let scopes = ui.analyze_linear_rgb(&pixels, 4, 2).unwrap();
        assert!(scopes.waveform.is_some());
        assert!(scopes.parade.is_some());
        assert!(scopes.vectorscope.is_some());
        assert_eq!(scopes.gamut_badge.severity, GamutAlertSeverity::Critical);
        assert!(scopes.gamut_badge.vectorscope_gamut_violations >= 2);
        assert_eq!(scopes.gamut_badge.sub_black_pixels, 1);
        assert!(scopes.gamut_badge.label.contains("GAMUT ALERT"));
    }

    #[test]
    fn undo_redo_grade_history_restores_snapshots_and_truncates_on_branch() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();
        assert!(!ui.can_undo());
        assert!(!ui.can_redo());

        // Step 1: adjust gain to 1.5
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [1.5, 1.5, 1.5],
        })
        .unwrap();
        // Step 2: adjust saturation to 0.25
        ui.dispatch(ColorUiAction::AdjustBalanceSaturation {
            node: n1,
            temperature: 0.2,
            tint: 0.0,
            saturation: 0.25,
        })
        .unwrap();
        assert_eq!(ui.history().len(), 3);
        assert_eq!(ui.history_cursor(), 2);

        // Undo -> back to step 1 (gain 1.5, saturation 1.0).
        ui.dispatch(ColorUiAction::Undo).unwrap();
        assert_eq!(ui.history_cursor(), 1);
        assert!(ui.can_redo());
        let p1 = ui.graph().get_node(n1).unwrap().primary;
        assert!((p1.gain[0] - 1.5).abs() < 1e-6);
        assert!((p1.saturation - 1.0).abs() < 1e-6);

        // Undo again -> back to initial identity.
        ui.dispatch(ColorUiAction::Undo).unwrap();
        assert_eq!(ui.history_cursor(), 0);
        assert!(!ui.can_undo());
        assert!(ui.graph().get_node(n1).unwrap().primary.is_identity());

        // Redo -> back to step 1.
        ui.dispatch(ColorUiAction::Redo).unwrap();
        assert_eq!(ui.history_cursor(), 1);
        assert!((ui.graph().get_node(n1).unwrap().primary.gain[0] - 1.5).abs() < 1e-6);

        // New edit from cursor 1 branches history and clears old redo future.
        ui.dispatch(ColorUiAction::SetNodeMix { node: n1, mix: 0.5 })
            .unwrap();
        assert!(!ui.can_redo());
        assert_eq!(ui.history().len(), 3);
        assert!((ui.graph().get_node(n1).unwrap().mix - 0.5).abs() < 1e-6);
    }

    #[test]
    fn global_bypass_preserves_graph_while_passing_source_through() {
        let mut ui = StudioColorUi::with_default_primary();
        let n1 = ui.selected_node().unwrap();
        ui.dispatch(ColorUiAction::AdjustGain {
            node: n1,
            gain: [2.0, 0.2, 0.2],
        })
        .unwrap();

        let src = solid_rgba(4, 4, [100, 100, 100, 255]);
        let graded = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert!(graded.graded_rgba[0] >= 195);

        // Toggle global bypass ON -> output equals raw source.
        ui.dispatch(ColorUiAction::ToggleGlobalBypass).unwrap();
        assert!(ui.global_bypass());
        let bypassed = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert_eq!(bypassed.graded_rgba, src);
        assert_eq!(bypassed.display_rgba, src);

        // Undo global bypass -> grade is immediately restored.
        ui.dispatch(ColorUiAction::Undo).unwrap();
        assert!(!ui.global_bypass());
        let restored = ui.render_and_analyze_rgba8(&src, 4, 4).unwrap();
        assert!(restored.graded_rgba[0] >= 195);
    }
}
