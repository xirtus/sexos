// SPDX-License-Identifier: GPL-3.0-only
//! 240 Hz spring choreography presets for window transitions, modal sheets, and toast
//! stacks (`#![no_std]`, `#[forbid(unsafe_code)]`).
//!
//! Built on [`crate::spring_anim::SpringAnimator`]'s exact analytical damped harmonic
//! oscillator, every preset advances deterministically at 240 Hz (`dt = 1/240 s`) or
//! arbitrary `dt_ms` sub-stepped into `<= 1/240 s` slices.
//!
//! Under [`MotionPolicy::ReducedMotion`], geometry snaps immediately to target values
//! with zero oscillation and instant settle, while preserving all lifecycle state
//! transitions and completion events.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::geom::Rect;
use crate::spring_anim::{SpringAnimator, SpringConfig};

/// Canonical choreography tick rate (240 Hz).
pub const MOTION_HZ: f32 = 240.0;
/// Duration of a single 240 Hz frame in seconds (`1 / 240`).
pub const FRAME_DT_SECS: f32 = 1.0 / MOTION_HZ;
/// Duration of a single 240 Hz frame in milliseconds (`1000 / 240`).
pub const FRAME_DT_MS: f32 = 1000.0 / MOTION_HZ;
/// Maximum sub-steps processed in a single `advance_ms` call (guards against pathological dt).
const MAX_SUBSTEPS_PER_CALL: usize = 2400; // 10 seconds at 240 Hz

/// Accessibility motion preference controlling spring physics vs. instant settle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionPolicy {
    /// Full 240 Hz critically-damped and under-damped spring choreography.
    #[default]
    Full,
    /// Instant snap-to-target geometry with zero oscillation, preserving lifecycle states.
    ReducedMotion,
}

impl MotionPolicy {
    /// Returns `true` when reduced motion is active.
    #[inline]
    pub const fn is_reduced(self) -> bool {
        matches!(self, MotionPolicy::ReducedMotion)
    }
}

/// 240 Hz harmonic spring specification with settle tolerances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringSpec {
    /// Spring stiffness $k > 0$ (N/m).
    pub stiffness: f32,
    /// Damping coefficient $c \ge 0$ (N·s/m).
    pub damping: f32,
    /// Effective mass $m > 0$ (kg).
    pub mass: f32,
    /// Position settle threshold (logical px or normalized units).
    pub settle_pos_eps: f32,
    /// Velocity settle threshold (units / second).
    pub settle_vel_eps: f32,
}

impl SpringSpec {
    /// Constructs a critically-damped spring ($\zeta = 1$, $c = 2\sqrt{km}$).
    pub fn critically_damped(stiffness: f32, mass: f32) -> Self {
        let k = sanitize_positive(stiffness, 300.0);
        let m = sanitize_positive(mass, 1.0);
        let c = (2.0 * libm::sqrt((k as f64) * (m as f64))) as f32;
        Self {
            stiffness: k,
            damping: c,
            mass: m,
            settle_pos_eps: 0.01,
            settle_vel_eps: 0.05,
        }
    }

    /// Constructs an under-damped spring with damping ratio $0 < \zeta < 1$.
    pub fn under_damped(stiffness: f32, damping_ratio: f32, mass: f32) -> Self {
        let k = sanitize_positive(stiffness, 300.0);
        let m = sanitize_positive(mass, 1.0);
        let zeta = if damping_ratio.is_finite() {
            damping_ratio.clamp(0.05, 0.999)
        } else {
            0.75
        };
        let c = (2.0 * (zeta as f64) * libm::sqrt((k as f64) * (m as f64))) as f32;
        Self {
            stiffness: k,
            damping: c,
            mass: m,
            settle_pos_eps: 0.01,
            settle_vel_eps: 0.05,
        }
    }

    /// Overrides the position and velocity settle thresholds.
    pub const fn with_settle_threshold(mut self, pos_eps: f32, vel_eps: f32) -> Self {
        self.settle_pos_eps = pos_eps;
        self.settle_vel_eps = vel_eps;
        self
    }

    /// Returns the damping ratio $\zeta = c / (2\sqrt{km})$.
    pub fn damping_ratio(self) -> f32 {
        let k = sanitize_positive(self.stiffness, 1.0) as f64;
        let m = sanitize_positive(self.mass, 1.0) as f64;
        let c = if self.damping.is_finite() && self.damping >= 0.0 {
            self.damping as f64
        } else {
            0.0
        };
        (c / (2.0 * libm::sqrt(k * m))) as f32
    }

    /// Returns `true` if the damping ratio is within `1e-3` of critical damping ($\zeta = 1$).
    pub fn is_critically_damped(self) -> bool {
        libm::fabsf(self.damping_ratio() - 1.0) <= 1e-3
    }

    /// Returns `true` if the spring is under-damped ($\zeta < 1 - 10^{-3}$).
    pub fn is_under_damped(self) -> bool {
        self.damping_ratio() < 1.0 - 1e-3
    }

    /// Converts this specification into a [`SpringConfig`] honoring `policy`.
    pub fn to_spring_config(self, policy: MotionPolicy) -> SpringConfig {
        match policy {
            MotionPolicy::Full => SpringConfig::Custom {
                stiffness: self.stiffness,
                damping: self.damping,
                mass: self.mass,
            },
            MotionPolicy::ReducedMotion => SpringConfig::ReducedMotionInstant,
        }
    }

    /// Instantiates a [`SpringAnimator`] at `initial` honoring `policy` and settle thresholds.
    pub fn animator(self, policy: MotionPolicy, initial: f32) -> SpringAnimator {
        SpringAnimator::new(self.to_spring_config(policy), initial)
            .with_epsilon(self.settle_pos_eps, self.settle_vel_eps)
    }

    /// Mechanical energy $E = \frac{1}{2} k (x - x_{\text{target}})^2 + \frac{1}{2} m v^2$
    /// of an animator driven by this spec.
    pub fn mechanical_energy(self, animator: &SpringAnimator) -> f64 {
        let k = sanitize_positive(self.stiffness, 1.0) as f64;
        let m = sanitize_positive(self.mass, 1.0) as f64;
        let dx = animator.position_f64() - (animator.target() as f64);
        let v = animator.velocity_f64();
        0.5 * k * dx * dx + 0.5 * m * v * v
    }

    /// Crisp critically-damped window open spring (~220 ms settle, zero overshoot).
    pub fn window_open() -> Self {
        Self::critically_damped(420.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Fast critically-damped window close spring (~180 ms settle).
    pub fn window_close() -> Self {
        Self::critically_damped(540.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Smooth critically-damped minimize-to-dock trajectory (~280 ms settle).
    pub fn minimize_to_dock() -> Self {
        Self::critically_damped(340.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Crisp critically-damped horizontal workspace slide (~250 ms settle).
    pub fn workspace_slide() -> Self {
        Self::critically_damped(380.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Smooth macOS-style modal sheet presentation spring (critically-damped).
    pub fn sheet_present() -> Self {
        Self::critically_damped(280.0, 1.0).with_settle_threshold(1e-3, 1e-2)
    }

    /// Brisk modal sheet dismissal spring (critically-damped).
    pub fn sheet_dismiss() -> Self {
        Self::critically_damped(360.0, 1.0).with_settle_threshold(1e-3, 1e-2)
    }

    /// Subtle under-damped toast entrance pop ($\zeta = 0.78$).
    pub fn toast_enter() -> Self {
        Self::under_damped(360.0, 0.78, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Critically-damped toast stack collapse & vertical reflow spring.
    pub fn toast_reflow() -> Self {
        Self::critically_damped(320.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Responsive critically-damped drag-and-drop pointer follow spring.
    pub fn dnd_follow() -> Self {
        Self::critically_damped(480.0, 1.0).with_settle_threshold(0.05, 0.25)
    }

    /// Under-damped drag cancel snap-back spring ($\zeta = 0.84$).
    pub fn dnd_snap_back() -> Self {
        Self::under_damped(340.0, 0.84, 1.0).with_settle_threshold(0.05, 0.25)
    }
}

/// Sub-steps an arbitrary `dt_ms` into `<= FRAME_DT_SECS` (240 Hz) increments, invoking `f(step_secs)`.
pub fn substep_240hz(dt_ms: f32, mut f: impl FnMut(f32)) {
    if !dt_ms.is_finite() || dt_ms <= 0.0 {
        return;
    }
    let total_secs = (dt_ms as f64) * 1e-3;
    let step = FRAME_DT_SECS as f64;
    let mut remaining = total_secs;
    let mut steps = 0usize;
    while remaining > 1e-9 && steps < MAX_SUBSTEPS_PER_CALL {
        let dt = if remaining > step { step } else { remaining };
        f(dt as f32);
        remaining -= dt;
        steps += 1;
    }
}

#[inline]
fn sanitize_positive(v: f32, fallback: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        fallback
    }
}

// ---------------------------------------------------------------------------
// WindowTransition
// ---------------------------------------------------------------------------

/// Choreography variant for [`WindowTransition`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowTransitionKind {
    /// Window fades in and scales up from `0.92` to `1.0` at its target rect.
    Open,
    /// Window fades out and scales down from `1.0` to `0.94`.
    Close,
    /// Window shrinks and translates into a dock icon rectangle.
    MinimizeToDock { dock_rect: Rect },
    /// Window slides horizontally from `offset_x` into its target workspace rect.
    WorkspaceSlide { offset_x: f32 },
}

/// Lifecycle phase of a [`WindowTransition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionPhase {
    /// Transition has not been started.
    Idle,
    /// Transition is actively advancing toward its target.
    Running,
    /// All spring channels have converged within settle thresholds.
    Settled,
}

/// Animated pose snapshot for a window surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowPose {
    pub rect: Rect,
    pub opacity: f32,
    pub scale: f32,
}

/// 240 Hz multi-channel spring transition for window open, close, minimize-to-dock,
/// and workspace slide choreography.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowTransition {
    kind: WindowTransitionKind,
    policy: MotionPolicy,
    spec: SpringSpec,
    norm_spec: SpringSpec,
    phase: TransitionPhase,
    x: SpringAnimator,
    y: SpringAnimator,
    w: SpringAnimator,
    h: SpringAnimator,
    opacity: SpringAnimator,
    scale: SpringAnimator,
    elapsed_ms: f32,
}

impl WindowTransition {
    /// Starts a window open transition converging on `target`.
    pub fn open(target: Rect, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::window_open();
        let start_rect = scaled_around_center(target, 0.92);
        Self::build(
            WindowTransitionKind::Open,
            policy,
            spec,
            start_rect,
            target,
            (0.0, 1.0),
            (0.92, 1.0),
        )
    }

    /// Starts a window close transition from `current`.
    pub fn close(current: Rect, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::window_close();
        let end_rect = scaled_around_center(current, 0.94);
        Self::build(
            WindowTransitionKind::Close,
            policy,
            spec,
            current,
            end_rect,
            (1.0, 0.0),
            (1.0, 0.94),
        )
    }

    /// Starts a minimize-to-dock transition from `current` into `dock_rect`.
    pub fn minimize_to_dock(current: Rect, dock_rect: Rect, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::minimize_to_dock();
        Self::build(
            WindowTransitionKind::MinimizeToDock { dock_rect },
            policy,
            spec,
            current,
            dock_rect,
            (1.0, 0.0),
            (1.0, 0.15),
        )
    }

    /// Starts a workspace slide transition arriving at `target` from `target.offset(offset_x, 0)`.
    pub fn workspace_slide(target: Rect, offset_x: f32, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::workspace_slide();
        let start_rect = target.offset(offset_x, 0.0);
        Self::build(
            WindowTransitionKind::WorkspaceSlide { offset_x },
            policy,
            spec,
            start_rect,
            target,
            (1.0, 1.0),
            (1.0, 1.0),
        )
    }

    fn build(
        kind: WindowTransitionKind,
        policy: MotionPolicy,
        spec: SpringSpec,
        start_rect: Rect,
        end_rect: Rect,
        opacity_range: (f32, f32),
        scale_range: (f32, f32),
    ) -> Self {
        let norm_spec = spec.with_settle_threshold(1e-3, 1e-2);
        let mut x = spec.animator(policy, start_rect.x);
        let mut y = spec.animator(policy, start_rect.y);
        let mut w = spec.animator(policy, start_rect.w);
        let mut h = spec.animator(policy, start_rect.h);
        let mut opacity = norm_spec.animator(policy, opacity_range.0);
        let mut scale = norm_spec.animator(policy, scale_range.0);

        x.set_target(end_rect.x);
        y.set_target(end_rect.y);
        w.set_target(end_rect.w);
        h.set_target(end_rect.h);
        opacity.set_target(opacity_range.1);
        scale.set_target(scale_range.1);

        // Under ReducedMotion, geometry snaps immediately on target assignment, while
        // phase starts as Running so the caller observes Running -> Settled on advance.
        let phase = TransitionPhase::Running;

        Self {
            kind,
            policy,
            spec,
            norm_spec,
            phase,
            x,
            y,
            w,
            h,
            opacity,
            scale,
            elapsed_ms: 0.0,
        }
    }

    /// Returns the transition kind.
    #[inline]
    pub fn kind(&self) -> WindowTransitionKind {
        self.kind
    }

    /// Returns the active motion policy.
    #[inline]
    pub fn policy(&self) -> MotionPolicy {
        self.policy
    }

    /// Returns the current lifecycle phase.
    #[inline]
    pub fn phase(&self) -> TransitionPhase {
        self.phase
    }

    /// Returns `true` when all channels have converged.
    #[inline]
    pub fn is_settled(&self) -> bool {
        self.phase == TransitionPhase::Settled
    }

    /// Returns total elapsed time in milliseconds.
    #[inline]
    pub fn elapsed_ms(&self) -> f32 {
        self.elapsed_ms
    }

    /// Updates the motion policy mid-flight (switching to `ReducedMotion` snaps geometry immediately).
    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        let cfg = self.spec.to_spring_config(policy);
        let norm_cfg = self.norm_spec.to_spring_config(policy);
        self.x.set_config(cfg);
        self.y.set_config(cfg);
        self.w.set_config(cfg);
        self.h.set_config(cfg);
        self.opacity.set_config(norm_cfg);
        self.scale.set_config(norm_cfg);
    }

    /// Retargets the destination rect mid-flight while preserving instantaneous velocity.
    pub fn retarget_rect(&mut self, new_target: Rect) {
        self.x.set_target(new_target.x);
        self.y.set_target(new_target.y);
        self.w.set_target(new_target.w);
        self.h.set_target(new_target.h);
        self.phase = TransitionPhase::Running;
    }

    /// Advances the transition by one 240 Hz frame (`dt = 1/240 s`).
    pub fn step_240hz(&mut self) -> TransitionPhase {
        self.advance_ms(FRAME_DT_MS)
    }

    /// Advances the transition by `dt_ms` milliseconds using 240 Hz sub-stepping.
    pub fn advance_ms(&mut self, dt_ms: f32) -> TransitionPhase {
        if self.phase == TransitionPhase::Idle {
            return self.phase;
        }
        if dt_ms.is_finite() && dt_ms > 0.0 {
            self.elapsed_ms += dt_ms;
        }
        if self.policy.is_reduced() {
            // Ensure geometry is snapped and transition Running -> Settled cleanly.
            self.x.step(0.0);
            self.y.step(0.0);
            self.w.step(0.0);
            self.h.step(0.0);
            self.opacity.step(0.0);
            self.scale.step(0.0);
            self.phase = TransitionPhase::Settled;
            return self.phase;
        }

        substep_240hz(dt_ms, |dt| {
            self.x.step(dt);
            self.y.step(dt);
            self.w.step(dt);
            self.h.step(dt);
            self.opacity.step(dt);
            self.scale.step(dt);
        });

        if self.channels_settled() {
            self.phase = TransitionPhase::Settled;
        }
        self.phase
    }

    fn channels_settled(&self) -> bool {
        self.x.is_settled()
            && self.y.is_settled()
            && self.w.is_settled()
            && self.h.is_settled()
            && self.opacity.is_settled()
            && self.scale.is_settled()
    }

    /// Returns the current animated window pose.
    pub fn pose(&self) -> WindowPose {
        WindowPose {
            rect: Rect::new(
                self.x.position(),
                self.y.position(),
                self.w.position().max(0.0),
                self.h.position().max(0.0),
            ),
            opacity: self.opacity.position().clamp(0.0, 1.0),
            scale: self.scale.position().max(0.0),
        }
    }

    /// Total mechanical energy across all 6 spring channels (monotonically non-increasing
    /// for passive damped springs).
    pub fn mechanical_energy(&self) -> f64 {
        self.spec.mechanical_energy(&self.x)
            + self.spec.mechanical_energy(&self.y)
            + self.spec.mechanical_energy(&self.w)
            + self.spec.mechanical_energy(&self.h)
            + self.norm_spec.mechanical_energy(&self.opacity)
            + self.norm_spec.mechanical_energy(&self.scale)
    }
}

fn scaled_around_center(rect: Rect, factor: f32) -> Rect {
    let w = rect.w * factor;
    let h = rect.h * factor;
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    Rect::new(cx - w * 0.5, cy - h * 0.5, w, h)
}

// ---------------------------------------------------------------------------
// SheetPresenter
// ---------------------------------------------------------------------------

/// Lifecycle state of a modal [`SheetPresenter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetState {
    Hidden,
    Presenting,
    Presented,
    Dismissing,
}

/// Lifecycle event emitted by [`SheetPresenter::advance_ms`] / [`SheetPresenter::step_240hz`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetEvent {
    None,
    /// Sheet finished presenting and settled in place.
    Presented,
    /// Sheet finished dismissing and returned to `Hidden`.
    Dismissed,
}

/// Computed layout and depth-effect snapshot for a modal sheet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetLayout {
    /// Current sheet rectangle in viewport coordinates.
    pub sheet_rect: Rect,
    /// Backdrop scrim opacity in `0.0..=1.0`.
    pub scrim_opacity: f32,
    /// Parent window scale-back depth factor (`1.0` when hidden, `< 1.0` when presented).
    pub parent_scale: f32,
    /// Subtle vertical depth offset applied to the scaled-back parent surface.
    pub parent_offset_y: f32,
    /// Sheet surface opacity in `0.0..=1.0`.
    pub sheet_opacity: f32,
    /// Current lifecycle state.
    pub state: SheetState,
}

/// Modal sheet presenter with slide-up spring, backdrop scrim fade, and parent
/// scale-back depth effect.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetPresenter {
    viewport: Rect,
    sheet_width: f32,
    sheet_height: f32,
    bottom_margin: f32,
    max_scrim_opacity: f32,
    parent_scale_back: f32,
    parent_depth_offset_y: f32,
    policy: MotionPolicy,
    state: SheetState,
    progress: SpringAnimator,
}

impl SheetPresenter {
    /// Creates a hidden sheet presenter centered horizontally in `viewport`.
    pub fn new(viewport: Rect, sheet_width: f32, sheet_height: f32, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::sheet_present();
        Self {
            viewport,
            sheet_width: sheet_width.max(0.0),
            sheet_height: sheet_height.max(0.0),
            bottom_margin: 24.0,
            max_scrim_opacity: 0.45,
            parent_scale_back: 0.94,
            parent_depth_offset_y: 14.0,
            policy,
            state: SheetState::Hidden,
            progress: spec.animator(policy, 0.0),
        }
    }

    /// Configures scrim opacity, parent scale-back factor, and depth offset.
    pub fn with_depth_effect(
        mut self,
        max_scrim_opacity: f32,
        parent_scale_back: f32,
        parent_depth_offset_y: f32,
    ) -> Self {
        self.max_scrim_opacity = max_scrim_opacity.clamp(0.0, 1.0);
        self.parent_scale_back = parent_scale_back.clamp(0.5, 1.0);
        self.parent_depth_offset_y = parent_depth_offset_y.max(0.0);
        self
    }

    /// Configures bottom inset when presented.
    pub fn with_bottom_margin(mut self, margin: f32) -> Self {
        self.bottom_margin = margin.max(0.0);
        self
    }

    /// Returns the current lifecycle state.
    #[inline]
    pub fn state(&self) -> SheetState {
        self.state
    }

    /// Returns the active motion policy.
    #[inline]
    pub fn policy(&self) -> MotionPolicy {
        self.policy
    }

    /// Updates the motion policy (snapping immediately if switched to `ReducedMotion`).
    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        let spec = match self.state {
            SheetState::Dismissing => SpringSpec::sheet_dismiss(),
            _ => SpringSpec::sheet_present(),
        };
        self.progress.set_config(spec.to_spring_config(policy));
    }

    /// Updates the viewport rectangle (e.g. on window resize).
    pub fn set_viewport(&mut self, viewport: Rect) {
        self.viewport = viewport;
    }

    /// Begins presenting the modal sheet.
    ///
    /// Under [`MotionPolicy::ReducedMotion`], geometry snaps immediately to the presented
    /// target while `state` enters [`SheetState::Presenting`] so the next `advance_ms` /
    /// `step_240hz` emits [`SheetEvent::Presented`].
    pub fn present(&mut self) {
        if matches!(self.state, SheetState::Presenting | SheetState::Presented) {
            return;
        }
        let spec = SpringSpec::sheet_present();
        self.progress.set_config(spec.to_spring_config(self.policy));
        self.progress.set_target(1.0);
        self.state = SheetState::Presenting;
    }

    /// Begins dismissing the modal sheet.
    ///
    /// Under [`MotionPolicy::ReducedMotion`], geometry snaps immediately to the hidden
    /// target while `state` enters [`SheetState::Dismissing`] so the next `advance_ms` /
    /// `step_240hz` emits [`SheetEvent::Dismissed`].
    pub fn dismiss(&mut self) {
        if matches!(self.state, SheetState::Hidden | SheetState::Dismissing) {
            return;
        }
        let spec = SpringSpec::sheet_dismiss();
        self.progress.set_config(spec.to_spring_config(self.policy));
        self.progress.set_target(0.0);
        self.state = SheetState::Dismissing;
    }

    /// Advances by a single 240 Hz frame.
    pub fn step_240hz(&mut self) -> SheetEvent {
        self.advance_ms(FRAME_DT_MS)
    }

    /// Advances by `dt_ms` milliseconds using 240 Hz sub-stepping.
    pub fn advance_ms(&mut self, dt_ms: f32) -> SheetEvent {
        if self.policy.is_reduced() {
            self.progress.step(0.0);
        } else {
            substep_240hz(dt_ms, |dt| {
                self.progress.step(dt);
            });
        }

        if self.progress.is_settled() {
            match self.state {
                SheetState::Presenting => {
                    self.state = SheetState::Presented;
                    return SheetEvent::Presented;
                }
                SheetState::Dismissing => {
                    self.state = SheetState::Hidden;
                    return SheetEvent::Dismissed;
                }
                _ => {}
            }
        }
        SheetEvent::None
    }

    /// Returns the target presented rectangle of the sheet.
    pub fn target_sheet_rect(&self) -> Rect {
        let w = self.sheet_width.min(self.viewport.w.max(0.0));
        let h = self.sheet_height.min((self.viewport.h - self.bottom_margin).max(0.0));
        let x = self.viewport.x + (self.viewport.w - w) * 0.5;
        let y = self.viewport.bottom() - h - self.bottom_margin;
        Rect::new(x, y, w, h)
    }

    /// Returns the current animated sheet layout, backdrop scrim opacity, and parent depth effect.
    pub fn layout(&self) -> SheetLayout {
        let p = self.progress.position().clamp(0.0, 1.0);
        let presented = self.target_sheet_rect();
        let hidden_y = self.viewport.bottom() + 16.0;
        let y = hidden_y + (presented.y - hidden_y) * p;
        let scrim_opacity = self.max_scrim_opacity * p;
        let parent_scale = 1.0 + (self.parent_scale_back - 1.0) * p;
        let parent_offset_y = self.parent_depth_offset_y * p;
        let sheet_opacity = (p * 1.25).clamp(0.0, 1.0);

        SheetLayout {
            sheet_rect: Rect::new(presented.x, y, presented.w, presented.h),
            scrim_opacity,
            parent_scale,
            parent_offset_y,
            sheet_opacity,
            state: self.state,
        }
    }
}

// ---------------------------------------------------------------------------
// ToastStack
// ---------------------------------------------------------------------------

/// Corner or edge where a [`ToastStack`] anchors its toasts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToastAnchor {
    TopRight,
    #[default]
    BottomRight,
    TopCenter,
    BottomCenter,
}

/// Lifecycle state of an individual toast in [`ToastStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastLifecycle {
    Entering,
    Visible,
    Dismissing,
    Dismissed,
}

/// Kind of lifecycle event emitted by [`ToastStack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastEventKind {
    Settled,
    AutoDismissed,
    ManuallyDismissed,
    Evicted,
    Removed,
}

/// Event emitted when a toast changes lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToastEvent {
    pub id: u64,
    pub kind: ToastEventKind,
}

/// Snapshot of a single toast's animated geometry and TTL state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToastSlotLayout {
    pub id: u64,
    pub rect: Rect,
    pub opacity: f32,
    pub scale: f32,
    pub lifecycle: ToastLifecycle,
    pub remaining_ttl_ms: f32,
    pub hovered: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct ToastSlot {
    id: u64,
    height: f32,
    remaining_ttl_ms: f32,
    hovered: bool,
    lifecycle: ToastLifecycle,
    x: SpringAnimator,
    y: SpringAnimator,
    opacity: SpringAnimator,
    scale: SpringAnimator,
}

/// Multi-toast vertical stack with 240 Hz entrance, auto-dismiss TTL, hover-pause,
/// collapse reflow springs, and max visible cap.
#[derive(Clone, Debug, PartialEq)]
pub struct ToastStack {
    viewport: Rect,
    anchor: ToastAnchor,
    toast_width: f32,
    gap: f32,
    margin: f32,
    max_visible: usize,
    policy: MotionPolicy,
    stack_hovered: bool,
    next_id: u64,
    slots: Vec<ToastSlot>,
}

impl ToastStack {
    /// Creates an empty toast stack anchored in `viewport`.
    pub fn new(viewport: Rect, anchor: ToastAnchor, max_visible: usize, policy: MotionPolicy) -> Self {
        Self {
            viewport,
            anchor,
            toast_width: 340.0,
            gap: 10.0,
            margin: 20.0,
            max_visible: max_visible.max(1),
            policy,
            stack_hovered: false,
            next_id: 1,
            slots: Vec::new(),
        }
    }

    /// Configures toast card width, vertical gap between toasts, and viewport margin.
    pub fn with_metrics(mut self, toast_width: f32, gap: f32, margin: f32) -> Self {
        self.toast_width = toast_width.max(40.0);
        self.gap = gap.max(0.0);
        self.margin = margin.max(0.0);
        self
    }

    /// Returns the active motion policy.
    #[inline]
    pub fn policy(&self) -> MotionPolicy {
        self.policy
    }

    /// Updates the motion policy for all active toasts.
    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        let enter_cfg = SpringSpec::toast_enter().to_spring_config(policy);
        let reflow_cfg = SpringSpec::toast_reflow().to_spring_config(policy);
        let norm_cfg = SpringSpec::toast_reflow()
            .with_settle_threshold(1e-3, 1e-2)
            .to_spring_config(policy);
        for slot in &mut self.slots {
            slot.x.set_config(enter_cfg);
            slot.y.set_config(reflow_cfg);
            slot.opacity.set_config(norm_cfg);
            slot.scale.set_config(norm_cfg);
        }
    }

    /// Number of non-dismissing toasts currently in the stack.
    pub fn visible_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| matches!(s.lifecycle, ToastLifecycle::Entering | ToastLifecycle::Visible))
            .count()
    }

    /// Total number of toasts including those currently animating out.
    pub fn total_count(&self) -> usize {
        self.slots.len()
    }

    /// Pushes a new toast with `height` and auto-dismiss `ttl_ms` (use `f32::INFINITY` for sticky).
    ///
    /// If pushing exceeds `max_visible`, the oldest active toast is evicted (transitioned to
    /// `Dismissing`) and remaining toasts reflow smoothly.
    pub fn push(&mut self, height: f32, ttl_ms: f32) -> u64 {
        let id = self.next_id;
        self.next_id += 1;

        // Enforce max_visible cap by evicting oldest active toasts.
        while self.visible_count() >= self.max_visible {
            if let Some(oldest) = self
                .slots
                .iter_mut()
                .find(|s| matches!(s.lifecycle, ToastLifecycle::Entering | ToastLifecycle::Visible))
            {
                Self::begin_dismiss_slot(oldest, self.anchor, self.policy);
            } else {
                break;
            }
        }

        let target_x = self.anchor_x();
        let entry_offset_x = match self.anchor {
            ToastAnchor::TopRight | ToastAnchor::BottomRight => 36.0,
            ToastAnchor::TopCenter | ToastAnchor::BottomCenter => 0.0,
        };
        let entry_offset_y = match self.anchor {
            ToastAnchor::TopRight | ToastAnchor::TopCenter => -18.0,
            ToastAnchor::BottomRight | ToastAnchor::BottomCenter => 18.0,
        };

        let enter_spec = SpringSpec::toast_enter();
        let reflow_spec = SpringSpec::toast_reflow();
        let norm_spec = reflow_spec.with_settle_threshold(1e-3, 1e-2);

        let initial_y = self.base_anchor_y(height.max(24.0));
        let mut x = enter_spec.animator(self.policy, target_x + entry_offset_x);
        let mut y = reflow_spec.animator(self.policy, initial_y + entry_offset_y);
        let mut opacity = norm_spec.animator(self.policy, 0.0);
        let mut scale = norm_spec.animator(self.policy, 0.94);

        x.set_target(target_x);
        y.set_target(initial_y);
        opacity.set_target(1.0);
        scale.set_target(1.0);

        self.slots.push(ToastSlot {
            id,
            height: height.max(24.0),
            remaining_ttl_ms: if ttl_ms.is_nan() { 0.0 } else { ttl_ms.max(0.0) },
            hovered: false,
            lifecycle: ToastLifecycle::Entering,
            x,
            y,
            opacity,
            scale,
        });

        self.recompute_targets();
        id
    }

    /// Sets hover state for a specific toast (pauses its auto-dismiss TTL while hovered).
    pub fn set_hovered(&mut self, id: u64, hovered: bool) {
        if let Some(slot) = self.slots.iter_mut().find(|s| s.id == id) {
            slot.hovered = hovered;
        }
    }

    /// Sets hover state for the entire toast stack (pauses TTL for all toasts while hovered).
    pub fn set_stack_hovered(&mut self, hovered: bool) {
        self.stack_hovered = hovered;
    }

    /// Manually dismisses toast `id` and triggers collapse reflow for remaining toasts.
    pub fn dismiss(&mut self, id: u64) -> bool {
        let anchor = self.anchor;
        let policy = self.policy;
        let mut dismissed = false;
        if let Some(slot) = self.slots.iter_mut().find(|s| s.id == id) {
            if matches!(slot.lifecycle, ToastLifecycle::Entering | ToastLifecycle::Visible) {
                Self::begin_dismiss_slot(slot, anchor, policy);
                dismissed = true;
            }
        }
        if dismissed {
            self.recompute_targets();
        }
        dismissed
    }

    /// Advances the toast stack by a single 240 Hz frame.
    pub fn step_240hz(&mut self) -> Vec<ToastEvent> {
        self.advance_ms(FRAME_DT_MS)
    }

    /// Advances TTL timers and 240 Hz reflow/entrance/exit springs by `dt_ms`.
    pub fn advance_ms(&mut self, dt_ms: f32) -> Vec<ToastEvent> {
        let mut events = Vec::new();
        let dt_pos = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            0.0
        };

        // 1. Advance TTL timers for non-hovered active toasts.
        let mut needs_reflow = false;
        let anchor = self.anchor;
        let policy = self.policy;
        let stack_hovered = self.stack_hovered;
        for slot in &mut self.slots {
            if matches!(slot.lifecycle, ToastLifecycle::Entering | ToastLifecycle::Visible)
                && !stack_hovered
                && !slot.hovered
                && slot.remaining_ttl_ms.is_finite()
            {
                slot.remaining_ttl_ms = (slot.remaining_ttl_ms - dt_pos).max(0.0);
                if slot.remaining_ttl_ms <= 0.0 {
                    Self::begin_dismiss_slot(slot, anchor, policy);
                    events.push(ToastEvent {
                        id: slot.id,
                        kind: ToastEventKind::AutoDismissed,
                    });
                    needs_reflow = true;
                }
            }
        }

        if needs_reflow {
            self.recompute_targets();
        }

        // 2. Step springs at 240 Hz (or snap in ReducedMotion).
        if self.policy.is_reduced() {
            for slot in &mut self.slots {
                slot.x.step(0.0);
                slot.y.step(0.0);
                slot.opacity.step(0.0);
                slot.scale.step(0.0);
            }
        } else {
            substep_240hz(dt_pos, |dt| {
                for slot in &mut self.slots {
                    slot.x.step(dt);
                    slot.y.step(dt);
                    slot.opacity.step(dt);
                    slot.scale.step(dt);
                }
            });
        }

        // 3. Emit lifecycle transitions and prune settled dismissed toasts.
        for slot in &mut self.slots {
            let settled = slot.x.is_settled()
                && slot.y.is_settled()
                && slot.opacity.is_settled()
                && slot.scale.is_settled();
            if settled {
                match slot.lifecycle {
                    ToastLifecycle::Entering => {
                        slot.lifecycle = ToastLifecycle::Visible;
                        events.push(ToastEvent {
                            id: slot.id,
                            kind: ToastEventKind::Settled,
                        });
                    }
                    ToastLifecycle::Dismissing => {
                        slot.lifecycle = ToastLifecycle::Dismissed;
                        events.push(ToastEvent {
                            id: slot.id,
                            kind: ToastEventKind::Removed,
                        });
                    }
                    _ => {}
                }
            }
        }

        self.slots.retain(|s| s.lifecycle != ToastLifecycle::Dismissed);
        events
    }

    /// Returns the animated layout snapshot for every toast currently in the stack.
    pub fn layout(&self) -> Vec<ToastSlotLayout> {
        let w = self.effective_width();
        self.slots
            .iter()
            .map(|s| ToastSlotLayout {
                id: s.id,
                rect: Rect::new(s.x.position(), s.y.position(), w, s.height),
                opacity: s.opacity.position().clamp(0.0, 1.0),
                scale: s.scale.position().max(0.0),
                lifecycle: s.lifecycle,
                remaining_ttl_ms: s.remaining_ttl_ms,
                hovered: s.hovered || self.stack_hovered,
            })
            .collect()
    }

    fn effective_width(&self) -> f32 {
        self.toast_width.min((self.viewport.w - 2.0 * self.margin).max(0.0))
    }

    fn anchor_x(&self) -> f32 {
        let w = self.effective_width();
        match self.anchor {
            ToastAnchor::TopRight | ToastAnchor::BottomRight => {
                self.viewport.right() - self.margin - w
            }
            ToastAnchor::TopCenter | ToastAnchor::BottomCenter => {
                self.viewport.x + (self.viewport.w - w) * 0.5
            }
        }
    }

    fn base_anchor_y(&self, height: f32) -> f32 {
        match self.anchor {
            ToastAnchor::TopRight | ToastAnchor::TopCenter => self.viewport.y + self.margin,
            ToastAnchor::BottomRight | ToastAnchor::BottomCenter => {
                self.viewport.bottom() - self.margin - height
            }
        }
    }

    fn begin_dismiss_slot(slot: &mut ToastSlot, anchor: ToastAnchor, policy: MotionPolicy) {
        slot.lifecycle = ToastLifecycle::Dismissing;
        let slide_out = match anchor {
            ToastAnchor::TopRight | ToastAnchor::BottomRight => 28.0,
            ToastAnchor::TopCenter | ToastAnchor::BottomCenter => 0.0,
        };
        let norm_cfg = SpringSpec::toast_reflow()
            .with_settle_threshold(1e-3, 1e-2)
            .to_spring_config(policy);
        slot.opacity.set_config(norm_cfg);
        slot.scale.set_config(norm_cfg);
        slot.x.set_target(slot.x.target() + slide_out);
        slot.opacity.set_target(0.0);
        slot.scale.set_target(0.92);
    }

    /// Recomputes vertical target positions for all active (non-dismissing) toasts so
    /// newly pushed or collapsed toasts reflow smoothly.
    fn recompute_targets(&mut self) {
        let target_x = self.anchor_x();
        let top_anchored = matches!(self.anchor, ToastAnchor::TopRight | ToastAnchor::TopCenter);
        let mut cursor_y = if top_anchored {
            self.viewport.y + self.margin
        } else {
            self.viewport.bottom() - self.margin
        };

        // Newest active toast sits closest to the anchor edge; older active toasts stack away.
        for slot in self.slots.iter_mut().rev() {
            if !matches!(slot.lifecycle, ToastLifecycle::Entering | ToastLifecycle::Visible) {
                continue;
            }
            let target_y = if top_anchored {
                let y = cursor_y;
                cursor_y += slot.height + self.gap;
                y
            } else {
                cursor_y -= slot.height;
                let y = cursor_y;
                cursor_y -= self.gap;
                y
            };
            slot.x.set_target(target_x);
            slot.y.set_target(target_y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_240hz_convergence_and_energy_stability() {
        let target = Rect::new(120.0, 80.0, 640.0, 420.0);
        let mut tr = WindowTransition::open(target, MotionPolicy::Full);
        assert_eq!(tr.phase(), TransitionPhase::Running);

        let mut prev_energy = tr.mechanical_energy();
        assert!(prev_energy > 0.0);

        // Step at 240 Hz for up to 2 seconds; energy must never increase (Lyapunov stability).
        for _ in 0..480 {
            tr.step_240hz();
            let energy = tr.mechanical_energy();
            assert!(
                energy <= prev_energy + 1e-6,
                "spring energy increased from {} to {}",
                prev_energy,
                energy
            );
            prev_energy = energy;
            if tr.is_settled() {
                break;
            }
        }

        assert_eq!(tr.phase(), TransitionPhase::Settled);
        let pose = tr.pose();
        assert!((pose.rect.x - target.x).abs() < 0.1);
        assert!((pose.rect.y - target.y).abs() < 0.1);
        assert!((pose.rect.w - target.w).abs() < 0.1);
        assert!((pose.rect.h - target.h).abs() < 0.1);
        assert!((pose.opacity - 1.0).abs() < 1e-3);
        assert!((pose.scale - 1.0).abs() < 1e-3);
    }

    #[test]
    fn window_transition_minimize_and_workspace_slide_converge() {
        let win = Rect::new(100.0, 60.0, 800.0, 500.0);
        let dock = Rect::new(480.0, 740.0, 48.0, 48.0);
        let mut min_tr = WindowTransition::minimize_to_dock(win, dock, MotionPolicy::Full);
        min_tr.advance_ms(1200.0);
        assert_eq!(min_tr.phase(), TransitionPhase::Settled);
        let min_pose = min_tr.pose();
        assert!((min_pose.rect.x - dock.x).abs() < 0.1);
        assert!((min_pose.rect.y - dock.y).abs() < 0.1);
        assert!(min_pose.opacity <= 0.01);

        let mut slide = WindowTransition::workspace_slide(win, 1280.0, MotionPolicy::Full);
        slide.advance_ms(1200.0);
        assert_eq!(slide.phase(), TransitionPhase::Settled);
        assert!((slide.pose().rect.x - win.x).abs() < 0.1);
    }

    #[test]
    fn under_damped_spring_preset_has_expected_damping_ratio() {
        let enter = SpringSpec::toast_enter();
        assert!(enter.is_under_damped());
        assert!((enter.damping_ratio() - 0.78).abs() < 1e-3);

        let open = SpringSpec::window_open();
        assert!(open.is_critically_damped());
    }

    #[test]
    fn reduced_motion_snaps_immediately_and_preserves_lifecycle() {
        let target = Rect::new(50.0, 50.0, 400.0, 300.0);
        let mut tr = WindowTransition::open(target, MotionPolicy::ReducedMotion);
        // Geometry is already at exact target before stepping.
        let pose = tr.pose();
        assert_eq!(pose.rect, target);
        assert_eq!(pose.opacity, 1.0);
        assert_eq!(pose.scale, 1.0);
        assert_eq!(tr.phase(), TransitionPhase::Running);

        // Single step transitions lifecycle cleanly to Settled.
        assert_eq!(tr.step_240hz(), TransitionPhase::Settled);

        // SheetPresenter in ReducedMotion snaps geometry immediately and emits Presented/Dismissed.
        let vp = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let mut sheet = SheetPresenter::new(vp, 520.0, 360.0, MotionPolicy::ReducedMotion);
        sheet.present();
        assert_eq!(sheet.state(), SheetState::Presenting);
        assert_eq!(sheet.layout().sheet_rect, sheet.target_sheet_rect());
        assert_eq!(sheet.step_240hz(), SheetEvent::Presented);
        assert_eq!(sheet.state(), SheetState::Presented);

        sheet.dismiss();
        assert_eq!(sheet.state(), SheetState::Dismissing);
        assert_eq!(sheet.layout().scrim_opacity, 0.0);
        assert_eq!(sheet.layout().parent_scale, 1.0);
        assert_eq!(sheet.step_240hz(), SheetEvent::Dismissed);
        assert_eq!(sheet.state(), SheetState::Hidden);
    }

    #[test]
    fn sheet_presenter_open_and_dismiss_lifecycle_with_depth_effect() {
        let vp = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let mut sheet = SheetPresenter::new(vp, 500.0, 340.0, MotionPolicy::Full)
            .with_depth_effect(0.5, 0.92, 16.0);

        assert_eq!(sheet.state(), SheetState::Hidden);
        let initial = sheet.layout();
        assert_eq!(initial.scrim_opacity, 0.0);
        assert_eq!(initial.parent_scale, 1.0);
        assert!(initial.sheet_rect.y > vp.bottom());

        sheet.present();
        assert_eq!(sheet.state(), SheetState::Presenting);

        // Mid-flight check: scrim partially faded, parent partially scaled back, sheet rising.
        sheet.advance_ms(80.0);
        let mid = sheet.layout();
        assert!(mid.scrim_opacity > 0.05 && mid.scrim_opacity < 0.5);
        assert!(mid.parent_scale < 1.0 && mid.parent_scale > 0.92);
        assert!(mid.sheet_rect.y < initial.sheet_rect.y);

        // Advance to settle.
        let mut presented_event = SheetEvent::None;
        for _ in 0..480 {
            let ev = sheet.step_240hz();
            if ev != SheetEvent::None {
                presented_event = ev;
                break;
            }
        }
        assert_eq!(presented_event, SheetEvent::Presented);
        assert_eq!(sheet.state(), SheetState::Presented);
        let full = sheet.layout();
        assert!((full.scrim_opacity - 0.5).abs() < 1e-2);
        assert!((full.parent_scale - 0.92).abs() < 1e-2);
        assert!((full.sheet_rect.y - sheet.target_sheet_rect().y).abs() < 1.0);

        // Dismiss back to hidden.
        sheet.dismiss();
        assert_eq!(sheet.state(), SheetState::Dismissing);
        let mut dismissed_event = SheetEvent::None;
        for _ in 0..480 {
            let ev = sheet.step_240hz();
            if ev != SheetEvent::None {
                dismissed_event = ev;
                break;
            }
        }
        assert_eq!(dismissed_event, SheetEvent::Dismissed);
        assert_eq!(sheet.state(), SheetState::Hidden);
        assert!(sheet.layout().scrim_opacity < 1e-2);
        assert!((sheet.layout().parent_scale - 1.0).abs() < 1e-2);
    }

    #[test]
    fn toast_stack_push_expire_hover_pause_reflow_and_max_cap() {
        let vp = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let mut stack = ToastStack::new(vp, ToastAnchor::BottomRight, 2, MotionPolicy::Full)
            .with_metrics(320.0, 10.0, 20.0);

        let t1 = stack.push(60.0, 1000.0);
        let t2 = stack.push(60.0, 4000.0);
        assert_eq!(stack.visible_count(), 2);

        // Settle initial stack positions.
        stack.advance_ms(800.0);
        let layout_before = stack.layout();
        let l1 = layout_before.iter().find(|l| l.id == t1).unwrap();
        let l2 = layout_before.iter().find(|l| l.id == t2).unwrap();
        // t2 is newest so it sits at the bottom anchor (larger y); t1 is stacked above it.
        assert!(l2.rect.y > l1.rect.y);

        // Hover t1 to pause its TTL while advancing 500 ms (past its original 1000 ms TTL).
        stack.set_hovered(t1, true);
        let evs = stack.advance_ms(500.0);
        assert!(
            !evs.iter().any(|e| e.id == t1 && e.kind == ToastEventKind::AutoDismissed),
            "hovered toast must not auto-dismiss"
        );
        assert_eq!(stack.visible_count(), 2);

        // Unhover t1 and let it expire; t2 should remain and t1 should be removed.
        stack.set_hovered(t1, false);
        let mut saw_auto_dismiss = false;
        let mut saw_removed = false;
        for _ in 0..480 {
            for e in stack.step_240hz() {
                if e.id == t1 && e.kind == ToastEventKind::AutoDismissed {
                    saw_auto_dismiss = true;
                }
                if e.id == t1 && e.kind == ToastEventKind::Removed {
                    saw_removed = true;
                }
            }
            if saw_removed {
                break;
            }
        }
        assert!(saw_auto_dismiss);
        assert!(saw_removed);
        assert_eq!(stack.visible_count(), 1);

        // Push two more toasts to exceed max_visible=2; oldest (t2) must be evicted and reflow occurs.
        let t3 = stack.push(60.0, 5000.0);
        let t4 = stack.push(60.0, 5000.0);
        assert_eq!(stack.visible_count(), 2);
        stack.advance_ms(900.0);
        let final_layout = stack.layout();
        assert_eq!(final_layout.len(), 2);
        assert!(final_layout.iter().any(|l| l.id == t3));
        assert!(final_layout.iter().any(|l| l.id == t4));
        let l3 = final_layout.iter().find(|l| l.id == t3).unwrap();
        let l4 = final_layout.iter().find(|l| l.id == t4).unwrap();
        // t4 at bottom anchor, t3 reflowed exactly one slot above it.
        assert!((l4.rect.y - (vp.bottom() - 20.0 - 60.0)).abs() < 0.5);
        assert!((l3.rect.y - (l4.rect.y - 10.0 - 60.0)).abs() < 0.5);
    }
}
