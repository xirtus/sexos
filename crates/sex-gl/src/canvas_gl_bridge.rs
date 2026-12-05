// SPDX-License-Identifier: GPL-3.0-only
//! Unified `<canvas>` 3D Context Bridge (`webgl2` | `webgpu` | `webxr`)
//! onto Kaleidoscope's pure-Rust 3D stack (`#![no_std]` + `alloc`).
//!
//! Bridges HTML `<canvas>.getContext("webgl2" | "webgpu" | "webxr")` onto:
//! - **Double-buffered RGBA8 swapchain with DPR scaling**:
//!   `resize(css_w, css_h, dpr)`, dirty-present tracking, `preserve_drawing_buffer`
//!   semantics, and zero-copy front-buffer `&[u8]` export for `sexdisplay`.
//! - **Three.js unified shading pass** ([`Canvas3dContext::render_threejs_pass`]):
//!   optional [`ShadowMap2D`] depth rasterization followed by depth-tested
//!   triangle rasterization evaluating [`ThreeMaterial`] + [`SceneLights`] +
//!   [`RenderOutputConfig`] into the backbuffer.
//! - **WebGPU compute & render-bundle dispatch** ([`Canvas3dContext::dispatch_webgpu_bundles`]):
//!   finalizes [`ComputePass`] (collecting dispatches & memory barriers) and
//!   replays immutable [`RenderBundle`]s via [`execute_render_bundles`].
//! - **WebXR stereo pair rendering** ([`Canvas3dContext::render_webxr_stereo_pair`]):
//!   advances [`XrSession`], builds per-eye asymmetric frustums & viewports, and
//!   rasterizes with [`FoveationGrid`] (`Full` / `Half` / `Quarter`) shading-rate
//!   replication across all [`ProjectionZMode`]s.
//! - **Context-loss & recovery state machine** (`webglcontextlost` /
//!   `webglcontextrestored`) + per-frame & cumulative [`Canvas3dStats`] telemetry.

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::threejs_materials::{
    mat4_identity, mat4_mul_vec4, normalize3, shade_surface, RenderOutputConfig, SceneLights,
    SurfaceInput, ThreeMaterial,
};
use crate::webgpu_compute::{
    execute_render_bundles, ComputePass, ComputePassSummary, IndexFormat, RenderBundle,
    RenderBundleCommand, RenderBundleDescriptor, RenderBundleSink, TextureFormat, WebGpuError,
    MAX_BIND_GROUPS, MAX_VERTEX_BUFFERS,
};
use crate::webxr_stereo::{
    xr_mat4_mul, FoveationConfig, FoveationGrid, ProjectionZMode, XrEye, XrReferenceSpace,
    XrSession, XrViewport,
};
use crate::MAX_SIZE;

// ============================================================================
// 1. Context Kind, Attributes, Lifecycle Events & Errors
// ============================================================================

/// Rendering API requested via `<canvas>.getContext(contextId)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanvasContextKind {
    /// WebGL 2.0 (`"webgl2"`, `"webgl"`, `"experimental-webgl"`).
    WebGl2,
    /// WebGPU (`"webgpu"`).
    WebGpu,
    /// WebXR stereo/inline immersive bridge (`"webxr"`, `"xr"`).
    WebXr,
}

impl CanvasContextKind {
    /// Parses an HTML `<canvas>.getContext(id)` string.
    pub fn from_context_id(id: &str) -> Option<Self> {
        match id {
            "webgl2" | "webgl" | "experimental-webgl" => Some(Self::WebGl2),
            "webgpu" => Some(Self::WebGpu),
            "webxr" | "xr" => Some(Self::WebXr),
            _ => None,
        }
    }

    /// Canonical lowercase context identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WebGl2 => "webgl2",
            Self::WebGpu => "webgpu",
            Self::WebXr => "webxr",
        }
    }
}

/// Creation attributes mirroring `WebGLContextAttributes` / `GPUCanvasConfiguration`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas3dAttributes {
    pub alpha: bool,
    pub depth: bool,
    pub antialias: bool,
    pub preserve_drawing_buffer: bool,
    pub xr_compatible: bool,
    pub output_config: RenderOutputConfig,
}

impl Default for Canvas3dAttributes {
    fn default() -> Self {
        Self {
            alpha: true,
            depth: true,
            antialias: false,
            preserve_drawing_buffer: false,
            xr_compatible: false,
            output_config: RenderOutputConfig::default(),
        }
    }
}

/// Reason a 3D context transitioned into the lost state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextLossReason {
    /// GPU reset / TDR event.
    GpuReset,
    /// Command submission timed out on the driver/worker.
    DriverTimeout,
    /// Out of backing swapchain or GPU memory.
    OutOfMemory,
    /// Explicitly triggered via `WEBGL_lose_context.loseContext()`.
    ExplicitSimulation,
    /// Display/compositor mode switch invalidated surfaces.
    DisplayModeChange,
}

/// Context-loss & recovery state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextLossState {
    /// Context is live and accepts rendering commands.
    Active,
    /// Context is lost; all draw/dispatch/present calls are rejected until restored.
    Lost { reason: ContextLossReason },
    /// Transitional state while backing buffers are reallocated and reset.
    Restoring,
}

/// DOM-facing lifecycle events emitted by [`Canvas3dContext`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasLifecycleEvent {
    /// Fired when the context transitions `Active -> Lost` (`"webglcontextlost"`).
    ContextLost {
        reason: ContextLossReason,
        generation: u64,
    },
    /// Fired when the context transitions `Lost -> Restoring -> Active` (`"webglcontextrestored"`).
    ContextRestored { generation: u64 },
}

impl CanvasLifecycleEvent {
    /// Returns the DOM event name (`"webglcontextlost"` or `"webglcontextrestored"`).
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::ContextLost { .. } => "webglcontextlost",
            Self::ContextRestored { .. } => "webglcontextrestored",
        }
    }
}

/// Error returned by [`Canvas3dContext`] operations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Canvas3dError {
    /// Operation rejected because the context is currently lost.
    ContextLost,
    /// Invalid CSS dimensions or device-pixel-ratio (`<= 0` or non-finite).
    InvalidDimensions {
        css_width: u32,
        css_height: u32,
        dpr: f32,
    },
    /// Underlying WebGPU validation or execution error.
    WebGpu(WebGpuError),
    /// WebXR session has ended or is hidden and produced no frame.
    XrSessionInactive,
    /// WebXR frame contained zero renderable views.
    XrNoViews,
}

impl From<WebGpuError> for Canvas3dError {
    fn from(err: WebGpuError) -> Self {
        Self::WebGpu(err)
    }
}

impl fmt::Display for Canvas3dError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

// ============================================================================
// 2. Double-Buffered RGBA8 Swapchain with DPR Scaling
// ============================================================================

/// Zero-copy front-buffer view exported to `sexdisplay`.
#[derive(Clone, Copy, Debug)]
pub struct DisplaySurfaceView<'a> {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: usize,
    pub dpr: f32,
    pub generation: u64,
    pub rgba8: &'a [u8],
}

/// Double-buffered RGBA8 swapchain with DPR scaling, depth buffer, and dirty-present tracking.
#[derive(Clone, Debug)]
pub struct Rgba8Swapchain {
    css_width: u32,
    css_height: u32,
    dpr: f32,
    backing_width: u32,
    backing_height: u32,
    buffers: [Vec<u8>; 2],
    depth_back: Vec<f32>,
    front_index: usize,
    dirty: bool,
    generation: u64,
}

impl Rgba8Swapchain {
    /// Computes clamped backing pixel dimensions from CSS size and DPR.
    pub fn compute_backing_size(
        css_width: u32,
        css_height: u32,
        dpr: f32,
    ) -> Result<(u32, u32), Canvas3dError> {
        if css_width == 0 || css_height == 0 || !dpr.is_finite() || dpr <= 0.0 {
            return Err(Canvas3dError::InvalidDimensions {
                css_width,
                css_height,
                dpr,
            });
        }
        let bw = (libm::roundf(css_width as f32 * dpr) as u32).clamp(1, MAX_SIZE);
        let bh = (libm::roundf(css_height as f32 * dpr) as u32).clamp(1, MAX_SIZE);
        Ok((bw, bh))
    }

    /// Creates a new double-buffered RGBA8 swapchain at `(css_width, css_height)` scaled by `dpr`.
    pub fn new(css_width: u32, css_height: u32, dpr: f32) -> Result<Self, Canvas3dError> {
        let (bw, bh) = Self::compute_backing_size(css_width, css_height, dpr)?;
        let pixel_count = (bw as usize) * (bh as usize);
        let byte_len = pixel_count * 4;
        Ok(Self {
            css_width,
            css_height,
            dpr,
            backing_width: bw,
            backing_height: bh,
            buffers: [vec![0u8; byte_len], vec![0u8; byte_len]],
            depth_back: vec![1.0; pixel_count],
            front_index: 0,
            dirty: false,
            generation: 0,
        })
    }

    /// Resizes the swapchain for new CSS dimensions and DPR.
    ///
    /// Reallocates backing buffers if the physical pixel dimensions changed,
    /// clears both color buffers to transparent black and depth to `1.0`,
    /// resets dirty tracking, and increments the swapchain generation.
    pub fn resize(
        &mut self,
        css_width: u32,
        css_height: u32,
        dpr: f32,
    ) -> Result<(u32, u32), Canvas3dError> {
        let (bw, bh) = Self::compute_backing_size(css_width, css_height, dpr)?;
        self.css_width = css_width;
        self.css_height = css_height;
        self.dpr = dpr;

        if bw != self.backing_width || bh != self.backing_height {
            self.backing_width = bw;
            self.backing_height = bh;
            let pixel_count = (bw as usize) * (bh as usize);
            let byte_len = pixel_count * 4;
            self.buffers[0] = vec![0u8; byte_len];
            self.buffers[1] = vec![0u8; byte_len];
            self.depth_back = vec![1.0; pixel_count];
            self.front_index = 0;
            self.dirty = false;
            self.generation += 1;
        }
        Ok((bw, bh))
    }

    /// Clears all backing buffers (front, back, and depth) to a clean reset state.
    pub fn reset_storage(&mut self) {
        self.buffers[0].fill(0);
        self.buffers[1].fill(0);
        self.depth_back.fill(1.0);
        self.front_index = 0;
        self.dirty = false;
        self.generation += 1;
    }

    #[inline]
    pub const fn css_size(&self) -> (u32, u32) {
        (self.css_width, self.css_height)
    }

    #[inline]
    pub const fn backing_size(&self) -> (u32, u32) {
        (self.backing_width, self.backing_height)
    }

    #[inline]
    pub const fn dpr(&self) -> f32 {
        self.dpr
    }

    #[inline]
    pub const fn stride_bytes(&self) -> usize {
        (self.backing_width as usize) * 4
    }

    #[inline]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[inline]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    #[inline]
    const fn back_index(&self) -> usize {
        1 - self.front_index
    }

    /// Marks the backbuffer as modified so the next `present()` will swap.
    #[inline]
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Zero-copy slice of the currently presented front buffer (`RGBA8`, tightly packed).
    #[inline]
    pub fn front_buffer_rgba8(&self) -> &[u8] {
        &self.buffers[self.front_index]
    }

    /// Zero-copy `sexdisplay` surface descriptor pointing directly at the front buffer.
    #[inline]
    pub fn display_surface_view(&self) -> DisplaySurfaceView<'_> {
        DisplaySurfaceView {
            width: self.backing_width,
            height: self.backing_height,
            stride_bytes: self.stride_bytes(),
            dpr: self.dpr,
            generation: self.generation,
            rgba8: self.front_buffer_rgba8(),
        }
    }

    /// Read-only view of the current backbuffer (`RGBA8`).
    #[inline]
    pub fn back_buffer_rgba8(&self) -> &[u8] {
        &self.buffers[self.back_index()]
    }

    /// Mutable view of the current backbuffer (`RGBA8`). Marks the swapchain dirty.
    #[inline]
    pub fn back_buffer_rgba8_mut(&mut self) -> &mut [u8] {
        self.dirty = true;
        let idx = self.back_index();
        &mut self.buffers[idx]
    }

    /// Read-only view of the backbuffer depth array.
    #[inline]
    pub fn depth_buffer(&self) -> &[f32] {
        &self.depth_back
    }

    /// Mutable view of the backbuffer depth array.
    #[inline]
    pub fn depth_buffer_mut(&mut self) -> &mut [f32] {
        &mut self.depth_back
    }

    /// Clears the backbuffer color and/or depth buffer.
    pub fn clear_backbuffer(&mut self, color: Option<[u8; 4]>, depth: Option<f32>) {
        if let Some(rgba) = color {
            let idx = self.back_index();
            for chunk in self.buffers[idx].chunks_exact_mut(4) {
                chunk.copy_from_slice(&rgba);
            }
            self.dirty = true;
        }
        if let Some(d) = depth {
            self.depth_back.fill(d);
        }
    }

    /// Reads a single RGBA8 pixel from the front buffer.
    pub fn front_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.backing_width || y >= self.backing_height {
            return None;
        }
        let off = ((y * self.backing_width + x) as usize) * 4;
        let buf = self.front_buffer_rgba8();
        Some([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    /// Reads a single RGBA8 pixel from the back buffer.
    pub fn back_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.backing_width || y >= self.backing_height {
            return None;
        }
        let off = ((y * self.backing_width + x) as usize) * 4;
        let buf = self.back_buffer_rgba8();
        Some([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    /// Swaps backbuffer -> frontbuffer if dirty.
    ///
    /// Returns `true` if a swap occurred, or `false` if the backbuffer was clean
    /// (allowing `sexdisplay` to skip redundant uploads).
    pub fn present(&mut self, preserve_drawing_buffer: bool) -> bool {
        if !self.dirty {
            return false;
        }
        self.front_index = self.back_index();
        if preserve_drawing_buffer {
            let (front, back) = if self.front_index == 0 {
                let (a, b) = self.buffers.split_at_mut(1);
                (&a[0], &mut b[0])
            } else {
                let (a, b) = self.buffers.split_at_mut(1);
                (&b[0], &mut a[0])
            };
            back.copy_from_slice(front);
        }
        self.dirty = false;
        self.generation += 1;
        true
    }
}

// ============================================================================
// 3. Per-Frame & Cumulative Telemetry (Canvas3dStats)
// ============================================================================

/// Per-frame and cumulative rendering telemetry for [`Canvas3dContext`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Canvas3dStats {
    /// Number of presented frames (incremented on each dirty swap).
    pub frame_index: u64,
    /// Draw calls recorded in the current frame.
    pub draw_calls: u64,
    /// Triangles submitted/rasterized in the current frame.
    pub triangles: u64,
    /// Fragments shaded in the current frame.
    pub fragments_shaded: u64,
    /// WebGPU compute dispatches executed in the current frame.
    pub compute_dispatches: u64,
    /// WebGPU memory barriers emitted in the current frame.
    pub compute_barriers: u64,
    /// WebGPU render-bundle commands executed in the current frame.
    pub bundle_commands: u64,
    /// Total completed swapchain presents.
    pub swaps: u64,
    /// Total `present()` calls skipped because the backbuffer was not dirty.
    pub skipped_swaps: u64,
    /// Total context-loss events recorded.
    pub context_losses: u64,
    /// Total context-restore events recorded.
    pub context_restores: u64,
    /// Cumulative draw calls across all frames.
    pub total_draw_calls: u64,
    /// Cumulative triangles across all frames.
    pub total_triangles: u64,
}

impl Canvas3dStats {
    /// Resets per-frame counters while preserving cumulative totals.
    pub fn reset_frame_counters(&mut self) {
        self.draw_calls = 0;
        self.triangles = 0;
        self.fragments_shaded = 0;
        self.compute_dispatches = 0;
        self.compute_barriers = 0;
        self.bundle_commands = 0;
    }
}

// ============================================================================
// 4. Three.js Pass Types
// ============================================================================

/// Single vertex submitted to [`Canvas3dContext::render_threejs_pass`] or
/// [`Canvas3dContext::render_webxr_stereo_pair`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThreeJsVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 3],
    pub ao: f32,
}

impl ThreeJsVertex {
    /// Creates a vertex with white linear vertex color and full ambient visibility (`ao = 1.0`).
    pub const fn new(position: [f32; 3], normal: [f32; 3]) -> Self {
        Self {
            position,
            normal,
            color: [1.0, 1.0, 1.0],
            ao: 1.0,
        }
    }
}

/// Indexed triangle mesh paired with a [`ThreeMaterial`] and model transform.
#[derive(Clone, Copy, Debug)]
pub struct ThreeJsMesh<'a> {
    pub vertices: &'a [ThreeJsVertex],
    pub indices: &'a [[u32; 3]],
    pub model_matrix: [[f32; 4]; 4],
    pub material: ThreeMaterial,
    pub cast_shadow: bool,
    pub env_radiance: Option<[f32; 3]>,
}

impl<'a> ThreeJsMesh<'a> {
    /// Convenience constructor with identity model matrix and shadow casting enabled.
    pub const fn new(
        vertices: &'a [ThreeJsVertex],
        indices: &'a [[u32; 3]],
        material: ThreeMaterial,
    ) -> Self {
        Self {
            vertices,
            indices,
            model_matrix: mat4_identity(),
            material,
            cast_shadow: true,
            env_radiance: None,
        }
    }
}

/// Parameters for [`Canvas3dContext::render_threejs_pass`].
pub struct ThreeJsPassParams<'a> {
    /// Column-major camera `projection * view` matrix.
    pub view_proj: [[f32; 4]; 4],
    /// World-space camera position for specular/Fresnel shading.
    pub camera_position: [f32; 3],
    /// Meshes to render in this pass.
    pub meshes: &'a [ThreeJsMesh<'a>],
    /// Optional RGBA8 clear color prior to drawing.
    pub clear_color: Option<[u8; 4]>,
    /// Whether to clear the depth buffer to `1.0` prior to drawing.
    pub clear_depth: bool,
    /// When `true`, clears and rasterizes `cast_shadow` meshes into every
    /// [`crate::threejs_materials::ShadowMap2D`] inside `lights.shadow_maps` before shading.
    pub update_shadow_maps: bool,
    /// Optional `[x, y, width, height]` pixel viewport; defaults to full backing buffer.
    pub viewport: Option<[u32; 4]>,
}

/// Summary returned by [`Canvas3dContext::render_threejs_pass`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreeJsPassReport {
    pub draw_calls: u64,
    pub triangles: u64,
    pub fragments_shaded: u64,
    pub shadow_triangles: u64,
}

// ============================================================================
// 5. WebGPU Compute + RenderBundle Dispatch Types
// ============================================================================

/// Execution report returned by [`Canvas3dContext::dispatch_webgpu_bundles`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebGpuDispatchReport {
    pub compute_summary: Option<ComputePassSummary>,
    pub compute_dispatches: usize,
    pub compute_barriers: usize,
    pub bundles_executed: usize,
    pub commands_executed: usize,
    pub draw_calls: u64,
    pub triangles_estimated: u64,
    pub last_pipeline_id: Option<u32>,
}

/// Built-in [`RenderBundleSink`] that tracks pipeline/resource bindings and draw telemetry.
#[derive(Clone, Debug, Default)]
struct BridgeBundleSink {
    active_pipeline: Option<u32>,
    bind_groups: [Option<u32>; MAX_BIND_GROUPS],
    vertex_buffers: [Option<u32>; MAX_VERTEX_BUFFERS],
    index_buffer: Option<(u32, IndexFormat)>,
    commands_executed: usize,
    draw_calls: u64,
    triangles_estimated: u64,
    last_pipeline_id: Option<u32>,
}

impl RenderBundleSink for BridgeBundleSink {
    fn begin_bundle(&mut self) {
        self.active_pipeline = None;
        self.bind_groups = [None; MAX_BIND_GROUPS];
        self.vertex_buffers = [None; MAX_VERTEX_BUFFERS];
        self.index_buffer = None;
    }

    fn execute(&mut self, command: &RenderBundleCommand) {
        self.commands_executed += 1;
        match *command {
            RenderBundleCommand::SetPipeline { pipeline_id } => {
                self.active_pipeline = Some(pipeline_id);
                self.last_pipeline_id = Some(pipeline_id);
            }
            RenderBundleCommand::SetBindGroup {
                group_index,
                bind_group_id,
                ..
            } => {
                if (group_index as usize) < MAX_BIND_GROUPS {
                    self.bind_groups[group_index as usize] = Some(bind_group_id);
                }
            }
            RenderBundleCommand::SetVertexBuffer {
                slot, buffer_id, ..
            } => {
                if (slot as usize) < MAX_VERTEX_BUFFERS {
                    self.vertex_buffers[slot as usize] = Some(buffer_id);
                }
            }
            RenderBundleCommand::SetIndexBuffer {
                buffer_id, format, ..
            } => {
                self.index_buffer = Some((buffer_id, format));
            }
            RenderBundleCommand::Draw { vertex_count, .. } => {
                self.draw_calls += 1;
                self.triangles_estimated += (vertex_count / 3) as u64;
            }
            RenderBundleCommand::DrawIndexed { index_count, .. } => {
                self.draw_calls += 1;
                self.triangles_estimated += (index_count / 3) as u64;
            }
            RenderBundleCommand::DrawInstanced {
                vertex_count,
                instance_count,
                ..
            } => {
                self.draw_calls += 1;
                self.triangles_estimated += ((vertex_count / 3) as u64) * (instance_count as u64);
            }
            RenderBundleCommand::DrawIndexedInstanced {
                index_count,
                instance_count,
                ..
            } => {
                self.draw_calls += 1;
                self.triangles_estimated += ((index_count / 3) as u64) * (instance_count as u64);
            }
        }
    }
}

// ============================================================================
// 6. WebXR Stereo Pair Report
// ============================================================================

/// Summary returned by [`Canvas3dContext::render_webxr_stereo_pair`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WebXrStereoReport {
    pub frame_index: u64,
    pub views_rendered: usize,
    pub left_viewport: Option<XrViewport>,
    pub right_viewport: Option<XrViewport>,
    pub draw_calls: u64,
    pub triangles: u64,
    pub fragments_shaded: u64,
    pub fragments_replicated: u64,
    pub estimated_shading_cost_ratio: f32,
}

// ============================================================================
// 7. Unified Canvas3dContext
// ============================================================================

/// Unified `<canvas>` 3D context bridging `"webgl2"`, `"webgpu"`, and `"webxr"`
/// onto Kaleidoscope's software 3D stack and `sexdisplay` swapchain.
#[derive(Clone, Debug)]
pub struct Canvas3dContext {
    kind: CanvasContextKind,
    attributes: Canvas3dAttributes,
    swapchain: Rgba8Swapchain,
    loss_state: ContextLossState,
    loss_generation: u64,
    pending_events: Vec<CanvasLifecycleEvent>,
    stats: Canvas3dStats,
}

impl Canvas3dContext {
    /// Creates a new `Canvas3dContext` for the given [`CanvasContextKind`], CSS size, and DPR.
    pub fn new(
        kind: CanvasContextKind,
        css_width: u32,
        css_height: u32,
        dpr: f32,
        attributes: Canvas3dAttributes,
    ) -> Result<Self, Canvas3dError> {
        let swapchain = Rgba8Swapchain::new(css_width, css_height, dpr)?;
        Ok(Self {
            kind,
            attributes,
            swapchain,
            loss_state: ContextLossState::Active,
            loss_generation: 0,
            pending_events: Vec::new(),
            stats: Canvas3dStats::default(),
        })
    }

    /// Mirrors `<canvas>.getContext(context_id, attributes)`.
    ///
    /// Returns `Ok(None)` if `context_id` is unrecognized, or `Err` if dimensions/DPR are invalid.
    pub fn from_context_id(
        context_id: &str,
        css_width: u32,
        css_height: u32,
        dpr: f32,
        attributes: Canvas3dAttributes,
    ) -> Result<Option<Self>, Canvas3dError> {
        let Some(kind) = CanvasContextKind::from_context_id(context_id) else {
            return Ok(None);
        };
        Self::new(kind, css_width, css_height, dpr, attributes).map(Some)
    }

    #[inline]
    pub const fn kind(&self) -> CanvasContextKind {
        self.kind
    }

    #[inline]
    pub const fn attributes(&self) -> &Canvas3dAttributes {
        &self.attributes
    }

    #[inline]
    pub fn attributes_mut(&mut self) -> &mut Canvas3dAttributes {
        &mut self.attributes
    }

    #[inline]
    pub const fn swapchain(&self) -> &Rgba8Swapchain {
        &self.swapchain
    }

    #[inline]
    pub const fn stats(&self) -> &Canvas3dStats {
        &self.stats
    }

    #[inline]
    pub const fn loss_state(&self) -> ContextLossState {
        self.loss_state
    }

    #[inline]
    pub const fn is_context_lost(&self) -> bool {
        !matches!(self.loss_state, ContextLossState::Active)
    }

    /// Zero-copy RGBA8 front-buffer slice exported directly to `sexdisplay`.
    #[inline]
    pub fn front_buffer_rgba8(&self) -> &[u8] {
        self.swapchain.front_buffer_rgba8()
    }

    /// Zero-copy `sexdisplay` surface descriptor for the presented front buffer.
    #[inline]
    pub fn display_surface_view(&self) -> DisplaySurfaceView<'_> {
        self.swapchain.display_surface_view()
    }

    /// Resizes the DPR-scaled swapchain (`backing = round(css * dpr)` clamped to `1..=MAX_SIZE`).
    pub fn resize(
        &mut self,
        css_width: u32,
        css_height: u32,
        dpr: f32,
    ) -> Result<(u32, u32), Canvas3dError> {
        self.swapchain.resize(css_width, css_height, dpr)
    }

    /// Presents the backbuffer to the frontbuffer if dirty.
    ///
    /// Returns `Ok(true)` if a swap occurred, `Ok(false)` if the backbuffer was clean
    /// (incrementing `stats.skipped_swaps`), or `Err(Canvas3dError::ContextLost)` when lost.
    pub fn present(&mut self) -> Result<bool, Canvas3dError> {
        if self.is_context_lost() {
            return Err(Canvas3dError::ContextLost);
        }
        if self.swapchain.present(self.attributes.preserve_drawing_buffer) {
            self.stats.swaps += 1;
            self.stats.frame_index += 1;
            Ok(true)
        } else {
            self.stats.skipped_swaps += 1;
            Ok(false)
        }
    }

    /// Resets per-frame telemetry counters at the start of a new frame.
    pub fn begin_frame(&mut self) {
        self.stats.reset_frame_counters();
    }

    // ---- Context-Loss & Recovery State Machine ----

    /// Transitions `Active -> Lost { reason }` and queues a `"webglcontextlost"` event.
    ///
    /// Returns `true` if the transition occurred, `false` if already lost.
    pub fn lose_context(&mut self, reason: ContextLossReason) -> bool {
        if self.is_context_lost() {
            return false;
        }
        self.loss_state = ContextLossState::Lost { reason };
        self.loss_generation += 1;
        self.stats.context_losses += 1;
        self.swapchain.dirty = false;
        self.pending_events.push(CanvasLifecycleEvent::ContextLost {
            reason,
            generation: self.loss_generation,
        });
        true
    }

    /// Transitions `Lost -> Restoring -> Active`, resets swapchain storage, and queues
    /// a `"webglcontextrestored"` event.
    ///
    /// Returns `true` if restored, `false` if the context was not lost.
    pub fn restore_context(&mut self) -> bool {
        if !matches!(self.loss_state, ContextLossState::Lost { .. }) {
            return false;
        }
        self.loss_state = ContextLossState::Restoring;
        self.swapchain.reset_storage();
        self.stats.reset_frame_counters();
        self.loss_state = ContextLossState::Active;
        self.stats.context_restores += 1;
        self.pending_events
            .push(CanvasLifecycleEvent::ContextRestored {
                generation: self.loss_generation,
            });
        true
    }

    /// Drains all queued lifecycle events (`webglcontextlost` / `webglcontextrestored`).
    pub fn drain_events(&mut self) -> Vec<CanvasLifecycleEvent> {
        core::mem::take(&mut self.pending_events)
    }

    // ---- Unified Three.js Shading Pass ----

    /// Evaluates [`ThreeMaterial`] + [`crate::threejs_materials::ShadowMap2D`] +
    /// [`SceneLights`] into the swapchain backbuffer.
    pub fn render_threejs_pass(
        &mut self,
        params: &ThreeJsPassParams<'_>,
        lights: &mut SceneLights,
    ) -> Result<ThreeJsPassReport, Canvas3dError> {
        if self.is_context_lost() {
            return Err(Canvas3dError::ContextLost);
        }

        let (bw, bh) = self.swapchain.backing_size();
        let vp = params.viewport.unwrap_or([0, 0, bw, bh]);
        let clear_depth_val = params.clear_depth.then_some(1.0f32);
        self.swapchain
            .clear_backbuffer(params.clear_color, clear_depth_val);

        let mut report = ThreeJsPassReport::default();

        // Phase 1: Optional shadow-map depth pass for shadow-casting meshes.
        if params.update_shadow_maps && !lights.shadow_maps.is_empty() {
            for sm in &mut lights.shadow_maps {
                sm.clear(1.0);
            }
            for mesh in params.meshes {
                if !mesh.cast_shadow {
                    continue;
                }
                for &[i0, i1, i2] in mesh.indices {
                    let (Some(v0), Some(v1), Some(v2)) = (
                        mesh.vertices.get(i0 as usize),
                        mesh.vertices.get(i1 as usize),
                        mesh.vertices.get(i2 as usize),
                    ) else {
                        continue;
                    };
                    let w0 = transform_point(&mesh.model_matrix, v0.position);
                    let w1 = transform_point(&mesh.model_matrix, v1.position);
                    let w2 = transform_point(&mesh.model_matrix, v2.position);
                    for sm in &mut lights.shadow_maps {
                        sm.rasterize_world_triangle(w0, w1, w2);
                    }
                    report.shadow_triangles += 1;
                }
            }
        }

        // Phase 2: Main shaded color + depth pass into backbuffer.
        let output_config = self.attributes.output_config;
        let depth_enabled = self.attributes.depth;

        for mesh in params.meshes {
            report.draw_calls += 1;
            for &[i0, i1, i2] in mesh.indices {
                let (Some(v0), Some(v1), Some(v2)) = (
                    mesh.vertices.get(i0 as usize),
                    mesh.vertices.get(i1 as usize),
                    mesh.vertices.get(i2 as usize),
                ) else {
                    continue;
                };
                report.triangles += 1;
                let shaded = rasterize_threejs_triangle(
                    &mut self.swapchain,
                    vp,
                    &params.view_proj,
                    params.camera_position,
                    ProjectionZMode::StandardOpenGl,
                    mesh,
                    [*v0, *v1, *v2],
                    lights,
                    &output_config,
                    depth_enabled,
                    None,
                );
                report.fragments_shaded += shaded.0;
            }
        }

        self.swapchain.mark_dirty();
        self.stats.draw_calls += report.draw_calls;
        self.stats.triangles += report.triangles;
        self.stats.fragments_shaded += report.fragments_shaded;
        self.stats.total_draw_calls += report.draw_calls;
        self.stats.total_triangles += report.triangles;

        Ok(report)
    }

    // ---- Unified WebGPU Compute & RenderBundle Dispatch ----

    /// Finalizes an optional [`ComputePass`] and replays one or more immutable
    /// [`RenderBundle`]s against the canvas's attachment descriptor.
    pub fn dispatch_webgpu_bundles(
        &mut self,
        compute_pass: Option<ComputePass>,
        target_desc: Option<&RenderBundleDescriptor>,
        bundles: &[&RenderBundle],
    ) -> Result<WebGpuDispatchReport, Canvas3dError> {
        if self.is_context_lost() {
            return Err(Canvas3dError::ContextLost);
        }

        let mut report = WebGpuDispatchReport::default();

        if let Some(pass) = compute_pass {
            let summary = pass.finish();
            report.compute_dispatches = summary.dispatches.len();
            report.compute_barriers = summary.barriers.len();
            report.compute_summary = Some(summary);
        }

        if !bundles.is_empty() {
            let default_desc = RenderBundleDescriptor::single_color(
                TextureFormat::Rgba8Unorm,
                self.attributes.depth.then_some(TextureFormat::Depth24Plus),
            );
            let desc = target_desc.unwrap_or(&default_desc);
            let mut sink = BridgeBundleSink::default();
            let executed = execute_render_bundles(desc, bundles, &mut sink)?;
            report.bundles_executed = bundles.len();
            report.commands_executed = executed;
            report.draw_calls = sink.draw_calls;
            report.triangles_estimated = sink.triangles_estimated;
            report.last_pipeline_id = sink.last_pipeline_id;
        }

        if report.draw_calls > 0 {
            self.swapchain.mark_dirty();
        }

        self.stats.compute_dispatches += report.compute_dispatches as u64;
        self.stats.compute_barriers += report.compute_barriers as u64;
        self.stats.bundle_commands += report.commands_executed as u64;
        self.stats.draw_calls += report.draw_calls;
        self.stats.triangles += report.triangles_estimated;
        self.stats.total_draw_calls += report.draw_calls;
        self.stats.total_triangles += report.triangles_estimated;

        Ok(report)
    }

    // ---- Unified WebXR Stereo Pair Rendering ----

    /// Advances `session`, renders left/right eye stereo frustums (or single inline view)
    /// into the swapchain backbuffer with [`FoveationGrid`] shading-rate density control.
    #[allow(clippy::too_many_arguments)]
    pub fn render_webxr_stereo_pair(
        &mut self,
        session: &mut XrSession,
        predicted_display_time_ms: f64,
        space: XrReferenceSpace,
        foveation: FoveationConfig,
        foveation_tile_size: u32,
        meshes: &[ThreeJsMesh<'_>],
        lights: &mut SceneLights,
        clear_color: Option<[u8; 4]>,
    ) -> Result<WebXrStereoReport, Canvas3dError> {
        if self.is_context_lost() {
            return Err(Canvas3dError::ContextLost);
        }

        let (bw, bh) = self.swapchain.backing_size();
        session.render_state.framebuffer_width = bw;
        session.render_state.framebuffer_height = bh;
        let z_mode = session.render_state.projection_z_mode;

        let frame = session
            .next_frame(predicted_display_time_ms, space)
            .ok_or(Canvas3dError::XrSessionInactive)?;
        if frame.viewer_pose.views.is_empty() {
            return Err(Canvas3dError::XrNoViews);
        }

        let clear_depth_val = match z_mode {
            ProjectionZMode::ReverseZ | ProjectionZMode::ReverseZInfinite => 0.0f32,
            ProjectionZMode::StandardOpenGl | ProjectionZMode::StandardZeroToOne => 1.0f32,
        };
        self.swapchain
            .clear_backbuffer(clear_color, self.attributes.depth.then_some(clear_depth_val));

        let output_config = self.attributes.output_config;
        let depth_enabled = self.attributes.depth;

        let mut left_viewport = None;
        let mut right_viewport = None;
        let mut total_draw_calls = 0u64;
        let mut total_triangles = 0u64;
        let mut total_shaded = 0u64;
        let mut total_replicated = 0u64;
        let mut cost_sum = 0.0f32;

        for view in &frame.viewer_pose.views {
            match view.eye {
                XrEye::Left => left_viewport = Some(view.viewport),
                XrEye::Right => right_viewport = Some(view.viewport),
                XrEye::None => {}
            }

            let grid = FoveationGrid::generate(
                view.viewport.width,
                view.viewport.height,
                foveation_tile_size.max(1),
                foveation,
            );
            cost_sum += grid.estimated_shading_cost_ratio();

            let vp_flat = xr_mat4_mul(&view.projection_matrix, &view.view_matrix);
            let vp_mat = flat16_to_mat4(&vp_flat);
            let vp_rect = [
                view.viewport.x,
                view.viewport.y,
                view.viewport.width,
                view.viewport.height,
            ];
            let eye_pos = view.transform.position;

            for mesh in meshes {
                total_draw_calls += 1;
                for &[i0, i1, i2] in mesh.indices {
                    let (Some(v0), Some(v1), Some(v2)) = (
                        mesh.vertices.get(i0 as usize),
                        mesh.vertices.get(i1 as usize),
                        mesh.vertices.get(i2 as usize),
                    ) else {
                        continue;
                    };
                    total_triangles += 1;
                    let (shaded, replicated) = rasterize_threejs_triangle(
                        &mut self.swapchain,
                        vp_rect,
                        &vp_mat,
                        eye_pos,
                        z_mode,
                        mesh,
                        [*v0, *v1, *v2],
                        lights,
                        &output_config,
                        depth_enabled,
                        Some(&grid),
                    );
                    total_shaded += shaded;
                    total_replicated += replicated;
                }
            }
        }

        let views_rendered = frame.viewer_pose.views.len();
        let estimated_shading_cost_ratio = cost_sum / (views_rendered as f32);

        self.swapchain.mark_dirty();
        self.stats.draw_calls += total_draw_calls;
        self.stats.triangles += total_triangles;
        self.stats.fragments_shaded += total_shaded;
        self.stats.total_draw_calls += total_draw_calls;
        self.stats.total_triangles += total_triangles;

        Ok(WebXrStereoReport {
            frame_index: frame.frame_index,
            views_rendered,
            left_viewport,
            right_viewport,
            draw_calls: total_draw_calls,
            triangles: total_triangles,
            fragments_shaded: total_shaded,
            fragments_replicated: total_replicated,
            estimated_shading_cost_ratio,
        })
    }
}

// ============================================================================
// 8. Pure-Rust Software Rasterization & Math Helpers
// ============================================================================

#[inline]
fn flat16_to_mat4(m: &[f32; 16]) -> [[f32; 4]; 4] {
    [
        [m[0], m[1], m[2], m[3]],
        [m[4], m[5], m[6], m[7]],
        [m[8], m[9], m[10], m[11]],
        [m[12], m[13], m[14], m[15]],
    ]
}

#[inline]
fn transform_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let r = mat4_mul_vec4(m, [p[0], p[1], p[2], 1.0]);
    if libm::fabsf(r[3]) > 1e-6 {
        let inv = 1.0 / r[3];
        [r[0] * inv, r[1] * inv, r[2] * inv]
    } else {
        [r[0], r[1], r[2]]
    }
}

#[inline]
fn transform_direction(m: &[[f32; 4]; 4], d: [f32; 3]) -> [f32; 3] {
    let r = mat4_mul_vec4(m, [d[0], d[1], d[2], 0.0]);
    normalize3([r[0], r[1], r[2]])
}

#[inline]
fn blend_over_rgba8(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    if src[3] == 255 {
        return src;
    }
    if src[3] == 0 {
        return dst;
    }
    let sa = src[3] as f32 / 255.0;
    let inv_sa = 1.0 - sa;
    let out_a = sa + (dst[3] as f32 / 255.0) * inv_sa;
    let mix = |s: u8, d: u8| -> u8 {
        ((s as f32 * sa + d as f32 * inv_sa).clamp(0.0, 255.0) + 0.5) as u8
    };
    [
        mix(src[0], dst[0]),
        mix(src[1], dst[1]),
        mix(src[2], dst[2]),
        ((out_a * 255.0).clamp(0.0, 255.0) + 0.5) as u8,
    ]
}

#[inline]
fn depth_passes(z: f32, current: f32, z_mode: ProjectionZMode) -> bool {
    match z_mode {
        ProjectionZMode::ReverseZ | ProjectionZMode::ReverseZInfinite => z > current,
        ProjectionZMode::StandardOpenGl | ProjectionZMode::StandardZeroToOne => z < current,
    }
}

/// Rasterizes a single Three.js triangle into `swapchain` within `viewport`,
/// returning `(fragments_shaded, fragments_replicated)`.
#[allow(clippy::too_many_arguments)]
fn rasterize_threejs_triangle(
    swapchain: &mut Rgba8Swapchain,
    viewport: [u32; 4],
    view_proj: &[[f32; 4]; 4],
    camera_position: [f32; 3],
    z_mode: ProjectionZMode,
    mesh: &ThreeJsMesh<'_>,
    verts: [ThreeJsVertex; 3],
    lights: &SceneLights,
    output_config: &RenderOutputConfig,
    depth_enabled: bool,
    foveation: Option<&FoveationGrid>,
) -> (u64, u64) {
    let (bw, bh) = swapchain.backing_size();
    let vp_x = viewport[0].min(bw);
    let vp_y = viewport[1].min(bh);
    let vp_w = viewport[2].min(bw.saturating_sub(vp_x));
    let vp_h = viewport[3].min(bh.saturating_sub(vp_y));
    if vp_w == 0 || vp_h == 0 {
        return (0, 0);
    }

    let mut world_pos = [[0.0f32; 3]; 3];
    let mut world_norm = [[0.0f32; 3]; 3];
    let mut screen = [[0.0f32; 3]; 3];

    for k in 0..3 {
        world_pos[k] = transform_point(&mesh.model_matrix, verts[k].position);
        world_norm[k] = transform_direction(&mesh.model_matrix, verts[k].normal);
        let clip = mat4_mul_vec4(
            view_proj,
            [world_pos[k][0], world_pos[k][1], world_pos[k][2], 1.0],
        );
        if clip[3] <= 1e-6 || !clip[3].is_finite() {
            return (0, 0);
        }
        let inv_w = 1.0 / clip[3];
        let ndc_x = clip[0] * inv_w;
        let ndc_y = clip[1] * inv_w;
        let ndc_z = clip[2] * inv_w;
        let depth = match z_mode {
            ProjectionZMode::StandardOpenGl => ndc_z * 0.5 + 0.5,
            ProjectionZMode::StandardZeroToOne
            | ProjectionZMode::ReverseZ
            | ProjectionZMode::ReverseZInfinite => ndc_z,
        };
        let sx = (ndc_x * 0.5 + 0.5) * (vp_w as f32);
        let sy = (1.0 - (ndc_y * 0.5 + 0.5)) * (vp_h as f32);
        screen[k] = [sx, sy, depth];
    }

    let edge = |a: [f32; 3], b: [f32; 3], px: f32, py: f32| -> f32 {
        (px - a[0]) * (b[1] - a[1]) - (py - a[1]) * (b[0] - a[0])
    };
    let area = edge(screen[0], screen[1], screen[2][0], screen[2][1]);
    if libm::fabsf(area) <= 1e-6 {
        return (0, 0);
    }
    let inv_area = 1.0 / area;

    let min_x = libm::floorf(screen[0][0].min(screen[1][0]).min(screen[2][0])).max(0.0) as u32;
    let max_x = libm::floorf(screen[0][0].max(screen[1][0]).max(screen[2][0]))
        .min((vp_w - 1) as f32)
        .max(0.0) as u32;
    let min_y = libm::floorf(screen[0][1].min(screen[1][1]).min(screen[2][1])).max(0.0) as u32;
    let max_y = libm::floorf(screen[0][1].max(screen[1][1]).max(screen[2][1]))
        .min((vp_h - 1) as f32)
        .max(0.0) as u32;

    if min_x > max_x || min_y > max_y {
        return (0, 0);
    }

    let mut shaded_count = 0u64;
    let mut replicated_count = 0u64;

    if let Some(grid) = foveation {
        let tile = grid.tile_size.max(1);
        let tmin_x = min_x / tile;
        let tmax_x = (max_x / tile).min(grid.tiles_x.saturating_sub(1));
        let tmin_y = min_y / tile;
        let tmax_y = (max_y / tile).min(grid.tiles_y.saturating_sub(1));

        for ty in tmin_y..=tmax_y {
            let y_tile_start = (ty * tile).max(min_y);
            let y_tile_end = ((ty + 1) * tile - 1).min(max_y);
            for tx in tmin_x..=tmax_x {
                let x_tile_start = (tx * tile).max(min_x);
                let x_tile_end = ((tx + 1) * tile - 1).min(max_x);
                let step = grid
                    .tier_at_tile(tx, ty)
                    .map(|t| t.divisor())
                    .unwrap_or(1)
                    .max(1);

                let mut by = y_tile_start - (y_tile_start % step);
                while by <= y_tile_end {
                    let mut bx = x_tile_start - (x_tile_start % step);
                    while bx <= x_tile_end {
                        let px = (bx as f32) + (step as f32) * 0.5;
                        let py = (by as f32) + (step as f32) * 0.5;
                        let w0 = edge(screen[1], screen[2], px, py) * inv_area;
                        let w1 = edge(screen[2], screen[0], px, py) * inv_area;
                        let w2 = edge(screen[0], screen[1], px, py) * inv_area;
                        if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                            let z = w0 * screen[0][2] + w1 * screen[1][2] + w2 * screen[2][2];
                            if (0.0..=1.0).contains(&z) {
                                let out = shade_interpolated_fragment(
                                    mesh,
                                    &verts,
                                    &world_pos,
                                    &world_norm,
                                    [w0, w1, w2],
                                    camera_position,
                                    lights,
                                    output_config,
                                );
                                if !out.discarded {
                                    let mut wrote_any = false;
                                    let mut block_writes = 0u64;
                                    for dy in 0..step {
                                        let ly = by + dy;
                                        if ly < y_tile_start || ly > y_tile_end {
                                            continue;
                                        }
                                        for dx in 0..step {
                                            let lx = bx + dx;
                                            if lx < x_tile_start || lx > x_tile_end {
                                                continue;
                                            }
                                            if write_fragment(
                                                swapchain,
                                                vp_x + lx,
                                                vp_y + ly,
                                                z,
                                                out.rgba8,
                                                depth_enabled,
                                                z_mode,
                                            ) {
                                                wrote_any = true;
                                                block_writes += 1;
                                            }
                                        }
                                    }
                                    if wrote_any {
                                        shaded_count += 1;
                                        replicated_count += block_writes.saturating_sub(1);
                                    }
                                }
                            }
                        }
                        bx = bx.saturating_add(step);
                    }
                    by = by.saturating_add(step);
                }
            }
        }
    } else {
        for ly in min_y..=max_y {
            let py = ly as f32 + 0.5;
            for lx in min_x..=max_x {
                let px = lx as f32 + 0.5;
                let w0 = edge(screen[1], screen[2], px, py) * inv_area;
                let w1 = edge(screen[2], screen[0], px, py) * inv_area;
                let w2 = edge(screen[0], screen[1], px, py) * inv_area;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let z = w0 * screen[0][2] + w1 * screen[1][2] + w2 * screen[2][2];
                    if !(0.0..=1.0).contains(&z) {
                        continue;
                    }
                    let gx = vp_x + lx;
                    let gy = vp_y + ly;
                    let idx = (gy * bw + gx) as usize;
                    if depth_enabled && !depth_passes(z, swapchain.depth_back[idx], z_mode) {
                        continue;
                    }
                    let out = shade_interpolated_fragment(
                        mesh,
                        &verts,
                        &world_pos,
                        &world_norm,
                        [w0, w1, w2],
                        camera_position,
                        lights,
                        output_config,
                    );
                    if !out.discarded
                        && write_fragment(
                            swapchain,
                            gx,
                            gy,
                            z,
                            out.rgba8,
                            depth_enabled,
                            z_mode,
                        )
                    {
                        shaded_count += 1;
                    }
                }
            }
        }
    }

    (shaded_count, replicated_count)
}

#[allow(clippy::too_many_arguments)]
fn shade_interpolated_fragment(
    mesh: &ThreeJsMesh<'_>,
    verts: &[ThreeJsVertex; 3],
    world_pos: &[[f32; 3]; 3],
    world_norm: &[[f32; 3]; 3],
    w: [f32; 3],
    camera_position: [f32; 3],
    lights: &SceneLights,
    output_config: &RenderOutputConfig,
) -> crate::threejs_materials::ShaderOutput {
    let pos = [
        w[0] * world_pos[0][0] + w[1] * world_pos[1][0] + w[2] * world_pos[2][0],
        w[0] * world_pos[0][1] + w[1] * world_pos[1][1] + w[2] * world_pos[2][1],
        w[0] * world_pos[0][2] + w[1] * world_pos[1][2] + w[2] * world_pos[2][2],
    ];
    let norm = normalize3([
        w[0] * world_norm[0][0] + w[1] * world_norm[1][0] + w[2] * world_norm[2][0],
        w[0] * world_norm[0][1] + w[1] * world_norm[1][1] + w[2] * world_norm[2][1],
        w[0] * world_norm[0][2] + w[1] * world_norm[1][2] + w[2] * world_norm[2][2],
    ]);
    let vertex_color = [
        w[0] * verts[0].color[0] + w[1] * verts[1].color[0] + w[2] * verts[2].color[0],
        w[0] * verts[0].color[1] + w[1] * verts[1].color[1] + w[2] * verts[2].color[1],
        w[0] * verts[0].color[2] + w[1] * verts[1].color[2] + w[2] * verts[2].color[2],
    ];
    let ao = w[0] * verts[0].ao + w[1] * verts[1].ao + w[2] * verts[2].ao;

    let surface = SurfaceInput {
        position: pos,
        normal: norm,
        camera_position,
        clearcoat_normal: None,
        vertex_color,
        ao,
        env_radiance: mesh.env_radiance,
    };
    shade_surface(&mesh.material, &surface, lights, output_config)
}

#[inline]
fn write_fragment(
    swapchain: &mut Rgba8Swapchain,
    gx: u32,
    gy: u32,
    z: f32,
    rgba8: [u8; 4],
    depth_enabled: bool,
    z_mode: ProjectionZMode,
) -> bool {
    let bw = swapchain.backing_width;
    let idx = (gy * bw + gx) as usize;
    if depth_enabled && !depth_passes(z, swapchain.depth_back[idx], z_mode) {
        return false;
    }
    if depth_enabled {
        swapchain.depth_back[idx] = z;
    }
    let back_idx = swapchain.back_index();
    let off = idx * 4;
    let dst = [
        swapchain.buffers[back_idx][off],
        swapchain.buffers[back_idx][off + 1],
        swapchain.buffers[back_idx][off + 2],
        swapchain.buffers[back_idx][off + 3],
    ];
    let blended = blend_over_rgba8(dst, rgba8);
    swapchain.buffers[back_idx][off..off + 4].copy_from_slice(&blended);
    true
}

// ============================================================================
// 9. Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threejs_materials::{
        mat4_look_at, mat4_mul, mat4_ortho, AmbientLight, DirectionalLight, MeshBasicMaterial,
        MeshStandardMaterial, ShadowMap2D, ToneMapping,
    };
    use crate::webgpu_compute::{
        BindGroup, BindGroupEntry, BindGroupLayout, BindGroupLayoutEntry, BindingResource,
        BindingType, BufferUsage, ComputePipeline, HazardKind, RenderBundleEncoder, ShaderStage,
    };
    use crate::webxr_stereo::{XrRigidTransform, XrSessionMode};

    fn full_screen_quad_verts(z: f32) -> [ThreeJsVertex; 4] {
        [
            ThreeJsVertex::new([-1.0, -1.0, z], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([1.0, -1.0, z], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([1.0, 1.0, z], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([-1.0, 1.0, z], [0.0, 0.0, 1.0]),
        ]
    }

    #[test]
    fn context_id_parsing_and_dpr_swapchain_resize_present() {
        assert_eq!(
            CanvasContextKind::from_context_id("webgl2"),
            Some(CanvasContextKind::WebGl2)
        );
        assert_eq!(
            CanvasContextKind::from_context_id("webgpu"),
            Some(CanvasContextKind::WebGpu)
        );
        assert_eq!(
            CanvasContextKind::from_context_id("webxr"),
            Some(CanvasContextKind::WebXr)
        );
        assert_eq!(CanvasContextKind::from_context_id("2d"), None);

        let mut ctx = Canvas3dContext::from_context_id(
            "webgl2",
            32,
            24,
            2.0,
            Canvas3dAttributes::default(),
        )
        .unwrap()
        .expect("webgl2 context");

        assert_eq!(ctx.swapchain().css_size(), (32, 24));
        assert_eq!(ctx.swapchain().backing_size(), (64, 48));
        assert_eq!(ctx.front_buffer_rgba8().len(), 64 * 48 * 4);
        assert!(!ctx.swapchain().is_dirty());

        // Presenting a clean swapchain is a no-op and increments skipped_swaps.
        assert_eq!(ctx.present(), Ok(false));
        assert_eq!(ctx.stats().swaps, 0);
        assert_eq!(ctx.stats().skipped_swaps, 1);

        // Mutate backbuffer -> front remains untouched until present().
        let back_ptr_before = ctx.swapchain().back_buffer_rgba8().as_ptr();
        ctx.swapchain.clear_backbuffer(Some([10, 20, 30, 255]), None);
        assert!(ctx.swapchain().is_dirty());
        assert_eq!(ctx.swapchain().front_pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(ctx.swapchain().back_pixel(0, 0), Some([10, 20, 30, 255]));

        assert_eq!(ctx.present(), Ok(true));
        assert_eq!(ctx.stats().swaps, 1);
        assert_eq!(ctx.stats().frame_index, 1);
        assert!(!ctx.swapchain().is_dirty());
        // Zero-copy front-buffer pointer equals the previous backbuffer pointer!
        let surface = ctx.display_surface_view();
        assert_eq!(surface.rgba8.as_ptr(), back_ptr_before);
        assert_eq!(surface.width, 64);
        assert_eq!(surface.height, 48);
        assert_eq!(surface.stride_bytes, 64 * 4);
        assert_eq!(ctx.swapchain().front_pixel(5, 5), Some([10, 20, 30, 255]));

        // DPR resize recomputes backing dimensions and rejects invalid values.
        assert_eq!(ctx.resize(40, 20, 1.5), Ok((60, 30)));
        assert_eq!(ctx.front_buffer_rgba8().len(), 60 * 30 * 4);
        assert!(matches!(
            ctx.resize(0, 20, 1.0),
            Err(Canvas3dError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            ctx.resize(10, 10, 0.0),
            Err(Canvas3dError::InvalidDimensions { .. })
        ));
        assert!(matches!(
            ctx.resize(10, 10, f32::NAN),
            Err(Canvas3dError::InvalidDimensions { .. })
        ));
    }

    #[test]
    fn preserve_drawing_buffer_copies_front_to_back_on_present() {
        let attrs = Canvas3dAttributes {
            preserve_drawing_buffer: true,
            ..Default::default()
        };
        let mut ctx = Canvas3dContext::new(CanvasContextKind::WebGl2, 8, 8, 1.0, attrs).unwrap();
        ctx.swapchain
            .clear_backbuffer(Some([200, 100, 50, 255]), None);
        assert_eq!(ctx.present(), Ok(true));
        assert_eq!(ctx.swapchain().front_pixel(3, 3), Some([200, 100, 50, 255]));
        assert_eq!(ctx.swapchain().back_pixel(3, 3), Some([200, 100, 50, 255]));
    }

    #[test]
    fn threejs_pass_rasterizes_pbr_material_and_shadow_map() {
        let attrs = Canvas3dAttributes {
            output_config: RenderOutputConfig {
                tone_mapping: ToneMapping::NoToneMapping,
                exposure: 1.0,
                output_srgb: false,
            },
            ..Default::default()
        };
        let mut ctx = Canvas3dContext::new(CanvasContextKind::WebGl2, 32, 32, 1.0, attrs).unwrap();

        // Receiver quad at z = 0 spanning [-1, 1] x [-1, 1], lit from +Z.
        let receiver_verts = full_screen_quad_verts(0.0);
        let quad_indices = [[0, 1, 2], [0, 2, 3]];

        // Shadow caster quad at z = 0.5 covering only the left half (x in [-1.0, 0.0]).
        let caster_verts = [
            ThreeJsVertex::new([-1.0, -1.0, 0.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([0.0, -1.0, 0.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([0.0, 1.0, 0.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([-1.0, 1.0, 0.5], [0.0, 0.0, 1.0]),
        ];

        let light_view = mat4_look_at([0.0, 0.0, 2.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let light_proj = mat4_ortho(-1.0, 1.0, -1.0, 1.0, 0.1, 5.0);
        let light_vp = mat4_mul(&light_proj, &light_view);

        let mut sm = ShadowMap2D::with_matrix(32, 32, light_vp);
        sm.bias = 0.005;

        let mut lights = SceneLights::new();
        let sm_idx = lights.add_shadow_map(sm);
        lights.ambient.push(AmbientLight {
            color: [0.1, 0.1, 0.1],
            intensity: 1.0,
        });
        lights.directional.push(DirectionalLight {
            direction: [0.0, 0.0, 1.0],
            color: [1.0, 1.0, 1.0],
            intensity: 2.5,
            shadow_map: Some(sm_idx),
        });

        let receiver_mat = ThreeMaterial::Standard(MeshStandardMaterial {
            color: [0.8, 0.6, 0.4],
            roughness: 0.6,
            metalness: 0.0,
            receive_shadow: true,
            tone_mapped: false,
            ..Default::default()
        });
        // Make caster alpha-discarded in main pass so we inspect the receiver's shadowed half directly,
        // while still casting depth into the shadow map!
        let caster_mat = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [1.0, 1.0, 1.0],
            opacity: 0.0,
            alpha_test: 0.5,
            ..Default::default()
        });

        let meshes = [
            ThreeJsMesh {
                vertices: &caster_verts,
                indices: &quad_indices,
                model_matrix: mat4_identity(),
                material: caster_mat,
                cast_shadow: true,
                env_radiance: None,
            },
            ThreeJsMesh {
                vertices: &receiver_verts,
                indices: &quad_indices,
                model_matrix: mat4_identity(),
                material: receiver_mat,
                cast_shadow: false,
                env_radiance: None,
            },
        ];

        let params = ThreeJsPassParams {
            view_proj: light_vp,
            camera_position: [0.0, 0.0, 2.0],
            meshes: &meshes,
            clear_color: Some([0, 0, 0, 255]),
            clear_depth: true,
            update_shadow_maps: true,
            viewport: None,
        };

        let report = ctx.render_threejs_pass(&params, &mut lights).unwrap();
        assert_eq!(report.draw_calls, 2);
        assert_eq!(report.triangles, 4);
        assert_eq!(report.shadow_triangles, 2);
        assert!(report.fragments_shaded > 0);
        assert_eq!(ctx.present(), Ok(true));

        // Left half (x = 6, y = 16) is in shadow; right half (x = 26, y = 16) is directly lit.
        let shadowed = ctx.swapchain().front_pixel(6, 16).unwrap();
        let lit = ctx.swapchain().front_pixel(26, 16).unwrap();
        assert!(
            lit[0] > shadowed[0] + 40,
            "lit pixel {:?} should be significantly brighter than shadowed pixel {:?}",
            lit,
            shadowed
        );
        assert_eq!(lit[3], 255);
    }

    #[test]
    fn webgpu_dispatch_executes_compute_pass_and_render_bundles() {
        let mut ctx = Canvas3dContext::new(
            CanvasContextKind::WebGpu,
            16,
            16,
            1.0,
            Canvas3dAttributes::default(),
        )
        .unwrap();

        // Build a compute pass with two dispatches creating a RAW barrier on buffer 10.
        let layout_write = BindGroupLayout::new(
            1,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: false },
            )],
        )
        .unwrap();
        let layout_read = BindGroupLayout::new(
            2,
            vec![BindGroupLayoutEntry::new(
                0,
                ShaderStage::Compute,
                BindingType::StorageBuffer { read_only: true },
            )],
        )
        .unwrap();

        let bg_write = BindGroup::new(
            11,
            layout_write.clone(),
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 10,
                    offset: 0,
                    size: 256,
                    usage: BufferUsage::STORAGE,
                },
            }],
        )
        .unwrap();
        let bg_read = BindGroup::new(
            12,
            layout_read.clone(),
            vec![BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer {
                    buffer_id: 10,
                    offset: 0,
                    size: 256,
                    usage: BufferUsage::STORAGE,
                },
            }],
        )
        .unwrap();

        let pipe_w = ComputePipeline::new(100, [8, 8, 1], vec![layout_write]).unwrap();
        let pipe_r = ComputePipeline::new(101, [8, 8, 1], vec![layout_read]).unwrap();

        let mut cpass = ComputePass::new();
        cpass.set_pipeline(pipe_w);
        cpass.set_bind_group(0, bg_write).unwrap();
        cpass.dispatch_workgroups(4, 1, 1).unwrap();
        cpass.set_pipeline(pipe_r);
        cpass.set_bind_group(0, bg_read).unwrap();
        cpass.dispatch_workgroups(2, 1, 1).unwrap();

        // Build an immutable RenderBundle with indexed + instanced draws.
        let desc = RenderBundleDescriptor::single_color(
            TextureFormat::Rgba8Unorm,
            Some(TextureFormat::Depth24Plus),
        );
        let mut enc = RenderBundleEncoder::new(desc.clone()).unwrap();
        enc.set_pipeline(50).unwrap();
        enc.set_vertex_buffer(0, 20, 0, Some(1024)).unwrap();
        enc.set_index_buffer(21, IndexFormat::Uint16, 0, Some(128))
            .unwrap();
        enc.draw(6, 0).unwrap(); // 2 tris
        enc.draw_indexed_instanced(12, 5, 0, 0, 0).unwrap(); // 4 * 5 = 20 tris
        let bundle = enc.finish();

        let report = ctx
            .dispatch_webgpu_bundles(Some(cpass), Some(&desc), &[&bundle])
            .unwrap();

        assert_eq!(report.compute_dispatches, 2);
        assert_eq!(report.compute_barriers, 1);
        assert_eq!(
            report.compute_summary.as_ref().unwrap().barriers[0].kind,
            HazardKind::ReadAfterWrite
        );
        assert_eq!(report.bundles_executed, 1);
        assert_eq!(report.commands_executed, 5);
        assert_eq!(report.draw_calls, 2);
        assert_eq!(report.triangles_estimated, 22);
        assert_eq!(report.last_pipeline_id, Some(50));
        assert!(ctx.swapchain().is_dirty());
        assert_eq!(ctx.stats().compute_dispatches, 2);
        assert_eq!(ctx.stats().compute_barriers, 1);
        assert_eq!(ctx.stats().bundle_commands, 5);
        assert_eq!(ctx.stats().draw_calls, 2);
        assert_eq!(ctx.stats().triangles, 22);
        assert_eq!(ctx.present(), Ok(true));

        // Mismatched descriptor is rejected cleanly.
        let bad_desc = RenderBundleDescriptor::single_color(TextureFormat::Bgra8Unorm, None);
        let err = ctx.dispatch_webgpu_bundles(None, Some(&bad_desc), &[&bundle]);
        assert_eq!(
            err,
            Err(Canvas3dError::WebGpu(WebGpuError::BundleDescriptorMismatch))
        );
    }

    #[test]
    fn webxr_stereo_pair_renders_both_eyes_with_foveation_savings() {
        let attrs = Canvas3dAttributes {
            xr_compatible: true,
            output_config: RenderOutputConfig {
                tone_mapping: ToneMapping::NoToneMapping,
                exposure: 1.0,
                output_srgb: false,
            },
            ..Default::default()
        };
        let mut ctx = Canvas3dContext::new(CanvasContextKind::WebXr, 64, 32, 1.0, attrs).unwrap();
        let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
        session.set_head_pose(XrRigidTransform::from_translation([0.0, 0.0, 0.0]));

        // Large bright panel at z = -2.0 visible in both left & right eye frustums.
        let verts = [
            ThreeJsVertex::new([-2.5, -2.5, -2.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([2.5, -2.5, -2.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([2.5, 2.5, -2.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([-2.5, 2.5, -2.0], [0.0, 0.0, 1.0]),
        ];
        let indices = [[0, 1, 2], [0, 2, 3]];
        let mat = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.2, 0.8, 0.4],
            tone_mapped: false,
            ..Default::default()
        });
        let meshes = [ThreeJsMesh::new(&verts, &indices, mat)];
        let mut lights = SceneLights::new();

        // First render with foveation disabled (level = 0.0) to get baseline shaded fragments.
        let no_fov = FoveationConfig {
            foveation_level: 0.0,
            ..Default::default()
        };
        let full_report = ctx
            .render_webxr_stereo_pair(
                &mut session,
                16.6,
                XrReferenceSpace::Local,
                no_fov,
                8,
                &meshes,
                &mut lights,
                Some([0, 0, 0, 255]),
            )
            .unwrap();
        assert_eq!(full_report.views_rendered, 2);
        assert_eq!(full_report.fragments_replicated, 0);
        assert_eq!(
            full_report.left_viewport,
            Some(XrViewport {
                x: 0,
                y: 0,
                width: 32,
                height: 32
            })
        );
        assert_eq!(
            full_report.right_viewport,
            Some(XrViewport {
                x: 32,
                y: 0,
                width: 32,
                height: 32
            })
        );

        // Now render with full Fixed-Foveated Rendering (level = 1.0).
        ctx.begin_frame();
        let fov_report = ctx
            .render_webxr_stereo_pair(
                &mut session,
                33.3,
                XrReferenceSpace::Local,
                FoveationConfig::default(),
                8,
                &meshes,
                &mut lights,
                Some([0, 0, 0, 255]),
            )
            .unwrap();
        assert_eq!(fov_report.frame_index, 2);
        assert_eq!(fov_report.views_rendered, 2);
        assert!(fov_report.fragments_shaded < full_report.fragments_shaded);
        assert!(fov_report.fragments_replicated > 0);
        assert!(fov_report.estimated_shading_cost_ratio < 1.0);

        assert_eq!(ctx.present(), Ok(true));
        // Both left eye center (16, 16) and right eye center (48, 16) are green!
        let left_px = ctx.swapchain().front_pixel(16, 16).unwrap();
        let right_px = ctx.swapchain().front_pixel(48, 16).unwrap();
        assert!(left_px[1] > 180 && left_px[0] < 80);
        assert!(right_px[1] > 180 && right_px[0] < 80);

        // Ended XR session returns XrSessionInactive.
        session.end();
        let ended = ctx.render_webxr_stereo_pair(
            &mut session,
            50.0,
            XrReferenceSpace::Local,
            FoveationConfig::default(),
            8,
            &meshes,
            &mut lights,
            None,
        );
        assert_eq!(ended, Err(Canvas3dError::XrSessionInactive));
    }

    #[test]
    fn context_loss_and_restore_state_machine_blocks_rendering_and_emits_events() {
        let mut ctx = Canvas3dContext::new(
            CanvasContextKind::WebGl2,
            16,
            16,
            1.0,
            Canvas3dAttributes::default(),
        )
        .unwrap();

        // Draw & present before loss.
        ctx.swapchain
            .clear_backbuffer(Some([255, 0, 0, 255]), Some(1.0));
        assert_eq!(ctx.present(), Ok(true));
        assert_eq!(ctx.swapchain().front_pixel(0, 0), Some([255, 0, 0, 255]));

        // Lose context -> queues webglcontextlost, rejects duplicate loss.
        assert!(ctx.lose_context(ContextLossReason::GpuReset));
        assert!(!ctx.lose_context(ContextLossReason::OutOfMemory));
        assert!(ctx.is_context_lost());
        assert_eq!(
            ctx.loss_state(),
            ContextLossState::Lost {
                reason: ContextLossReason::GpuReset
            }
        );

        // Rendering & present are rejected while lost.
        let mut lights = SceneLights::new();
        let params = ThreeJsPassParams {
            view_proj: mat4_identity(),
            camera_position: [0.0, 0.0, 1.0],
            meshes: &[],
            clear_color: Some([0, 0, 0, 255]),
            clear_depth: true,
            update_shadow_maps: false,
            viewport: None,
        };
        assert_eq!(
            ctx.render_threejs_pass(&params, &mut lights),
            Err(Canvas3dError::ContextLost)
        );
        assert_eq!(
            ctx.dispatch_webgpu_bundles(None, None, &[]),
            Err(Canvas3dError::ContextLost)
        );
        let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
        assert_eq!(
            ctx.render_webxr_stereo_pair(
                &mut session,
                0.0,
                XrReferenceSpace::Local,
                FoveationConfig::default(),
                8,
                &[],
                &mut lights,
                None,
            ),
            Err(Canvas3dError::ContextLost)
        );
        assert_eq!(ctx.present(), Err(Canvas3dError::ContextLost));

        // Restore context -> clears storage, transitions Active, emits webglcontextrestored.
        assert!(ctx.restore_context());
        assert!(!ctx.restore_context()); // already active
        assert!(!ctx.is_context_lost());
        assert_eq!(ctx.loss_state(), ContextLossState::Active);
        assert_eq!(ctx.swapchain().front_pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(ctx.stats().context_losses, 1);
        assert_eq!(ctx.stats().context_restores, 1);

        let events = ctx.drain_events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type(), "webglcontextlost");
        assert_eq!(events[1].event_type(), "webglcontextrestored");
        assert!(ctx.drain_events().is_empty());

        // Rendering succeeds again after recovery.
        assert!(ctx.render_threejs_pass(&params, &mut lights).is_ok());
        assert_eq!(ctx.present(), Ok(true));
    }

    #[test]
    fn threejs_depth_test_alpha_blending_and_frame_telemetry() {
        let attrs = Canvas3dAttributes {
            output_config: RenderOutputConfig {
                tone_mapping: ToneMapping::NoToneMapping,
                exposure: 1.0,
                output_srgb: false,
            },
            ..Default::default()
        };
        let mut ctx = Canvas3dContext::new(CanvasContextKind::WebGl2, 16, 16, 1.0, attrs).unwrap();

        let near_verts = full_screen_quad_verts(-0.5); // closer in NDC
        let far_verts = full_screen_quad_verts(0.5); // farther in NDC
        let indices = [[0, 1, 2], [0, 2, 3]];

        // Draw near red quad first, then far blue quad -> red must win depth test.
        let red_mat = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [1.0, 0.0, 0.0],
            tone_mapped: false,
            ..Default::default()
        });
        let blue_mat = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.0, 0.0, 1.0],
            tone_mapped: false,
            ..Default::default()
        });
        let meshes = [
            ThreeJsMesh::new(&near_verts, &indices, red_mat),
            ThreeJsMesh::new(&far_verts, &indices, blue_mat),
        ];
        let mut lights = SceneLights::new();
        let params = ThreeJsPassParams {
            view_proj: mat4_identity(),
            camera_position: [0.0, 0.0, 2.0],
            meshes: &meshes,
            clear_color: Some([0, 0, 0, 255]),
            clear_depth: true,
            update_shadow_maps: false,
            viewport: None,
        };
        ctx.render_threejs_pass(&params, &mut lights).unwrap();
        assert_eq!(ctx.present(), Ok(true));
        assert_eq!(ctx.swapchain().front_pixel(8, 8), Some([255, 0, 0, 255]));
        assert_eq!(ctx.stats().draw_calls, 2);
        assert_eq!(ctx.stats().triangles, 4);
        assert_eq!(ctx.stats().total_draw_calls, 2);
        assert_eq!(ctx.stats().total_triangles, 4);

        // Next frame: reset per-frame counters and verify 50% green blends over black clear.
        ctx.begin_frame();
        assert_eq!(ctx.stats().draw_calls, 0);
        assert_eq!(ctx.stats().total_draw_calls, 2);

        let semi_green = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.0, 1.0, 0.0],
            opacity: 0.5,
            tone_mapped: false,
            ..Default::default()
        });
        let blend_meshes = [ThreeJsMesh::new(&near_verts, &indices, semi_green)];
        let blend_params = ThreeJsPassParams {
            view_proj: mat4_identity(),
            camera_position: [0.0, 0.0, 2.0],
            meshes: &blend_meshes,
            clear_color: Some([100, 0, 0, 255]),
            clear_depth: true,
            update_shadow_maps: false,
            viewport: None,
        };
        ctx.render_threejs_pass(&blend_params, &mut lights).unwrap();
        assert_eq!(ctx.present(), Ok(true));
        let blended = ctx.swapchain().front_pixel(8, 8).unwrap();
        assert!(blended[0] >= 48 && blended[0] <= 52, "red channel: {:?}", blended);
        assert!(blended[1] >= 125 && blended[1] <= 130, "green channel: {:?}", blended);
        assert_eq!(ctx.stats().swaps, 2);
        assert_eq!(ctx.stats().draw_calls, 1);
        assert_eq!(ctx.stats().total_draw_calls, 3);
        assert_eq!(ctx.stats().total_triangles, 6);
    }

    #[test]
    fn webxr_reverse_z_stereo_depth_occlusion() {
        let attrs = Canvas3dAttributes {
            xr_compatible: true,
            output_config: RenderOutputConfig {
                tone_mapping: ToneMapping::NoToneMapping,
                exposure: 1.0,
                output_srgb: false,
            },
            ..Default::default()
        };
        let mut ctx = Canvas3dContext::new(CanvasContextKind::WebXr, 40, 20, 1.0, attrs).unwrap();
        let mut session = XrSession::new(XrSessionMode::ImmersiveVr);
        session.set_projection_z_mode(ProjectionZMode::ReverseZ);

        // Near panel at z = -1.5 (red) drawn BEFORE far panel at z = -3.0 (blue).
        let near_verts = [
            ThreeJsVertex::new([-2.0, -2.0, -1.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([2.0, -2.0, -1.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([2.0, 2.0, -1.5], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([-2.0, 2.0, -1.5], [0.0, 0.0, 1.0]),
        ];
        let far_verts = [
            ThreeJsVertex::new([-4.0, -4.0, -3.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([4.0, -4.0, -3.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([4.0, 4.0, -3.0], [0.0, 0.0, 1.0]),
            ThreeJsVertex::new([-4.0, 4.0, -3.0], [0.0, 0.0, 1.0]),
        ];
        let indices = [[0, 1, 2], [0, 2, 3]];
        let red = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [1.0, 0.0, 0.0],
            tone_mapped: false,
            ..Default::default()
        });
        let blue = ThreeMaterial::Basic(MeshBasicMaterial {
            color: [0.0, 0.0, 1.0],
            tone_mapped: false,
            ..Default::default()
        });
        let meshes = [
            ThreeJsMesh::new(&near_verts, &indices, red),
            ThreeJsMesh::new(&far_verts, &indices, blue),
        ];
        let mut lights = SceneLights::new();

        let report = ctx
            .render_webxr_stereo_pair(
                &mut session,
                16.6,
                XrReferenceSpace::Local,
                FoveationConfig {
                    foveation_level: 0.0,
                    ..Default::default()
                },
                8,
                &meshes,
                &mut lights,
                Some([0, 0, 0, 255]),
            )
            .unwrap();
        assert_eq!(report.views_rendered, 2);
        assert_eq!(ctx.present(), Ok(true));

        // Near red panel must win over far blue panel under Reverse-Z in both eyes.
        assert_eq!(ctx.swapchain().front_pixel(10, 10), Some([255, 0, 0, 255]));
        assert_eq!(ctx.swapchain().front_pixel(30, 10), Some([255, 0, 0, 255]));
    }
}
