// SPDX-License-Identifier: GPL-3.0-only
//! NLA F-Curve Keyframe Animation Engine for Polyamour.
//!
//! Pure-Rust animation curve and Non-Linear Animation (NLA) blender:
//! - [`FCurve`] with [`Keyframe`]s, [`InterpMode`] (`Constant`, `Linear`,
//!   `Bezier`), and [`Extrapolation`] (`Hold`, `Linear`, `Cycle`, `PingPong`).
//! - Safeguarded Newton-Raphson + bisection cubic Bezier time-to-value solver
//!   with automatic Blender-style handle monotonicity clamping.
//! - Automatic smooth Catmull-Rom handle computation
//!   ([`FCurve::compute_catmull_rom_handles`]).
//! - [`ActionClip`] grouping named F-Curves per channel.
//! - [`NlaStrip`], [`NlaTrack`], and [`NlaStack`] for layered strip blending
//!   ([`NlaBlendMode::Replace`], [`NlaBlendMode::Add`], [`NlaBlendMode::Multiply`])
//!   with smoothstep ease-in / ease-out weights.

use std::collections::BTreeMap;

/// Interpolation mode between a keyframe and the next keyframe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpMode {
    /// Hold the left keyframe's value until the next keyframe (step function).
    Constant,
    /// Linearly interpolate between adjacent keyframes.
    Linear,
    /// Cubic Bezier spline using outgoing right handle and incoming left handle.
    Bezier,
}

/// Behavior when evaluating an [`FCurve`] outside `[first_time, last_time]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extrapolation {
    /// Clamp to the first/last keyframe value.
    Hold,
    /// Continue linearly along the boundary tangent slope.
    Linear,
    /// Repeat the curve periodically with period `last_time - first_time`.
    Cycle,
    /// Mirror the curve back and forth periodically with half-period `last_time - first_time`.
    PingPong,
}

/// Single keyframe on an [`FCurve`].
///
/// Handle coordinates `handle_left` and `handle_right` are stored in absolute
/// curve space `[time, value]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    pub time: f32,
    pub value: f32,
    pub interp: InterpMode,
    /// Incoming Bezier control point `[time, value]` (typically `handle_left[0] <= time`).
    pub handle_left: [f32; 2],
    /// Outgoing Bezier control point `[time, value]` (typically `handle_right[0] >= time`).
    pub handle_right: [f32; 2],
}

impl Keyframe {
    /// Create a keyframe with default handles placed at `[time, value]`.
    pub fn new(time: f32, value: f32, interp: InterpMode) -> Self {
        Self {
            time,
            value,
            interp,
            handle_left: [time, value],
            handle_right: [time, value],
        }
    }

    /// Convenience constructor for a [`InterpMode::Constant`] keyframe.
    pub fn constant(time: f32, value: f32) -> Self {
        Self::new(time, value, InterpMode::Constant)
    }

    /// Convenience constructor for a [`InterpMode::Linear`] keyframe.
    pub fn linear(time: f32, value: f32) -> Self {
        Self::new(time, value, InterpMode::Linear)
    }

    /// Convenience constructor for a [`InterpMode::Bezier`] keyframe with explicit handles.
    pub fn bezier(
        time: f32,
        value: f32,
        handle_left: [f32; 2],
        handle_right: [f32; 2],
    ) -> Self {
        Self {
            time,
            value,
            interp: InterpMode::Bezier,
            handle_left,
            handle_right,
        }
    }
}

/// Clamp and proportionally scale cubic Bezier handle X-coordinates into
/// `[p0[0], p3[0]]` so `X(u)` is monotonically non-decreasing on `u in [0, 1]`
/// (matching Blender's `correct_bezpart`).
#[inline]
fn enforce_monotonic_handles(
    p0: [f32; 2],
    mut p1: [f32; 2],
    mut p2: [f32; 2],
    p3: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    let dt = p3[0] - p0[0];
    if dt <= 1e-8 {
        return (p0, p3);
    }

    if p1[0] < p0[0] {
        p1[0] = p0[0];
    }
    if p2[0] > p3[0] {
        p2[0] = p3[0];
    }

    let dx1 = p1[0] - p0[0];
    let dx2 = p3[0] - p2[0];
    let sum = dx1 + dx2;
    if sum > dt && sum > 1e-8 {
        let scale = dt / sum;
        p1[0] = p0[0] + dx1 * scale;
        p1[1] = p0[1] + (p1[1] - p0[1]) * scale;
        p2[0] = p3[0] - dx2 * scale;
        p2[1] = p3[1] + (p2[1] - p3[1]) * scale;
    }

    (p1, p2)
}

#[inline]
fn cubic_bezier_1d(a: f32, b: f32, c: f32, d: f32, u: f32) -> f32 {
    let omt = 1.0 - u;
    let omt2 = omt * omt;
    let u2 = u * u;
    omt2 * omt * a + 3.0 * omt2 * u * b + 3.0 * omt * u2 * c + u2 * u * d
}

#[inline]
fn cubic_bezier_deriv_1d(a: f32, b: f32, c: f32, d: f32, u: f32) -> f32 {
    let omt = 1.0 - u;
    3.0 * omt * omt * (b - a) + 6.0 * omt * u * (c - b) + 3.0 * u * u * (d - c)
}

/// Evaluate a 2D cubic Bezier curve `B(u) = (X(u), Y(u))` at a given `time`,
/// solving `X(u) = time` for `u in [0, 1]` via safeguarded Newton-Raphson with
/// bisection fallback, then returning `Y(u)`.
pub fn eval_cubic_bezier_time_to_value(
    p0: [f32; 2],
    p1: [f32; 2],
    p2: [f32; 2],
    p3: [f32; 2],
    time: f32,
) -> f32 {
    let dt = p3[0] - p0[0];
    if dt <= 1e-8 || time <= p0[0] {
        return p0[1];
    }
    if time >= p3[0] {
        return p3[1];
    }

    let (h1, h2) = enforce_monotonic_handles(p0, p1, p2, p3);
    let x0 = p0[0];
    let x1 = h1[0];
    let x2 = h2[0];
    let x3 = p3[0];

    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    let mut u = ((time - x0) / dt).clamp(0.0, 1.0);
    let tol = 1e-6 * dt.max(1.0);

    for _ in 0..16 {
        let x = cubic_bezier_1d(x0, x1, x2, x3, u);
        let err = x - time;
        if err.abs() <= tol {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }

        let dx = cubic_bezier_deriv_1d(x0, x1, x2, x3, u);
        let next_u = if dx.abs() > 1e-8 {
            u - err / dx
        } else {
            0.5 * (lo + hi)
        };

        // Keep Newton step inside the guaranteed monotone bracket.
        if next_u > lo && next_u < hi {
            u = next_u;
        } else {
            u = 0.5 * (lo + hi);
        }
    }

    cubic_bezier_1d(p0[1], h1[1], h2[1], p3[1], u)
}

/// Scalar animation F-Curve mapping time to value for a single named channel.
#[derive(Clone, Debug, PartialEq)]
pub struct FCurve {
    pub channel: String,
    pub keyframes: Vec<Keyframe>,
    pub extrapolation: Extrapolation,
}

impl FCurve {
    /// Create an empty F-Curve with [`Extrapolation::Hold`].
    pub fn new(channel: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            keyframes: Vec::new(),
            extrapolation: Extrapolation::Hold,
        }
    }

    /// Builder-style setter for extrapolation mode.
    pub fn with_extrapolation(mut self, extrapolation: Extrapolation) -> Self {
        self.extrapolation = extrapolation;
        self
    }

    /// Insert a keyframe while keeping keyframes sorted by time.
    /// If a keyframe already exists at virtually the same time (`|dt| < 1e-6`),
    /// it is replaced in place.
    pub fn insert_keyframe(&mut self, kf: Keyframe) {
        if let Some(existing) = self
            .keyframes
            .iter_mut()
            .find(|k| (k.time - kf.time).abs() < 1e-6)
        {
            *existing = kf;
            return;
        }
        let pos = self
            .keyframes
            .partition_point(|k| k.time < kf.time);
        self.keyframes.insert(pos, kf);
    }

    /// Sort keyframes by ascending time.
    pub fn sort_keyframes(&mut self) {
        self.keyframes
            .sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    /// Time range `(first_time, last_time)` of the curve, if non-empty.
    pub fn time_range(&self) -> Option<(f32, f32)> {
        let first = self.keyframes.first()?.time;
        let last = self.keyframes.last()?.time;
        Some((first, last))
    }

    /// Automatically compute smooth Catmull-Rom Bezier handles for every
    /// keyframe in the curve and set their interpolation mode to
    /// [`InterpMode::Bezier`].
    ///
    /// For interior keyframes, the tangent slope is `(v_{i+1} - v_{i-1}) / (t_{i+1} - t_{i-1})`
    /// scaled to one-third of each adjacent segment's duration, matching the
    /// exact cubic Hermite / Catmull-Rom spline for uniform keyframe spacing.
    pub fn compute_catmull_rom_handles(&mut self) {
        self.sort_keyframes();
        let n = self.keyframes.len();
        if n == 0 {
            return;
        }
        if n == 1 {
            let kf = &mut self.keyframes[0];
            kf.interp = InterpMode::Bezier;
            kf.handle_left = [kf.time, kf.value];
            kf.handle_right = [kf.time, kf.value];
            return;
        }

        // Precompute slopes for each keyframe.
        let mut slopes = vec![0.0_f32; n];
        for i in 0..n {
            if i == 0 {
                let dt = self.keyframes[1].time - self.keyframes[0].time;
                slopes[i] = if dt.abs() > 1e-8 {
                    (self.keyframes[1].value - self.keyframes[0].value) / dt
                } else {
                    0.0
                };
            } else if i == n - 1 {
                let dt = self.keyframes[n - 1].time - self.keyframes[n - 2].time;
                slopes[i] = if dt.abs() > 1e-8 {
                    (self.keyframes[n - 1].value - self.keyframes[n - 2].value) / dt
                } else {
                    0.0
                };
            } else {
                let dt = self.keyframes[i + 1].time - self.keyframes[i - 1].time;
                slopes[i] = if dt.abs() > 1e-8 {
                    (self.keyframes[i + 1].value - self.keyframes[i - 1].value) / dt
                } else {
                    0.0
                };
            }
        }

        let times: Vec<f32> = self.keyframes.iter().map(|k| k.time).collect();
        for i in 0..n {
            let t = times[i];
            let v = self.keyframes[i].value;
            let m = slopes[i];

            let dt_left = if i > 0 { (t - times[i - 1]) / 3.0 } else { 0.0 };
            let dt_right = if i + 1 < n {
                (times[i + 1] - t) / 3.0
            } else {
                0.0
            };

            self.keyframes[i].interp = InterpMode::Bezier;
            self.keyframes[i].handle_left = [t - dt_left, v - m * dt_left];
            self.keyframes[i].handle_right = [t + dt_right, v + m * dt_right];
        }
    }

    /// Evaluate the F-Curve at `time`. Returns `0.0` if the curve has no keyframes.
    pub fn evaluate(&self, time: f32) -> f32 {
        let n = self.keyframes.len();
        if n == 0 {
            return 0.0;
        }
        if n == 1 {
            return self.keyframes[0].value;
        }

        let first = &self.keyframes[0];
        let last = &self.keyframes[n - 1];
        let t_start = first.time;
        let t_end = last.time;
        let span = t_end - t_start;
        if span <= 1e-8 {
            return first.value;
        }

        if time < t_start || time > t_end {
            match self.extrapolation {
                Extrapolation::Hold => {
                    return if time < t_start {
                        first.value
                    } else {
                        last.value
                    };
                }
                Extrapolation::Linear => {
                    return if time < t_start {
                        let slope = self.leading_slope();
                        first.value + slope * (time - t_start)
                    } else {
                        let slope = self.trailing_slope();
                        last.value + slope * (time - t_end)
                    };
                }
                Extrapolation::Cycle => {
                    let wrapped = t_start + (time - t_start).rem_euclid(span);
                    return self.evaluate_in_range(wrapped);
                }
                Extrapolation::PingPong => {
                    let two_span = 2.0 * span;
                    let phase = (time - t_start).rem_euclid(two_span);
                    let mapped = if phase <= span {
                        t_start + phase
                    } else {
                        t_end - (phase - span)
                    };
                    return self.evaluate_in_range(mapped);
                }
            }
        }

        self.evaluate_in_range(time)
    }

    fn leading_slope(&self) -> f32 {
        let k0 = &self.keyframes[0];
        let k1 = &self.keyframes[1];
        match k0.interp {
            InterpMode::Constant => 0.0,
            InterpMode::Linear => {
                let dt = k1.time - k0.time;
                if dt.abs() > 1e-8 {
                    (k1.value - k0.value) / dt
                } else {
                    0.0
                }
            }
            InterpMode::Bezier => {
                let (h1, _) = enforce_monotonic_handles(
                    [k0.time, k0.value],
                    k0.handle_right,
                    k1.handle_left,
                    [k1.time, k1.value],
                );
                let dx = h1[0] - k0.time;
                if dx.abs() > 1e-6 {
                    (h1[1] - k0.value) / dx
                } else {
                    let dt = k1.time - k0.time;
                    if dt.abs() > 1e-8 {
                        (k1.value - k0.value) / dt
                    } else {
                        0.0
                    }
                }
            }
        }
    }

    fn trailing_slope(&self) -> f32 {
        let n = self.keyframes.len();
        let k0 = &self.keyframes[n - 2];
        let k1 = &self.keyframes[n - 1];
        match k0.interp {
            InterpMode::Constant => 0.0,
            InterpMode::Linear => {
                let dt = k1.time - k0.time;
                if dt.abs() > 1e-8 {
                    (k1.value - k0.value) / dt
                } else {
                    0.0
                }
            }
            InterpMode::Bezier => {
                let (_, h2) = enforce_monotonic_handles(
                    [k0.time, k0.value],
                    k0.handle_right,
                    k1.handle_left,
                    [k1.time, k1.value],
                );
                let dx = k1.time - h2[0];
                if dx.abs() > 1e-6 {
                    (k1.value - h2[1]) / dx
                } else {
                    let dt = k1.time - k0.time;
                    if dt.abs() > 1e-8 {
                        (k1.value - k0.value) / dt
                    } else {
                        0.0
                    }
                }
            }
        }
    }

    fn evaluate_in_range(&self, time: f32) -> f32 {
        let n = self.keyframes.len();
        if time <= self.keyframes[0].time {
            return self.keyframes[0].value;
        }
        if time >= self.keyframes[n - 1].time {
            return self.keyframes[n - 1].value;
        }

        // Binary search for segment [idx, idx + 1] containing `time`.
        let next_idx = self.keyframes.partition_point(|k| k.time <= time);
        let idx = next_idx.saturating_sub(1).min(n - 2);
        let k0 = &self.keyframes[idx];
        let k1 = &self.keyframes[idx + 1];

        match k0.interp {
            InterpMode::Constant => k0.value,
            InterpMode::Linear => {
                let dt = k1.time - k0.time;
                if dt <= 1e-8 {
                    k0.value
                } else {
                    let u = ((time - k0.time) / dt).clamp(0.0, 1.0);
                    k0.value + (k1.value - k0.value) * u
                }
            }
            InterpMode::Bezier => eval_cubic_bezier_time_to_value(
                [k0.time, k0.value],
                k0.handle_right,
                k1.handle_left,
                [k1.time, k1.value],
                time,
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// ActionClip & NLA (Non-Linear Animation) Tracks
// ---------------------------------------------------------------------------

/// Collection of named [`FCurve`] channels forming a reusable animation clip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActionClip {
    pub name: String,
    pub curves: BTreeMap<String, FCurve>,
}

impl ActionClip {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            curves: BTreeMap::new(),
        }
    }

    /// Add or replace an [`FCurve`] keyed by its `channel` name.
    pub fn add_curve(&mut self, curve: FCurve) {
        self.curves.insert(curve.channel.clone(), curve);
    }

    /// Look up a channel's [`FCurve`].
    pub fn curve(&self, channel: &str) -> Option<&FCurve> {
        self.curves.get(channel)
    }

    /// Evaluate a single channel at `time`.
    pub fn evaluate(&self, channel: &str, time: f32) -> Option<f32> {
        self.curves.get(channel).map(|c| c.evaluate(time))
    }

    /// Evaluate all channels in the clip at `time`.
    pub fn evaluate_all(&self, time: f32) -> BTreeMap<String, f32> {
        self.curves
            .iter()
            .map(|(ch, c)| (ch.clone(), c.evaluate(time)))
            .collect()
    }

    /// Total time span across all curves in the clip (`max_end - min_start`), or `0.0`.
    pub fn duration(&self) -> f32 {
        let mut min_t = f32::INFINITY;
        let mut max_t = f32::NEG_INFINITY;
        for c in self.curves.values() {
            if let Some((s, e)) = c.time_range() {
                min_t = min_t.min(s);
                max_t = max_t.max(e);
            }
        }
        if min_t.is_finite() && max_t.is_finite() && max_t > min_t {
            max_t - min_t
        } else {
            0.0
        }
    }
}

/// Blending mode for combining an [`NlaStrip`] with the underlying accumulated value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NlaBlendMode {
    /// Linearly crossfade from base to strip value: `base * (1 - w) + val * w`.
    Replace,
    /// Add weighted strip value onto base: `base + val * w`.
    Add,
    /// Multiply base by weighted strip value: `base * (1 - w + val * w)`.
    Multiply,
}

/// Smoothstep `3u^2 - 2u^3` clamped to `[0, 1]`.
#[inline]
fn smoothstep(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Single timeline instance of an [`ActionClip`] on an [`NlaTrack`].
#[derive(Clone, Debug, PartialEq)]
pub struct NlaStrip {
    pub name: String,
    pub clip: ActionClip,
    /// Global timeline start time of the strip.
    pub start_time: f32,
    /// Global timeline end time of the strip.
    pub end_time: f32,
    /// Playback speed scale (`1.0` = normal speed).
    pub scale: f32,
    /// Offset into the clip's local time at `start_time`.
    pub clip_offset: f32,
    /// Base strip influence in `[0.0, 1.0]`.
    pub influence: f32,
    /// Ease-in transition duration from `start_time`.
    pub ease_in: f32,
    /// Ease-out transition duration before `end_time`.
    pub ease_out: f32,
    /// How this strip blends onto the lower tracks / base pose.
    pub blend_mode: NlaBlendMode,
    /// When `true`, the strip contributes zero weight.
    pub muted: bool,
}

impl NlaStrip {
    /// Create a new strip with `Replace` blending, `1.0` influence, `1.0` scale, and no easing.
    pub fn new(
        name: impl Into<String>,
        clip: ActionClip,
        start_time: f32,
        end_time: f32,
    ) -> Self {
        Self {
            name: name.into(),
            clip,
            start_time,
            end_time,
            scale: 1.0,
            clip_offset: 0.0,
            influence: 1.0,
            ease_in: 0.0,
            ease_out: 0.0,
            blend_mode: NlaBlendMode::Replace,
            muted: false,
        }
    }

    pub fn with_blend_mode(mut self, mode: NlaBlendMode) -> Self {
        self.blend_mode = mode;
        self
    }

    pub fn with_influence(mut self, influence: f32) -> Self {
        self.influence = influence.clamp(0.0, 1.0);
        self
    }

    pub fn with_ease(mut self, ease_in: f32, ease_out: f32) -> Self {
        self.ease_in = ease_in.max(0.0);
        self.ease_out = ease_out.max(0.0);
        self
    }

    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Compute the strip's effective blend weight at global `time` in `[0.0, 1.0]`,
    /// accounting for `muted`, `[start_time, end_time]`, `ease_in`, `ease_out`, and `influence`.
    pub fn effective_weight(&self, time: f32) -> f32 {
        if self.muted || self.end_time <= self.start_time {
            return 0.0;
        }
        if time < self.start_time || time > self.end_time {
            return 0.0;
        }

        let mut env = 1.0_f32;
        if self.ease_in > 1e-6 {
            let dt_in = time - self.start_time;
            if dt_in < self.ease_in {
                env = env.min(smoothstep(dt_in / self.ease_in));
            }
        }
        if self.ease_out > 1e-6 {
            let dt_out = self.end_time - time;
            if dt_out < self.ease_out {
                env = env.min(smoothstep(dt_out / self.ease_out));
            }
        }

        (self.influence.clamp(0.0, 1.0) * env).clamp(0.0, 1.0)
    }

    /// Map global timeline `time` to the clip's local evaluation time.
    #[inline]
    pub fn local_time(&self, time: f32) -> f32 {
        (time - self.start_time) * self.scale + self.clip_offset
    }
}

/// Blend a strip value `val` onto `acc` using `mode` and weight `w in [0, 1]`.
#[inline]
pub fn blend_nla_value(acc: f32, val: f32, w: f32, mode: NlaBlendMode) -> f32 {
    let w = w.clamp(0.0, 1.0);
    match mode {
        NlaBlendMode::Replace => acc * (1.0 - w) + val * w,
        NlaBlendMode::Add => acc + val * w,
        NlaBlendMode::Multiply => acc * (1.0 - w + val * w),
    }
}

/// Single NLA track containing ordered [`NlaStrip`]s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NlaTrack {
    pub name: String,
    pub strips: Vec<NlaStrip>,
    pub muted: bool,
    pub influence: f32,
}

impl NlaTrack {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            strips: Vec::new(),
            muted: false,
            influence: 1.0,
        }
    }

    pub fn add_strip(&mut self, strip: NlaStrip) {
        self.strips.push(strip);
    }

    /// Evaluate this track for a single `channel` at `time`, blending onto `base`.
    pub fn evaluate_channel(&self, channel: &str, time: f32, base: f32) -> f32 {
        if self.muted || self.influence <= 0.0 {
            return base;
        }
        let track_inf = self.influence.clamp(0.0, 1.0);
        let mut acc = base;
        for strip in &self.strips {
            let w = strip.effective_weight(time) * track_inf;
            if w <= 0.0 {
                continue;
            }
            if let Some(val) = strip.clip.evaluate(channel, strip.local_time(time)) {
                acc = blend_nla_value(acc, val, w, strip.blend_mode);
            }
        }
        acc
    }

    /// Evaluate all channels touched by active strips on this track (plus any
    /// keys present in `base`) at `time`.
    pub fn evaluate_all(
        &self,
        time: f32,
        base: &BTreeMap<String, f32>,
    ) -> BTreeMap<String, f32> {
        let mut out = base.clone();
        if self.muted || self.influence <= 0.0 {
            return out;
        }
        let track_inf = self.influence.clamp(0.0, 1.0);
        for strip in &self.strips {
            let w = strip.effective_weight(time) * track_inf;
            if w <= 0.0 {
                continue;
            }
            let local_t = strip.local_time(time);
            for (ch, curve) in &strip.clip.curves {
                let val = curve.evaluate(local_t);
                let prev = out.get(ch).copied().unwrap_or(0.0);
                out.insert(ch.clone(), blend_nla_value(prev, val, w, strip.blend_mode));
            }
        }
        out
    }
}

/// Multi-track NLA stack evaluated bottom-to-top (`tracks[0]` first).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NlaStack {
    pub tracks: Vec<NlaTrack>,
}

impl NlaStack {
    pub fn new() -> Self {
        Self { tracks: Vec::new() }
    }

    pub fn add_track(&mut self, track: NlaTrack) {
        self.tracks.push(track);
    }

    /// Evaluate a single `channel` across all tracks in bottom-to-top order.
    pub fn evaluate_channel(&self, channel: &str, time: f32, base: f32) -> f32 {
        let mut acc = base;
        for track in &self.tracks {
            acc = track.evaluate_channel(channel, time, acc);
        }
        acc
    }

    /// Evaluate all channels across all tracks in bottom-to-top order.
    pub fn evaluate_all(
        &self,
        time: f32,
        base: &BTreeMap<String, f32>,
    ) -> BTreeMap<String, f32> {
        let mut acc = base.clone();
        for track in &self.tracks {
            acc = track.evaluate_all(time, &acc);
        }
        acc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_newton_raphson_matches_parametric_samples() {
        // S-curve Bezier from (0, 0) to (2, 10) with asymmetric handles.
        let p0 = [0.0, 0.0];
        let p1 = [0.4, 8.0];
        let p2 = [1.8, 2.0];
        let p3 = [2.0, 10.0];

        let mut curve = FCurve::new("arm.x");
        curve.insert_keyframe(Keyframe::bezier(0.0, 0.0, [0.0, 0.0], p1));
        curve.insert_keyframe(Keyframe::bezier(2.0, 10.0, p2, [2.0, 10.0]));

        // Verify at 19 parametric u samples that Y(u) == curve.evaluate(X(u)).
        for step in 0..=20 {
            let u = step as f32 / 20.0;
            let t = cubic_bezier_1d(p0[0], p1[0], p2[0], p3[0], u);
            let expected_y = cubic_bezier_1d(p0[1], p1[1], p2[1], p3[1], u);
            let actual_y = curve.evaluate(t);
            assert!(
                (actual_y - expected_y).abs() < 1e-4,
                "Bezier mismatch at u={u}, t={t}: expected {expected_y}, got {actual_y}"
            );
        }
    }

    #[test]
    fn catmull_rom_auto_handles_pass_through_knots_smoothly() {
        let mut curve = FCurve::new("height");
        curve.insert_keyframe(Keyframe::linear(0.0, 0.0));
        curve.insert_keyframe(Keyframe::linear(1.0, 2.0));
        curve.insert_keyframe(Keyframe::linear(2.0, 0.0));
        curve.insert_keyframe(Keyframe::linear(3.0, 2.0));
        curve.compute_catmull_rom_handles();

        // Exact knot interpolation.
        assert!((curve.evaluate(0.0) - 0.0).abs() < 1e-5);
        assert!((curve.evaluate(1.0) - 2.0).abs() < 1e-5);
        assert!((curve.evaluate(2.0) - 0.0).abs() < 1e-5);
        assert!((curve.evaluate(3.0) - 2.0).abs() < 1e-5);

        // Interior knot 1 has zero tangent slope (symmetric neighbors 0 and 0).
        let k1 = &curve.keyframes[1];
        assert!((k1.handle_left[1] - 2.0).abs() < 1e-5);
        assert!((k1.handle_right[1] - 2.0).abs() < 1e-5);

        // Midpoint between (1, 2) and (2, 0) with zero slopes at both ends is 1.0.
        assert!((curve.evaluate(1.5) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn extrapolation_hold_linear_cycle_pingpong() {
        // Linear ramp from (1, 10) to (3, 30) -> slope = 10, span = 2.
        let make_curve = |extrap| {
            let mut c = FCurve::new("val").with_extrapolation(extrap);
            c.insert_keyframe(Keyframe::linear(1.0, 10.0));
            c.insert_keyframe(Keyframe::linear(3.0, 30.0));
            c
        };

        let hold = make_curve(Extrapolation::Hold);
        assert!((hold.evaluate(0.0) - 10.0).abs() < 1e-5);
        assert!((hold.evaluate(5.0) - 30.0).abs() < 1e-5);

        let linear = make_curve(Extrapolation::Linear);
        assert!((linear.evaluate(0.0) - 0.0).abs() < 1e-5);
        assert!((linear.evaluate(4.0) - 40.0).abs() < 1e-5);

        let cycle = make_curve(Extrapolation::Cycle);
        // t = 3.5 wraps to 1.5 -> 15.0; t = 0.5 wraps to 2.5 -> 25.0.
        assert!((cycle.evaluate(3.5) - 15.0).abs() < 1e-5);
        assert!((cycle.evaluate(0.5) - 25.0).abs() < 1e-5);

        let pingpong = make_curve(Extrapolation::PingPong);
        // Forward [1,3]: 10 -> 30. Reverse [3,5]: 30 -> 10.
        assert!((pingpong.evaluate(3.5) - 25.0).abs() < 1e-5);
        assert!((pingpong.evaluate(4.5) - 15.0).abs() < 1e-5);
        // Before start: [ -1, 1 ] mirrors backward from 10 up to 30 at -1.
        assert!((pingpong.evaluate(0.5) - 15.0).abs() < 1e-5);
        assert!((pingpong.evaluate(-1.0) - 30.0).abs() < 1e-5);
    }

    #[test]
    fn constant_and_linear_interpolation_modes() {
        let mut c = FCurve::new("step");
        c.insert_keyframe(Keyframe::constant(0.0, 1.0));
        c.insert_keyframe(Keyframe::linear(1.0, 5.0));
        c.insert_keyframe(Keyframe::linear(2.0, 9.0));

        assert!((c.evaluate(0.0) - 1.0).abs() < 1e-6);
        assert!((c.evaluate(0.999) - 1.0).abs() < 1e-6);
        assert!((c.evaluate(1.0) - 5.0).abs() < 1e-6);
        assert!((c.evaluate(1.5) - 7.0).abs() < 1e-6);
    }

    #[test]
    fn nla_layered_blending_replace_add_multiply_with_easing() {
        let mut base_clip = ActionClip::new("base");
        let mut c_base = FCurve::new("pos.x");
        c_base.insert_keyframe(Keyframe::linear(0.0, 10.0));
        c_base.insert_keyframe(Keyframe::linear(10.0, 10.0));
        base_clip.add_curve(c_base);

        let mut add_clip = ActionClip::new("additive_bob");
        let mut c_add = FCurve::new("pos.x");
        c_add.insert_keyframe(Keyframe::linear(0.0, 4.0));
        c_add.insert_keyframe(Keyframe::linear(10.0, 4.0));
        add_clip.add_curve(c_add);

        let mut mul_clip = ActionClip::new("scale_mod");
        let mut c_mul = FCurve::new("pos.x");
        c_mul.insert_keyframe(Keyframe::linear(0.0, 0.5));
        c_mul.insert_keyframe(Keyframe::linear(10.0, 0.5));
        mul_clip.add_curve(c_mul);

        let mut t0 = NlaTrack::new("base_track");
        t0.add_strip(
            NlaStrip::new("base_strip", base_clip, 0.0, 10.0)
                .with_blend_mode(NlaBlendMode::Replace)
                .with_ease(2.0, 2.0),
        );

        let mut t1 = NlaTrack::new("add_track");
        t1.add_strip(
            NlaStrip::new("add_strip", add_clip, 2.0, 8.0)
                .with_blend_mode(NlaBlendMode::Add)
                .with_influence(0.5),
        );

        let mut t2 = NlaTrack::new("mul_track");
        t2.add_strip(
            NlaStrip::new("mul_strip", mul_clip, 4.0, 6.0)
                .with_blend_mode(NlaBlendMode::Multiply)
                .with_influence(1.0),
        );

        let mut stack = NlaStack::new();
        stack.add_track(t0);
        stack.add_track(t1);
        stack.add_track(t2);

        // At t = 0.0: base_strip ease_in weight = 0 -> stays at base value 2.0.
        assert!((stack.evaluate_channel("pos.x", 0.0, 2.0) - 2.0).abs() < 1e-5);

        // At t = 1.0: midpoint of ease_in (2.0s) -> smoothstep(0.5) = 0.5 -> lerp(2.0, 10.0, 0.5) = 6.0.
        assert!((stack.evaluate_channel("pos.x", 1.0, 2.0) - 6.0).abs() < 1e-5);

        // At t = 3.0: base_strip full (10.0), add_strip active (+4.0 * 0.5 = +2.0) -> 12.0.
        assert!((stack.evaluate_channel("pos.x", 3.0, 2.0) - 12.0).abs() < 1e-5);

        // At t = 5.0: base (10.0) + add (2.0) = 12.0, then mul (0.5) -> 6.0.
        assert!((stack.evaluate_channel("pos.x", 5.0, 2.0) - 6.0).abs() < 1e-5);

        // At t = 9.0: midpoint of base ease_out (8..10) -> smoothstep(0.5) = 0.5 -> lerp(2.0, 10.0, 0.5) = 6.0.
        assert!((stack.evaluate_channel("pos.x", 9.0, 2.0) - 6.0).abs() < 1e-5);
    }
}
