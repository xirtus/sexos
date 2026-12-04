// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust Speed-Ramp & Optical-Flow Frame-Interpolation Retimer for Splicy.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`SpeedRampCurve`]: variable speed curves clamped to `0.25×..=4.0×` with exact
//!   analytical piecewise-linear and smoothstep integration guaranteeing strict
//!   monotonicity of source time (`source_time(t2) > source_time(t1)` for `t2 > t1`).
//! - [`OpticalFlowRetimer`]: block-matching dense motion-vector field estimation with
//!   parabolic sub-pixel refinement, bidirectional motion-compensated frame warping
//!   ([`OpticalFlowRetimer::interpolate_frame`]), and automatic hard scene-cut detection
//!   that falls back to the nearest source frame to prevent ghosting across cuts.

use alloc::vec;
use alloc::vec::Vec;

/// Minimum supported retiming playback speed (`0.25×` slow-motion).
pub const MIN_SPEED: f64 = 0.25;
/// Maximum supported retiming playback speed (`4.0×` fast-motion).
pub const MAX_SPEED: f64 = 4.0;

/// Default macroblock side length (in pixels) for motion estimation.
pub const DEFAULT_BLOCK_SIZE: usize = 8;
/// Default integer search radius (in pixels) around each block.
pub const DEFAULT_SEARCH_RADIUS: usize = 12;
/// Default combined scene-cut score threshold (`0.0..=1.0`).
pub const DEFAULT_SCENE_CUT_THRESHOLD: f32 = 0.45;

/// Number of luma histogram bins used by the scene-cut detector.
const HIST_BINS: usize = 32;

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
fn floor_f64(x: f64) -> f64 {
    let i = x as i64 as f64;
    if x < i { i - 1.0 } else { i }
}

#[inline]
fn round_u8(x: f32) -> u8 {
    if !x.is_finite() || x <= 0.0 {
        0
    } else if x >= 255.0 {
        255
    } else {
        (x + 0.5) as u8
    }
}

#[inline]
fn clamp_speed(speed: f64) -> f64 {
    if !speed.is_finite() {
        1.0
    } else if speed < MIN_SPEED {
        MIN_SPEED
    } else if speed > MAX_SPEED {
        MAX_SPEED
    } else {
        speed
    }
}

#[inline]
fn parabolic_min_offset(left: f32, center: f32, right: f32) -> f32 {
    let denom = 2.0 * (left - 2.0 * center + right);
    if abs_f32(denom) < 1e-6 {
        return 0.0;
    }
    let delta = (left - right) / denom;
    delta.clamp(-0.5, 0.5)
}

// ---------------------------------------------------------------------------
// Error & Frame types
// ---------------------------------------------------------------------------

/// Errors returned by [`OpticalFlowRetimer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetimeError {
    /// Frame dimensions are zero, channel count is unsupported, or buffer length mismatches.
    InvalidFrame,
    /// `frame_a` and `frame_b` do not share identical dimensions and channel counts.
    DimensionMismatch,
    /// Interpolation factor `alpha` is NaN or infinite.
    InvalidAlpha,
    /// Input frame sequence or frame-rate parameters are invalid.
    InvalidSequence,
}

/// Owned video frame buffer (1 = luma, 3 = RGB8, 4 = RGBA8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameBuffer {
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub data: Vec<u8>,
}

impl FrameBuffer {
    /// Constructs a validated frame buffer.
    pub fn new(
        width: usize,
        height: usize,
        channels: usize,
        data: Vec<u8>,
    ) -> Result<Self, RetimeError> {
        if width == 0 || height == 0 || !matches!(channels, 1 | 3 | 4) {
            return Err(RetimeError::InvalidFrame);
        }
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(channels))
            .ok_or(RetimeError::InvalidFrame)?;
        if data.len() != expected {
            return Err(RetimeError::InvalidFrame);
        }
        Ok(Self {
            width,
            height,
            channels,
            data,
        })
    }

    /// Convenience constructor for a single-channel 8-bit luma frame.
    pub fn new_luma(width: usize, height: usize, data: Vec<u8>) -> Result<Self, RetimeError> {
        Self::new(width, height, 1, data)
    }

    /// Convenience constructor for a 4-channel RGBA8 frame.
    pub fn new_rgba(width: usize, height: usize, data: Vec<u8>) -> Result<Self, RetimeError> {
        Self::new(width, height, 4, data)
    }

    /// Converts the frame to a tightly packed 8-bit luma plane using BT.709 integer weights.
    pub fn to_luma(&self) -> Vec<u8> {
        let pixels = self.width * self.height;
        if self.channels == 1 {
            return self.data.clone();
        }
        let mut luma = Vec::with_capacity(pixels);
        let ch = self.channels;
        for px in self.data.chunks_exact(ch) {
            // BT.709 luma approximation: (54*R + 183*G + 19*B + 128) >> 8
            let y = (54u32 * px[0] as u32 + 183u32 * px[1] as u32 + 19u32 * px[2] as u32 + 128)
                >> 8;
            luma.push(y as u8);
        }
        luma
    }

    /// Bilinearly samples all channels at floating-point pixel coordinates `(x, y)` with
    /// edge clamping.
    #[inline]
    pub fn sample_bilinear(&self, x: f32, y: f32, out: &mut [f32; 4]) {
        let max_x = (self.width - 1) as f32;
        let max_y = (self.height - 1) as f32;
        let cx = x.clamp(0.0, max_x);
        let cy = y.clamp(0.0, max_y);

        let x0 = floor_f32(cx) as usize;
        let y0 = floor_f32(cy) as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);

        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;
        let w00 = (1.0 - fx) * (1.0 - fy);
        let w10 = fx * (1.0 - fy);
        let w01 = (1.0 - fx) * fy;
        let w11 = fx * fy;

        let ch = self.channels;
        let i00 = (y0 * self.width + x0) * ch;
        let i10 = (y0 * self.width + x1) * ch;
        let i01 = (y1 * self.width + x0) * ch;
        let i11 = (y1 * self.width + x1) * ch;

        for c in 0..ch {
            out[c] = w00 * self.data[i00 + c] as f32
                + w10 * self.data[i10 + c] as f32
                + w01 * self.data[i01 + c] as f32
                + w11 * self.data[i11 + c] as f32;
        }
    }
}

#[inline]
fn sample_luma_bilinear(luma: &[u8], width: usize, height: usize, x: f32, y: f32) -> f32 {
    let max_x = (width - 1) as f32;
    let max_y = (height - 1) as f32;
    let cx = x.clamp(0.0, max_x);
    let cy = y.clamp(0.0, max_y);

    let x0 = floor_f32(cx) as usize;
    let y0 = floor_f32(cy) as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);

    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;

    let p00 = luma[y0 * width + x0] as f32;
    let p10 = luma[y0 * width + x1] as f32;
    let p01 = luma[y1 * width + x0] as f32;
    let p11 = luma[y1 * width + x1] as f32;

    let top = p00 + fx * (p10 - p00);
    let bot = p01 + fx * (p11 - p01);
    top + fy * (bot - top)
}

// ---------------------------------------------------------------------------
// Variable Speed-Ramp Curve
// ---------------------------------------------------------------------------

/// Interpolation profile between adjacent [`SpeedKeyframe`] points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpeedRampEasing {
    /// Piecewise-linear speed ramp between keyframes.
    #[default]
    Linear,
    /// Smooth C¹ Hermite (`3u² - 2u³`) speed ramp between keyframes.
    Smoothstep,
}

/// Control point on a [`SpeedRampCurve`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeedKeyframe {
    /// Output timeline timestamp in seconds (`>= 0.0`).
    pub timeline_s: f64,
    /// Instantaneous playback speed multiplier clamped to `0.25..=4.0`.
    pub speed: f64,
}

impl SpeedKeyframe {
    /// Creates a new keyframe with sanitized non-negative timestamp and clamped speed.
    pub fn new(timeline_s: f64, speed: f64) -> Self {
        let t = if timeline_s.is_finite() && timeline_s > 0.0 {
            timeline_s
        } else {
            0.0
        };
        Self {
            timeline_s: t,
            speed: clamp_speed(speed),
        }
    }
}

/// Result of sampling a [`SpeedRampCurve`] at a timeline timestamp for a given source FPS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetimeSample {
    /// Integrated source timestamp in seconds.
    pub source_time_s: f64,
    /// Instantaneous speed multiplier at the sampled timeline timestamp.
    pub speed: f64,
    /// Lower bounding source frame index.
    pub frame_a: usize,
    /// Upper bounding source frame index.
    pub frame_b: usize,
    /// Fractional blend weight in `[0.0, 1.0]` between `frame_a` and `frame_b`.
    pub alpha: f32,
}

/// Variable speed-ramp curve (`0.25×..=4.0×`) with exact analytical monotonic
/// source-time integration.
///
/// Because `speed(t) >= 0.25 > 0` for all `t >= 0`, the integral
/// `S(t) = ∫_0^t speed(u) du` is strictly monotonically increasing and invertible.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeedRampCurve {
    keyframes: Vec<SpeedKeyframe>,
    easing: SpeedRampEasing,
    /// Precomputed cumulative source time at each keyframe for fast `O(log N)` evaluation.
    cumulative_source_s: Vec<f64>,
}

impl SpeedRampCurve {
    /// Creates a constant-speed curve clamped to `0.25..=4.0`.
    pub fn constant(speed: f64) -> Self {
        Self::new(vec![SpeedKeyframe::new(0.0, speed)], SpeedRampEasing::Linear)
    }

    /// Creates a speed-ramp curve from arbitrary keyframes.
    ///
    /// Keyframes are sorted by `timeline_s`, clamped to `[0.25, 4.0]`, and deduplicated
    /// on identical timestamps (keeping the latest value). An empty list defaults to `1.0×`.
    pub fn new(mut keyframes: Vec<SpeedKeyframe>, easing: SpeedRampEasing) -> Self {
        if keyframes.is_empty() {
            keyframes.push(SpeedKeyframe::new(0.0, 1.0));
        } else {
            for kf in &mut keyframes {
                kf.timeline_s = if kf.timeline_s.is_finite() && kf.timeline_s > 0.0 {
                    kf.timeline_s
                } else {
                    0.0
                };
                kf.speed = clamp_speed(kf.speed);
            }
            keyframes.sort_by(|a, b| a.timeline_s.total_cmp(&b.timeline_s));
            // Deduplicate identical timeline timestamps, keeping the last keyframe.
            let mut deduped: Vec<SpeedKeyframe> = Vec::with_capacity(keyframes.len());
            for kf in keyframes {
                if let Some(last) = deduped.last_mut() {
                    if (last.timeline_s - kf.timeline_s).abs() <= 1e-12 {
                        *last = kf;
                        continue;
                    }
                }
                deduped.push(kf);
            }
            keyframes = deduped;
        }

        let mut cumulative = Vec::with_capacity(keyframes.len());
        let first_t = keyframes[0].timeline_s;
        // Before the first keyframe, speed holds constant at `keyframes[0].speed`.
        let mut acc = first_t * keyframes[0].speed;
        cumulative.push(acc);
        for i in 0..keyframes.len().saturating_sub(1) {
            let a = keyframes[i];
            let b = keyframes[i + 1];
            let dt = b.timeline_s - a.timeline_s;
            acc += Self::segment_integral(a.speed, b.speed, dt, 1.0, easing);
            cumulative.push(acc);
        }

        Self {
            keyframes,
            easing,
            cumulative_source_s: cumulative,
        }
    }

    /// Returns the sanitized keyframes defining this curve.
    pub fn keyframes(&self) -> &[SpeedKeyframe] {
        &self.keyframes
    }

    /// Returns the easing mode used between keyframes.
    pub fn easing(&self) -> SpeedRampEasing {
        self.easing
    }

    /// Exact analytical integral of `speed(u)` over `[0, u * dt]` for `u in [0, 1]`.
    #[inline]
    fn segment_integral(v0: f64, v1: f64, dt: f64, u: f64, easing: SpeedRampEasing) -> f64 {
        let u = u.clamp(0.0, 1.0);
        match easing {
            SpeedRampEasing::Linear => {
                // ∫_0^u (v0 + (v1 - v0) * x) dx = v0 * u + 0.5 * (v1 - v0) * u^2
                dt * (v0 * u + 0.5 * (v1 - v0) * u * u)
            }
            SpeedRampEasing::Smoothstep => {
                // ∫_0^u (v0 + (v1 - v0) * (3x^2 - 2x^3)) dx = v0 * u + (v1 - v0) * (u^3 - 0.5*u^4)
                let u2 = u * u;
                let u3 = u2 * u;
                let u4 = u2 * u2;
                dt * (v0 * u + (v1 - v0) * (u3 - 0.5 * u4))
            }
        }
    }

    /// Evaluates the instantaneous playback speed multiplier at `timeline_s`.
    pub fn speed_at(&self, timeline_s: f64) -> f64 {
        let t = if timeline_s.is_finite() && timeline_s > 0.0 {
            timeline_s
        } else {
            0.0
        };
        let first = self.keyframes[0];
        if t <= first.timeline_s {
            return first.speed;
        }
        let last = self.keyframes[self.keyframes.len() - 1];
        if t >= last.timeline_s {
            return last.speed;
        }
        let idx = self.keyframes.partition_point(|k| k.timeline_s <= t) - 1;
        let a = self.keyframes[idx];
        let b = self.keyframes[idx + 1];
        let u = ((t - a.timeline_s) / (b.timeline_s - a.timeline_s)).clamp(0.0, 1.0);
        let s = match self.easing {
            SpeedRampEasing::Linear => u,
            SpeedRampEasing::Smoothstep => u * u * (3.0 - 2.0 * u),
        };
        clamp_speed(a.speed + (b.speed - a.speed) * s)
    }

    /// Computes the monotonically integrated source timestamp (in seconds) at `timeline_s`.
    pub fn source_time_at(&self, timeline_s: f64) -> f64 {
        if !timeline_s.is_finite() || timeline_s <= 0.0 {
            return 0.0;
        }
        let first = self.keyframes[0];
        if timeline_s <= first.timeline_s {
            return timeline_s * first.speed;
        }
        let last_idx = self.keyframes.len() - 1;
        let last = self.keyframes[last_idx];
        if timeline_s >= last.timeline_s {
            return self.cumulative_source_s[last_idx] + (timeline_s - last.timeline_s) * last.speed;
        }
        let idx = self.keyframes.partition_point(|k| k.timeline_s <= timeline_s) - 1;
        let a = self.keyframes[idx];
        let b = self.keyframes[idx + 1];
        let dt = b.timeline_s - a.timeline_s;
        let u = (timeline_s - a.timeline_s) / dt;
        self.cumulative_source_s[idx] + Self::segment_integral(a.speed, b.speed, dt, u, self.easing)
    }

    /// Inverts [`Self::source_time_at`] via binary search to find the timeline time (in seconds)
    /// that maps to `source_s`.
    pub fn timeline_time_for_source(&self, source_s: f64) -> f64 {
        if !source_s.is_finite() || source_s <= 0.0 {
            return 0.0;
        }
        let mut lo = 0.0_f64;
        // Because speed >= MIN_SPEED, source_time_at(source_s / MIN_SPEED) >= source_s.
        let mut hi = (source_s / MIN_SPEED).max(1.0);
        while self.source_time_at(hi) < source_s {
            hi *= 2.0;
        }
        for _ in 0..64 {
            let mid = 0.5 * (lo + hi);
            if self.source_time_at(mid) < source_s {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }

    /// Maps `timeline_s` to bounding source frame indices `(frame_a, frame_b)` and fractional
    /// interpolation weight `alpha` in `[0.0, 1.0]`.
    pub fn sample_frame(
        &self,
        timeline_s: f64,
        source_fps: f64,
        total_source_frames: usize,
    ) -> RetimeSample {
        let speed = self.speed_at(timeline_s);
        let source_time_s = self.source_time_at(timeline_s);
        if total_source_frames <= 1 || !source_fps.is_finite() || source_fps <= 0.0 {
            return RetimeSample {
                source_time_s,
                speed,
                frame_a: 0,
                frame_b: 0,
                alpha: 0.0,
            };
        }
        let max_idx = total_source_frames - 1;
        let pos = (source_time_s * source_fps).clamp(0.0, max_idx as f64);
        let base = floor_f64(pos) as usize;
        let frame_a = base.min(max_idx);
        let frame_b = (frame_a + 1).min(max_idx);
        let alpha = if frame_a == frame_b {
            0.0
        } else {
            (pos - frame_a as f64).clamp(0.0, 1.0) as f32
        };
        RetimeSample {
            source_time_s,
            speed,
            frame_a,
            frame_b,
            alpha,
        }
    }
}

// ---------------------------------------------------------------------------
// Motion Vectors, Scene-Cut Analysis, and Optical-Flow Retimer
// ---------------------------------------------------------------------------

/// 2D displacement vector in pixels (`frame_a -> frame_b`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotionVector {
    pub dx: f32,
    pub dy: f32,
}

/// Block-grid motion-vector field with bilinear dense per-pixel sampling.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionField {
    pub width: usize,
    pub height: usize,
    pub block_size: usize,
    pub cols: usize,
    pub rows: usize,
    pub vectors: Vec<MotionVector>,
}

impl MotionField {
    /// Returns the motion vector for macroblock `(bx, by)`.
    #[inline]
    pub fn vector_at_block(&self, bx: usize, by: usize) -> MotionVector {
        let cx = bx.min(self.cols - 1);
        let cy = by.min(self.rows - 1);
        self.vectors[cy * self.cols + cx]
    }

    /// Bilinearly samples a dense motion vector at pixel coordinates `(x, y)`.
    #[inline]
    pub fn sample_dense(&self, x: f32, y: f32) -> MotionVector {
        let bs = self.block_size as f32;
        let gx = (x / bs - 0.5).clamp(0.0, (self.cols - 1) as f32);
        let gy = (y / bs - 0.5).clamp(0.0, (self.rows - 1) as f32);

        let x0 = floor_f32(gx) as usize;
        let y0 = floor_f32(gy) as usize;
        let x1 = (x0 + 1).min(self.cols - 1);
        let y1 = (y0 + 1).min(self.rows - 1);

        let fx = gx - x0 as f32;
        let fy = gy - y0 as f32;

        let v00 = self.vectors[y0 * self.cols + x0];
        let v10 = self.vectors[y0 * self.cols + x1];
        let v01 = self.vectors[y1 * self.cols + x0];
        let v11 = self.vectors[y1 * self.cols + x1];

        let dx_top = v00.dx + fx * (v10.dx - v00.dx);
        let dx_bot = v01.dx + fx * (v11.dx - v01.dx);
        let dy_top = v00.dy + fx * (v10.dy - v00.dy);
        let dy_bot = v01.dy + fx * (v11.dy - v01.dy);

        MotionVector {
            dx: dx_top + fy * (dx_bot - dx_top),
            dy: dy_top + fy * (dy_bot - dy_top),
        }
    }
}

/// Diagnostic metrics from the automatic scene-cut detector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCutAnalysis {
    /// `true` when the transition between `frame_a` and `frame_b` is a hard cut.
    pub is_cut: bool,
    /// Mean absolute luma difference normalized to `[0.0, 1.0]`.
    pub mad_norm: f32,
    /// Normalized L1 distance (`0.5 * Σ |h_a - h_b|`) between 32-bin luma histograms.
    pub hist_l1: f32,
    /// Combined scene-cut score (`0.55 * hist_l1 + 0.45 * mad_norm`).
    pub score: f32,
}

/// Detailed output of [`OpticalFlowRetimer::interpolate_frame_detailed`].
#[derive(Clone, Debug, PartialEq)]
pub struct InterpolatedFrame {
    pub frame: FrameBuffer,
    pub scene_cut_detected: bool,
    pub used_fallback: bool,
    pub scene_cut: SceneCutAnalysis,
}

/// Configuration parameters for [`OpticalFlowRetimer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpticalFlowConfig {
    /// Block side length in pixels (clamped to `>= 2`).
    pub block_size: usize,
    /// Search radius in pixels for integer block matching (clamped to `>= 1`).
    pub search_radius: usize,
    /// Scene-cut score threshold in `[0.0, 1.0]` above which interpolation falls back to
    /// nearest frame.
    pub scene_cut_threshold: f32,
    /// Whether to apply a 3×3 median filter to the block motion field.
    pub spatial_smooth: bool,
}

impl Default for OpticalFlowConfig {
    fn default() -> Self {
        Self {
            block_size: DEFAULT_BLOCK_SIZE,
            search_radius: DEFAULT_SEARCH_RADIUS,
            scene_cut_threshold: DEFAULT_SCENE_CUT_THRESHOLD,
            spatial_smooth: true,
        }
    }
}

/// Pure-Rust block-matching optical-flow retimer with bidirectional motion-compensated
/// frame warping and automatic scene-cut ghosting guard.
#[derive(Clone, Copy, Debug)]
pub struct OpticalFlowRetimer {
    config: OpticalFlowConfig,
}

impl Default for OpticalFlowRetimer {
    fn default() -> Self {
        Self::new(OpticalFlowConfig::default())
    }
}

impl OpticalFlowRetimer {
    /// Constructs a retimer with sanitized configuration parameters.
    pub fn new(mut config: OpticalFlowConfig) -> Self {
        config.block_size = config.block_size.max(2);
        config.search_radius = config.search_radius.max(1);
        config.scene_cut_threshold = if config.scene_cut_threshold.is_finite() {
            config.scene_cut_threshold.clamp(0.05, 1.0)
        } else {
            DEFAULT_SCENE_CUT_THRESHOLD
        };
        Self { config }
    }

    /// Returns the active configuration.
    pub fn config(&self) -> OpticalFlowConfig {
        self.config
    }

    fn validate_pair(frame_a: &FrameBuffer, frame_b: &FrameBuffer) -> Result<(), RetimeError> {
        if frame_a.width != frame_b.width
            || frame_a.height != frame_b.height
            || frame_a.channels != frame_b.channels
        {
            return Err(RetimeError::DimensionMismatch);
        }
        Ok(())
    }

    /// Analyzes two frames for a hard scene cut using both normalized luma MAD and 32-bin
    /// luma histogram L1 divergence.
    pub fn detect_scene_cut(
        &self,
        frame_a: &FrameBuffer,
        frame_b: &FrameBuffer,
    ) -> Result<SceneCutAnalysis, RetimeError> {
        Self::validate_pair(frame_a, frame_b)?;
        let luma_a = frame_a.to_luma();
        let luma_b = frame_b.to_luma();
        Ok(self.detect_scene_cut_luma(&luma_a, &luma_b))
    }

    fn detect_scene_cut_luma(&self, luma_a: &[u8], luma_b: &[u8]) -> SceneCutAnalysis {
        let n = luma_a.len().max(1);
        let mut hist_a = [0u32; HIST_BINS];
        let mut hist_b = [0u32; HIST_BINS];
        let mut sad: u64 = 0;

        for (&a, &b) in luma_a.iter().zip(luma_b.iter()) {
            sad += (a as i32 - b as i32).unsigned_abs() as u64;
            hist_a[(a as usize) >> 3] += 1;
            hist_b[(b as usize) >> 3] += 1;
        }

        let mad_norm = (sad as f32) / (n as f32 * 255.0);
        let mut hist_diff_sum: u64 = 0;
        for i in 0..HIST_BINS {
            hist_diff_sum += (hist_a[i] as i64 - hist_b[i] as i64).unsigned_abs();
        }
        // 0.5 * L1 distance on normalized probability histograms lies in [0.0, 1.0].
        let hist_l1 = (hist_diff_sum as f32) / (2.0 * n as f32);
        let score = 0.55 * hist_l1 + 0.45 * mad_norm;
        let is_cut = score >= self.config.scene_cut_threshold || hist_l1 >= 0.65;

        SceneCutAnalysis {
            is_cut,
            mad_norm,
            hist_l1,
            score,
        }
    }

    /// Estimates the forward block-matching motion-vector field (`frame_a -> frame_b`) with
    /// parabolic sub-pixel refinement.
    pub fn estimate_motion_field(
        &self,
        frame_a: &FrameBuffer,
        frame_b: &FrameBuffer,
    ) -> Result<MotionField, RetimeError> {
        Self::validate_pair(frame_a, frame_b)?;
        let luma_a = frame_a.to_luma();
        let luma_b = frame_b.to_luma();
        Ok(self.estimate_field_internal(
            &luma_a,
            &luma_b,
            frame_a.width,
            frame_a.height,
            0.0,
        ))
    }

    /// Estimates a symmetric bilateral motion-vector field anchored at intermediate time
    /// `alpha` in `[0.0, 1.0]`.
    ///
    /// For each block centered in the intermediate frame, finds `(dx, dy)` minimizing the
    /// difference between `frame_a(x - alpha * dx, y - alpha * dy)` and
    /// `frame_b(x + (1 - alpha) * dx, y + (1 - alpha) * dy)`.
    pub fn estimate_bilateral_motion_field(
        &self,
        frame_a: &FrameBuffer,
        frame_b: &FrameBuffer,
        alpha: f32,
    ) -> Result<MotionField, RetimeError> {
        Self::validate_pair(frame_a, frame_b)?;
        if !alpha.is_finite() {
            return Err(RetimeError::InvalidAlpha);
        }
        let luma_a = frame_a.to_luma();
        let luma_b = frame_b.to_luma();
        Ok(self.estimate_field_internal(
            &luma_a,
            &luma_b,
            frame_a.width,
            frame_a.height,
            alpha.clamp(0.0, 1.0),
        ))
    }

    fn estimate_field_internal(
        &self,
        luma_a: &[u8],
        luma_b: &[u8],
        width: usize,
        height: usize,
        alpha: f32,
    ) -> MotionField {
        let bs = self.config.block_size;
        let radius = self.config.search_radius as isize;
        let cols = width.div_ceil(bs);
        let rows = height.div_ceil(bs);
        let grid_w = (2 * radius + 1) as usize;
        let mut sad_grid = vec![0.0f32; grid_w * grid_w];
        let mut vectors = Vec::with_capacity(cols * rows);
        let one_minus_a = 1.0 - alpha;

        for by in 0..rows {
            let y0 = by * bs;
            let y1 = (y0 + bs).min(height);
            for bx in 0..cols {
                let x0 = bx * bs;
                let x1 = (x0 + bs).min(width);
                let area = ((x1 - x0) * (y1 - y0)) as f32;

                let mut best_cost = f32::INFINITY;
                let mut best_dx: isize = 0;
                let mut best_dy: isize = 0;

                for dy in -radius..=radius {
                    let row_off = ((dy + radius) as usize) * grid_w;
                    let dy_f = dy as f32;
                    for dx in -radius..=radius {
                        let dx_f = dx as f32;
                        let mut sad = 0.0f32;
                        for y in y0..y1 {
                            let yf = y as f32;
                            let ay = yf - alpha * dy_f;
                            let by_f = yf + one_minus_a * dy_f;
                            for x in x0..x1 {
                                let xf = x as f32;
                                let ax = xf - alpha * dx_f;
                                let bx_f = xf + one_minus_a * dx_f;
                                let pa = sample_luma_bilinear(luma_a, width, height, ax, ay);
                                let pb = sample_luma_bilinear(luma_b, width, height, bx_f, by_f);
                                sad += abs_f32(pa - pb);
                            }
                        }
                        // Tiny motion regularization so flat regions settle cleanly at (0, 0).
                        let reg = 0.02 * (abs_f32(dx_f) + abs_f32(dy_f)) * area;
                        let cost = sad + reg;
                        sad_grid[row_off + (dx + radius) as usize] = cost;
                        if cost < best_cost {
                            best_cost = cost;
                            best_dx = dx;
                            best_dy = dy;
                        }
                    }
                }

                // Parabolic sub-pixel refinement on the 3×3 neighborhood of the best vector.
                let mut sub_dx = best_dx as f32;
                let mut sub_dy = best_dy as f32;
                let gx = (best_dx + radius) as usize;
                let gy = (best_dy + radius) as usize;
                let center = sad_grid[gy * grid_w + gx];
                if gx > 0 && gx + 1 < grid_w {
                    let left = sad_grid[gy * grid_w + (gx - 1)];
                    let right = sad_grid[gy * grid_w + (gx + 1)];
                    sub_dx += parabolic_min_offset(left, center, right);
                }
                if gy > 0 && gy + 1 < grid_w {
                    let up = sad_grid[(gy - 1) * grid_w + gx];
                    let down = sad_grid[(gy + 1) * grid_w + gx];
                    sub_dy += parabolic_min_offset(up, center, down);
                }

                vectors.push(MotionVector {
                    dx: sub_dx,
                    dy: sub_dy,
                });
            }
        }

        let mut field = MotionField {
            width,
            height,
            block_size: bs,
            cols,
            rows,
            vectors,
        };
        if self.config.spatial_smooth {
            self.refine_field_with_neighbors(&mut field, luma_a, luma_b, alpha);
        }
        field
    }

    /// Photometrically-guided 3×3 spatial regularization: adopts a neighbor's motion vector
    /// only when it strictly lowers the block's bidirectional photometric cost, removing
    /// isolated outliers without erasing small moving objects.
    fn refine_field_with_neighbors(
        &self,
        field: &mut MotionField,
        luma_a: &[u8],
        luma_b: &[u8],
        alpha: f32,
    ) {
        if field.cols < 2 || field.rows < 2 {
            return;
        }
        let bs = field.block_size;
        let w = field.width;
        let h = field.height;
        let one_minus_a = 1.0 - alpha;
        let orig = field.vectors.clone();

        let block_cost = |x0: usize, y0: usize, x1: usize, y1: usize, mv: MotionVector| -> f32 {
            let mut sad = 0.0f32;
            for y in y0..y1 {
                let yf = y as f32;
                let ay = yf - alpha * mv.dy;
                let by_f = yf + one_minus_a * mv.dy;
                for x in x0..x1 {
                    let xf = x as f32;
                    let ax = xf - alpha * mv.dx;
                    let bx_f = xf + one_minus_a * mv.dx;
                    let pa = sample_luma_bilinear(luma_a, w, h, ax, ay);
                    let pb = sample_luma_bilinear(luma_b, w, h, bx_f, by_f);
                    sad += abs_f32(pa - pb);
                }
            }
            sad
        };

        for by in 0..field.rows {
            let y0 = by * bs;
            let y1 = (y0 + bs).min(h);
            for bx in 0..field.cols {
                let x0 = bx * bs;
                let x1 = (x0 + bs).min(w);
                let cur = orig[by * field.cols + bx];
                let mut best_mv = cur;
                let mut best_cost = block_cost(x0, y0, x1, y1, cur);
                for oy in -1isize..=1 {
                    let ny = by as isize + oy;
                    if ny < 0 || ny >= field.rows as isize {
                        continue;
                    }
                    for ox in -1isize..=1 {
                        if ox == 0 && oy == 0 {
                            continue;
                        }
                        let nx = bx as isize + ox;
                        if nx < 0 || nx >= field.cols as isize {
                            continue;
                        }
                        let cand = orig[ny as usize * field.cols + nx as usize];
                        let c = block_cost(x0, y0, x1, y1, cand);
                        if c + 1e-3 < best_cost {
                            best_cost = c;
                            best_mv = cand;
                        }
                    }
                }
                field.vectors[by * field.cols + bx] = best_mv;
            }
        }
    }

    /// Synthesizes an intermediate frame at fractional time `alpha` (`0.0` = `frame_a`,
    /// `1.0` = `frame_b`) using bidirectional motion-compensated warping.
    ///
    /// Automatically detects hard scene cuts and falls back to the nearest source frame
    /// (`frame_a` if `alpha < 0.5`, else `frame_b`) to prevent ghosting.
    pub fn interpolate_frame(
        &self,
        frame_a: &FrameBuffer,
        frame_b: &FrameBuffer,
        alpha: f32,
    ) -> Result<FrameBuffer, RetimeError> {
        self.interpolate_frame_detailed(frame_a, frame_b, alpha)
            .map(|r| r.frame)
    }

    /// Same as [`Self::interpolate_frame`], returning scene-cut and fallback diagnostics.
    pub fn interpolate_frame_detailed(
        &self,
        frame_a: &FrameBuffer,
        frame_b: &FrameBuffer,
        alpha: f32,
    ) -> Result<InterpolatedFrame, RetimeError> {
        Self::validate_pair(frame_a, frame_b)?;
        if !alpha.is_finite() {
            return Err(RetimeError::InvalidAlpha);
        }
        let a = alpha.clamp(0.0, 1.0);
        let luma_a = frame_a.to_luma();
        let luma_b = frame_b.to_luma();
        let scene_cut = self.detect_scene_cut_luma(&luma_a, &luma_b);

        if a <= 1e-4 {
            return Ok(InterpolatedFrame {
                frame: frame_a.clone(),
                scene_cut_detected: scene_cut.is_cut,
                used_fallback: false,
                scene_cut,
            });
        }
        if a >= 1.0 - 1e-4 {
            return Ok(InterpolatedFrame {
                frame: frame_b.clone(),
                scene_cut_detected: scene_cut.is_cut,
                used_fallback: false,
                scene_cut,
            });
        }

        // Scene-cut ghosting guard: never blend across a hard cut.
        if scene_cut.is_cut {
            let nearest = if a < 0.5 {
                frame_a.clone()
            } else {
                frame_b.clone()
            };
            return Ok(InterpolatedFrame {
                frame: nearest,
                scene_cut_detected: true,
                used_fallback: true,
                scene_cut,
            });
        }

        let field = self.estimate_field_internal(
            &luma_a,
            &luma_b,
            frame_a.width,
            frame_a.height,
            a,
        );

        let w = frame_a.width;
        let h = frame_a.height;
        let ch = frame_a.channels;
        let one_minus_a = 1.0 - a;
        let mut out = vec![0u8; w * h * ch];
        let mut sa = [0.0f32; 4];
        let mut sb = [0.0f32; 4];

        for y in 0..h {
            let yf = y as f32;
            let by = (y / field.block_size).min(field.rows - 1);
            for x in 0..w {
                let xf = x as f32;
                let bx = (x / field.block_size).min(field.cols - 1);
                // Evaluate dense bilinear flow and the local 2×2 block neighborhood, picking
                // the candidate with lowest bidirectional luma residual to keep motion edges sharp.
                let mut best_mv = field.sample_dense(xf, yf);
                let mut best_err = abs_f32(
                    sample_luma_bilinear(&luma_a, w, h, xf - a * best_mv.dx, yf - a * best_mv.dy)
                        - sample_luma_bilinear(
                            &luma_b,
                            w,
                            h,
                            xf + one_minus_a * best_mv.dx,
                            yf + one_minus_a * best_mv.dy,
                        ),
                );
                let bx_alt = if x % field.block_size < field.block_size / 2 {
                    bx.saturating_sub(1)
                } else {
                    (bx + 1).min(field.cols - 1)
                };
                let by_alt = if y % field.block_size < field.block_size / 2 {
                    by.saturating_sub(1)
                } else {
                    (by + 1).min(field.rows - 1)
                };
                let candidates = [
                    field.vector_at_block(bx, by),
                    field.vector_at_block(bx_alt, by),
                    field.vector_at_block(bx, by_alt),
                    field.vector_at_block(bx_alt, by_alt),
                ];
                for mv in candidates {
                    let err = abs_f32(
                        sample_luma_bilinear(&luma_a, w, h, xf - a * mv.dx, yf - a * mv.dy)
                            - sample_luma_bilinear(
                                &luma_b,
                                w,
                                h,
                                xf + one_minus_a * mv.dx,
                                yf + one_minus_a * mv.dy,
                            ),
                    );
                    if err + 0.5 < best_err {
                        best_err = err;
                        best_mv = mv;
                    }
                }
                frame_a.sample_bilinear(xf - a * best_mv.dx, yf - a * best_mv.dy, &mut sa);
                frame_b.sample_bilinear(
                    xf + one_minus_a * best_mv.dx,
                    yf + one_minus_a * best_mv.dy,
                    &mut sb,
                );
                let base = (y * w + x) * ch;
                for c in 0..ch {
                    out[base + c] = round_u8(one_minus_a * sa[c] + a * sb[c]);
                }
            }
        }

        let frame = FrameBuffer::new(w, h, ch, out)?;
        Ok(InterpolatedFrame {
            frame,
            scene_cut_detected: false,
            used_fallback: false,
            scene_cut,
        })
    }

    /// Retimes an entire frame sequence according to `curve`, emitting frames at `output_fps`
    /// for `output_duration_s` seconds.
    pub fn retime_sequence(
        &self,
        frames: &[FrameBuffer],
        curve: &SpeedRampCurve,
        source_fps: f64,
        output_fps: f64,
        output_duration_s: f64,
    ) -> Result<Vec<FrameBuffer>, RetimeError> {
        if frames.is_empty()
            || !source_fps.is_finite()
            || source_fps <= 0.0
            || !output_fps.is_finite()
            || output_fps <= 0.0
            || !output_duration_s.is_finite()
            || output_duration_s <= 0.0
        {
            return Err(RetimeError::InvalidSequence);
        }
        let count = floor_f64(output_duration_s * output_fps + 0.5).max(1.0) as usize;
        let mut rendered = Vec::with_capacity(count);
        for i in 0..count {
            let t = i as f64 / output_fps;
            let sample = curve.sample_frame(t, source_fps, frames.len());
            if sample.frame_a == sample.frame_b || sample.alpha <= 1e-4 {
                rendered.push(frames[sample.frame_a].clone());
            } else if sample.alpha >= 1.0 - 1e-4 {
                rendered.push(frames[sample.frame_b].clone());
            } else {
                let interp = self.interpolate_frame(
                    &frames[sample.frame_a],
                    &frames[sample.frame_b],
                    sample.alpha,
                )?;
                rendered.push(interp);
            }
        }
        Ok(rendered)
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders a synthetic luma frame with a textured high-contrast square block placed at
    /// `(x0, y0)` on a low-level dark background.
    fn make_translating_block_frame(
        width: usize,
        height: usize,
        x0: usize,
        y0: usize,
        size: usize,
    ) -> FrameBuffer {
        let mut data = vec![20u8; width * height];
        for y in 0..size {
            for x in 0..size {
                let px = x0 + x;
                let py = y0 + y;
                if px < width && py < height {
                    // 2D non-degenerate texture so block-matching has no 1D aperture ambiguity.
                    let val = 160u8.saturating_add(((x * 7 + y * 13 + (x ^ y) * 5) % 85) as u8);
                    data[py * width + px] = val;
                }
            }
        }
        FrameBuffer::new_luma(width, height, data).expect("valid luma frame")
    }

    fn mean_abs_error(a: &FrameBuffer, b: &FrameBuffer) -> f32 {
        let sum: u64 = a
            .data
            .iter()
            .zip(b.data.iter())
            .map(|(&p, &q)| (p as i32 - q as i32).unsigned_abs() as u64)
            .sum();
        sum as f32 / a.data.len() as f32
    }

    #[test]
    fn speed_ramp_curve_clamps_range_and_integrates_strictly_monotonically() {
        let keyframes = vec![
            SpeedKeyframe::new(0.0, 0.10), // clamps to 0.25
            SpeedKeyframe::new(1.0, 1.0),
            SpeedKeyframe::new(2.0, 6.0),  // clamps to 4.0
            SpeedKeyframe::new(3.0, 0.5),
        ];
        for easing in [SpeedRampEasing::Linear, SpeedRampEasing::Smoothstep] {
            let curve = SpeedRampCurve::new(keyframes.clone(), easing);
            assert!((curve.speed_at(0.0) - MIN_SPEED).abs() < 1e-9);
            assert!((curve.speed_at(2.0) - MAX_SPEED).abs() < 1e-9);

            // Verify strict monotonicity across 400 fine steps in [0.0, 4.0].
            let mut prev_src = -1.0f64;
            for step in 0..=400 {
                let t = step as f64 * 0.01;
                let v = curve.speed_at(t);
                assert!(
                    (MIN_SPEED - 1e-9..=MAX_SPEED + 1e-9).contains(&v),
                    "speed {v} out of [0.25, 4.0] at t={t}"
                );
                let src = curve.source_time_at(t);
                assert!(
                    src > prev_src,
                    "source_time not strictly monotonic at t={t}: {src} <= {prev_src}"
                );
                prev_src = src;
            }

            // Analytical integral check on [0, 1]: average of 0.25 and 1.0 is 0.625 for both
            // symmetric Linear and Smoothstep profiles!
            assert!((curve.source_time_at(1.0) - 0.625).abs() < 1e-9);
            // [1, 2]: average of 1.0 and 4.0 is 2.5 -> cumulative 3.125.
            assert!((curve.source_time_at(2.0) - 3.125).abs() < 1e-9);
            // [2, 3]: average of 4.0 and 0.5 is 2.25 -> cumulative 5.375.
            assert!((curve.source_time_at(3.0) - 5.375).abs() < 1e-9);

            // Inverse round-trip check.
            for &t in &[0.0, 0.35, 1.25, 2.5, 3.7] {
                let src = curve.source_time_at(t);
                let inv_t = curve.timeline_time_for_source(src);
                assert!(
                    (inv_t - t).abs() < 1e-6,
                    "inverse failed at t={t}: got {inv_t}"
                );
            }
        }
    }

    #[test]
    fn optical_flow_interpolates_translating_block_far_more_accurately_than_linear_blend() {
        let w = 64;
        let h = 48;
        let block_size = 16;
        // Block moves +8 px in X and +4 px in Y between frame_a and frame_b.
        let frame_a = make_translating_block_frame(w, h, 16, 12, block_size);
        let frame_b = make_translating_block_frame(w, h, 24, 16, block_size);
        let ground_truth_mid = make_translating_block_frame(w, h, 20, 14, block_size);

        let retimer = OpticalFlowRetimer::new(OpticalFlowConfig {
            block_size: 8,
            search_radius: 10,
            scene_cut_threshold: 0.45,
            spatial_smooth: true,
        });

        let flow = retimer
            .estimate_motion_field(&frame_a, &frame_b)
            .expect("motion field");
        // Center of the block in frame_a is around (24, 20).
        let center_mv = flow.sample_dense(24.0, 20.0);
        assert!(
            (center_mv.dx - 8.0).abs() <= 1.0 && (center_mv.dy - 4.0).abs() <= 1.0,
            "expected flow near (+8, +4), got ({}, {})",
            center_mv.dx,
            center_mv.dy
        );

        let detailed = retimer
            .interpolate_frame_detailed(&frame_a, &frame_b, 0.5)
            .expect("interpolated frame");
        assert!(!detailed.scene_cut_detected);
        assert!(!detailed.used_fallback);

        // Compare against naive linear cross-dissolve baseline.
        let naive_data: Vec<u8> = frame_a
            .data
            .iter()
            .zip(frame_b.data.iter())
            .map(|(&a, &b)| ((a as u16 + b as u16) / 2) as u8)
            .collect();
        let naive = FrameBuffer::new_luma(w, h, naive_data).unwrap();

        let flow_mae = mean_abs_error(&detailed.frame, &ground_truth_mid);
        let naive_mae = mean_abs_error(&naive, &ground_truth_mid);
        assert!(
            flow_mae < naive_mae * 0.35 && flow_mae < 3.5,
            "expected crisp optical-flow warp (flow_mae={flow_mae:.2}, naive_mae={naive_mae:.2})"
        );
    }

    #[test]
    fn scene_cut_detector_falls_back_to_nearest_frame_without_ghosting() {
        let w = 32;
        let h = 24;
        // Shot A: dark scene (luma ~ 15).
        let shot_a = FrameBuffer::new_luma(w, h, vec![15u8; w * h]).unwrap();
        // Shot B: bright outdoor scene (luma ~ 235).
        let shot_b = FrameBuffer::new_luma(w, h, vec![235u8; w * h]).unwrap();

        let retimer = OpticalFlowRetimer::default();
        let analysis = retimer.detect_scene_cut(&shot_a, &shot_b).unwrap();
        assert!(analysis.is_cut, "hard cut should be detected: {analysis:?}");

        let early = retimer
            .interpolate_frame_detailed(&shot_a, &shot_b, 0.30)
            .unwrap();
        assert!(early.scene_cut_detected);
        assert!(early.used_fallback);
        assert_eq!(early.frame, shot_a, "alpha < 0.5 must snap to frame_a");

        let late = retimer
            .interpolate_frame_detailed(&shot_a, &shot_b, 0.70)
            .unwrap();
        assert!(late.scene_cut_detected);
        assert!(late.used_fallback);
        assert_eq!(late.frame, shot_b, "alpha >= 0.5 must snap to frame_b");
    }

    #[test]
    fn retime_sequence_generates_slow_motion_frames_cleanly() {
        let f0 = make_translating_block_frame(32, 24, 6, 4, 12);
        let f1 = make_translating_block_frame(32, 24, 10, 4, 12);
        let f2 = make_translating_block_frame(32, 24, 14, 4, 12);
        let curve = SpeedRampCurve::constant(0.5);
        let retimer = OpticalFlowRetimer::new(OpticalFlowConfig {
            block_size: 8,
            search_radius: 6,
            scene_cut_threshold: 0.45,
            spatial_smooth: true,
        });

        let out = retimer
            .retime_sequence(&[f0, f1, f2], &curve, 2.0, 2.0, 2.0)
            .expect("retime sequence");
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].width, 32);
        assert_eq!(out[0].height, 24);
    }
}
