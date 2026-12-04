// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust 2D Planar Template Motion Tracker for Splicy.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - **Coarse-to-Fine Template Matching**: 2× downsampled pyramid coarse search via
//!   Sum-of-Absolute-Differences (SAD), followed by full-resolution refinement combining
//!   Zero-Mean Normalized Cross-Correlation (ZNCC) and normalized SAD.
//! - **Parabolic Sub-Pixel Refinement**: 1D quadratic peak interpolation along X and Y on
//!   the correlation surface for sub-pixel accuracy (`< 0.5 px`).
//! - **Occlusion & Drift Fallback**: confidence scoring with automatic velocity-damped
//!   coasting during occlusion and bounded jump clamping on drift spikes, with automatic
//!   re-acquisition when the target reappears.
//! - **Track-Path Smoothing & Stabilization**: moving-average and constant-velocity 2D
//!   Kalman filtering for pinning callouts, censoring/blur boxes, and generating 2D camera
//!   stabilization offsets.

use alloc::vec;
use alloc::vec::Vec;

/// Default full-resolution search radius in pixels around the predicted position.
pub const DEFAULT_SEARCH_RADIUS: usize = 24;
/// Default fine refinement radius around the coarse pyramid candidate.
pub const DEFAULT_COARSE_REFINE_RADIUS: usize = 4;
/// Default confidence threshold below which a frame is classified as occluded.
pub const DEFAULT_OCCLUSION_THRESHOLD: f32 = 0.55;
/// Default maximum single-frame jump before triggering drift fallback.
pub const DEFAULT_DRIFT_MAX_JUMP_PX: f32 = 32.0;

// ---------------------------------------------------------------------------
// Pure `no_std` math helpers
// ---------------------------------------------------------------------------

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

#[inline]
fn floor_f32(x: f32) -> f32 {
    let i = x as i32 as f32;
    if x < i { i - 1.0 } else { i }
}

#[inline]
fn round_f32(x: f32) -> f32 {
    if x >= 0.0 {
        floor_f32(x + 0.5)
    } else {
        -floor_f32(-x + 0.5)
    }
}

#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let guess_bits = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffffu64;
    let mut g = f64::from_bits(guess_bits);
    for _ in 0..6 {
        g = 0.5 * (g + x / g);
    }
    g
}

#[inline]
fn sqrt_f32(x: f32) -> f32 {
    sqrt_f64(x as f64) as f32
}

// ---------------------------------------------------------------------------
// Frame & geometry types
// ---------------------------------------------------------------------------

/// Borrowed 8-bit grayscale (luma) video frame.
#[derive(Clone, Copy, Debug)]
pub struct LumaFrame<'a> {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub data: &'a [u8],
}

impl<'a> LumaFrame<'a> {
    /// Constructs a tightly packed luma frame (`stride == width`).
    pub fn new(width: usize, height: usize, data: &'a [u8]) -> Result<Self, TrackError> {
        let needed = width.checked_mul(height).ok_or(TrackError::InvalidFrame)?;
        if width == 0 || height == 0 || data.len() < needed {
            return Err(TrackError::InvalidFrame);
        }
        Ok(Self {
            width,
            height,
            stride: width,
            data,
        })
    }

    /// Constructs a luma frame with an explicit row stride.
    pub fn with_stride(
        width: usize,
        height: usize,
        stride: usize,
        data: &'a [u8],
    ) -> Result<Self, TrackError> {
        if width == 0 || height == 0 || stride < width {
            return Err(TrackError::InvalidFrame);
        }
        let needed = stride
            .checked_mul(height - 1)
            .and_then(|v| v.checked_add(width))
            .ok_or(TrackError::InvalidFrame)?;
        if data.len() < needed {
            return Err(TrackError::InvalidFrame);
        }
        Ok(Self {
            width,
            height,
            stride,
            data,
        })
    }

    /// Samples an integer pixel clamped to frame bounds.
    #[inline]
    pub fn get_clamped(&self, x: isize, y: isize) -> f32 {
        let cx = x.clamp(0, self.width as isize - 1) as usize;
        let cy = y.clamp(0, self.height as isize - 1) as usize;
        self.data[cy * self.stride + cx] as f32
    }

    /// Bilinearly samples the luma frame at floating-point coordinates `(x, y)`.
    #[inline]
    pub fn sample_bilinear(&self, x: f32, y: f32) -> f32 {
        let max_x = (self.width - 1) as f32;
        let max_y = (self.height - 1) as f32;
        let cx = x.clamp(0.0, max_x);
        let cy = y.clamp(0.0, max_y);
        let x0 = floor_f32(cx) as isize;
        let y0 = floor_f32(cy) as isize;
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;

        let p00 = self.get_clamped(x0, y0);
        let p10 = self.get_clamped(x0 + 1, y0);
        let p01 = self.get_clamped(x0, y0 + 1);
        let p11 = self.get_clamped(x0 + 1, y0 + 1);

        let top = p00 + (p10 - p00) * fx;
        let bot = p01 + (p11 - p01) * fx;
        top + (bot - top) * fy
    }
}

/// Converts packed RGBA8 pixels into a Rec.709 8-bit luma plane.
pub fn rgba8_to_luma(rgba: &[u8], width: usize, height: usize) -> Result<Vec<u8>, TrackError> {
    let pixels = width.checked_mul(height).ok_or(TrackError::InvalidFrame)?;
    let needed = pixels.checked_mul(4).ok_or(TrackError::InvalidFrame)?;
    if width == 0 || height == 0 || rgba.len() < needed {
        return Err(TrackError::InvalidFrame);
    }
    let mut out = Vec::with_capacity(pixels);
    for px in rgba[..needed].chunks_exact(4) {
        // Rec.709 integer luma approximation: 0.2126 R + 0.7152 G + 0.0722 B
        let y = ((px[0] as u32 * 54 + px[1] as u32 * 183 + px[2] as u32 * 19 + 128) >> 8) as u8;
        out.push(y);
    }
    Ok(out)
}

/// 2×2 box-filter downsample of a luma frame for coarse pyramid search.
fn downsample_2x(frame: &LumaFrame<'_>) -> (usize, usize, Vec<u8>) {
    let dw = (frame.width / 2).max(1);
    let dh = (frame.height / 2).max(1);
    let mut out = vec![0u8; dw * dh];
    for y in 0..dh {
        let sy = (y * 2).min(frame.height - 1);
        let sy1 = (sy + 1).min(frame.height - 1);
        for x in 0..dw {
            let sx = (x * 2).min(frame.width - 1);
            let sx1 = (sx + 1).min(frame.width - 1);
            let sum = frame.data[sy * frame.stride + sx] as u32
                + frame.data[sy * frame.stride + sx1] as u32
                + frame.data[sy1 * frame.stride + sx] as u32
                + frame.data[sy1 * frame.stride + sx1] as u32;
            out[y * dw + x] = ((sum + 2) >> 2) as u8;
        }
    }
    (dw, dh, out)
}

/// Errors produced by tracker initialization or configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackError {
    InvalidFrame,
    InvalidBox,
    BoxOutOfBounds,
}

/// Axis-aligned 2D bounding box in pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl TrackBox {
    /// Creates a new `TrackBox` from top-left origin and dimensions.
    #[inline]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Creates a `TrackBox` centered at `(cx, cy)`.
    #[inline]
    pub fn from_center(cx: f32, cy: f32, width: f32, height: f32) -> Self {
        Self {
            x: cx - 0.5 * width,
            y: cy - 0.5 * height,
            width,
            height,
        }
    }

    /// Returns the center `(cx, cy)` of the box.
    #[inline]
    pub fn center(self) -> (f32, f32) {
        (self.x + 0.5 * self.width, self.y + 0.5 * self.height)
    }

    /// Translates the box by `(dx, dy)`.
    #[inline]
    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width,
            height: self.height,
        }
    }

    /// Clamps the box origin so it remains inside `[0, frame_w] × [0, frame_h]`.
    #[inline]
    pub fn clamp_to_bounds(self, frame_w: usize, frame_h: usize) -> Self {
        let max_x = (frame_w as f32 - self.width).max(0.0);
        let max_y = (frame_h as f32 - self.height).max(0.0);
        Self {
            x: self.x.clamp(0.0, max_x),
            y: self.y.clamp(0.0, max_y),
            width: self.width,
            height: self.height,
        }
    }
}

/// Per-frame tracking state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackStatus {
    /// High-confidence template lock.
    Tracked,
    /// Confidence dropped below threshold; position coasted via damped velocity.
    Occluded,
    /// Candidate jump exceeded drift limit; position clamped toward prediction.
    DriftFallback,
}

/// A single tracked sample along a 2D motion path (center coordinates in pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackPoint {
    pub frame_index: u64,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    /// Combined tracking confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Raw Zero-Mean Normalized Cross-Correlation in `[-1.0, 1.0]`.
    pub ncc: f32,
    /// Normalized Sum-of-Absolute-Differences in `[0.0, 1.0]` (`0.0` = exact match).
    pub sad_norm: f32,
    pub status: TrackStatus,
}

/// Configuration parameters for [`PlanarTracker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackerConfig {
    /// Full-resolution search radius around predicted position (pixels).
    pub search_radius: usize,
    /// Fine refinement search radius around the coarse pyramid candidate (pixels).
    pub coarse_refine_radius: usize,
    /// Confidence below this value triggers [`TrackStatus::Occluded`].
    pub occlusion_confidence_threshold: f32,
    /// Maximum allowed single-frame jump from prediction before [`TrackStatus::DriftFallback`].
    pub drift_max_jump_px: f32,
    /// Velocity damping factor per frame while coasting through occlusion (`0.0..=1.0`).
    pub velocity_damping: f32,
    /// Optional gentle template EMA adaptation rate (`0.0` disables adaptation to prevent drift).
    pub template_adapt_rate: f32,
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            search_radius: DEFAULT_SEARCH_RADIUS,
            coarse_refine_radius: DEFAULT_COARSE_REFINE_RADIUS,
            occlusion_confidence_threshold: DEFAULT_OCCLUSION_THRESHOLD,
            drift_max_jump_px: DEFAULT_DRIFT_MAX_JUMP_PX,
            velocity_damping: 0.85,
            template_adapt_rate: 0.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Planar 2D template tracker
// ---------------------------------------------------------------------------

/// 2D planar template motion tracker using coarse-to-fine SAD + ZNCC matching
/// with parabolic sub-pixel refinement and occlusion/drift fallback.
#[derive(Clone, Debug)]
pub struct PlanarTracker {
    config: TrackerConfig,
    template: Vec<f32>,
    template_w: usize,
    template_h: usize,
    template_mean: f64,
    template_norm: f64,
    coarse_template: Vec<f32>,
    coarse_w: usize,
    coarse_h: usize,
    initial_box: TrackBox,
    current_box: TrackBox,
    velocity: (f32, f32),
    occluded_streak: u32,
    history: Vec<TrackPoint>,
}

impl PlanarTracker {
    /// Initializes a new planar tracker from `box_roi` in the reference `frame`.
    pub fn init(
        frame: &LumaFrame<'_>,
        box_roi: TrackBox,
        frame_index: u64,
        config: TrackerConfig,
    ) -> Result<Self, TrackError> {
        let tw = round_f32(box_roi.width) as isize;
        let th = round_f32(box_roi.height) as isize;
        if tw < 3 || th < 3 {
            return Err(TrackError::InvalidBox);
        }
        let tw = tw as usize;
        let th = th as usize;
        if box_roi.x < 0.0
            || box_roi.y < 0.0
            || box_roi.x + tw as f32 > frame.width as f32
            || box_roi.y + th as f32 > frame.height as f32
        {
            return Err(TrackError::BoxOutOfBounds);
        }

        let (template, template_mean, template_norm) =
            extract_template(frame, box_roi.x, box_roi.y, tw, th);
        let (coarse_w, coarse_h, coarse_template) = downsample_template_2x(&template, tw, th);
        let (cx, cy) = box_roi.center();

        let initial_pt = TrackPoint {
            frame_index,
            x: cx,
            y: cy,
            vx: 0.0,
            vy: 0.0,
            confidence: 1.0,
            ncc: 1.0,
            sad_norm: 0.0,
            status: TrackStatus::Tracked,
        };

        Ok(Self {
            config,
            template,
            template_w: tw,
            template_h: th,
            template_mean,
            template_norm,
            coarse_template,
            coarse_w,
            coarse_h,
            initial_box: box_roi,
            current_box: box_roi,
            velocity: (0.0, 0.0),
            occluded_streak: 0,
            history: vec![initial_pt],
        })
    }

    /// Returns the tracker configuration.
    pub fn config(&self) -> TrackerConfig {
        self.config
    }

    /// Returns the initial reference bounding box.
    pub fn initial_box(&self) -> TrackBox {
        self.initial_box
    }

    /// Returns the current tracked bounding box.
    pub fn current_box(&self) -> TrackBox {
        self.current_box
    }

    /// Returns the complete history of tracked points.
    pub fn history(&self) -> &[TrackPoint] {
        &self.history
    }

    /// Returns the number of consecutive occluded frames.
    pub fn occluded_streak(&self) -> u32 {
        self.occluded_streak
    }

    /// Re-initializes the reference template on a new keyframe (useful after manual re-lock).
    pub fn reset_template(
        &mut self,
        frame: &LumaFrame<'_>,
        new_box: TrackBox,
        frame_index: u64,
    ) -> Result<(), TrackError> {
        let tw = round_f32(new_box.width) as isize;
        let th = round_f32(new_box.height) as isize;
        if tw < 3 || th < 3 {
            return Err(TrackError::InvalidBox);
        }
        let tw = tw as usize;
        let th = th as usize;
        if new_box.x < 0.0
            || new_box.y < 0.0
            || new_box.x + tw as f32 > frame.width as f32
            || new_box.y + th as f32 > frame.height as f32
        {
            return Err(TrackError::BoxOutOfBounds);
        }
        let (template, template_mean, template_norm) =
            extract_template(frame, new_box.x, new_box.y, tw, th);
        let (coarse_w, coarse_h, coarse_template) = downsample_template_2x(&template, tw, th);
        self.template = template;
        self.template_w = tw;
        self.template_h = th;
        self.template_mean = template_mean;
        self.template_norm = template_norm;
        self.coarse_template = coarse_template;
        self.coarse_w = coarse_w;
        self.coarse_h = coarse_h;
        self.current_box = new_box;
        self.velocity = (0.0, 0.0);
        self.occluded_streak = 0;

        let (cx, cy) = new_box.center();
        self.history.push(TrackPoint {
            frame_index,
            x: cx,
            y: cy,
            vx: 0.0,
            vy: 0.0,
            confidence: 1.0,
            ncc: 1.0,
            sad_norm: 0.0,
            status: TrackStatus::Tracked,
        });
        Ok(())
    }

    /// Tracks the template into the next luma frame and appends a [`TrackPoint`] to history.
    pub fn track_frame(&mut self, frame: &LumaFrame<'_>, frame_index: u64) -> TrackPoint {
        let prev_x = self.current_box.x;
        let prev_y = self.current_box.y;
        let (prev_cx, prev_cy) = self.current_box.center();

        // Constant-velocity prediction for search center.
        let pred_x = (prev_x + self.velocity.0).clamp(
            0.0,
            (frame.width as f32 - self.template_w as f32).max(0.0),
        );
        let pred_y = (prev_y + self.velocity.1).clamp(
            0.0,
            (frame.height as f32 - self.template_h as f32).max(0.0),
        );

        let max_ox = frame.width.saturating_sub(self.template_w) as isize;
        let max_oy = frame.height.saturating_sub(self.template_h) as isize;

        // Stage 1: Coarse-to-fine candidate search.
        let (fine_cx, fine_cy, fine_radius) =
            if self.config.search_radius >= 6 && self.coarse_w >= 4 && self.coarse_h >= 4 {
                let (dw, dh, coarse_buf) = downsample_2x(frame);
                let coarse_frame = LumaFrame {
                    width: dw,
                    height: dh,
                    stride: dw,
                    data: &coarse_buf,
                };
                let c_pred_x = round_f32(pred_x * 0.5) as isize;
                let c_pred_y = round_f32(pred_y * 0.5) as isize;
                let c_rad = (self.config.search_radius / 2).max(2) as isize;
                let c_max_x = dw.saturating_sub(self.coarse_w) as isize;
                let c_max_y = dh.saturating_sub(self.coarse_h) as isize;

                let (best_cx, best_cy) = coarse_sad_search(
                    &coarse_frame,
                    &self.coarse_template,
                    self.coarse_w,
                    self.coarse_h,
                    c_pred_x,
                    c_pred_y,
                    c_rad,
                    c_max_x,
                    c_max_y,
                );
                (
                    (best_cx * 2).clamp(0, max_ox),
                    (best_cy * 2).clamp(0, max_oy),
                    self.config.coarse_refine_radius.max(2) as isize,
                )
            } else {
                (
                    (round_f32(pred_x) as isize).clamp(0, max_ox),
                    (round_f32(pred_y) as isize).clamp(0, max_oy),
                    self.config.search_radius as isize,
                )
            };

        // Stage 2: Full-resolution fine search combining ZNCC + SAD.
        let x_min = (fine_cx - fine_radius).max(0);
        let x_max = (fine_cx + fine_radius).min(max_ox);
        let y_min = (fine_cy - fine_radius).max(0);
        let y_max = (fine_cy + fine_radius).min(max_oy);

        let grid_w = (x_max - x_min + 1).max(1) as usize;
        let grid_h = (y_max - y_min + 1).max(1) as usize;
        let mut score_grid = vec![-2.0f64; grid_w * grid_h];

        let mut best_score = f64::NEG_INFINITY;
        let mut best_ncc = -1.0f64;
        let mut best_sad_norm = 1.0f64;
        let mut best_gx = 0usize;
        let mut best_gy = 0usize;
        let mut best_ix = x_min;
        let mut best_iy = y_min;

        for (gy, iy) in (y_min..=y_max).enumerate() {
            for (gx, ix) in (x_min..=x_max).enumerate() {
                let (ncc, sad_norm) = self.eval_patch(frame, ix as usize, iy as usize);
                // Combined objective: ZNCC dominates for illumination invariance, SAD anchors intensity.
                let score = 0.75 * ncc + 0.25 * (1.0 - sad_norm);
                score_grid[gy * grid_w + gx] = score;
                if score > best_score {
                    best_score = score;
                    best_ncc = ncc;
                    best_sad_norm = sad_norm;
                    best_gx = gx;
                    best_gy = gy;
                    best_ix = ix;
                    best_iy = iy;
                }
            }
        }

        // Stage 3: Parabolic sub-pixel refinement on the 3×3 neighborhood around the peak.
        let sub_dx = if best_gx > 0 && best_gx + 1 < grid_w {
            let sl = score_grid[best_gy * grid_w + (best_gx - 1)];
            let sc = score_grid[best_gy * grid_w + best_gx];
            let sr = score_grid[best_gy * grid_w + (best_gx + 1)];
            parabolic_peak_offset(sl, sc, sr)
        } else {
            0.0
        };
        let sub_dy = if best_gy > 0 && best_gy + 1 < grid_h {
            let su = score_grid[(best_gy - 1) * grid_w + best_gx];
            let sc = score_grid[best_gy * grid_w + best_gx];
            let sd = score_grid[(best_gy + 1) * grid_w + best_gx];
            parabolic_peak_offset(su, sc, sd)
        } else {
            0.0
        };

        let cand_x = (best_ix as f32 + sub_dx).clamp(0.0, max_ox as f32);
        let cand_y = (best_iy as f32 + sub_dy).clamp(0.0, max_oy as f32);

        let ncc_clamped = (best_ncc as f32).clamp(-1.0, 1.0);
        let sad_clamped = (best_sad_norm as f32).clamp(0.0, 1.0);
        let confidence = (0.75 * ncc_clamped.max(0.0) + 0.25 * (1.0 - sad_clamped)).clamp(0.0, 1.0);

        let jump_dx = cand_x - pred_x;
        let jump_dy = cand_y - pred_y;
        let jump_dist = sqrt_f32(jump_dx * jump_dx + jump_dy * jump_dy);

        // Stage 4: Occlusion & drift fallback.
        let (final_x, final_y, status) = if confidence < self.config.occlusion_confidence_threshold {
            self.occluded_streak = self.occluded_streak.saturating_add(1);
            let damp = self.config.velocity_damping.clamp(0.0, 1.0);
            self.velocity = (self.velocity.0 * damp, self.velocity.1 * damp);
            let coast_x = (prev_x + self.velocity.0).clamp(0.0, max_ox as f32);
            let coast_y = (prev_y + self.velocity.1).clamp(0.0, max_oy as f32);
            (coast_x, coast_y, TrackStatus::Occluded)
        } else if jump_dist > self.config.drift_max_jump_px {
            self.occluded_streak = 0;
            let scale = self.config.drift_max_jump_px / jump_dist;
            let clamped_x = (pred_x + jump_dx * scale).clamp(0.0, max_ox as f32);
            let clamped_y = (pred_y + jump_dy * scale).clamp(0.0, max_oy as f32);
            self.velocity = (clamped_x - prev_x, clamped_y - prev_y);
            (clamped_x, clamped_y, TrackStatus::DriftFallback)
        } else {
            self.occluded_streak = 0;
            self.velocity = (cand_x - prev_x, cand_y - prev_y);
            // Optional gentle template adaptation on very high confidence locks.
            if self.config.template_adapt_rate > 0.0 && confidence > 0.90 {
                self.adapt_template(frame, cand_x, cand_y, self.config.template_adapt_rate);
            }
            (cand_x, cand_y, TrackStatus::Tracked)
        };

        self.current_box = TrackBox::new(
            final_x,
            final_y,
            self.current_box.width,
            self.current_box.height,
        );
        let (cx, cy) = self.current_box.center();
        let pt = TrackPoint {
            frame_index,
            x: cx,
            y: cy,
            vx: cx - prev_cx,
            vy: cy - prev_cy,
            confidence,
            ncc: ncc_clamped,
            sad_norm: sad_clamped,
            status,
        };
        self.history.push(pt);
        pt
    }

    /// Evaluates ZNCC and normalized SAD at integer top-left `(ox, oy)`.
    fn eval_patch(&self, frame: &LumaFrame<'_>, ox: usize, oy: usize) -> (f64, f64) {
        let tw = self.template_w;
        let th = self.template_h;
        let n = (tw * th) as f64;

        let mut sum_p = 0.0f64;
        let mut sad = 0.0f64;
        for y in 0..th {
            let row = (oy + y) * frame.stride + ox;
            let trow = y * tw;
            for x in 0..tw {
                let pv = frame.data[row + x] as f64;
                let tv = self.template[trow + x] as f64;
                sum_p += pv;
                let d = pv - tv;
                sad += if d < 0.0 { -d } else { d };
            }
        }
        let mean_p = sum_p / n;
        let sad_norm = (sad / (n * 255.0)).clamp(0.0, 1.0);

        let mut dot = 0.0f64;
        let mut norm_p_sq = 0.0f64;
        for y in 0..th {
            let row = (oy + y) * frame.stride + ox;
            let trow = y * tw;
            for x in 0..tw {
                let dp = frame.data[row + x] as f64 - mean_p;
                let dt = self.template[trow + x] as f64 - self.template_mean;
                dot += dp * dt;
                norm_p_sq += dp * dp;
            }
        }

        let norm_p = sqrt_f64(norm_p_sq);
        let denom = self.template_norm * norm_p;
        let ncc = if denom > 1e-6 {
            (dot / denom).clamp(-1.0, 1.0)
        } else if self.template_norm <= 1e-6 && norm_p <= 1e-6 {
            // Both patches are flat: score by intensity closeness.
            1.0 - sad_norm
        } else {
            0.0
        };

        (ncc, sad_norm)
    }

    fn adapt_template(&mut self, frame: &LumaFrame<'_>, ox: f32, oy: f32, rate: f32) {
        let alpha = rate.clamp(0.0, 0.25);
        let inv = 1.0 - alpha;
        let mut sum = 0.0f64;
        for y in 0..self.template_h {
            for x in 0..self.template_w {
                let idx = y * self.template_w + x;
                let sample = frame.sample_bilinear(ox + x as f32, oy + y as f32);
                let updated = inv * self.template[idx] + alpha * sample;
                self.template[idx] = updated;
                sum += updated as f64;
            }
        }
        let n = self.template.len() as f64;
        self.template_mean = sum / n;
        let mut norm_sq = 0.0f64;
        for &v in &self.template {
            let d = v as f64 - self.template_mean;
            norm_sq += d * d;
        }
        self.template_norm = sqrt_f64(norm_sq);
        let (cw, ch, ct) = downsample_template_2x(&self.template, self.template_w, self.template_h);
        self.coarse_w = cw;
        self.coarse_h = ch;
        self.coarse_template = ct;
    }
}

fn extract_template(
    frame: &LumaFrame<'_>,
    ox: f32,
    oy: f32,
    tw: usize,
    th: usize,
) -> (Vec<f32>, f64, f64) {
    let mut tpl = Vec::with_capacity(tw * th);
    let mut sum = 0.0f64;
    for y in 0..th {
        for x in 0..tw {
            let v = frame.sample_bilinear(ox + x as f32, oy + y as f32);
            tpl.push(v);
            sum += v as f64;
        }
    }
    let n = (tw * th) as f64;
    let mean = sum / n;
    let mut norm_sq = 0.0f64;
    for &v in &tpl {
        let d = v as f64 - mean;
        norm_sq += d * d;
    }
    (tpl, mean, sqrt_f64(norm_sq))
}

fn downsample_template_2x(tpl: &[f32], tw: usize, th: usize) -> (usize, usize, Vec<f32>) {
    let cw = (tw / 2).max(1);
    let ch = (th / 2).max(1);
    let mut out = vec![0.0f32; cw * ch];
    for y in 0..ch {
        let sy = (y * 2).min(th - 1);
        let sy1 = (sy + 1).min(th - 1);
        for x in 0..cw {
            let sx = (x * 2).min(tw - 1);
            let sx1 = (sx + 1).min(tw - 1);
            out[y * cw + x] = 0.25
                * (tpl[sy * tw + sx]
                    + tpl[sy * tw + sx1]
                    + tpl[sy1 * tw + sx]
                    + tpl[sy1 * tw + sx1]);
        }
    }
    (cw, ch, out)
}

#[allow(clippy::too_many_arguments)]
fn coarse_sad_search(
    coarse: &LumaFrame<'_>,
    ctpl: &[f32],
    cw: usize,
    ch: usize,
    pred_x: isize,
    pred_y: isize,
    radius: isize,
    max_x: isize,
    max_y: isize,
) -> (isize, isize) {
    let x_min = (pred_x - radius).max(0);
    let x_max = (pred_x + radius).min(max_x);
    let y_min = (pred_y - radius).max(0);
    let y_max = (pred_y + radius).min(max_y);

    let mut best_sad = f64::INFINITY;
    let mut best_x = pred_x.clamp(0, max_x);
    let mut best_y = pred_y.clamp(0, max_y);

    for iy in y_min..=y_max {
        for ix in x_min..=x_max {
            let mut sad = 0.0f64;
            for y in 0..ch {
                let row = (iy as usize + y) * coarse.stride + ix as usize;
                let trow = y * cw;
                for x in 0..cw {
                    let d = coarse.data[row + x] as f64 - ctpl[trow + x] as f64;
                    sad += if d < 0.0 { -d } else { d };
                }
            }
            if sad < best_sad {
                best_sad = sad;
                best_x = ix;
                best_y = iy;
            }
        }
    }
    (best_x, best_y)
}

/// Parabolic peak interpolation for a maximized score at `(-1, sl), (0, sc), (+1, sr)`.
#[inline]
pub fn parabolic_peak_offset(sl: f64, sc: f64, sr: f64) -> f32 {
    let denom = sl - 2.0 * sc + sr;
    if denom >= -1e-9 {
        return 0.0;
    }
    let delta = 0.5 * (sl - sr) / denom;
    (delta as f32).clamp(-0.5, 0.5)
}

// ---------------------------------------------------------------------------
// Path smoothing, pinning, and 2D camera stabilization
// ---------------------------------------------------------------------------

/// Path smoothing strategy for tracked coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SmoothingMode {
    /// Centered moving-average window (clamped to an odd window `>= 1`).
    MovingAverage { window: usize },
    /// Constant-velocity 2D Kalman filter with configurable process and measurement noise.
    Kalman2D {
        process_noise: f32,
        measurement_noise: f32,
    },
}

/// Smooths a sequence of [`TrackPoint`]s using moving-average or 2D Kalman filtering.
pub fn smooth_track_path(points: &[TrackPoint], mode: SmoothingMode) -> Vec<TrackPoint> {
    if points.is_empty() {
        return Vec::new();
    }
    match mode {
        SmoothingMode::MovingAverage { window } => smooth_moving_average(points, window),
        SmoothingMode::Kalman2D {
            process_noise,
            measurement_noise,
        } => smooth_kalman_2d(points, process_noise, measurement_noise),
    }
}

fn smooth_moving_average(points: &[TrackPoint], window: usize) -> Vec<TrackPoint> {
    let w = window.max(1);
    let half = w / 2;
    let n = points.len();
    let mut out = Vec::with_capacity(n);

    for i in 0..n {
        let start = i.saturating_sub(half);
        let end = (i + half + 1).min(n);
        let mut wx_sum = 0.0f64;
        let mut wy_sum = 0.0f64;
        let mut w_total = 0.0f64;
        for pt in &points[start..end] {
            let weight = if pt.status == TrackStatus::Occluded {
                0.25
            } else {
                pt.confidence.max(0.1) as f64
            };
            wx_sum += pt.x as f64 * weight;
            wy_sum += pt.y as f64 * weight;
            w_total += weight;
        }
        let sx = (wx_sum / w_total) as f32;
        let sy = (wy_sum / w_total) as f32;
        let (vx, vy) = if let Some(prev) = out.last() {
            let prev: &TrackPoint = prev;
            (sx - prev.x, sy - prev.y)
        } else {
            (0.0, 0.0)
        };
        let mut pt = points[i];
        pt.x = sx;
        pt.y = sy;
        pt.vx = vx;
        pt.vy = vy;
        out.push(pt);
    }
    out
}

/// 1D constant-velocity Kalman filter state `[pos, vel]` with 2×2 covariance.
struct Kalman1D {
    pos: f64,
    vel: f64,
    p00: f64,
    p01: f64,
    p10: f64,
    p11: f64,
}

impl Kalman1D {
    fn new(initial_pos: f64) -> Self {
        Self {
            pos: initial_pos,
            vel: 0.0,
            p00: 1.0,
            p01: 0.0,
            p10: 0.0,
            p11: 1.0,
        }
    }

    fn step(&mut self, measurement: f64, q: f64, r: f64) -> (f64, f64) {
        // Predict: x = F x, P = F P F^T + Q  with F = [[1, 1], [0, 1]]
        self.pos += self.vel;
        let p00 = self.p00 + self.p10 + self.p01 + self.p11 + q;
        let p01 = self.p01 + self.p11;
        let p10 = self.p10 + self.p11;
        let p11 = self.p11 + q;

        // Update: H = [1, 0]
        let s = p00 + r;
        let k0 = p00 / s;
        let k1 = p10 / s;
        let innov = measurement - self.pos;

        self.pos += k0 * innov;
        self.vel += k1 * innov;

        self.p00 = (1.0 - k0) * p00;
        self.p01 = (1.0 - k0) * p01;
        self.p10 = p10 - k1 * p00;
        self.p11 = p11 - k1 * p01;

        (self.pos, self.vel)
    }
}

fn smooth_kalman_2d(
    points: &[TrackPoint],
    process_noise: f32,
    measurement_noise: f32,
) -> Vec<TrackPoint> {
    let q = (process_noise.max(1e-5)) as f64;
    let r_base = (measurement_noise.max(1e-5)) as f64;

    let mut kx = Kalman1D::new(points[0].x as f64);
    let mut ky = Kalman1D::new(points[0].y as f64);
    let mut out = Vec::with_capacity(points.len());

    for (idx, pt) in points.iter().enumerate() {
        let mut next = *pt;
        if idx == 0 {
            next.vx = 0.0;
            next.vy = 0.0;
            out.push(next);
            continue;
        }
        // Inflate measurement noise on occluded/low-confidence frames so Kalman trusts prediction.
        let r = if pt.status == TrackStatus::Occluded {
            r_base * 16.0
        } else {
            r_base / (pt.confidence.max(0.2) as f64)
        };
        let (sx, vx) = kx.step(pt.x as f64, q, r);
        let (sy, vy) = ky.step(pt.y as f64, q, r);
        next.x = sx as f32;
        next.y = sy as f32;
        next.vx = vx as f32;
        next.vy = vy as f32;
        out.push(next);
    }
    out
}

/// Per-frame 2D camera stabilization offset `(dx, dy)` in pixels.
///
/// Applying `(dx, dy)` to the video layer cancels high-frequency camera shake while
/// preserving intentional smooth camera pans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StabilizationOffset {
    pub frame_index: u64,
    pub dx: f32,
    pub dy: f32,
    pub confidence: f32,
}

/// Computes per-frame 2D camera stabilization offsets from a raw track path.
pub fn compute_stabilization_offsets(
    raw_track: &[TrackPoint],
    smooth_mode: SmoothingMode,
    max_compensation_px: f32,
) -> Vec<StabilizationOffset> {
    if raw_track.is_empty() {
        return Vec::new();
    }
    let smoothed = smooth_track_path(raw_track, smooth_mode);
    let limit = abs_f32(max_compensation_px);
    raw_track
        .iter()
        .zip(smoothed.iter())
        .map(|(raw, smooth)| StabilizationOffset {
            frame_index: raw.frame_index,
            dx: (smooth.x - raw.x).clamp(-limit, limit),
            dy: (smooth.y - raw.y).clamp(-limit, limit),
            confidence: raw.confidence,
        })
        .collect()
}

/// Configuration for pinning a callout or censor/blur box to a tracked path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinAttachment {
    /// Horizontal offset from tracked center in pixels.
    pub offset_x: f32,
    /// Vertical offset from tracked center in pixels.
    pub offset_y: f32,
    /// Width of the pinned callout or censor box.
    pub width: f32,
    /// Height of the pinned callout or censor box.
    pub height: f32,
}

impl PinAttachment {
    /// Generates per-frame pinned [`TrackBox`] positions from a (possibly smoothed) track path,
    /// clamped inside `[0, frame_w] × [0, frame_h]`.
    pub fn resolve_boxes(
        self,
        track: &[TrackPoint],
        frame_w: usize,
        frame_h: usize,
    ) -> Vec<TrackBox> {
        track
            .iter()
            .map(|pt| {
                TrackBox::from_center(
                    pt.x + self.offset_x,
                    pt.y + self.offset_y,
                    self.width,
                    self.height,
                )
                .clamp_to_bounds(frame_w, frame_h)
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders a band-limited asymmetric synthetic target (3 smooth lobes at distinct
    /// offsets) centered at floating-point `(cx, cy)` onto a `w × h` luma frame.
    fn render_synthetic_frame(w: usize, h: usize, cx: f32, cy: f32) -> Vec<u8> {
        let mut buf = vec![24u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                // Three smooth asymmetric lobes well within Nyquist for clean sub-pixel gradients.
                let l1 = 140.0 / (1.0 + (dx * dx + dy * dy) / 20.0);
                let l2 = 95.0 / (1.0 + ((dx - 5.5) * (dx - 5.5) + (dy + 4.0) * (dy + 4.0)) / 12.0);
                let l3 = -55.0 / (1.0 + ((dx + 5.0) * (dx + 5.0) + (dy - 4.5) * (dy - 4.5)) / 14.0);
                let val = (40.0 + l1 + l2 + l3).clamp(0.0, 255.0);
                buf[y * w + x] = round_f32(val) as u8;
            }
        }
        buf
    }

    #[test]
    fn translating_patch_tracks_with_subpixel_accuracy_under_half_pixel() {
        let w = 128;
        let h = 128;
        let start_cx = 40.0f32;
        let start_cy = 44.0f32;
        let box_w = 24.0f32;
        let box_h = 24.0f32;

        let f0_data = render_synthetic_frame(w, h, start_cx, start_cy);
        let f0 = LumaFrame::new(w, h, &f0_data).unwrap();
        let roi = TrackBox::from_center(start_cx, start_cy, box_w, box_h);

        let mut tracker = PlanarTracker::init(&f0, roi, 0, TrackerConfig::default()).unwrap();

        let step_x = 1.35f32;
        let step_y = -0.65f32;
        let mut max_err = 0.0f32;

        for frame_idx in 1..=12u64 {
            let gt_cx = start_cx + step_x * frame_idx as f32;
            let gt_cy = start_cy + step_y * frame_idx as f32;
            let data = render_synthetic_frame(w, h, gt_cx, gt_cy);
            let frame = LumaFrame::new(w, h, &data).unwrap();
            let pt = tracker.track_frame(&frame, frame_idx);

            let err = sqrt_f32((pt.x - gt_cx) * (pt.x - gt_cx) + (pt.y - gt_cy) * (pt.y - gt_cy));
            if err > max_err {
                max_err = err;
            }
            assert_eq!(pt.status, TrackStatus::Tracked);
            assert!(pt.confidence > 0.85, "frame {frame_idx} confidence={}", pt.confidence);
            assert!(
                err < 0.5,
                "frame {frame_idx} sub-pixel error {err} >= 0.5 (got ({}, {}), expected ({gt_cx}, {gt_cy}))",
                pt.x,
                pt.y
            );
        }
        assert!(max_err < 0.5, "max sub-pixel error was {max_err}");
    }

    #[test]
    fn occlusion_drops_confidence_triggers_fallback_and_reacquires() {
        let w = 128;
        let h = 128;
        let start_cx = 48.0f32;
        let start_cy = 48.0f32;
        let f0_data = render_synthetic_frame(w, h, start_cx, start_cy);
        let f0 = LumaFrame::new(w, h, &f0_data).unwrap();
        let roi = TrackBox::from_center(start_cx, start_cy, 24.0, 24.0);

        let mut tracker = PlanarTracker::init(&f0, roi, 0, TrackerConfig::default()).unwrap();

        // Track cleanly for 3 frames moving +2 px/frame in X.
        for i in 1..=3u64 {
            let data = render_synthetic_frame(w, h, start_cx + 2.0 * i as f32, start_cy);
            let frame = LumaFrame::new(w, h, &data).unwrap();
            let pt = tracker.track_frame(&frame, i);
            assert_eq!(pt.status, TrackStatus::Tracked);
            assert!(pt.confidence > 0.85);
        }

        // Frame 4: completely occluded by a flat dark bar covering the search area.
        let occluded_data = vec![10u8; w * h];
        let occ_frame = LumaFrame::new(w, h, &occluded_data).unwrap();
        let occ_pt = tracker.track_frame(&occ_frame, 4);
        assert_eq!(occ_pt.status, TrackStatus::Occluded);
        assert!(
            occ_pt.confidence < tracker.config().occlusion_confidence_threshold,
            "expected confidence drop on occlusion, got {}",
            occ_pt.confidence
        );
        assert_eq!(tracker.occluded_streak(), 1);
        // Velocity-damped coasting should advance smoothly in +X instead of jumping randomly.
        assert!(occ_pt.x > start_cx + 6.0 && occ_pt.x < start_cx + 9.0);

        // Frame 5: target reappears at expected position; tracker re-acquires cleanly.
        let re_data = render_synthetic_frame(w, h, start_cx + 10.0, start_cy);
        let re_frame = LumaFrame::new(w, h, &re_data).unwrap();
        let re_pt = tracker.track_frame(&re_frame, 5);
        assert_eq!(re_pt.status, TrackStatus::Tracked);
        assert!(re_pt.confidence > 0.85);
        assert_eq!(tracker.occluded_streak(), 0);
        assert!(abs_f32(re_pt.x - (start_cx + 10.0)) < 0.5);
    }

    #[test]
    fn stabilization_offsets_cancel_high_frequency_jitter_and_preserve_pan() {
        // Synthetic camera track: smooth +1.0 px/frame pan + alternating ±6 px jitter.
        let mut raw = Vec::new();
        for i in 0..24u64 {
            let jitter_x = if i % 2 == 0 { 6.0 } else { -6.0 };
            let jitter_y = if i % 2 == 0 { -4.0 } else { 4.0 };
            raw.push(TrackPoint {
                frame_index: i,
                x: 100.0 + i as f32 + jitter_x,
                y: 80.0 + jitter_y,
                vx: 0.0,
                vy: 0.0,
                confidence: 0.95,
                ncc: 0.95,
                sad_norm: 0.02,
                status: TrackStatus::Tracked,
            });
        }

        let offsets_ma =
            compute_stabilization_offsets(&raw, SmoothingMode::MovingAverage { window: 5 }, 20.0);
        let offsets_kf = compute_stabilization_offsets(
            &raw,
            SmoothingMode::Kalman2D {
                process_noise: 0.05,
                measurement_noise: 4.0,
            },
            20.0,
        );
        assert_eq!(offsets_ma.len(), raw.len());
        assert_eq!(offsets_kf.len(), raw.len());

        // Compute frame-to-frame jitter energy before vs after applying stabilization offsets.
        let mut raw_jitter = 0.0f32;
        let mut stab_ma_jitter = 0.0f32;
        let mut stab_kf_jitter = 0.0f32;
        for i in 4..20 {
            let raw_dx = (raw[i].x - raw[i - 1].x) - 1.0; // subtract true pan rate
            let ma_x0 = raw[i - 1].x + offsets_ma[i - 1].dx;
            let ma_x1 = raw[i].x + offsets_ma[i].dx;
            let ma_dx = (ma_x1 - ma_x0) - 1.0;

            let kf_x0 = raw[i - 1].x + offsets_kf[i - 1].dx;
            let kf_x1 = raw[i].x + offsets_kf[i].dx;
            let kf_dx = (kf_x1 - kf_x0) - 1.0;

            raw_jitter += abs_f32(raw_dx);
            stab_ma_jitter += abs_f32(ma_dx);
            stab_kf_jitter += abs_f32(kf_dx);
        }

        assert!(
            stab_ma_jitter < raw_jitter * 0.25,
            "moving average stabilization did not reduce jitter enough: {stab_ma_jitter} vs {raw_jitter}"
        );
        assert!(
            stab_kf_jitter < raw_jitter * 0.45,
            "Kalman stabilization did not reduce jitter enough: {stab_kf_jitter} vs {raw_jitter}"
        );

        // Verify pinned blur/callout boxes stay clamped inside frame dimensions.
        let pin = PinAttachment {
            offset_x: 10.0,
            offset_y: -12.0,
            width: 40.0,
            height: 20.0,
        };
        let boxes = pin.resolve_boxes(&raw, 160, 120);
        assert_eq!(boxes.len(), raw.len());
        for b in boxes {
            assert!(b.x >= 0.0 && b.x + b.width <= 160.0);
            assert!(b.y >= 0.0 && b.y + b.height <= 120.0);
        }
    }

    #[test]
    fn rgba8_to_luma_and_invalid_inputs_behave_deterministically() {
        let rgba = [255u8, 255, 255, 255, 0, 0, 0, 255];
        let luma = rgba8_to_luma(&rgba, 2, 1).unwrap();
        assert_eq!(luma, vec![255, 0]);

        let frame = LumaFrame::new(2, 1, &luma).unwrap();
        assert_eq!(
            PlanarTracker::init(&frame, TrackBox::new(0.0, 0.0, 2.0, 1.0), 0, TrackerConfig::default())
                .unwrap_err(),
            TrackError::InvalidBox
        );
    }

    #[test]
    fn drift_fallback_clamps_large_jump_and_parabolic_peak_is_exact() {
        // Exact parabola f(x) = -(x - 0.3)^2 + 1.0 -> f(-1)=-0.69, f(0)=0.91, f(1)=0.51
        let offset = parabolic_peak_offset(-0.69, 0.91, 0.51);
        assert!(abs_f32(offset - 0.3) < 1e-4, "expected 0.3, got {offset}");

        let w = 128;
        let h = 128;
        let f0_data = render_synthetic_frame(w, h, 40.0, 40.0);
        let f0 = LumaFrame::new(w, h, &f0_data).unwrap();
        let cfg = TrackerConfig {
            search_radius: 24,
            drift_max_jump_px: 5.0,
            ..TrackerConfig::default()
        };
        let mut tracker =
            PlanarTracker::init(&f0, TrackBox::from_center(40.0, 40.0, 24.0, 24.0), 0, cfg)
                .unwrap();

        // Sudden 14 px teleport exceeds drift_max_jump_px (5.0 px).
        let f1_data = render_synthetic_frame(w, h, 54.0, 40.0);
        let f1 = LumaFrame::new(w, h, &f1_data).unwrap();
        let pt = tracker.track_frame(&f1, 1);
        assert_eq!(pt.status, TrackStatus::DriftFallback);
        assert!(abs_f32(pt.x - 45.0) < 0.25, "expected clamped x ~45.0, got {}", pt.x);
    }
}
