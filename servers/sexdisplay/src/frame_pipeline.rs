// SPDX-License-Identifier: GPL-3.0-only
//! Unified Live Frame Pipeline for SexDisplay (`#![no_std]` + `alloc`).
//!
//! Connects the five core SexDisplay compositor subsystems into a single,
//! cache-friendly, zero-per-frame-allocation rendering pipeline:
//!
//! 1. **Retained SceneGraph & Exact Opaque Occlusion Culling** (`scene_graph::SceneGraph`)
//!    — Front-to-back rectangle subtraction eliminates hidden background windows
//!    and overdrawn wallpaper regions before a single pixel is shaded.
//! 2. **Adaptive VSync Frame Pacer & Glass-Blur Governor** (`frame_pace::FramePacer`)
//!    — Tracks a 64-frame duration ring buffer (`p50`/`p95`/`p99`) and dynamically
//!    scales frosted-glass blur radius (`Full -> Reduced -> FastFlat`) to keep
//!    software compositing smooth under load.
//! 3. **SIMD Pixel Kernels** (`simd_blit`)
//!    — Runtime-dispatched AVX2 / SSE2 / NEON fills, opaque blits, premultiplied
//!    and straight-alpha blends, and uniform glass-tint mixes.
//! 4. **Night Shift & Accessibility Post-Processing** (`color_temp::ColorTempLut` +
//!    `a11y_filter::VisionFilter`)
//!    — Fused row-by-row in L1 cache with zero-cost early-exit when neutral
//!    (`6500K` + `VisionFilter::None`).
//! 5. **SIMD Row-Diff VRAM Scanout Flush** (`simd_blit::find_changed_span`)
//!    — Compares each post-processed scanline against the previous presented
//!    frame and flushes only the tightest differing `[first..end)` pixel span
//!    to VRAM / scanout memory, skipping 95%+ of unchanged bandwidth on
//!    interactive desktop frames.

use crate::{a11y_filter, color_temp, frame_pace, scene_graph, simd_blit};

use alloc::vec;
use alloc::vec::Vec;

#[allow(unused_imports)]
pub use a11y_filter::VisionFilter;
#[allow(unused_imports)]
pub use color_temp::ColorTempLut;
#[allow(unused_imports)]
pub use frame_pace::{FramePaceStats, FramePacer, GlassQuality, RefreshTarget};
#[allow(unused_imports)]
pub use scene_graph::{
    CompositeOp, OcclusionStats, Rect, SceneGraph, SceneGraphError, SceneNode, OPACITY_OPAQUE,
};
#[allow(unused_imports)]
pub use simd_blit::{RowDiffStats, SimdLevel};

/// Default frosted-glass blur radius at `GlassQuality::Full` (matches `glass::RADIUS`).
pub const DEFAULT_BASE_BLUR_RADIUS: usize = 6;

/// Pixel source backing a `SceneNode`'s `surface_id`.
#[derive(Clone, Copy, Debug)]
pub enum SurfaceBacking<'a> {
    /// Solid XRGB/ARGB color fill (accelerated via `simd_blit::fill_span`).
    Solid(u32),
    /// Opaque XRGB8888 pixel buffer (`0x00RRGGBB` or `0xFFRRGGBB`).
    OpaqueBuffer {
        pixels: &'a [u32],
        width: usize,
        height: usize,
        stride: usize,
    },
    /// Premultiplied ARGB8888 pixel buffer (`src_over` via `simd_blit::src_over_premul_span`).
    PremulBuffer {
        pixels: &'a [u32],
        width: usize,
        height: usize,
        stride: usize,
    },
    /// Straight-alpha ARGB8888 pixel buffer over opaque XRGB (`simd_blit::blend_straight_over_xrgb_span`).
    StraightAlphaBuffer {
        pixels: &'a [u32],
        width: usize,
        height: usize,
        stride: usize,
    },
    /// Frosted-glass panel: blurs the underlying backdrop by `effective_blur_radius`
    /// and mixes toward `tint` at `alpha / 255` via `simd_blit::mix_uniform_span`.
    GlassTint {
        tint: u32,
        alpha: u8,
    },
}

impl SurfaceBacking<'_> {
    /// True when every pixel this backing paints replaces what was beneath it.
    #[inline]
    pub const fn is_opaque(&self) -> bool {
        matches!(self, SurfaceBacking::Solid(_) | SurfaceBacking::OpaqueBuffer { .. })
    }
}

/// Resolves a `SceneNode`'s `surface_id` to its pixel backing during compositing.
pub trait SurfaceResolver<'a> {
    fn resolve(&self, surface_id: u64) -> Option<SurfaceBacking<'a>>;
}

impl<'a, F> SurfaceResolver<'a> for F
where
    F: Fn(u64) -> Option<SurfaceBacking<'a>>,
{
    #[inline]
    fn resolve(&self, surface_id: u64) -> Option<SurfaceBacking<'a>> {
        (self)(surface_id)
    }
}

/// Per-frame telemetry emitted by [`FramePipeline::render_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReport {
    /// Monotonic 1-based rendered frame sequence number.
    pub frame_index: u64,
    /// Viewport width in pixels.
    pub width: usize,
    /// Viewport height in pixels.
    pub height: usize,
    /// Number of non-occluded `CompositeOp`s rasterized this frame.
    pub composite_ops: usize,
    /// Exact occlusion culling telemetry from `SceneGraph::compile_visible_list`.
    pub occlusion: OcclusionStats,
    /// Exact number of pixels shaded in Stage 3 (after occlusion culling).
    pub pixels_composited: u64,
    /// Number of frosted-glass blur operations executed this frame.
    pub blur_ops: usize,
    /// Effective blur radius governed by `FramePacer` for this frame.
    pub effective_blur_radius: usize,
    /// Active governed glass quality tier for this frame.
    pub glass_quality: GlassQuality,
    /// Active Night Shift color temperature in Kelvin (`2700..=6500`).
    pub color_temp_kelvin: u16,
    /// Active accessibility vision filter.
    pub vision_filter: VisionFilter,
    /// Exact SIMD row-diff VRAM scanout statistics.
    pub row_diff: RowDiffStats,
    /// Active runtime-detected SIMD tier.
    pub simd_level: SimdLevel,
}

impl FrameReport {
    /// Integer percentage of scene pixels eliminated by opaque occlusion culling (`0..=100`).
    #[inline]
    pub const fn occlusion_cull_pct(&self) -> u8 {
        self.occlusion.cull_pct
    }

    /// VRAM pixels skipped by row-diff scanout in basis points (`0..=10_000`).
    #[inline]
    pub const fn vram_skip_bps(&self) -> u32 {
        self.row_diff.skip_bps()
    }

    /// Integer percentage of VRAM pixels skipped by row-diff scanout (`0..=100`).
    #[inline]
    pub const fn vram_skip_pct(&self) -> u8 {
        (self.row_diff.skip_bps() / 100) as u8
    }
}

/// Unified live frame pipeline combining `SceneGraph`, `FramePacer`, `simd_blit`,
/// `ColorTempLut`, and `VisionFilter`.
pub struct FramePipeline {
    width: usize,
    height: usize,
    scene: SceneGraph,
    pacer: FramePacer,
    color_temp: ColorTempLut,
    vision_filter: VisionFilter,
    base_blur_radius: usize,
    clear_color: u32,
    back_buf: Vec<u32>,
    prev_buf: Vec<u32>,
    blur_tmp: Vec<u32>,
    row_scratch: Vec<u32>,
    has_prev_frame: bool,
    post_dirty: bool,
    frame_index: u64,
}

impl FramePipeline {
    /// Creates a new unified `FramePipeline` for a `width x height` display.
    pub fn new(width: usize, height: usize, target: RefreshTarget) -> Self {
        let len = width.saturating_mul(height);
        Self {
            width,
            height,
            scene: SceneGraph::new(),
            pacer: FramePacer::new(target),
            color_temp: ColorTempLut::identity(),
            vision_filter: VisionFilter::None,
            base_blur_radius: DEFAULT_BASE_BLUR_RADIUS,
            clear_color: 0x0000_0000,
            back_buf: vec![0u32; len],
            prev_buf: vec![0u32; len],
            blur_tmp: Vec::new(),
            row_scratch: vec![0u32; width],
            has_prev_frame: false,
            post_dirty: true,
            frame_index: 0,
        }
    }

    /// Viewport width in pixels.
    #[inline]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Viewport height in pixels.
    #[inline]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// Viewport rectangle `(0, 0, width, height)` for `SceneGraph` culling.
    #[inline]
    pub const fn viewport(&self) -> Rect {
        Rect::new(0, 0, self.width as u32, self.height as u32)
    }

    /// Shared access to the retained `SceneGraph`.
    #[inline]
    pub const fn scene(&self) -> &SceneGraph {
        &self.scene
    }

    /// Mutable access to the retained `SceneGraph`.
    #[inline]
    pub fn scene_mut(&mut self) -> &mut SceneGraph {
        &mut self.scene
    }

    /// Shared access to the adaptive `FramePacer`.
    #[inline]
    pub const fn pacer(&self) -> &FramePacer {
        &self.pacer
    }

    /// Mutable access to the adaptive `FramePacer`.
    #[inline]
    pub fn pacer_mut(&mut self) -> &mut FramePacer {
        &mut self.pacer
    }

    /// Active governed glass quality tier.
    #[inline]
    pub const fn glass_quality(&self) -> GlassQuality {
        self.pacer.quality()
    }

    /// Effective blur radius for the current governed glass quality.
    #[inline]
    pub const fn effective_blur_radius(&self) -> usize {
        self.pacer.effective_blur_radius(self.base_blur_radius)
    }

    /// Configures the nominal (`GlassQuality::Full`) frosted-glass blur radius.
    pub fn set_base_blur_radius(&mut self, radius: usize) {
        if self.base_blur_radius != radius {
            self.base_blur_radius = radius;
            self.post_dirty = true;
        }
    }

    /// Sets the refresh rate target on the internal `FramePacer`.
    pub fn set_refresh_target(&mut self, target: RefreshTarget) {
        self.pacer.set_target(target);
    }

    /// Sets the fallback clear color used when the viewport has uncovered pixels.
    pub fn set_clear_color(&mut self, color: u32) {
        if self.clear_color != color {
            self.clear_color = color;
            self.post_dirty = true;
        }
    }

    /// Sets Night Shift color temperature by Kelvin (`2700..=6500`; `6500` = identity).
    pub fn set_color_temp_kelvin(&mut self, kelvin: u16) {
        let next = ColorTempLut::from_kelvin(kelvin);
        if next.kelvin() != self.color_temp.kelvin() {
            self.color_temp = next;
            self.post_dirty = true;
        }
    }

    /// Sets Night Shift directly from a precomputed `ColorTempLut`.
    pub fn set_color_temp_lut(&mut self, lut: ColorTempLut) {
        if lut != self.color_temp {
            self.color_temp = lut;
            self.post_dirty = true;
        }
    }

    /// Current Night Shift LUT.
    #[inline]
    pub const fn color_temp(&self) -> &ColorTempLut {
        &self.color_temp
    }

    /// Sets the active full-screen accessibility `VisionFilter`.
    pub fn set_vision_filter(&mut self, filter: VisionFilter) {
        if self.vision_filter != filter {
            self.vision_filter = filter;
            self.post_dirty = true;
        }
    }

    /// Current accessibility `VisionFilter`.
    #[inline]
    pub const fn vision_filter(&self) -> VisionFilter {
        self.vision_filter
    }

    /// Records a completed frame duration (`us`) into `FramePacer`, updating
    /// percentile telemetry and stepping glass-blur quality down or up.
    pub fn record_frame_time(&mut self, duration_us: u32) -> GlassQuality {
        let prev = self.pacer.quality();
        let next = self.pacer.record_frame(duration_us);
        if next != prev {
            self.post_dirty = true;
        }
        next
    }

    /// Snapshot of frame-pacing telemetry (`p50`, `p95`, `p99`, dropped frames, quality).
    #[inline]
    pub fn pace_stats(&self) -> FramePaceStats {
        self.pacer.stats()
    }

    /// Read-only view of the latest post-processed backbuffer (`width * height`).
    #[inline]
    pub fn back_buffer(&self) -> &[u32] {
        &self.back_buf
    }

    /// Invalidates the previous-frame shadow buffer so the next flush writes all rows.
    #[inline]
    pub fn invalidate_vram_shadow(&mut self) {
        self.has_prev_frame = false;
        self.post_dirty = true;
    }

    /// Resizes the pipeline backing buffers and invalidates the VRAM shadow.
    pub fn resize(&mut self, width: usize, height: usize) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        let len = width.saturating_mul(height);
        self.back_buf.resize(len, 0);
        self.prev_buf.resize(len, 0);
        self.row_scratch.resize(width, 0);
        self.has_prev_frame = false;
        self.post_dirty = true;
    }

    /// Returns `true` if the scene graph or post-processing state requires a redraw.
    #[inline]
    pub fn needs_redraw(&self) -> bool {
        !self.has_prev_frame || self.post_dirty || self.scene.any_dirty()
    }

    /// Runs the full 5-stage pipeline only when `needs_redraw()` is true.
    pub fn render_if_dirty<'a, R: SurfaceResolver<'a>>(
        &mut self,
        resolver: &R,
        vram_dst: &mut [u32],
        vram_pitch: usize,
    ) -> Option<FrameReport> {
        if !self.needs_redraw() {
            return None;
        }
        Some(self.render_frame(resolver, vram_dst, vram_pitch))
    }

    /// Executes all 5 stages of the live frame pipeline and flushes only the
    /// SIMD-detected changed spans into safe slice `vram_dst` (stride `vram_pitch`).
    pub fn render_frame<'a, R: SurfaceResolver<'a>>(
        &mut self,
        resolver: &R,
        vram_dst: &mut [u32],
        vram_pitch: usize,
    ) -> FrameReport {
        let (ops_count, occlusion, pixels_composited, blur_ops, effective_blur_radius, glass_quality) =
            self.composite_scene(resolver);

        let row_diff = self.post_process_and_flush_slice(vram_dst, vram_pitch);

        self.scene.clear_dirty();
        self.post_dirty = false;
        self.frame_index = self.frame_index.wrapping_add(1);

        FrameReport {
            frame_index: self.frame_index,
            width: self.width,
            height: self.height,
            composite_ops: ops_count,
            occlusion,
            pixels_composited,
            blur_ops,
            effective_blur_radius,
            glass_quality,
            color_temp_kelvin: self.color_temp.kelvin(),
            vision_filter: self.vision_filter,
            row_diff,
            simd_level: simd_blit::simd_level(),
        }
    }

    /// Executes all 5 stages of the live frame pipeline and flushes only the
    /// SIMD-detected changed spans into a raw MMIO/VRAM framebuffer pointer
    /// using volatile stores (matching `sexdisplay` hardware scanout semantics).
    ///
    /// # Safety
    /// `vram_ptr` must be valid for writes across `self.height` rows of `self.width`
    /// `u32` pixels at stride `vram_pitch` (`vram_pitch >= self.width`).
    pub unsafe fn render_frame_volatile<'a, R: SurfaceResolver<'a>>(
        &mut self,
        resolver: &R,
        vram_ptr: *mut u32,
        vram_pitch: usize,
    ) -> FrameReport {
        let (ops_count, occlusion, pixels_composited, blur_ops, effective_blur_radius, glass_quality) =
            self.composite_scene(resolver);

        let row_diff = self.post_process_and_flush_volatile(vram_ptr, vram_pitch);

        self.scene.clear_dirty();
        self.post_dirty = false;
        self.frame_index = self.frame_index.wrapping_add(1);

        FrameReport {
            frame_index: self.frame_index,
            width: self.width,
            height: self.height,
            composite_ops: ops_count,
            occlusion,
            pixels_composited,
            blur_ops,
            effective_blur_radius,
            glass_quality,
            color_temp_kelvin: self.color_temp.kelvin(),
            vision_filter: self.vision_filter,
            row_diff,
            simd_level: simd_blit::simd_level(),
        }
    }

    // ── Stages 1..=3: Occlusion Culling + Blur Governor + SIMD Compositing ───

    fn composite_scene<'a, R: SurfaceResolver<'a>>(
        &mut self,
        resolver: &R,
    ) -> (usize, OcclusionStats, u64, usize, usize, GlassQuality) {
        let viewport = self.viewport();
        let (ops, occlusion) = self.scene.compile_visible_list(viewport);
        let glass_quality = self.pacer.quality();
        let effective_blur_radius = self.pacer.effective_blur_radius(self.base_blur_radius);

        // Skip the clear only when opaque, resolvable ops tile the whole viewport.
        // Opaque fragments never overlap (each is cut by the opaque nodes above it),
        // so their summed area is their coverage. Translucent, glass or unresolved
        // ops do not count: they would blend over or leave stale pixels.
        let viewport_area = viewport.area();
        let opaque_area: u64 = ops
            .iter()
            .filter(|op| op.opacity == 255 && !op.needs_blur)
            .filter(|op| resolver.resolve(op.surface_id).is_some_and(|b| b.is_opaque()))
            .map(|op| op.visible_rect.area())
            .sum();
        if opaque_area < viewport_area {
            simd_blit::fill_span(&mut self.back_buf, self.clear_color);
        }

        let mut pixels_composited: u64 = 0;
        let mut blur_ops: usize = 0;

        for op in &ops {
            let Some(backing) = resolver.resolve(op.surface_id) else {
                continue;
            };
            let node_bounds = self
                .scene
                .get(op.node_id)
                .map(|n| n.bounds)
                .unwrap_or(op.visible_rect);

            let shaded = self.rasterize_op(
                op,
                node_bounds,
                backing,
                effective_blur_radius,
            );
            pixels_composited = pixels_composited.saturating_add(shaded);
            if op.needs_blur && effective_blur_radius > 0 {
                blur_ops += 1;
            }
        }

        (
            ops.len(),
            occlusion,
            pixels_composited,
            blur_ops,
            effective_blur_radius,
            glass_quality,
        )
    }

    fn rasterize_op(
        &mut self,
        op: &CompositeOp,
        node_bounds: Rect,
        backing: SurfaceBacking<'_>,
        effective_blur_radius: usize,
    ) -> u64 {
        let rx = op.visible_rect.x.max(0) as usize;
        let ry = op.visible_rect.y.max(0) as usize;
        let rw = (op.visible_rect.width as usize).min(self.width.saturating_sub(rx));
        let rh = (op.visible_rect.height as usize).min(self.height.saturating_sub(ry));
        if rw == 0 || rh == 0 {
            return 0;
        }

        let fb_w = self.width;
        let src_x0 = (op.visible_rect.x as i64 - node_bounds.x as i64).max(0) as usize;
        let src_y0 = (op.visible_rect.y as i64 - node_bounds.y as i64).max(0) as usize;

        match backing {
            SurfaceBacking::Solid(color) => {
                if op.opacity == OPACITY_OPAQUE {
                    for row in 0..rh {
                        let dst_off = (ry + row) * fb_w + rx;
                        simd_blit::fill_span(&mut self.back_buf[dst_off..dst_off + rw], color);
                    }
                } else {
                    for row in 0..rh {
                        let dst_off = (ry + row) * fb_w + rx;
                        let dst = &mut self.back_buf[dst_off..dst_off + rw];
                        let scratch = &mut self.row_scratch[..rw];
                        simd_blit::blit_span(scratch, dst);
                        simd_blit::mix_uniform_span(dst, scratch, color, op.opacity);
                    }
                }
            }
            SurfaceBacking::OpaqueBuffer {
                pixels,
                width,
                height,
                stride,
            } => {
                if stride == 0 || src_x0 >= width || src_y0 >= height {
                    return 0;
                }
                let copy_w = rw.min(width - src_x0);
                let copy_h = rh.min(height - src_y0);
                for row in 0..copy_h {
                    let s_off = (src_y0 + row) * stride + src_x0;
                    if s_off + copy_w > pixels.len() {
                        break;
                    }
                    let d_off = (ry + row) * fb_w + rx;
                    let src_row = &pixels[s_off..s_off + copy_w];
                    let dst_row = &mut self.back_buf[d_off..d_off + copy_w];
                    if op.opacity == OPACITY_OPAQUE {
                        simd_blit::blit_span(dst_row, src_row);
                    } else {
                        blend_uniform_src_over_dst(dst_row, src_row, op.opacity);
                    }
                }
                return (copy_w as u64) * (copy_h as u64);
            }
            SurfaceBacking::PremulBuffer {
                pixels,
                width,
                height,
                stride,
            } => {
                if stride == 0 || src_x0 >= width || src_y0 >= height {
                    return 0;
                }
                let copy_w = rw.min(width - src_x0);
                let copy_h = rh.min(height - src_y0);
                for row in 0..copy_h {
                    let s_off = (src_y0 + row) * stride + src_x0;
                    if s_off + copy_w > pixels.len() {
                        break;
                    }
                    let d_off = (ry + row) * fb_w + rx;
                    let src = &pixels[s_off..s_off + copy_w];
                    let dst = &mut self.back_buf[d_off..d_off + copy_w];
                    if op.opacity == 255 {
                        simd_blit::src_over_premul_span(dst, src);
                    } else {
                        // Node opacity scales every premultiplied channel, alpha included.
                        let scratch = &mut self.row_scratch[..copy_w];
                        for (o, &p) in scratch.iter_mut().zip(src) {
                            *o = scale_premul_argb(p, op.opacity);
                        }
                        simd_blit::src_over_premul_span(dst, scratch);
                    }
                }
                return (copy_w as u64) * (copy_h as u64);
            }
            SurfaceBacking::StraightAlphaBuffer {
                pixels,
                width,
                height,
                stride,
            } => {
                if stride == 0 || src_x0 >= width || src_y0 >= height {
                    return 0;
                }
                let copy_w = rw.min(width - src_x0);
                let copy_h = rh.min(height - src_y0);
                for row in 0..copy_h {
                    let s_off = (src_y0 + row) * stride + src_x0;
                    if s_off + copy_w > pixels.len() {
                        break;
                    }
                    let d_off = (ry + row) * fb_w + rx;
                    let src = &pixels[s_off..s_off + copy_w];
                    let dst = &mut self.back_buf[d_off..d_off + copy_w];
                    if op.opacity == 255 {
                        simd_blit::blend_straight_over_xrgb_span(dst, src);
                    } else {
                        // Straight alpha: node opacity multiplies the pixel's alpha only.
                        let scratch = &mut self.row_scratch[..copy_w];
                        for (o, &p) in scratch.iter_mut().zip(src) {
                            let a = mul_div255(p >> 24, op.opacity as u32);
                            *o = (a << 24) | (p & 0x00FF_FFFF);
                        }
                        simd_blit::blend_straight_over_xrgb_span(dst, scratch);
                    }
                }
                return (copy_w as u64) * (copy_h as u64);
            }
            SurfaceBacking::GlassTint { tint, alpha } => {
                if op.needs_blur && effective_blur_radius > 0 {
                    self.apply_separable_box_blur(rx, ry, rw, rh, effective_blur_radius);
                }
                for row in 0..rh {
                    let d_off = (ry + row) * fb_w + rx;
                    let dst = &mut self.back_buf[d_off..d_off + rw];
                    let scratch = &mut self.row_scratch[..rw];
                    simd_blit::blit_span(scratch, dst);
                    simd_blit::mix_uniform_span(dst, scratch, tint, alpha);
                }
            }
        }

        (rw as u64) * (rh as u64)
    }

    /// O(1)-per-pixel separable horizontal + vertical box blur over `(rx, ry, rw, rh)`
    /// in `self.back_buf`, reusing `self.blur_tmp` with zero per-frame allocations.
    fn apply_separable_box_blur(
        &mut self,
        rx: usize,
        ry: usize,
        rw: usize,
        rh: usize,
        radius: usize,
    ) {
        if rw == 0 || rh == 0 || radius == 0 {
            return;
        }
        let needed = rw.saturating_mul(rh);
        if self.blur_tmp.len() < needed {
            self.blur_tmp.resize(needed, 0);
        }

        let fb_w = self.width;
        let fb_h = self.height;
        let win = (2 * radius + 1) as u32;
        let inv = ((1u64 << 24) + (win as u64 / 2)) / (win as u64);
        let r_isize = radius as isize;
        let max_x = (fb_w - 1) as isize;
        let max_y = (fb_h - 1) as isize;

        // Pass 1: Horizontal sliding-window sum from `back_buf` -> `blur_tmp`.
        for row in 0..rh {
            let y = ry + row;
            let row_base = y * fb_w;
            let tmp_base = row * rw;

            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;

            let x0 = rx as isize;
            for dx in -r_isize..=r_isize {
                let sx = (x0 + dx).clamp(0, max_x) as usize;
                let px = self.back_buf[row_base + sx];
                sr += (px >> 16) & 0xFF;
                sg += (px >> 8) & 0xFF;
                sb += px & 0xFF;
            }

            for col in 0..rw {
                let r_out = (((sr as u64 * inv) >> 24) as u32).min(255);
                let g_out = (((sg as u64 * inv) >> 24) as u32).min(255);
                let b_out = (((sb as u64 * inv) >> 24) as u32).min(255);
                self.blur_tmp[tmp_base + col] = (r_out << 16) | (g_out << 8) | b_out;

                let cx = (rx + col) as isize;
                let rem_x = (cx - r_isize).clamp(0, max_x) as usize;
                let add_x = (cx + r_isize + 1).clamp(0, max_x) as usize;
                let p_rem = self.back_buf[row_base + rem_x];
                let p_add = self.back_buf[row_base + add_x];
                sr = sr + ((p_add >> 16) & 0xFF) - ((p_rem >> 16) & 0xFF);
                sg = sg + ((p_add >> 8) & 0xFF) - ((p_rem >> 8) & 0xFF);
                sb = sb + (p_add & 0xFF) - (p_rem & 0xFF);
            }
        }

        // Pass 2: Vertical sliding-window sum from `blur_tmp` -> `back_buf`.
        let max_row = (rh - 1) as isize;
        for col in 0..rw {
            let mut sr: u32 = 0;
            let mut sg: u32 = 0;
            let mut sb: u32 = 0;

            for dy in -r_isize..=r_isize {
                let sy = dy.clamp(0, max_row) as usize;
                let px = self.blur_tmp[sy * rw + col];
                sr += (px >> 16) & 0xFF;
                sg += (px >> 8) & 0xFF;
                sb += px & 0xFF;
            }

            for row in 0..rh {
                let y = (ry + row).min(max_y as usize);
                let r_out = (((sr as u64 * inv) >> 24) as u32).min(255);
                let g_out = (((sg as u64 * inv) >> 24) as u32).min(255);
                let b_out = (((sb as u64 * inv) >> 24) as u32).min(255);
                self.back_buf[y * fb_w + rx + col] = (r_out << 16) | (g_out << 8) | b_out;

                let cr = row as isize;
                let rem_r = (cr - r_isize).clamp(0, max_row) as usize;
                let add_r = (cr + r_isize + 1).clamp(0, max_row) as usize;
                let p_rem = self.blur_tmp[rem_r * rw + col];
                let p_add = self.blur_tmp[add_r * rw + col];
                sr = sr + ((p_add >> 16) & 0xFF) - ((p_rem >> 16) & 0xFF);
                sg = sg + ((p_add >> 8) & 0xFF) - ((p_rem >> 8) & 0xFF);
                sb = sb + (p_add & 0xFF) - (p_rem & 0xFF);
            }
        }
    }

    // ── Stages 4 & 5: Fused L1-Hot Post-Processing + SIMD Row-Diff Flush ─────

    fn post_process_and_flush_slice(
        &mut self,
        vram_dst: &mut [u32],
        vram_pitch: usize,
    ) -> RowDiffStats {
        let w = self.width;
        let h = self.height;
        let apply_ct = !self.color_temp.is_identity();
        let apply_vf = !self.vision_filter.is_identity();
        let has_prev = self.has_prev_frame;

        let mut rows_written = 0usize;
        let mut pixels_written = 0usize;
        let mut touched_first = usize::MAX;
        let mut touched_end = 0usize;

        for y in 0..h {
            let off = y * w;
            let row = &mut self.back_buf[off..off + w];
            if apply_ct {
                self.color_temp.apply_span(row);
            }
            if apply_vf {
                self.vision_filter.apply_span(row);
            }

            let prev_row = &mut self.prev_buf[off..off + w];
            let span = if has_prev {
                simd_blit::find_changed_span(row, prev_row)
            } else if w > 0 {
                Some((0, w))
            } else {
                None
            };

            let Some((first, end)) = span else {
                continue;
            };

            let span_len = end - first;
            let vram_off = y.saturating_mul(vram_pitch).saturating_add(first);
            if vram_off + span_len <= vram_dst.len() {
                simd_blit::blit_span(
                    &mut vram_dst[vram_off..vram_off + span_len],
                    &row[first..end],
                );
            }
            simd_blit::blit_span(&mut prev_row[first..end], &row[first..end]);

            rows_written += 1;
            pixels_written += span_len;
            if y < touched_first {
                touched_first = y;
            }
            touched_end = y + 1;
        }

        self.has_prev_frame = true;

        RowDiffStats {
            rows_scanned: h,
            rows_written,
            pixels_total: w.saturating_mul(h),
            pixels_written,
            touched_first: if rows_written > 0 { touched_first } else { 0 },
            touched_end,
        }
    }

    unsafe fn post_process_and_flush_volatile(
        &mut self,
        vram_ptr: *mut u32,
        vram_pitch: usize,
    ) -> RowDiffStats {
        let w = self.width;
        let h = self.height;
        let apply_ct = !self.color_temp.is_identity();
        let apply_vf = !self.vision_filter.is_identity();
        let has_prev = self.has_prev_frame;

        let mut rows_written = 0usize;
        let mut pixels_written = 0usize;
        let mut touched_first = usize::MAX;
        let mut touched_end = 0usize;

        for y in 0..h {
            let off = y * w;
            let row = &mut self.back_buf[off..off + w];
            if apply_ct {
                self.color_temp.apply_span(row);
            }
            if apply_vf {
                self.vision_filter.apply_span(row);
            }

            let prev_row = &mut self.prev_buf[off..off + w];
            let span = if has_prev {
                simd_blit::find_changed_span(row, prev_row)
            } else if w > 0 {
                Some((0, w))
            } else {
                None
            };

            let Some((first, end)) = span else {
                continue;
            };

            let out_row = vram_ptr.add(y * vram_pitch);
            for (idx, &px) in row[first..end].iter().enumerate() {
                core::ptr::write_volatile(out_row.add(first + idx), px);
            }
            simd_blit::blit_span(&mut prev_row[first..end], &row[first..end]);

            rows_written += 1;
            pixels_written += end - first;
            if y < touched_first {
                touched_first = y;
            }
            touched_end = y + 1;
        }

        self.has_prev_frame = true;

        RowDiffStats {
            rows_scanned: h,
            rows_written,
            pixels_total: w.saturating_mul(h),
            pixels_written,
            touched_first: if rows_written > 0 { touched_first } else { 0 },
            touched_end,
        }
    }
}

/// Uniform-alpha blend of opaque `src` over `dst` (`dst = src * alpha/255 + dst * (1 - alpha/255)`).
#[inline]
fn blend_uniform_src_over_dst(dst: &mut [u32], src: &[u32], alpha: u8) {
    let n = dst.len().min(src.len());
    let a = alpha as u32;
    let inv = 255 - a;
    for i in 0..n {
        let s = src[i];
        let d = dst[i];
        let r = (((s >> 16) & 0xFF) * a + ((d >> 16) & 0xFF) * inv + 127) / 255;
        let g = (((s >> 8) & 0xFF) * a + ((d >> 8) & 0xFF) * inv + 127) / 255;
        let b = ((s & 0xFF) * a + (d & 0xFF) * inv + 127) / 255;
        dst[i] = (r << 16) | (g << 8) | b;
    }
}

/// `x * y / 255`, rounded, for 8-bit `x` and `y`.
#[inline]
fn mul_div255(x: u32, y: u32) -> u32 {
    let t = x * y + 128;
    (t + (t >> 8)) >> 8
}

/// Scales every channel of a premultiplied ARGB8888 pixel by `opacity`.
#[inline]
fn scale_premul_argb(p: u32, opacity: u8) -> u32 {
    let o = opacity as u32;
    (mul_div255(p >> 24, o) << 24)
        | (mul_div255((p >> 16) & 0xFF, o) << 16)
        | (mul_div255((p >> 8) & 0xFF, o) << 8)
        | mul_div255(p & 0xFF, o)
}

// ── Host unit tests (1920x1080 five-window desktop invariants) ──────────────

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    #[test]
    fn occlusion_culling_drops_hidden_windows_and_matches_exact_pixels() {
        let w = 320usize;
        let h = 240usize;
        let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut vram = vec![0u32; w * h];

        // Wallpaper (z=0)
        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0))
            .unwrap();
        // Background window (z=10) completely inside foreground window
        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(2, 2, Rect::new(60, 40, 120, 100), 10))
            .unwrap();
        // Foreground window (z=20) completely covers node 2
        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(3, 3, Rect::new(40, 20, 200, 160), 20))
            .unwrap();

        let resolver = |sid: u64| -> Option<SurfaceBacking<'_>> {
            match sid {
                1 => Some(SurfaceBacking::Solid(0x0011_2233)),
                2 => Some(SurfaceBacking::Solid(0x00FF_0000)), // must never appear!
                3 => Some(SurfaceBacking::Solid(0x0022_88EE)),
                _ => None,
            }
        };

        let report = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(report.occlusion.nodes_fully_occluded, 1);
        assert!(report.occlusion_cull_pct() >= 30);
        assert_eq!(vram, pipe.back_buffer());
        // Pixel inside foreground window must be foreground color, never hidden red.
        assert_eq!(vram[60 * w + 80], 0x0022_88EE);
        // Pixel outside foreground window must be wallpaper color.
        assert_eq!(vram[5 * w + 5], 0x0011_2233);
        assert!(!vram.contains(&0x00FF_0000));
    }

    #[test]
    fn translucent_and_glass_nodes_preserve_backdrop_and_blur_step_edge() {
        let w = 160usize;
        let h = 120usize;
        let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut vram = vec![0u32; w * h];

        // Left half dark, right half bright (sharp vertical step at x=80)
        let mut bg = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                bg[y * w + x] = if x < 80 { 0x0010_1010 } else { 0x00F0_F0F0 };
            }
        }

        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0))
            .unwrap();
        // Frosted glass panel spanning the step edge (z=10)
        pipe.scene_mut()
            .add_node(SceneNode {
                id: 2,
                surface_id: 2,
                bounds: Rect::new(40, 20, 80, 80),
                clip: None,
                z_order: 10,
                opacity: 200,
                has_glass_blur: true,
                visible: true,
                dirty: true,
            })
            .unwrap();

        let resolver = |sid: u64| -> Option<SurfaceBacking<'_>> {
            match sid {
                1 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &bg,
                    width: w,
                    height: h,
                    stride: w,
                }),
                2 => Some(SurfaceBacking::GlassTint {
                    tint: 0x0030_3040,
                    alpha: 80,
                }),
                _ => None,
            }
        };

        // Full quality: blur must smooth the step edge at x=79 vs x=80.
        let r_full = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r_full.glass_quality, GlassQuality::Full);
        assert_eq!(r_full.effective_blur_radius, DEFAULT_BASE_BLUR_RADIUS);
        assert_eq!(r_full.blur_ops, 1);
        assert_eq!(r_full.occlusion.nodes_fully_occluded, 0);

        let left_near_edge = vram[60 * w + 79] & 0xFF;
        let left_far = vram[60 * w + 45] & 0xFF;
        // Near the bright right half, blur pulls the left-side pixel noticeably brighter.
        assert!(
            left_near_edge > left_far + 20,
            "expected blurred edge smoothing: near={} far={}",
            left_near_edge,
            left_far
        );

        // Force governor down to FastFlat (6 hot windows = 2 step-downs)
        for _ in 0..(frame_pace::GOVERNOR_WINDOW_FRAMES * 6) {
            pipe.record_frame_time(20_000);
        }
        assert_eq!(pipe.glass_quality(), GlassQuality::FastFlat);
        assert_eq!(pipe.effective_blur_radius(), 0);

        let r_flat = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r_flat.blur_ops, 0);
        assert_eq!(r_flat.effective_blur_radius, 0);
        // Without blur, x=79 and x=45 are both on the flat dark side -> identical!
        assert_eq!(vram[60 * w + 79], vram[60 * w + 45]);
    }

    #[test]
    fn frame_pacer_governs_blur_radius_and_recovers() {
        let mut pipe = FramePipeline::new(64, 64, RefreshTarget::Hz60);
        assert_eq!(pipe.glass_quality(), GlassQuality::Full);
        assert_eq!(pipe.effective_blur_radius(), 6);

        // 3 hot windows (>85% of 16,667 us = 14,166 us) -> Full -> Reduced
        for _ in 0..(frame_pace::GOVERNOR_WINDOW_FRAMES * 3) {
            pipe.record_frame_time(15_500);
        }
        assert_eq!(pipe.glass_quality(), GlassQuality::Reduced);
        assert_eq!(pipe.effective_blur_radius(), 3);

        // 3 more hot windows -> Reduced -> FastFlat
        for _ in 0..(frame_pace::GOVERNOR_WINDOW_FRAMES * 3) {
            pipe.record_frame_time(16_000);
        }
        assert_eq!(pipe.glass_quality(), GlassQuality::FastFlat);
        assert_eq!(pipe.effective_blur_radius(), 0);

        // 30 calm frames (<55% of 16,667 us = 9,166 us) -> FastFlat -> Reduced
        for _ in 0..frame_pace::RECOVER_CALM_FRAMES {
            pipe.record_frame_time(4_000);
        }
        assert_eq!(pipe.glass_quality(), GlassQuality::Reduced);
        assert_eq!(pipe.effective_blur_radius(), 3);

        // 30 more calm frames -> Reduced -> Full
        for _ in 0..frame_pace::RECOVER_CALM_FRAMES {
            pipe.record_frame_time(4_000);
        }
        assert_eq!(pipe.glass_quality(), GlassQuality::Full);
        assert_eq!(pipe.effective_blur_radius(), 6);
        assert_eq!(pipe.pace_stats().step_downs, 2);
        assert_eq!(pipe.pace_stats().recoveries, 2);
    }

    #[test]
    fn night_shift_and_vision_filter_post_process_and_dirty_flush() {
        let w = 128usize;
        let h = 64usize;
        let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut vram = vec![0u32; w * h];

        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0))
            .unwrap();
        let resolver = |_: u64| Some(SurfaceBacking::Solid(0xFF80_A0E0));

        // Frame 1: neutral 6500K + VisionFilter::None -> full initial flush
        let r1 = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r1.row_diff.pixels_written, w * h);
        assert_eq!(vram[0], 0xFF80_A0E0);

        // Frame 2: identical -> 100% VRAM skip!
        let r2 = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r2.row_diff.pixels_written, 0);
        assert_eq!(r2.vram_skip_bps(), 10_000);

        // Frame 3: enable Night Shift 3400K -> blue drops, upper byte preserved, full flush
        pipe.set_color_temp_kelvin(3400);
        let r3 = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r3.color_temp_kelvin, 3400);
        assert_eq!(r3.row_diff.pixels_written, w * h);
        let px_warm = vram[0];
        assert_eq!(px_warm >> 24, 0xFF);
        assert!((px_warm & 0xFF) < 0xE0, "Night Shift must attenuate blue channel");

        // Frame 4: identical at 3400K -> 100% VRAM skip again!
        let r4 = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r4.row_diff.pixels_written, 0);
        assert_eq!(r4.vram_skip_bps(), 10_000);

        // Frame 5: enable Grayscale -> R == G == B
        pipe.set_vision_filter(VisionFilter::Grayscale);
        let r5 = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(r5.vision_filter, VisionFilter::Grayscale);
        assert_eq!(r5.row_diff.pixels_written, w * h);
        let px_gray = vram[0];
        let (gr, gg, gb) = ((px_gray >> 16) & 0xFF, (px_gray >> 8) & 0xFF, px_gray & 0xFF);
        assert_eq!(gr, gg);
        assert_eq!(gg, gb);

        // Frame 6: neutral 6500K + Invert -> exact bitwise XOR of RGB
        pipe.set_color_temp_kelvin(6500);
        pipe.set_vision_filter(VisionFilter::Invert);
        let _ = pipe.render_frame(&resolver, &mut vram, w);
        assert_eq!(vram[0], 0xFF80_A0E0 ^ 0x00FF_FFFF);
    }

    #[test]
    fn row_diff_vram_flush_skips_unchanged_rows_on_small_update() {
        let w = 1280usize;
        let h = 720usize;
        let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut vram = vec![0u32; w * h];

        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0))
            .unwrap();
        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(2, 2, Rect::new(600, 340, 32, 32), 10))
            .unwrap();

        let badge_color_1 = 0x0033_CC66;
        let r1 = pipe.render_frame(
            &|sid| match sid {
                1 => Some(SurfaceBacking::Solid(0x0018_1A20)),
                2 => Some(SurfaceBacking::Solid(badge_color_1)),
                _ => None,
            },
            &mut vram,
            w,
        );
        assert_eq!(r1.row_diff.pixels_written, w * h);

        // Update only the 32x32 badge color.
        let badge_color_2 = 0x00FF_8822;
        let r2 = pipe.render_frame(
            &|sid| match sid {
                1 => Some(SurfaceBacking::Solid(0x0018_1A20)),
                2 => Some(SurfaceBacking::Solid(badge_color_2)),
                _ => None,
            },
            &mut vram,
            w,
        );
        assert_eq!(r2.row_diff.rows_written, 32);
        assert_eq!(r2.row_diff.pixels_written, 32 * 32);
        assert!(
            r2.vram_skip_bps() >= 9980,
            "expected >=99.80% skip, got {} bps",
            r2.vram_skip_bps()
        );
        assert_eq!(vram, pipe.back_buffer());
    }

    #[test]
    fn volatile_vram_flush_matches_slice_flush() {
        let w = 160usize;
        let h = 90usize;
        let mut pipe_a = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut pipe_b = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let mut vram_a = vec![0u32; w * h];
        let mut vram_b = vec![0u32; w * h];

        for p in [&mut pipe_a, &mut pipe_b] {
            p.scene_mut()
                .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0))
                .unwrap();
            p.scene_mut()
                .add_node(SceneNode::new_opaque(2, 2, Rect::new(20, 15, 50, 40), 10))
                .unwrap();
            p.set_color_temp_kelvin(4000);
        }

        let res = |sid: u64| match sid {
            1 => Some(SurfaceBacking::Solid(0x0020_3040)),
            2 => Some(SurfaceBacking::Solid(0x00AA_BBCC)),
            _ => None,
        };

        let ra = pipe_a.render_frame(&res, &mut vram_a, w);
        let rb = unsafe { pipe_b.render_frame_volatile(&res, vram_b.as_mut_ptr(), w) };
        assert_eq!(ra.row_diff, rb.row_diff);
        assert_eq!(vram_a, vram_b);
    }

    #[test]
    fn resize_and_render_if_dirty_behave_cleanly() {
        let mut pipe = FramePipeline::new(64, 48, RefreshTarget::Hz120);
        let mut vram = vec![0u32; 64 * 48];
        pipe.scene_mut()
            .add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, 64, 48), 0))
            .unwrap();
        let res = |_: u64| Some(SurfaceBacking::Solid(0x0044_5566));

        assert!(pipe.render_if_dirty(&res, &mut vram, 64).is_some());
        assert!(pipe.render_if_dirty(&res, &mut vram, 64).is_none());

        pipe.set_color_temp_kelvin(3800);
        assert!(pipe.render_if_dirty(&res, &mut vram, 64).is_some());
        assert!(pipe.render_if_dirty(&res, &mut vram, 64).is_none());

        pipe.resize(96, 64);
        let mut vram_big = vec![0u32; 96 * 64];
        let r = pipe.render_if_dirty(&res, &mut vram_big, 96).unwrap();
        assert_eq!(r.width, 96);
        assert_eq!(r.height, 64);
        assert_eq!(r.row_diff.pixels_written, 96 * 64);
    }

    /// 1920x1080 five-window desktop through the whole pipeline: checks the
    /// occlusion cull, the row-diff VRAM skip and the final pixels. Frame times
    /// fed to the pacer are a fixed synthetic value, not wall-clock timings.
    #[test]
    fn translucent_full_screen_node_is_drawn_over_a_cleared_buffer_each_frame() {
        let (w, h) = (8usize, 4usize);
        let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
        let s = pipe.scene_mut();
        let mut node = SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0);
        node.opacity = 128;
        s.add_node(node).unwrap();
        let res = |_sid: u64| Some(SurfaceBacking::Solid(0x00FF_0000));
        let mut vram = vec![0u32; w * h];
        pipe.render_frame(&res, &mut vram, w);
        let first = vram.clone();
        pipe.render_frame(&res, &mut vram, w);
        assert_eq!(vram, first, "a translucent node must not accumulate over the last frame");
    }

    #[test]
    fn node_opacity_applies_to_premul_and_straight_alpha_buffers() {
        let (w, h) = (4usize, 1usize);
        let red_premul = [0xFFFF_0000u32; 4];
        for straight in [false, true] {
            let mut pipe = FramePipeline::new(w, h, RefreshTarget::Hz60);
            let mut node = SceneNode::new_opaque(1, 1, Rect::new(0, 0, w as u32, h as u32), 0);
            node.opacity = 128;
            pipe.scene_mut().add_node(node).unwrap();
            let res = |_sid: u64| {
                Some(if straight {
                    SurfaceBacking::StraightAlphaBuffer { pixels: &red_premul, width: w, height: h, stride: w }
                } else {
                    SurfaceBacking::PremulBuffer { pixels: &red_premul, width: w, height: h, stride: w }
                })
            };
            let mut vram = vec![0u32; w * h];
            pipe.render_frame(&res, &mut vram, w);
            let red = (pipe.back_buffer()[0] >> 16) & 0xFF;
            assert!((126..=130).contains(&red), "straight={straight}: half-opacity red over black, got {red}");
        }
    }

    #[test]
    fn five_window_1080p_desktop_pipeline_invariants() {
        const W: usize = 1920;
        const H: usize = 1080;
        const FRAMES: usize = 40;

        let mut pipe = FramePipeline::new(W, H, RefreshTarget::Hz60);
        let mut vram = vec![0u32; W * H];

        // Pre-bake realistic pixel buffers for the 5 desktop windows + wallpaper.
        let wallpaper: Vec<u32> = (0..W * H)
            .map(|i| {
                let x = (i % W) as u32;
                let y = (i / W) as u32;
                let r = (24 + (x * 40 / W as u32)) & 0xFF;
                let g = (20 + (y * 36 / H as u32)) & 0xFF;
                let b = (48 + ((x + y) * 52 / (W + H) as u32)) & 0xFF;
                (r << 16) | (g << 8) | b
            })
            .collect();

        // Window 1 (z=10): Background Browser (1440x920) — heavily/fully occluded
        let win1_w = 1440usize;
        let win1_h = 920usize;
        let win1_buf = vec![0x001E_1E2E; win1_w * win1_h];

        // Window 2 (z=20): Code Editor (1440x920) — covers Window 1 completely!
        let win2_w = 1440usize;
        let win2_h = 920usize;
        let win2_buf = vec![0x0018_1B28; win2_w * win2_h];

        // Window 3 (z=30): Terminal (960x640) — overlapping right side of Editor
        let win3_w = 960usize;
        let win3_h = 640usize;
        let win3_buf = vec![0x0012_141C; win3_w * win3_h];

        // Window 4 (z=40): Inspector / Chat Sidebar (460x880) — right edge
        let win4_w = 460usize;
        let win4_h = 880usize;
        let win4_buf = vec![0x0022_2533; win4_w * win4_h];

        // Assemble scene graph: Wallpaper + 5 windows (4 opaque + 1 frosted-glass HUD) + SilkBar + live cursor badge.
        let s = pipe.scene_mut();
        s.add_node(SceneNode::new_opaque(1, 1, Rect::new(0, 0, W as u32, H as u32), 0))
            .unwrap();
        s.add_node(SceneNode::new_opaque(2, 2, Rect::new(40, 64, win1_w as u32, win1_h as u32), 10))
            .unwrap();
        s.add_node(SceneNode::new_opaque(3, 3, Rect::new(40, 64, win2_w as u32, win2_h as u32), 20))
            .unwrap();
        s.add_node(SceneNode::new_opaque(4, 4, Rect::new(520, 180, win3_w as u32, win3_h as u32), 30))
            .unwrap();
        s.add_node(SceneNode::new_opaque(5, 5, Rect::new(1420, 96, win4_w as u32, win4_h as u32), 40))
            .unwrap();
        // Window 5 (z=50): Frosted-Glass Spotlight / Dock HUD (640x120)
        s.add_node(SceneNode {
            id: 6,
            surface_id: 6,
            bounds: Rect::new(640, 900, 640, 120),
            clip: None,
            z_order: 50,
            opacity: 210,
            has_glass_blur: true,
            visible: true,
            dirty: true,
        })
        .unwrap();
        // Live 24x24 terminal cursor / status pulse (z=60)
        s.add_node(SceneNode::new_opaque(7, 7, Rect::new(560, 220, 24, 24), 60))
            .unwrap();

        // Enable realistic Night Shift (4200K warm evening tint).
        pipe.set_color_temp_kelvin(4200);

        // Cold frame (populates prev_buf shadow).
        let cold_report = pipe.render_frame(
            &|sid| match sid {
                1 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &wallpaper,
                    width: W,
                    height: H,
                    stride: W,
                }),
                2 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &win1_buf,
                    width: win1_w,
                    height: win1_h,
                    stride: win1_w,
                }),
                3 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &win2_buf,
                    width: win2_w,
                    height: win2_h,
                    stride: win2_w,
                }),
                4 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &win3_buf,
                    width: win3_w,
                    height: win3_h,
                    stride: win3_w,
                }),
                5 => Some(SurfaceBacking::OpaqueBuffer {
                    pixels: &win4_buf,
                    width: win4_w,
                    height: win4_h,
                    stride: win4_w,
                }),
                6 => Some(SurfaceBacking::GlassTint {
                    tint: 0x0026_2836,
                    alpha: 180,
                }),
                7 => Some(SurfaceBacking::Solid(0x0089_B4FA)),
                _ => None,
            },
            &mut vram,
            W,
        );

        // Steady-state interactive frames (cursor/status pulse animates every frame).
        let mut last_report = cold_report;
        for f in 0..FRAMES {
            let pulse = if f % 2 == 0 { 0x00F5_C2E7 } else { 0x0089_B4FA };
            last_report = pipe.render_frame(
                &|sid| match sid {
                    1 => Some(SurfaceBacking::OpaqueBuffer {
                        pixels: &wallpaper,
                        width: W,
                        height: H,
                        stride: W,
                    }),
                    2 => Some(SurfaceBacking::OpaqueBuffer {
                        pixels: &win1_buf,
                        width: win1_w,
                        height: win1_h,
                        stride: win1_w,
                    }),
                    3 => Some(SurfaceBacking::OpaqueBuffer {
                        pixels: &win2_buf,
                        width: win2_w,
                        height: win2_h,
                        stride: win2_w,
                    }),
                    4 => Some(SurfaceBacking::OpaqueBuffer {
                        pixels: &win3_buf,
                        width: win3_w,
                        height: win3_h,
                        stride: win3_w,
                    }),
                    5 => Some(SurfaceBacking::OpaqueBuffer {
                        pixels: &win4_buf,
                        width: win4_w,
                        height: win4_h,
                        stride: win4_w,
                    }),
                    6 => Some(SurfaceBacking::GlassTint {
                        tint: 0x0026_2836,
                        alpha: 180,
                    }),
                    7 => Some(SurfaceBacking::Solid(pulse)),
                    _ => None,
                },
                &mut vram,
                W,
            );
            // Synthetic, deterministic frame time well inside a 60 Hz budget.
            pipe.record_frame_time(8_000);
        }
        // Strict verification invariants:
        assert_eq!(last_report.occlusion.nodes_fully_occluded, 1);
        assert!(
            last_report.occlusion_cull_pct() >= 50,
            "expected >=50% occlusion cull, got {}%",
            last_report.occlusion_cull_pct()
        );
        assert!(
            last_report.vram_skip_bps() >= 9990,
            "expected >=99.90% VRAM skip on 24x24 live update, got {} bps",
            last_report.vram_skip_bps()
        );
        assert_eq!(last_report.row_diff.rows_written, 24);
        assert_eq!(last_report.row_diff.pixels_written, 24 * 24);
        assert_eq!(vram, pipe.back_buffer());
    }
}
