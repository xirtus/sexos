// SPDX-License-Identifier: GPL-3.0-only
//! Bezier Keyframe Animation Engine.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - Multi-property keyframe tracks (`PosX`, `PosY`, `Scale`, `Rotation`, `Opacity`,
//!   `Volume`, `Crop`, plus per-edge crop properties `CropLeft`/`CropRight`/`CropTop`/`CropBottom`).
//! - Interpolation modes: `Linear`, `Hold`, `EaseIn`, `EaseOut`, `EaseInOut`, and
//!   custom cubic Bezier handles (`BezierHandles`) supporting overshoot/anticipation.
//! - Guaranteed **O(log N)** frame & subframe evaluation via binary search on sorted
//!   keyframe arrays, plus hybrid Newton-Raphson + bisection cubic Bezier root solver
//!   using pure `core` floating-point arithmetic (no `std` required).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Animatable clip property channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnimProperty {
    PosX,
    PosY,
    Scale,
    Rotation,
    Opacity,
    Volume,
    Crop,
    CropLeft,
    CropRight,
    CropTop,
    CropBottom,
}

impl AnimProperty {
    /// Identity/default value for this property when no keyframes are present.
    #[inline]
    pub const fn default_value(self) -> f32 {
        match self {
            AnimProperty::PosX => 0.0,
            AnimProperty::PosY => 0.0,
            AnimProperty::Scale => 1.0,
            AnimProperty::Rotation => 0.0,
            AnimProperty::Opacity => 1.0,
            AnimProperty::Volume => 1.0,
            AnimProperty::Crop
            | AnimProperty::CropLeft
            | AnimProperty::CropRight
            | AnimProperty::CropTop
            | AnimProperty::CropBottom => 0.0,
        }
    }
}

/// Normalized cubic Bezier handles between two keyframes:
/// `P0 = (0, 0)`, `P1 = (out_x, out_y)`, `P2 = (in_x, in_y)`, `P3 = (1, 1)`.
///
/// `out_x` and `in_x` are clamped to `[0.0, 1.0]` so `B_x(t)` is monotonic in time;
/// `out_y` and `in_y` are unconstrained to support springy overshoot & anticipation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BezierHandles {
    pub out_x: f32,
    pub out_y: f32,
    pub in_x: f32,
    pub in_y: f32,
}

impl BezierHandles {
    /// CSS/NLE standard Ease-In `(0.42, 0.0, 1.0, 1.0)`.
    pub const EASE_IN: Self = Self {
        out_x: 0.42,
        out_y: 0.0,
        in_x: 1.0,
        in_y: 1.0,
    };

    /// CSS/NLE standard Ease-Out `(0.0, 0.0, 0.58, 1.0)`.
    pub const EASE_OUT: Self = Self {
        out_x: 0.0,
        out_y: 0.0,
        in_x: 0.58,
        in_y: 1.0,
    };

    /// CSS/NLE standard Ease-In-Out `(0.42, 0.0, 0.58, 1.0)`.
    pub const EASE_IN_OUT: Self = Self {
        out_x: 0.42,
        out_y: 0.0,
        in_x: 0.58,
        in_y: 1.0,
    };

    /// Constructs custom Bezier handles, clamping X coordinates to `[0.0, 1.0]`.
    #[inline]
    pub fn new(out_x: f32, out_y: f32, in_x: f32, in_y: f32) -> Self {
        Self {
            out_x: out_x.clamp(0.0, 1.0),
            out_y,
            in_x: in_x.clamp(0.0, 1.0),
            in_y,
        }
    }
}

/// Interpolation curve from a keyframe to the next keyframe.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CurveInterpolation {
    #[default]
    Linear,
    /// Constant step: holds the left keyframe's value until the exact frame of the next keyframe.
    Hold,
    EaseIn,
    EaseOut,
    EaseInOut,
    Bezier(BezierHandles),
}

/// A single keyframe on a [`KeyframeTrack`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    pub frame: u64,
    pub value: f32,
    pub interpolation: CurveInterpolation,
}

impl Keyframe {
    #[inline]
    pub const fn new(frame: u64, value: f32, interpolation: CurveInterpolation) -> Self {
        Self {
            frame,
            value,
            interpolation,
        }
    }
}

/// Evaluates a 1D cubic Bezier curve `B(t)` with endpoints `0` and `1` and control values `p1, p2`.
#[inline]
fn cubic_bezier_1d(t: f64, p1: f64, p2: f64) -> f64 {
    let u = 1.0 - t;
    let tt = t * t;
    let uu = u * u;
    3.0 * uu * t * p1 + 3.0 * u * tt * p2 + tt * t
}

/// First derivative `B'(t)` of `cubic_bezier_1d`.
#[inline]
fn cubic_bezier_deriv(t: f64, p1: f64, p2: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// `no_std`-safe absolute value for `f64`.
#[inline]
fn abs_f64(x: f64) -> f64 {
    if x < 0.0 { -x } else { x }
}

/// Evaluates `B_y(t)` at normalized time `u in [0.0, 1.0]` for `handles` by solving
/// `B_x(t) = u` via Newton-Raphson with bracketed bisection fallback (`no_std`-safe).
pub fn evaluate_cubic_bezier(u: f64, handles: BezierHandles) -> f64 {
    let u = u.clamp(0.0, 1.0);
    if u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }

    let x1 = (handles.out_x as f64).clamp(0.0, 1.0);
    let y1 = handles.out_y as f64;
    let x2 = (handles.in_x as f64).clamp(0.0, 1.0);
    let y2 = handles.in_y as f64;

    // Fast path for exact diagonal linear handles.
    if abs_f64(x1 - y1) < 1e-9 && abs_f64(x2 - y2) < 1e-9 && abs_f64(x1 - x2) < 1e-9 {
        return u;
    }

    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    let mut t = u;

    for _ in 0..16 {
        let x = cubic_bezier_1d(t, x1, x2);
        let err = x - u;
        if abs_f64(err) < 1e-8 {
            break;
        }
        if err < 0.0 {
            lo = t;
        } else {
            hi = t;
        }

        let dx = cubic_bezier_deriv(t, x1, x2);
        if abs_f64(dx) > 1e-7 {
            let next = t - err / dx;
            if next > lo && next < hi {
                t = next;
                continue;
            }
        }
        t = 0.5 * (lo + hi);
    }

    cubic_bezier_1d(t, y1, y2)
}

/// Evaluates an interpolation mode at normalized progress `u in [0.0, 1.0]`.
#[inline]
pub fn evaluate_curve(u: f64, interp: CurveInterpolation) -> f64 {
    let u = u.clamp(0.0, 1.0);
    match interp {
        CurveInterpolation::Linear => u,
        CurveInterpolation::Hold => {
            if u >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        CurveInterpolation::EaseIn => evaluate_cubic_bezier(u, BezierHandles::EASE_IN),
        CurveInterpolation::EaseOut => evaluate_cubic_bezier(u, BezierHandles::EASE_OUT),
        CurveInterpolation::EaseInOut => evaluate_cubic_bezier(u, BezierHandles::EASE_IN_OUT),
        CurveInterpolation::Bezier(h) => evaluate_cubic_bezier(u, h),
    }
}

/// Sorted keyframe track for a single [`AnimProperty`] with **O(log N)** evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyframeTrack {
    pub property: AnimProperty,
    pub default_value: f32,
    keyframes: Vec<Keyframe>,
}

impl KeyframeTrack {
    /// Creates an empty track using `property.default_value()`.
    pub fn new(property: AnimProperty) -> Self {
        Self {
            property,
            default_value: property.default_value(),
            keyframes: Vec::new(),
        }
    }

    /// Creates an empty track with a custom fallback value.
    pub fn with_default(property: AnimProperty, default_value: f32) -> Self {
        Self {
            property,
            default_value,
            keyframes: Vec::new(),
        }
    }

    /// Inserts or replaces a keyframe at `kf.frame`, maintaining strict ascending frame order.
    pub fn insert(&mut self, kf: Keyframe) {
        match self.keyframes.binary_search_by_key(&kf.frame, |k| k.frame) {
            Ok(idx) => self.keyframes[idx] = kf,
            Err(idx) => self.keyframes.insert(idx, kf),
        }
    }

    /// Removes the keyframe at `frame`, returning it if present.
    pub fn remove(&mut self, frame: u64) -> Option<Keyframe> {
        let idx = self
            .keyframes
            .binary_search_by_key(&frame, |k| k.frame)
            .ok()?;
        Some(self.keyframes.remove(idx))
    }

    /// Returns the sorted slice of keyframes.
    #[inline]
    pub fn keyframes(&self) -> &[Keyframe] {
        &self.keyframes
    }

    /// Number of keyframes on this track.
    #[inline]
    pub fn len(&self) -> usize {
        self.keyframes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.keyframes.is_empty()
    }

    /// Evaluates the track at integer timeline `frame` in **O(log N)** time.
    pub fn evaluate(&self, frame: u64) -> f32 {
        let n = self.keyframes.len();
        if n == 0 {
            return self.default_value;
        }
        if frame <= self.keyframes[0].frame {
            return self.keyframes[0].value;
        }
        if frame >= self.keyframes[n - 1].frame {
            return self.keyframes[n - 1].value;
        }

        match self.keyframes.binary_search_by_key(&frame, |k| k.frame) {
            Ok(idx) => self.keyframes[idx].value,
            Err(right_idx) => {
                let left = &self.keyframes[right_idx - 1];
                let right = &self.keyframes[right_idx];
                let span = (right.frame - left.frame) as f64;
                let u = (frame - left.frame) as f64 / span;
                let eased = evaluate_curve(u, left.interpolation);
                (left.value as f64 + (right.value as f64 - left.value as f64) * eased) as f32
            }
        }
    }

    /// Evaluates the track at fractional subframe time `frame` in **O(log N)** time.
    pub fn evaluate_subframe(&self, frame: f64) -> f32 {
        let n = self.keyframes.len();
        if n == 0 {
            return self.default_value;
        }
        if frame <= self.keyframes[0].frame as f64 {
            return self.keyframes[0].value;
        }
        if frame >= self.keyframes[n - 1].frame as f64 {
            return self.keyframes[n - 1].value;
        }

        let right_idx = self.keyframes.partition_point(|k| (k.frame as f64) <= frame);
        let left = &self.keyframes[right_idx - 1];
        if abs_f64(left.frame as f64 - frame) < 1e-12 {
            return left.value;
        }
        let right = &self.keyframes[right_idx];
        let span = (right.frame - left.frame) as f64;
        let u = (frame - left.frame as f64) / span;
        let eased = evaluate_curve(u, left.interpolation);
        (left.value as f64 + (right.value as f64 - left.value as f64) * eased) as f32
    }

    /// Shifts all keyframes at or after `from_frame` by `delta` (e.g. during a ripple edit).
    pub fn shift_after(&mut self, from_frame: u64, delta: i64) {
        if delta == 0 || self.keyframes.is_empty() {
            return;
        }
        for kf in &mut self.keyframes {
            if kf.frame >= from_frame {
                kf.frame = if delta >= 0 {
                    kf.frame.saturating_add(delta as u64)
                } else {
                    kf.frame.saturating_sub(delta.unsigned_abs())
                };
            }
        }
        // Re-sort and deduplicate in case negative shift collided two keyframes (later wins).
        self.keyframes.sort_by_key(|k| k.frame);
        let mut deduped: Vec<Keyframe> = Vec::with_capacity(self.keyframes.len());
        for kf in self.keyframes.drain(..) {
            if let Some(last) = deduped.last_mut() {
                if last.frame == kf.frame {
                    *last = kf;
                    continue;
                }
            }
            deduped.push(kf);
        }
        self.keyframes = deduped;
    }

    /// Samples the curve across `[start_frame, end_frame]` at `samples` evenly spaced points
    /// for UI curve-editor plotting.
    pub fn sample_curve(&self, start_frame: u64, end_frame: u64, samples: usize) -> Vec<(f64, f32)> {
        if samples == 0 || end_frame < start_frame {
            return Vec::new();
        }
        if samples == 1 || start_frame == end_frame {
            let f = start_frame as f64;
            return alloc::vec![(f, self.evaluate_subframe(f))];
        }
        let span = (end_frame - start_frame) as f64;
        let denom = (samples - 1) as f64;
        let mut out = Vec::with_capacity(samples);
        for i in 0..samples {
            let f = start_frame as f64 + span * (i as f64 / denom);
            out.push((f, self.evaluate_subframe(f)));
        }
        out
    }
}

/// Snapshot of all evaluated animation properties at a specific timeline frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EvaluatedProperties {
    pub pos_x: f32,
    pub pos_y: f32,
    pub scale: f32,
    pub rotation: f32,
    pub opacity: f32,
    pub volume: f32,
    pub crop: f32,
    pub crop_left: f32,
    pub crop_right: f32,
    pub crop_top: f32,
    pub crop_bottom: f32,
}

impl Default for EvaluatedProperties {
    fn default() -> Self {
        Self {
            pos_x: AnimProperty::PosX.default_value(),
            pos_y: AnimProperty::PosY.default_value(),
            scale: AnimProperty::Scale.default_value(),
            rotation: AnimProperty::Rotation.default_value(),
            opacity: AnimProperty::Opacity.default_value(),
            volume: AnimProperty::Volume.default_value(),
            crop: AnimProperty::Crop.default_value(),
            crop_left: AnimProperty::CropLeft.default_value(),
            crop_right: AnimProperty::CropRight.default_value(),
            crop_top: AnimProperty::CropTop.default_value(),
            crop_bottom: AnimProperty::CropBottom.default_value(),
        }
    }
}

/// Multi-property keyframe container attached to a clip or layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipKeyframes {
    tracks: BTreeMap<AnimProperty, KeyframeTrack>,
}

impl ClipKeyframes {
    pub fn new() -> Self {
        Self {
            tracks: BTreeMap::new(),
        }
    }

    /// Inserts or updates a keyframe on `property`'s track.
    pub fn set_keyframe(&mut self, property: AnimProperty, kf: Keyframe) {
        self.tracks
            .entry(property)
            .or_insert_with(|| KeyframeTrack::new(property))
            .insert(kf);
    }

    /// Removes a keyframe at `frame` from `property`'s track.
    pub fn remove_keyframe(&mut self, property: AnimProperty, frame: u64) -> Option<Keyframe> {
        self.tracks.get_mut(&property)?.remove(frame)
    }

    /// Returns a reference to `property`'s track if present.
    pub fn track(&self, property: AnimProperty) -> Option<&KeyframeTrack> {
        self.tracks.get(&property)
    }

    /// Evaluates a single `property` at `frame` in **O(log N)** time.
    pub fn evaluate(&self, property: AnimProperty, frame: u64) -> f32 {
        match self.tracks.get(&property) {
            Some(t) => t.evaluate(frame),
            None => property.default_value(),
        }
    }

    /// Evaluates a single `property` at fractional subframe `frame` in **O(log N)** time.
    pub fn evaluate_subframe(&self, property: AnimProperty, frame: f64) -> f32 {
        match self.tracks.get(&property) {
            Some(t) => t.evaluate_subframe(frame),
            None => property.default_value(),
        }
    }

    /// Evaluates all animation properties at `frame`.
    pub fn evaluate_all(&self, frame: u64) -> EvaluatedProperties {
        EvaluatedProperties {
            pos_x: self.evaluate(AnimProperty::PosX, frame),
            pos_y: self.evaluate(AnimProperty::PosY, frame),
            scale: self.evaluate(AnimProperty::Scale, frame),
            rotation: self.evaluate(AnimProperty::Rotation, frame),
            opacity: self.evaluate(AnimProperty::Opacity, frame),
            volume: self.evaluate(AnimProperty::Volume, frame),
            crop: self.evaluate(AnimProperty::Crop, frame),
            crop_left: self.evaluate(AnimProperty::CropLeft, frame),
            crop_right: self.evaluate(AnimProperty::CropRight, frame),
            crop_top: self.evaluate(AnimProperty::CropTop, frame),
            crop_bottom: self.evaluate(AnimProperty::CropBottom, frame),
        }
    }

    /// Shifts all tracks' keyframes at or after `from_frame` by `delta`.
    pub fn shift_after(&mut self, from_frame: u64, delta: i64) {
        for track in self.tracks.values_mut() {
            track.shift_after(from_frame, delta);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_hold_and_standard_easings_evaluate_accurately() {
        let mut tr = KeyframeTrack::new(AnimProperty::Opacity);
        tr.insert(Keyframe::new(0, 0.0, CurveInterpolation::Linear));
        tr.insert(Keyframe::new(100, 1.0, CurveInterpolation::Hold));
        tr.insert(Keyframe::new(200, 0.25, CurveInterpolation::EaseInOut));
        tr.insert(Keyframe::new(300, 1.0, CurveInterpolation::Linear));

        // Clamping before/after endpoints
        assert!((tr.evaluate(0) - 0.0).abs() < 1e-6);
        assert!((tr.evaluate(50) - 0.5).abs() < 1e-6);
        assert!((tr.evaluate(100) - 1.0).abs() < 1e-6);

        // Hold stays at 1.0 until frame 200
        assert!((tr.evaluate(150) - 1.0).abs() < 1e-6);
        assert!((tr.evaluate(199) - 1.0).abs() < 1e-6);
        assert!((tr.evaluate(200) - 0.25).abs() < 1e-6);

        // EaseInOut is symmetric around midpoint (250 -> midpoint 0.625)
        let mid = tr.evaluate(250);
        assert!((mid - 0.625).abs() < 1e-4, "mid={mid}");
        assert!((tr.evaluate(400) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn ease_in_ease_out_and_custom_bezier_overshoot_behave_as_expected() {
        let ei_25 = evaluate_curve(0.25, CurveInterpolation::EaseIn);
        let eo_25 = evaluate_curve(0.25, CurveInterpolation::EaseOut);
        assert!(ei_25 < 0.25, "EaseIn should start slower than linear: {ei_25}");
        assert!(eo_25 > 0.25, "EaseOut should start faster than linear: {eo_25}");

        // Custom overshoot Bezier (y1 = 1.6, y2 = 1.6) exceeds 1.0 mid-curve and lands on 1.0
        let spring = BezierHandles::new(0.2, 1.6, 0.6, 1.6);
        let peak = evaluate_cubic_bezier(0.5, spring);
        assert!(peak > 1.0, "expected overshoot > 1.0, got {peak}");
        assert!((evaluate_cubic_bezier(0.0, spring) - 0.0).abs() < 1e-9);
        assert!((evaluate_cubic_bezier(1.0, spring) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn o_log_n_binary_search_scales_and_handles_out_of_order_inserts() {
        let mut tr = KeyframeTrack::new(AnimProperty::PosX);
        // Insert 1024 keyframes in reverse order to verify sorting + binary search
        for i in (0..1024u64).rev() {
            tr.insert(Keyframe::new(i * 10, (i * 2) as f32, CurveInterpolation::Linear));
        }
        assert_eq!(tr.len(), 1024);
        assert!((tr.evaluate(5005) - 1001.0).abs() < 1e-4);
        assert!((tr.evaluate_subframe(5002.5) - 1000.5).abs() < 1e-4);

        // Overwriting an existing keyframe keeps length unchanged
        tr.insert(Keyframe::new(5000, 9999.0, CurveInterpolation::Hold));
        assert_eq!(tr.len(), 1024);
        assert!((tr.evaluate(5005) - 9999.0).abs() < 1e-4);
    }

    #[test]
    fn multi_property_clip_keyframes_evaluates_all_channels_and_ripples() {
        let mut anim = ClipKeyframes::new();
        anim.set_keyframe(AnimProperty::PosX, Keyframe::new(0, 0.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::PosX, Keyframe::new(60, 120.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::PosY, Keyframe::new(0, -10.0, CurveInterpolation::EaseOut));
        anim.set_keyframe(AnimProperty::PosY, Keyframe::new(60, 10.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Scale, Keyframe::new(0, 1.0, CurveInterpolation::EaseInOut));
        anim.set_keyframe(AnimProperty::Scale, Keyframe::new(60, 1.5, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Rotation, Keyframe::new(0, 0.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Rotation, Keyframe::new(60, 90.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Volume, Keyframe::new(0, 1.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Volume, Keyframe::new(60, 0.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Crop, Keyframe::new(0, 0.0, CurveInterpolation::Linear));
        anim.set_keyframe(AnimProperty::Crop, Keyframe::new(60, 0.2, CurveInterpolation::Linear));

        let mid = anim.evaluate_all(30);
        assert!((mid.pos_x - 60.0).abs() < 1e-4);
        assert!(mid.pos_y > 0.0); // EaseOut is past midpoint at t=0.5
        assert!((mid.scale - 1.25).abs() < 1e-3);
        assert!((mid.rotation - 45.0).abs() < 1e-4);
        assert!((mid.opacity - 1.0).abs() < 1e-6); // untouched channel uses default 1.0
        assert!((mid.volume - 0.5).abs() < 1e-4);
        assert!((mid.crop - 0.1).abs() < 1e-4);

        // Shift keyframes after frame 10 by +30 frames (ripple insert)
        anim.shift_after(10, 30);
        // Frame 0 stays at 0, frame 60 moved to 90 -> midpoint is now at frame 45
        assert!((anim.evaluate(AnimProperty::PosX, 45) - 60.0).abs() < 1e-4);

        // Curve sampling produces requested count
        let pts = anim.track(AnimProperty::PosX).unwrap().sample_curve(0, 90, 10);
        assert_eq!(pts.len(), 10);
        assert!((pts[0].1 - 0.0).abs() < 1e-4);
        assert!((pts[9].1 - 120.0).abs() < 1e-4);
    }
}
