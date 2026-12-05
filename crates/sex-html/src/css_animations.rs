// SPDX-License-Identifier: GPL-3.0-only
//! CSS Transitions & `@keyframes` Animation Timeline with Compositor/Layout Invalidation
//! (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - [`TimingFunction`]: `Linear`, `Ease`, `EaseIn`, `EaseOut`, `EaseInOut`,
//!   `CubicBezier(x1, y1, x2, y2)`, and `Steps(n, StepPosition)`.
//! - [`FillMode`]: `None`, `Forwards`, `Backwards`, `Both`.
//! - [`PlaybackDirection`]: `Normal`, `Reverse`, `Alternate`, `AlternateReverse`.
//! - [`KeyframeTrack`] & [`KeyframeAnimation`]: multi-stop `@keyframes` interpolation
//!   over scalar (`f32`), color ([`Rgba`]), and 2D transform ([`Transform2d`]) values.
//! - [`CssTransition`]: property transitions with delay and mid-flight retargeting.
//! - [`AnimationTimeline`]: evaluates all running/filling animations and transitions at
//!   timestamp `t_ms` and emits per-node & global [`DirtyFlags`] invalidation bitmasks
//!   (`transform` / `opacity` stay strictly [`DirtyFlags::CompositeOnly`]).

use crate::css_modern::{cos_f32, sin_f32};
use crate::dom::NodeId;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::f32::consts::PI;
use core::ops::{BitAnd, BitOr, BitOrAssign};

// ---------------------------------------------------------------------------
// no_std float helpers
// ---------------------------------------------------------------------------

#[inline]
fn f32_abs(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

#[inline]
fn f32_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn f32_floor(x: f32) -> f32 {
    let i = x as i64 as f32;
    if x < i { i - 1.0 } else { i }
}

#[inline]
fn f64_floor(x: f64) -> f64 {
    let i = x as i64 as f64;
    if x < i { i - 1.0 } else { i }
}

// ===========================================================================
// 1. Dirty-Style / Layout / Paint / CompositeOnly Invalidation Bitmask
// ===========================================================================

/// Bitmask classifying which rendering pipeline stages an animation frame invalidates.
///
/// Compositor-only properties (`transform`, `opacity`, `translate`, `scale`, `rotate`)
/// emit strictly [`DirtyFlags::CompositeOnly`] without triggering style/layout/paint work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtyFlags(u8);

#[allow(non_upper_case_globals)]
impl DirtyFlags {
    /// No invalidation required.
    pub const None: Self = Self(0);
    /// Style cascade / computed style update required.
    pub const Style: Self = Self(1 << 0);
    /// Box geometry / layout reflow required.
    pub const Layout: Self = Self(1 << 1);
    /// Display-list repaint required (geometry unchanged).
    pub const Paint: Self = Self(1 << 2);
    /// Compositor-only property update (`transform`, `opacity`) — skips layout & paint.
    pub const CompositeOnly: Self = Self(1 << 3);

    /// Raw bit representation.
    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns `true` if no dirty bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if every bit in `other` is set in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if this invalidation can be handled exclusively on the compositor
    /// thread without triggering style, layout, or paint passes.
    #[inline]
    pub const fn is_compositor_only(self) -> bool {
        self.contains(Self::CompositeOnly)
            && !self.contains(Self::Style)
            && !self.contains(Self::Layout)
            && !self.contains(Self::Paint)
    }

    /// Returns `true` if layout reflow is required.
    #[inline]
    pub const fn needs_layout(self) -> bool {
        self.contains(Self::Layout)
    }

    /// Combines two [`DirtyFlags`] bitmasks.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for DirtyFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for DirtyFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for DirtyFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// Classifies a CSS property name into its required [`DirtyFlags`] invalidation bitmask.
///
/// - `transform`, `opacity`, `translate`, `scale`, `rotate` -> [`DirtyFlags::CompositeOnly`]
/// - Visual/paint properties (`color`, `background-color`, `border-color`, `box-shadow`, etc.)
///   -> `DirtyFlags::Style | DirtyFlags::Paint`
/// - Geometry/layout properties (`width`, `height`, `margin`, `padding`, `top`, `left`, etc.)
///   -> `DirtyFlags::Style | DirtyFlags::Layout | DirtyFlags::Paint`
pub fn classify_property_dirty_flags(property: &str) -> DirtyFlags {
    let p = property.trim();
    if p.eq_ignore_ascii_case("transform")
        || p.eq_ignore_ascii_case("opacity")
        || p.eq_ignore_ascii_case("translate")
        || p.eq_ignore_ascii_case("scale")
        || p.eq_ignore_ascii_case("rotate")
    {
        return DirtyFlags::CompositeOnly;
    }

    if p.eq_ignore_ascii_case("color")
        || p.eq_ignore_ascii_case("background-color")
        || p.eq_ignore_ascii_case("border-color")
        || p.eq_ignore_ascii_case("border-top-color")
        || p.eq_ignore_ascii_case("border-right-color")
        || p.eq_ignore_ascii_case("border-bottom-color")
        || p.eq_ignore_ascii_case("border-left-color")
        || p.eq_ignore_ascii_case("outline-color")
        || p.eq_ignore_ascii_case("box-shadow")
        || p.eq_ignore_ascii_case("text-shadow")
        || p.eq_ignore_ascii_case("visibility")
        || p.eq_ignore_ascii_case("border-radius")
        || p.eq_ignore_ascii_case("fill")
        || p.eq_ignore_ascii_case("stroke")
        || p.eq_ignore_ascii_case("filter")
        || p.eq_ignore_ascii_case("clip-path")
    {
        return DirtyFlags::Style | DirtyFlags::Paint;
    }

    DirtyFlags::Style | DirtyFlags::Layout | DirtyFlags::Paint
}

// ===========================================================================
// 2. Timing Functions, Fill Modes & Playback Directions
// ===========================================================================

/// Jump behavior for CSS `steps(n, <position>)` timing functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPosition {
    /// Jump occurs at `t = 0` (`jump-start` / `start`).
    JumpStart,
    /// Jump occurs at `t = 1` (`jump-end` / `end`).
    JumpEnd,
    /// No jump at either endpoint (`jump-none`).
    JumpNone,
    /// Jumps at both endpoints (`jump-both`).
    JumpBoth,
}

/// CSS Easing Level 1 timing function.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TimingFunction {
    #[default]
    Linear,
    /// `cubic-bezier(0.25, 0.1, 0.25, 1.0)`.
    Ease,
    /// `cubic-bezier(0.42, 0.0, 1.0, 1.0)`.
    EaseIn,
    /// `cubic-bezier(0.0, 0.0, 0.58, 1.0)`.
    EaseOut,
    /// `cubic-bezier(0.42, 0.0, 0.58, 1.0)`.
    EaseInOut,
    /// `cubic-bezier(x1, y1, x2, y2)` with `x1, x2 in [0.0, 1.0]`.
    CubicBezier(f32, f32, f32, f32),
    /// `steps(count, position)`.
    Steps(u32, StepPosition),
}

impl TimingFunction {
    /// Evaluates the easing curve at input progress `t in [0.0, 1.0]`.
    pub fn sample(self, t: f32) -> f32 {
        let t = f32_clamp(t, 0.0, 1.0);
        match self {
            TimingFunction::Linear => t,
            TimingFunction::Ease => solve_cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            TimingFunction::EaseIn => solve_cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            TimingFunction::EaseOut => solve_cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            TimingFunction::EaseInOut => solve_cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            TimingFunction::CubicBezier(x1, y1, x2, y2) => solve_cubic_bezier(x1, y1, x2, y2, t),
            TimingFunction::Steps(n, pos) => {
                if n == 0 {
                    return t;
                }
                let nf = n as f32;
                let mut current_step = f32_floor(t * nf);
                if matches!(pos, StepPosition::JumpStart | StepPosition::JumpBoth) {
                    current_step += 1.0;
                }
                let jumps = match pos {
                    StepPosition::JumpNone => (n.saturating_sub(1)).max(1) as f32,
                    StepPosition::JumpBoth => (n + 1) as f32,
                    StepPosition::JumpStart | StepPosition::JumpEnd => nf,
                };
                if t >= 1.0 {
                    return 1.0;
                }
                f32_clamp(current_step / jumps, 0.0, 1.0)
            }
        }
    }
}

fn solve_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bx = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u
    };
    let dbx = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * x1 + 6.0 * inv * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    let by = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * y1 + 3.0 * inv * u * u * y2 + u * u * u
    };

    let mut u = t;
    for _ in 0..8 {
        let err = bx(u) - t;
        if f32_abs(err) < 1e-6 {
            return by(u);
        }
        let d = dbx(u);
        if f32_abs(d) < 1e-6 {
            break;
        }
        u = f32_clamp(u - err / d, 0.0, 1.0);
    }

    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    u = t;
    for _ in 0..24 {
        let x = bx(u);
        if f32_abs(x - t) < 1e-6 {
            break;
        }
        if x < t {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    by(u)
}

/// CSS `animation-fill-mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillMode {
    /// Animation values apply only during the active phase.
    #[default]
    None,
    /// Retain final keyframe values after the animation completes.
    Forwards,
    /// Apply initial keyframe values during the pre-active delay period.
    Backwards,
    /// Apply both `Backwards` during delay and `Forwards` after completion.
    Both,
}

/// CSS `animation-direction`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackDirection {
    /// Play forwards (`0% -> 100%`) every iteration.
    #[default]
    Normal,
    /// Play backwards (`100% -> 0%`) every iteration.
    Reverse,
    /// Play forwards on even iterations (`0, 2, ...`) and backwards on odd iterations (`1, 3, ...`).
    Alternate,
    /// Play backwards on even iterations (`0, 2, ...`) and forwards on odd iterations (`1, 3, ...`).
    AlternateReverse,
}

impl PlaybackDirection {
    #[inline]
    fn apply(self, iteration_index: u64, progress: f32) -> f32 {
        let reversed = match self {
            PlaybackDirection::Normal => false,
            PlaybackDirection::Reverse => true,
            PlaybackDirection::Alternate => iteration_index % 2 == 1,
            PlaybackDirection::AlternateReverse => iteration_index % 2 == 0,
        };
        if reversed { 1.0 - progress } else { progress }
    }
}

/// CSS `animation-iteration-count`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IterationCount {
    /// Finite number of iterations (may be fractional, e.g. `1.5`).
    Finite(f32),
    /// Loops indefinitely.
    Infinite,
}

impl Default for IterationCount {
    fn default() -> Self {
        IterationCount::Finite(1.0)
    }
}

// ===========================================================================
// 3. Interpolatable Values (Scalar, Color, Transform)
// ===========================================================================

/// 8-bit sRGB + alpha color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn lerp(self, other: Self, p: f32) -> Self {
        let mix = |u: u8, v: u8| -> u8 {
            let val = (u as f32) + ((v as f32) - (u as f32)) * p;
            f32_clamp(val + 0.5, 0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }
}

/// Decomposed 2D CSS transform for artifact-free keyframe & transition interpolation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2d {
    pub translate_x: f32,
    pub translate_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotate_deg: f32,
}

impl Default for Transform2d {
    fn default() -> Self {
        Self::identity()
    }
}

impl Transform2d {
    pub const fn identity() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotate_deg: 0.0,
        }
    }

    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self {
            translate_x: tx,
            translate_y: ty,
            scale_x: 1.0,
            scale_y: 1.0,
            rotate_deg: 0.0,
        }
    }

    pub fn lerp(self, other: Self, p: f32) -> Self {
        Self {
            translate_x: self.translate_x + (other.translate_x - self.translate_x) * p,
            translate_y: self.translate_y + (other.translate_y - self.translate_y) * p,
            scale_x: self.scale_x + (other.scale_x - self.scale_x) * p,
            scale_y: self.scale_y + (other.scale_y - self.scale_y) * p,
            rotate_deg: self.rotate_deg + (other.rotate_deg - self.rotate_deg) * p,
        }
    }

    /// Composes `T(tx, ty) * R(rotate_deg) * S(sx, sy)` into a column-major 4x4 matrix.
    pub fn to_matrix_4x4(self) -> [f32; 16] {
        let rad = self.rotate_deg * (PI / 180.0);
        let c = cos_f32(rad);
        let s = sin_f32(rad);
        [
            c * self.scale_x,
            s * self.scale_x,
            0.0,
            0.0,
            -s * self.scale_y,
            c * self.scale_y,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            self.translate_x,
            self.translate_y,
            0.0,
            1.0,
        ]
    }
}

/// Interpolatable CSS property value produced by [`AnimationTimeline::sample`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnimatedValue {
    /// Numeric scalar (e.g. `opacity`, `width`, `height`, `font-size`, `border-radius`).
    Scalar(f32),
    /// RGBA color (e.g. `color`, `background-color`, `border-color`).
    Color(Rgba),
    /// Decomposed 2D CSS transform (`transform`).
    Transform(Transform2d),
}

impl AnimatedValue {
    /// Linearly interpolates between `self` and `other` at eased factor `p`.
    pub fn lerp(self, other: Self, p: f32) -> Self {
        match (self, other) {
            (AnimatedValue::Scalar(a), AnimatedValue::Scalar(b)) => {
                AnimatedValue::Scalar(a + (b - a) * p)
            }
            (AnimatedValue::Color(a), AnimatedValue::Color(b)) => {
                AnimatedValue::Color(a.lerp(b, p))
            }
            (AnimatedValue::Transform(a), AnimatedValue::Transform(b)) => {
                AnimatedValue::Transform(a.lerp(b, p))
            }
            // Discrete fallback for mismatched variants.
            (a, b) => {
                if p < 0.5 { a } else { b }
            }
        }
    }
}

// ===========================================================================
// 4. KeyframeTrack, KeyframeAnimation, CssTransition & AnimationTimeline
// ===========================================================================

/// A single stop along a [`KeyframeTrack`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    /// Normalized offset in `[0.0, 1.0]` (`0% = 0.0`, `100% = 1.0`).
    pub offset: f32,
    /// Property value at this keyframe stop.
    pub value: AnimatedValue,
    /// Optional per-segment timing function from this stop to the next stop.
    pub timing: Option<TimingFunction>,
}

impl Keyframe {
    pub const fn new(offset: f32, value: AnimatedValue) -> Self {
        Self {
            offset,
            value,
            timing: None,
        }
    }

    pub const fn with_timing(mut self, timing: TimingFunction) -> Self {
        self.timing = Some(timing);
        self
    }
}

/// An ordered property track inside a `@keyframes` animation.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyframeTrack {
    /// CSS property name animated by this track (e.g. `"opacity"`, `"transform"`, `"width"`).
    pub property: String,
    /// Sorted list of keyframe stops.
    pub keyframes: Vec<Keyframe>,
}

impl KeyframeTrack {
    /// Creates a new [`KeyframeTrack`], sorting stops by ascending `offset`.
    pub fn new(property: impl Into<String>, mut keyframes: Vec<Keyframe>) -> Self {
        keyframes.sort_by(|a, b| {
            a.offset
                .partial_cmp(&b.offset)
                .unwrap_or(core::cmp::Ordering::Equal)
        });
        Self {
            property: property.into(),
            keyframes,
        }
    }

    /// Evaluates the track at directed progress `progress in [0.0, 1.0]` using
    /// per-keyframe easing if present or `default_timing` otherwise.
    pub fn evaluate(&self, progress: f32, default_timing: TimingFunction) -> Option<AnimatedValue> {
        if self.keyframes.is_empty() {
            return None;
        }
        let p = f32_clamp(progress, 0.0, 1.0);
        if self.keyframes.len() == 1 || p <= self.keyframes[0].offset {
            return Some(self.keyframes[0].value);
        }
        let last = self.keyframes.last().unwrap();
        if p >= last.offset {
            return Some(last.value);
        }

        for pair in self.keyframes.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if p >= a.offset && p <= b.offset {
                let span = b.offset - a.offset;
                if span <= 1e-7 {
                    return Some(b.value);
                }
                let local_t = (p - a.offset) / span;
                let easing = a.timing.unwrap_or(default_timing);
                let eased = easing.sample(local_t);
                return Some(a.value.lerp(b.value, eased));
            }
        }
        Some(last.value)
    }

    /// Returns the [`DirtyFlags`] required when this track's property changes.
    pub fn dirty_flags(&self) -> DirtyFlags {
        classify_property_dirty_flags(&self.property)
    }
}

/// Opaque handle identifying a registered animation or transition in [`AnimationTimeline`].
pub type AnimationId = usize;

/// Running or filling `@keyframes` animation bound to a DOM node.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyframeAnimation {
    pub id: AnimationId,
    pub target: NodeId,
    pub name: String,
    pub tracks: Vec<KeyframeTrack>,
    pub start_time_ms: f64,
    pub delay_ms: f64,
    pub duration_ms: f64,
    pub iterations: IterationCount,
    pub timing: TimingFunction,
    pub fill_mode: FillMode,
    pub direction: PlaybackDirection,
    pub paused_at_ms: Option<f64>,
}

/// Evaluation phase of an animation at timestamp `t_ms`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SampleState {
    /// Animation has no visual effect at `t_ms` (e.g. before delay with `FillMode::None`).
    Inactive { still_pending: bool },
    /// Animation applies a value at directed progress `progress`, and may still be running.
    Active { progress: f32, running: bool },
}

impl KeyframeAnimation {
    fn sample_state(&self, t_ms: f64) -> SampleState {
        let effective_t = self.paused_at_ms.unwrap_or(t_ms);
        let local_time = effective_t - self.start_time_ms;

        // Before phase (in delay).
        if local_time < self.delay_ms {
            return match self.fill_mode {
                FillMode::Backwards | FillMode::Both => {
                    let directed = self.direction.apply(0, 0.0);
                    SampleState::Active {
                        progress: directed,
                        running: true,
                    }
                }
                FillMode::None | FillMode::Forwards => SampleState::Inactive {
                    still_pending: true,
                },
            };
        }

        let elapsed = local_time - self.delay_ms;

        // Zero-duration animation jumps straight to after phase.
        if self.duration_ms <= 0.0 {
            return match self.fill_mode {
                FillMode::Forwards | FillMode::Both => {
                    let directed = self.final_directed_progress();
                    SampleState::Active {
                        progress: directed,
                        running: false,
                    }
                }
                FillMode::None | FillMode::Backwards => SampleState::Inactive {
                    still_pending: false,
                },
            };
        }

        match self.iterations {
            IterationCount::Infinite => {
                let iter_idx = f64_floor(elapsed / self.duration_ms) as u64;
                let iter_prog = ((elapsed - (iter_idx as f64) * self.duration_ms) / self.duration_ms)
                    as f32;
                let directed = self.direction.apply(iter_idx, f32_clamp(iter_prog, 0.0, 1.0));
                SampleState::Active {
                    progress: directed,
                    running: true,
                }
            }
            IterationCount::Finite(count) => {
                let count = if count < 0.0 { 0.0 } else { count };
                let active_duration = (count as f64) * self.duration_ms;
                if elapsed < active_duration {
                    let iter_idx = f64_floor(elapsed / self.duration_ms) as u64;
                    let iter_prog = ((elapsed - (iter_idx as f64) * self.duration_ms)
                        / self.duration_ms) as f32;
                    let directed = self.direction.apply(iter_idx, f32_clamp(iter_prog, 0.0, 1.0));
                    SampleState::Active {
                        progress: directed,
                        running: true,
                    }
                } else {
                    match self.fill_mode {
                        FillMode::Forwards | FillMode::Both => {
                            let directed = self.final_directed_progress();
                            SampleState::Active {
                                progress: directed,
                                running: false,
                            }
                        }
                        FillMode::None | FillMode::Backwards => SampleState::Inactive {
                            still_pending: false,
                        },
                    }
                }
            }
        }
    }

    fn final_directed_progress(&self) -> f32 {
        match self.iterations {
            IterationCount::Infinite => self.direction.apply(0, 1.0),
            IterationCount::Finite(count) => {
                if count <= 0.0 {
                    return self.direction.apply(0, 0.0);
                }
                let floored = f32_floor(count);
                let frac = count - floored;
                if frac <= 1e-6 {
                    // Exact integer N >= 1 -> end of iteration (N - 1).
                    let last_iter = (floored as u64).saturating_sub(1);
                    self.direction.apply(last_iter, 1.0)
                } else {
                    // Fractional iteration (e.g. 1.5 -> iteration 1 at 0.5).
                    let last_iter = floored as u64;
                    self.direction.apply(last_iter, f32_clamp(frac, 0.0, 1.0))
                }
            }
        }
    }
}

/// Active CSS Transition interpolating a single property on `target` from `from` to `to`.
#[derive(Clone, Debug, PartialEq)]
pub struct CssTransition {
    pub id: AnimationId,
    pub target: NodeId,
    pub property: String,
    pub from: AnimatedValue,
    pub to: AnimatedValue,
    pub start_time_ms: f64,
    pub delay_ms: f64,
    pub duration_ms: f64,
    pub timing: TimingFunction,
}

impl CssTransition {
    /// Evaluates the transition at `t_ms`, returning `(interpolated_value, is_still_running)`.
    pub fn evaluate(&self, t_ms: f64) -> (AnimatedValue, bool) {
        let local_time = t_ms - self.start_time_ms;
        if local_time < self.delay_ms {
            return (self.from, true);
        }
        let elapsed = local_time - self.delay_ms;
        if self.duration_ms <= 0.0 || elapsed >= self.duration_ms {
            return (self.to, false);
        }
        let raw_t = f32_clamp((elapsed / self.duration_ms) as f32, 0.0, 1.0);
        let eased = self.timing.sample(raw_t);
        (self.from.lerp(self.to, eased), true)
    }

    pub fn dirty_flags(&self) -> DirtyFlags {
        classify_property_dirty_flags(&self.property)
    }
}

/// Result of sampling an [`AnimationTimeline`] at timestamp `t_ms`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimelineSample {
    /// Computed animated property values keyed by `(NodeId, property_name)`.
    pub values: BTreeMap<(NodeId, String), AnimatedValue>,
    /// Per-node invalidation bitmask emitted by active/filling animations & transitions.
    pub dirty_by_node: BTreeMap<NodeId, DirtyFlags>,
    /// Aggregated invalidation bitmask across all affected nodes.
    pub global_dirty: DirtyFlags,
    /// Number of animations/transitions still running (when `0`, the caller may stop ticking).
    pub active_count: usize,
}

impl TimelineSample {
    /// Looks up the sampled [`AnimatedValue`] for `(node, property)`.
    pub fn get(&self, node: NodeId, property: &str) -> Option<AnimatedValue> {
        self.values.get(&(node, String::from(property))).copied()
    }

    /// Returns the [`DirtyFlags`] emitted for `node` (or [`DirtyFlags::None`]).
    pub fn dirty_flags_for(&self, node: NodeId) -> DirtyFlags {
        self.dirty_by_node
            .get(&node)
            .copied()
            .unwrap_or(DirtyFlags::None)
    }
}

/// Coordinates CSS Transitions and `@keyframes` Animations across a DOM tree.
#[derive(Clone, Debug, Default)]
pub struct AnimationTimeline {
    next_id: AnimationId,
    animations: Vec<KeyframeAnimation>,
    transitions: Vec<CssTransition>,
}

impl AnimationTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a `@keyframes` animation on `target` and returns its [`AnimationId`].
    #[allow(clippy::too_many_arguments)]
    pub fn add_animation(
        &mut self,
        target: NodeId,
        name: impl Into<String>,
        tracks: Vec<KeyframeTrack>,
        start_time_ms: f64,
        delay_ms: f64,
        duration_ms: f64,
        iterations: IterationCount,
        timing: TimingFunction,
        fill_mode: FillMode,
        direction: PlaybackDirection,
    ) -> AnimationId {
        self.next_id += 1;
        let id = self.next_id;
        self.animations.push(KeyframeAnimation {
            id,
            target,
            name: name.into(),
            tracks,
            start_time_ms,
            delay_ms,
            duration_ms,
            iterations,
            timing,
            fill_mode,
            direction,
            paused_at_ms: None,
        });
        id
    }

    /// Starts (or retargets) a CSS Transition for `(target, property)`.
    ///
    /// If an existing transition is already running on `(target, property)`, it is
    /// replaced so mid-flight retargeting never produces conflicting samples.
    #[allow(clippy::too_many_arguments)]
    pub fn start_transition(
        &mut self,
        target: NodeId,
        property: impl Into<String>,
        from: AnimatedValue,
        to: AnimatedValue,
        start_time_ms: f64,
        delay_ms: f64,
        duration_ms: f64,
        timing: TimingFunction,
    ) -> AnimationId {
        let property = property.into();
        self.transitions
            .retain(|tr| !(tr.target == target && tr.property == property));
        self.next_id += 1;
        let id = self.next_id;
        self.transitions.push(CssTransition {
            id,
            target,
            property,
            from,
            to,
            start_time_ms,
            delay_ms,
            duration_ms,
            timing,
        });
        id
    }

    /// Pauses an animation at `t_ms`.
    pub fn pause_animation(&mut self, id: AnimationId, t_ms: f64) -> bool {
        if let Some(anim) = self.animations.iter_mut().find(|a| a.id == id) {
            if anim.paused_at_ms.is_none() {
                anim.paused_at_ms = Some(t_ms);
            }
            true
        } else {
            false
        }
    }

    /// Resumes a paused animation at `t_ms`, shifting `start_time_ms` by the paused interval.
    pub fn resume_animation(&mut self, id: AnimationId, t_ms: f64) -> bool {
        if let Some(anim) = self.animations.iter_mut().find(|a| a.id == id) {
            if let Some(paused_at) = anim.paused_at_ms.take() {
                anim.start_time_ms += t_ms - paused_at;
            }
            true
        } else {
            false
        }
    }

    /// Cancels and removes an animation or transition by [`AnimationId`].
    pub fn cancel(&mut self, id: AnimationId) -> bool {
        let before = self.animations.len() + self.transitions.len();
        self.animations.retain(|a| a.id != id);
        self.transitions.retain(|t| t.id != id);
        (self.animations.len() + self.transitions.len()) != before
    }

    /// Samples all transitions and `@keyframes` animations at timestamp `t_ms`,
    /// returning interpolated property values and dirty invalidation bitmasks.
    ///
    /// Per CSS Cascade Level 5, `@keyframes` animations take precedence over CSS
    /// transitions when both target the same `(NodeId, property)`.
    pub fn sample(&self, t_ms: f64) -> TimelineSample {
        let mut out = TimelineSample::default();

        // 1. Evaluate CSS Transitions.
        for tr in &self.transitions {
            let (val, running) = tr.evaluate(t_ms);
            if running {
                out.active_count += 1;
            }
            let flags = tr.dirty_flags();
            out.values.insert((tr.target, tr.property.clone()), val);
            *out.dirty_by_node.entry(tr.target).or_insert(DirtyFlags::None) |= flags;
            out.global_dirty |= flags;
        }

        // 2. Evaluate `@keyframes` Animations (higher cascade priority than transitions).
        for anim in &self.animations {
            match anim.sample_state(t_ms) {
                SampleState::Inactive { still_pending } => {
                    if still_pending {
                        out.active_count += 1;
                    }
                }
                SampleState::Active { progress, running } => {
                    if running {
                        out.active_count += 1;
                    }
                    for track in &anim.tracks {
                        if let Some(val) = track.evaluate(progress, anim.timing) {
                            let flags = track.dirty_flags();
                            out.values
                                .insert((anim.target, track.property.clone()), val);
                            *out.dirty_by_node
                                .entry(anim.target)
                                .or_insert(DirtyFlags::None) |= flags;
                            out.global_dirty |= flags;
                        }
                    }
                }
            }
        }

        out
    }

    /// Removes finished transitions and finished animations that do not hold a `Forwards`/`Both` fill.
    pub fn prune_finished(&mut self, t_ms: f64) {
        self.transitions.retain(|tr| tr.evaluate(t_ms).1);
        self.animations.retain(|anim| match anim.sample_state(t_ms) {
            SampleState::Inactive { still_pending } => still_pending,
            SampleState::Active { running, .. } => {
                running || matches!(anim.fill_mode, FillMode::Forwards | FillMode::Both)
            }
        });
    }
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        f32_abs(a - b) <= eps
    }

    #[test]
    fn keyframes_alternate_direction_and_fill_modes() {
        let mut timeline = AnimationTimeline::new();
        let node: NodeId = 10;

        let track = KeyframeTrack::new(
            "opacity",
            vec![
                Keyframe::new(0.0, AnimatedValue::Scalar(0.0)),
                Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
            ],
        );

        // 2 iterations, Alternate: iter 0 goes 0 -> 1, iter 1 goes 1 -> 0.
        // Delay = 100ms, duration = 200ms, FillMode::Both.
        timeline.add_animation(
            node,
            "pulse",
            vec![track],
            0.0,
            100.0,
            200.0,
            IterationCount::Finite(2.0),
            TimingFunction::Linear,
            FillMode::Both,
            PlaybackDirection::Alternate,
        );

        // Before delay (t = 50ms): FillMode::Both applies backwards initial value (0.0).
        let s_before = timeline.sample(50.0);
        assert_eq!(s_before.active_count, 1);
        assert_eq!(s_before.get(node, "opacity"), Some(AnimatedValue::Scalar(0.0)));

        // Midpoint of iteration 0 (t = 200ms -> elapsed 100ms -> 0.5 forward).
        let s_iter0 = timeline.sample(200.0);
        assert_eq!(s_iter0.get(node, "opacity"), Some(AnimatedValue::Scalar(0.5)));

        // Quarter into iteration 1 (t = 350ms -> elapsed 250ms -> iter 1, prog 0.25 -> reversed 0.75).
        let s_iter1 = timeline.sample(350.0);
        assert_eq!(s_iter1.get(node, "opacity"), Some(AnimatedValue::Scalar(0.75)));

        // After completion (t = 600ms): FillMode::Both holds end of iteration 1 (0.0).
        let s_after = timeline.sample(600.0);
        assert_eq!(s_after.active_count, 0);
        assert_eq!(s_after.get(node, "opacity"), Some(AnimatedValue::Scalar(0.0)));

        // Verify FillMode::None produces no value before delay or after completion.
        let mut t2 = AnimationTimeline::new();
        t2.add_animation(
            node,
            "fade",
            vec![KeyframeTrack::new(
                "opacity",
                vec![
                    Keyframe::new(0.0, AnimatedValue::Scalar(0.0)),
                    Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
                ],
            )],
            0.0,
            100.0,
            200.0,
            IterationCount::Finite(1.0),
            TimingFunction::Linear,
            FillMode::None,
            PlaybackDirection::Normal,
        );
        assert_eq!(t2.sample(50.0).get(node, "opacity"), None);
        assert_eq!(t2.sample(400.0).get(node, "opacity"), None);
    }

    #[test]
    fn dirty_flags_classify_compositor_only_vs_paint_vs_layout() {
        let mut timeline = AnimationTimeline::new();
        let compositor_node: NodeId = 1;
        let paint_node: NodeId = 2;
        let layout_node: NodeId = 3;

        // Compositor-only node animates both `transform` and `opacity`.
        timeline.add_animation(
            compositor_node,
            "slide-fade",
            vec![
                KeyframeTrack::new(
                    "transform",
                    vec![
                        Keyframe::new(0.0, AnimatedValue::Transform(Transform2d::translate(0.0, 0.0))),
                        Keyframe::new(1.0, AnimatedValue::Transform(Transform2d::translate(100.0, 40.0))),
                    ],
                ),
                KeyframeTrack::new(
                    "opacity",
                    vec![
                        Keyframe::new(0.0, AnimatedValue::Scalar(0.2)),
                        Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
                    ],
                ),
            ],
            0.0,
            0.0,
            1000.0,
            IterationCount::Finite(1.0),
            TimingFunction::Linear,
            FillMode::Forwards,
            PlaybackDirection::Normal,
        );

        // Paint-only node transitions `background-color`.
        timeline.start_transition(
            paint_node,
            "background-color",
            AnimatedValue::Color(Rgba::new(0, 0, 0, 255)),
            AnimatedValue::Color(Rgba::new(200, 100, 50, 255)),
            0.0,
            0.0,
            1000.0,
            TimingFunction::Linear,
        );

        // Layout node transitions `width`.
        timeline.start_transition(
            layout_node,
            "width",
            AnimatedValue::Scalar(100.0),
            AnimatedValue::Scalar(300.0),
            0.0,
            0.0,
            1000.0,
            TimingFunction::Linear,
        );

        let sample = timeline.sample(500.0);

        // Verify compositor-only classification.
        let comp_flags = sample.dirty_flags_for(compositor_node);
        assert_eq!(comp_flags, DirtyFlags::CompositeOnly);
        assert!(comp_flags.is_compositor_only());
        assert!(!comp_flags.needs_layout());

        // Verify paint-only classification (Style | Paint, no Layout).
        let paint_flags = sample.dirty_flags_for(paint_node);
        assert!(paint_flags.contains(DirtyFlags::Style | DirtyFlags::Paint));
        assert!(!paint_flags.needs_layout());
        assert!(!paint_flags.is_compositor_only());

        // Verify layout classification (Style | Layout | Paint).
        let layout_flags = sample.dirty_flags_for(layout_node);
        assert!(layout_flags.contains(DirtyFlags::Style | DirtyFlags::Layout | DirtyFlags::Paint));
        assert!(layout_flags.needs_layout());

        // Verify interpolated midpoint values.
        assert_eq!(
            sample.get(compositor_node, "transform"),
            Some(AnimatedValue::Transform(Transform2d::translate(50.0, 20.0)))
        );
        assert_eq!(
            sample.get(paint_node, "background-color"),
            Some(AnimatedValue::Color(Rgba::new(100, 50, 25, 255)))
        );
        assert_eq!(
            sample.get(layout_node, "width"),
            Some(AnimatedValue::Scalar(200.0))
        );
    }

    #[test]
    fn timing_functions_cubic_bezier_and_steps_and_pause_resume() {
        // EaseIn starts slow (y(0.5) < 0.5), EaseOut starts fast (y(0.5) > 0.5).
        assert!(TimingFunction::EaseIn.sample(0.5) < 0.4);
        assert!(TimingFunction::EaseOut.sample(0.5) > 0.6);
        assert!(approx_eq(TimingFunction::EaseInOut.sample(0.5), 0.5, 0.02));
        assert!(approx_eq(
            TimingFunction::CubicBezier(0.0, 0.0, 1.0, 1.0).sample(0.37),
            0.37,
            1e-4
        ));

        // Steps(4, JumpEnd): [0, 0.25) -> 0.0, [0.25, 0.5) -> 0.25, [0.5, 0.75) -> 0.5.
        assert!(approx_eq(
            TimingFunction::Steps(4, StepPosition::JumpEnd).sample(0.24),
            0.0,
            1e-5
        ));
        assert!(approx_eq(
            TimingFunction::Steps(4, StepPosition::JumpEnd).sample(0.51),
            0.5,
            1e-5
        ));
        // Steps(4, JumpStart): [0, 0.25) -> 0.25.
        assert!(approx_eq(
            TimingFunction::Steps(4, StepPosition::JumpStart).sample(0.1),
            0.25,
            1e-5
        ));

        // Pause & resume preserves timeline continuity.
        let mut timeline = AnimationTimeline::new();
        let id = timeline.add_animation(
            7,
            "grow",
            vec![KeyframeTrack::new(
                "width",
                vec![
                    Keyframe::new(0.0, AnimatedValue::Scalar(0.0)),
                    Keyframe::new(1.0, AnimatedValue::Scalar(100.0)),
                ],
            )],
            0.0,
            0.0,
            1000.0,
            IterationCount::Finite(1.0),
            TimingFunction::Linear,
            FillMode::Forwards,
            PlaybackDirection::Normal,
        );
        assert!(timeline.pause_animation(id, 250.0));
        // Even at t = 900ms, paused animation holds value at t = 250ms (25.0).
        assert_eq!(
            timeline.sample(900.0).get(7, "width"),
            Some(AnimatedValue::Scalar(25.0))
        );
        // Resume at t = 900ms, then sample at t = 1150ms (250ms more -> 50.0).
        assert!(timeline.resume_animation(id, 900.0));
        assert_eq!(
            timeline.sample(1150.0).get(7, "width"),
            Some(AnimatedValue::Scalar(50.0))
        );
    }

    #[test]
    fn transition_retargeting_and_transform_matrix_composition() {
        let mut timeline = AnimationTimeline::new();
        let node: NodeId = 42;

        timeline.start_transition(
            node,
            "opacity",
            AnimatedValue::Scalar(0.0),
            AnimatedValue::Scalar(1.0),
            0.0,
            0.0,
            1000.0,
            TimingFunction::Linear,
        );
        let mid = timeline.sample(500.0).get(node, "opacity").unwrap();
        assert_eq!(mid, AnimatedValue::Scalar(0.5));

        // Retarget from current value (0.5) back to 0.0 over 500ms starting at t = 500ms.
        timeline.start_transition(
            node,
            "opacity",
            mid,
            AnimatedValue::Scalar(0.0),
            500.0,
            0.0,
            500.0,
            TimingFunction::Linear,
        );
        assert_eq!(
            timeline.sample(750.0).get(node, "opacity"),
            Some(AnimatedValue::Scalar(0.25))
        );

        // Verify 90-degree rotation + translation 4x4 matrix.
        let tf = Transform2d {
            translate_x: 10.0,
            translate_y: 20.0,
            scale_x: 2.0,
            scale_y: 3.0,
            rotate_deg: 90.0,
        };
        let m = tf.to_matrix_4x4();
        assert!(approx_eq(m[0], 0.0, 1e-4));
        assert!(approx_eq(m[1], 2.0, 1e-4));
        assert!(approx_eq(m[4], -3.0, 1e-4));
        assert!(approx_eq(m[5], 0.0, 1e-4));
        assert!(approx_eq(m[12], 10.0, 1e-4));
        assert!(approx_eq(m[13], 20.0, 1e-4));
    }

    #[test]
    fn reverse_infinite_animation_cascade_priority_and_prune() {
        let mut timeline = AnimationTimeline::new();
        let node: NodeId = 5;

        // Transition on `opacity` (0 -> 1 over 1000ms).
        timeline.start_transition(
            node,
            "opacity",
            AnimatedValue::Scalar(0.0),
            AnimatedValue::Scalar(1.0),
            0.0,
            0.0,
            1000.0,
            TimingFunction::Linear,
        );

        // Infinite Reverse `@keyframes` animation on same `(node, "opacity")` takes priority.
        let inf_id = timeline.add_animation(
            node,
            "blink",
            vec![KeyframeTrack::new(
                "opacity",
                vec![
                    Keyframe::new(0.0, AnimatedValue::Scalar(0.0)),
                    Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
                ],
            )],
            0.0,
            0.0,
            400.0,
            IterationCount::Infinite,
            TimingFunction::Linear,
            FillMode::None,
            PlaybackDirection::Reverse,
        );

        // At t = 500ms: iter 1, progress 0.25 -> Reverse => 0.75 (overrides transition's 0.5).
        let sample = timeline.sample(500.0);
        assert_eq!(sample.get(node, "opacity"), Some(AnimatedValue::Scalar(0.75)));
        assert!(sample.dirty_flags_for(node).is_compositor_only());

        // After t = 1200ms, pruning drops finished transition but keeps infinite animation.
        timeline.prune_finished(1200.0);
        assert_eq!(timeline.sample(1200.0).active_count, 1);

        // Cancel infinite animation -> timeline becomes idle.
        assert!(timeline.cancel(inf_id));
        assert_eq!(timeline.sample(1200.0).active_count, 0);
        assert!(timeline.sample(1200.0).global_dirty.is_empty());
    }
}
