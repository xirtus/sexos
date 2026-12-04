// SPDX-License-Identifier: GPL-3.0-only
//! Drag-and-drop visual overlay model (`#![no_std]`, `#[forbid(unsafe_code)]`):
//!
//! - Pointer-attached liquid-glass ghost preview card with smooth 240 Hz spring lag,
//!   velocity-coupled tilt, and multi-item count badge (`item_count > 1`).
//! - Drop-target hit-testing with z-ordering and MIME/kind filtering (`DropZone`,
//!   `DropEffect::{Copy, Move, Link, Forbidden}`) plus animated highlight ring geometry.
//! - Auto-scroll edge-zone velocity calculation for scrollable viewports.
//! - Cancel / forbidden-drop snap-back animation returning the ghost card to its origin rect.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::geom::{Point, Rect};
use crate::motion_presets::{substep_240hz, MotionPolicy, SpringSpec, FRAME_DT_MS};
use crate::spring_anim::SpringAnimator;
use crate::theme::Color;

/// Semantic effect communicated by a hovered [`DropZone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropEffect {
    Copy,
    Move,
    Link,
    Forbidden,
}

impl DropEffect {
    /// Returns `true` when the drop is permitted (`Copy`, `Move`, or `Link`).
    #[inline]
    pub const fn is_allowed(self) -> bool {
        !matches!(self, DropEffect::Forbidden)
    }

    /// Short badge label for cursor/overlay feedback.
    #[inline]
    pub const fn badge_label(self) -> &'static str {
        match self {
            DropEffect::Copy => "Copy",
            DropEffect::Move => "Move",
            DropEffect::Link => "Link",
            DropEffect::Forbidden => "Forbidden",
        }
    }

    /// Default accent color for the drop-zone highlight ring.
    #[inline]
    pub const fn ring_color(self) -> Color {
        match self {
            DropEffect::Copy => Color::rgb(46, 194, 126).with_alpha(230),
            DropEffect::Move => Color::rgb(53, 132, 228).with_alpha(230),
            DropEffect::Link => Color::rgb(145, 65, 172).with_alpha(230),
            DropEffect::Forbidden => Color::rgb(224, 27, 36).with_alpha(235),
        }
    }
}

/// A rectangular region that participates in overlay hit-testing and highlight rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct DropZone {
    pub id: u64,
    pub rect: Rect,
    /// Accepted MIME/kind patterns (empty accepts any; supports trailing `*` wildcard).
    pub accepted_kinds: Vec<String>,
    /// Default effect when a matching payload hovers this zone.
    pub default_effect: DropEffect,
    /// Corner radius used when rendering the highlight ring.
    pub corner_radius: f32,
    /// Layering order for overlapping zones (higher wins; ties break by later index).
    pub z_index: i32,
}

impl DropZone {
    /// Creates a drop zone accepting any payload kind with `default_effect`.
    pub fn new(id: u64, rect: Rect, default_effect: DropEffect) -> Self {
        Self {
            id,
            rect,
            accepted_kinds: Vec::new(),
            default_effect,
            corner_radius: 10.0,
            z_index: 0,
        }
    }

    /// Restricts this zone to specific MIME/kind patterns (e.g. `"text/*"`, `"image/png"`).
    pub fn with_accepted_kinds<S: Into<String>>(
        mut self,
        kinds: impl IntoIterator<Item = S>,
    ) -> Self {
        self.accepted_kinds = kinds.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the highlight ring corner radius in logical pixels.
    pub const fn with_corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = radius;
        self
    }

    /// Sets the z-order for overlapping drop zones.
    pub const fn with_z_index(mut self, z_index: i32) -> Self {
        self.z_index = z_index;
        self
    }

    /// Returns `true` if `payload_kind` matches this zone's accepted patterns.
    pub fn accepts_kind(&self, payload_kind: &str) -> bool {
        if self.accepted_kinds.is_empty() {
            return true;
        }
        self.accepted_kinds
            .iter()
            .any(|pattern| kind_matches(pattern, payload_kind))
    }

    /// Resolves the effective [`DropEffect`] for `payload_kind` and an optional modifier preference.
    ///
    /// If this zone does not accept `payload_kind` (or its default is [`DropEffect::Forbidden`]),
    /// always returns [`DropEffect::Forbidden`].
    pub fn resolve_effect(&self, payload_kind: &str, preferred: Option<DropEffect>) -> DropEffect {
        if !self.default_effect.is_allowed() || !self.accepts_kind(payload_kind) {
            return DropEffect::Forbidden;
        }
        preferred.unwrap_or(self.default_effect)
    }
}

fn kind_matches(pattern: &str, tag: &str) -> bool {
    if pattern == "*" || pattern == "*/*" || pattern == tag {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return tag.starts_with(prefix);
    }
    false
}

/// Translucent liquid-glass styling metadata for the ghost preview card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LiquidGlassStyle {
    /// Backdrop blur radius in logical pixels.
    pub blur_radius: f32,
    /// Translucent glass fill tint.
    pub tint_color: Color,
    /// Specular hairline border color.
    pub border_color: Color,
    /// Border stroke width in logical pixels.
    pub border_width: f32,
    /// Corner radius in logical pixels.
    pub corner_radius: f32,
    /// Overall card opacity in `0.0..=1.0`.
    pub opacity: f32,
    /// Drop shadow elevation in logical pixels.
    pub shadow_elevation: f32,
    /// Specular sheen intensity in `0.0..=1.0`.
    pub specular_highlight: f32,
}

impl LiquidGlassStyle {
    /// Standard frosted liquid-glass ghost card styling.
    pub const fn default_card() -> Self {
        Self {
            blur_radius: 18.0,
            tint_color: Color::rgb(248, 250, 255).with_alpha(188),
            border_color: Color::rgb(255, 255, 255).with_alpha(210),
            border_width: 1.0,
            corner_radius: 12.0,
            opacity: 0.92,
            shadow_elevation: 16.0,
            specular_highlight: 0.35,
        }
    }

    /// Liquid-glass styling tinted subtly for forbidden-zone feedback.
    pub const fn forbidden_card() -> Self {
        Self {
            blur_radius: 18.0,
            tint_color: Color::rgb(255, 232, 234).with_alpha(196),
            border_color: Color::rgb(224, 27, 36).with_alpha(210),
            border_width: 1.5,
            corner_radius: 12.0,
            opacity: 0.90,
            shadow_elevation: 12.0,
            specular_highlight: 0.20,
        }
    }
}

/// Computed layout for the pointer-attached ghost preview card.
#[derive(Clone, Debug, PartialEq)]
pub struct GhostCardLayout {
    /// Current animated rectangle of the ghost preview card.
    pub rect: Rect,
    /// Subtle velocity-coupled tilt angle in degrees (clamped to `[-6.0, 6.0]`; `0.0` in ReducedMotion).
    pub tilt_deg: f32,
    /// Lift scale while dragging (`1.04` during drag, `1.0` on snap-back or ReducedMotion).
    pub scale: f32,
    /// Number of dragged items (`>= 1`).
    pub item_count: usize,
    /// Top-right count badge rectangle (`Some` when `item_count > 1`).
    pub badge_rect: Option<Rect>,
    /// Formatted badge count (`Some("3")`, `Some("99+")`, etc. when `item_count > 1`).
    pub badge_text: Option<String>,
    /// Active drop effect if hovering a drop zone.
    pub effect: Option<DropEffect>,
    /// Translucent liquid-glass styling metadata.
    pub glass: LiquidGlassStyle,
}

/// Computed drop-target highlight ring geometry and style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightRing {
    pub zone_id: u64,
    /// Ring bounding rectangle (slightly expanded around the zone rect).
    pub rect: Rect,
    pub corner_radius: f32,
    pub stroke_width: f32,
    pub effect: DropEffect,
    pub opacity: f32,
    pub accent_color: Color,
}

/// Configuration for edge auto-scrolling during a drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoScrollConfig {
    /// Width of the sensitive edge strip inside the scrollable viewport (logical px).
    pub edge_thickness: f32,
    /// Maximum auto-scroll speed at the very edge (logical px / second).
    pub max_speed_px_per_sec: f32,
}

impl Default for AutoScrollConfig {
    fn default() -> Self {
        Self {
            edge_thickness: 44.0,
            max_speed_px_per_sec: 480.0,
        }
    }
}

/// Which viewport edges are actively triggering auto-scroll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoScrollEdges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl AutoScrollEdges {
    #[inline]
    pub const fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// Auto-scroll velocity and frame displacement computed for a scrollable viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoScrollDelta {
    /// Horizontal velocity (px/sec, negative = scroll left, positive = scroll right).
    pub vx: f32,
    /// Vertical velocity (px/sec, negative = scroll up, positive = scroll down).
    pub vy: f32,
    /// Horizontal displacement for the given `dt_ms` (logical px).
    pub dx: f32,
    /// Vertical displacement for the given `dt_ms` (logical px).
    pub dy: f32,
    pub active_edges: AutoScrollEdges,
}

/// Computes auto-scroll velocity and displacement when `pointer` lies within
/// `config.edge_thickness` inside any edge of `viewport`.
pub fn compute_auto_scroll(
    pointer: Point,
    viewport: Rect,
    config: AutoScrollConfig,
    dt_ms: f32,
) -> AutoScrollDelta {
    if !viewport.contains(pointer)
        || config.edge_thickness <= 0.0
        || config.max_speed_px_per_sec <= 0.0
    {
        return AutoScrollDelta::default();
    }

    let edge = config.edge_thickness.min(viewport.w * 0.5).min(viewport.h * 0.5);
    if edge <= 0.0 {
        return AutoScrollDelta::default();
    }

    let mut edges = AutoScrollEdges::default();
    let mut vx = 0.0f32;
    let mut vy = 0.0f32;

    let dist_left = pointer.x - viewport.x;
    let dist_right = viewport.right() - pointer.x;
    if dist_left < edge {
        let factor = ((edge - dist_left) / edge).clamp(0.0, 1.0);
        vx = -config.max_speed_px_per_sec * factor;
        edges.left = true;
    } else if dist_right < edge {
        let factor = ((edge - dist_right) / edge).clamp(0.0, 1.0);
        vx = config.max_speed_px_per_sec * factor;
        edges.right = true;
    }

    let dist_top = pointer.y - viewport.y;
    let dist_bottom = viewport.bottom() - pointer.y;
    if dist_top < edge {
        let factor = ((edge - dist_top) / edge).clamp(0.0, 1.0);
        vy = -config.max_speed_px_per_sec * factor;
        edges.top = true;
    } else if dist_bottom < edge {
        let factor = ((edge - dist_bottom) / edge).clamp(0.0, 1.0);
        vy = config.max_speed_px_per_sec * factor;
        edges.bottom = true;
    }

    let dt_secs = if dt_ms.is_finite() && dt_ms > 0.0 {
        dt_ms * 1e-3
    } else {
        0.0
    };

    AutoScrollDelta {
        vx,
        vy,
        dx: vx * dt_secs,
        dy: vy * dt_secs,
        active_edges: edges,
    }
}

/// Lifecycle state of [`DndOverlay`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DndOverlayState {
    Hidden,
    Dragging,
    SnappingBack,
    Dropped,
}

/// Event emitted by [`DndOverlay`] updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DndOverlayEvent {
    None,
    HoverChanged {
        zone_id: Option<u64>,
        effect: Option<DropEffect>,
    },
    Dropped {
        zone_id: u64,
        effect: DropEffect,
    },
    SnapBackCompleted,
}

/// Stateful drag-and-drop overlay model combining a spring-lagged liquid-glass ghost card,
/// drop-zone hit-testing & highlight ring computation, auto-scroll edge zones, and cancel
/// snap-back animation.
#[derive(Clone, Debug, PartialEq)]
pub struct DndOverlay {
    state: DndOverlayState,
    policy: MotionPolicy,
    origin_rect: Rect,
    pointer: Point,
    grab_offset: Point,
    payload_kind: String,
    item_count: usize,
    hovered_zone: Option<u64>,
    hovered_effect: Option<DropEffect>,
    pos_x: SpringAnimator,
    pos_y: SpringAnimator,
    width: SpringAnimator,
    height: SpringAnimator,
    scale: SpringAnimator,
    opacity: SpringAnimator,
    ring_opacity: SpringAnimator,
}

impl DndOverlay {
    /// Creates a hidden drag-and-drop overlay honoring `policy`.
    pub fn new(policy: MotionPolicy) -> Self {
        let follow = SpringSpec::dnd_follow();
        let norm = follow.with_settle_threshold(1e-3, 1e-2);
        Self {
            state: DndOverlayState::Hidden,
            policy,
            origin_rect: Rect::ZERO,
            pointer: Point::default(),
            grab_offset: Point::default(),
            payload_kind: String::new(),
            item_count: 0,
            hovered_zone: None,
            hovered_effect: None,
            pos_x: follow.animator(policy, 0.0),
            pos_y: follow.animator(policy, 0.0),
            width: follow.animator(policy, 0.0),
            height: follow.animator(policy, 0.0),
            scale: norm.animator(policy, 1.0),
            opacity: norm.animator(policy, 0.0),
            ring_opacity: norm.animator(policy, 0.0),
        }
    }

    /// Current overlay lifecycle state.
    #[inline]
    pub fn state(&self) -> DndOverlayState {
        self.state
    }

    /// Current motion policy.
    #[inline]
    pub fn policy(&self) -> MotionPolicy {
        self.policy
    }

    /// Origin rectangle captured when the drag began.
    #[inline]
    pub fn origin_rect(&self) -> Rect {
        self.origin_rect
    }

    /// Currently hovered drop zone ID, if any.
    #[inline]
    pub fn hovered_zone(&self) -> Option<u64> {
        self.hovered_zone
    }

    /// Effective [`DropEffect`] for the hovered zone, if any.
    #[inline]
    pub fn hovered_effect(&self) -> Option<DropEffect> {
        self.hovered_effect
    }

    /// Updates the motion policy (switching to `ReducedMotion` snaps all active springs).
    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        let geom_spec = match self.state {
            DndOverlayState::SnappingBack => SpringSpec::dnd_snap_back(),
            _ => SpringSpec::dnd_follow(),
        };
        let geom_cfg = geom_spec.to_spring_config(policy);
        let norm_cfg = geom_spec
            .with_settle_threshold(1e-3, 1e-2)
            .to_spring_config(policy);
        self.pos_x.set_config(geom_cfg);
        self.pos_y.set_config(geom_cfg);
        self.width.set_config(geom_cfg);
        self.height.set_config(geom_cfg);
        self.scale.set_config(norm_cfg);
        self.opacity.set_config(norm_cfg);
        self.ring_opacity.set_config(norm_cfg);
    }

    /// Starts a drag overlay anchored at `origin_rect` with `item_count` dragged items.
    pub fn begin_drag(
        &mut self,
        origin_rect: Rect,
        pointer: Point,
        payload_kind: impl Into<String>,
        item_count: usize,
    ) {
        self.state = DndOverlayState::Dragging;
        self.origin_rect = origin_rect;
        self.pointer = pointer;
        self.grab_offset = Point::new(pointer.x - origin_rect.x, pointer.y - origin_rect.y);
        self.payload_kind = payload_kind.into();
        self.item_count = item_count.max(1);
        self.hovered_zone = None;
        self.hovered_effect = None;

        let follow = SpringSpec::dnd_follow();
        let norm = follow.with_settle_threshold(1e-3, 1e-2);
        self.pos_x = follow.animator(self.policy, origin_rect.x);
        self.pos_y = follow.animator(self.policy, origin_rect.y);
        self.width = follow.animator(self.policy, origin_rect.w.max(1.0));
        self.height = follow.animator(self.policy, origin_rect.h.max(1.0));
        self.scale = norm.animator(self.policy, 1.0);
        self.opacity = norm.animator(self.policy, 0.92);
        self.ring_opacity = norm.animator(self.policy, 0.0);

        let lift_scale = if self.policy.is_reduced() { 1.0 } else { 1.04 };
        self.scale.set_target(lift_scale);
    }

    /// Hit-tests `pointer` against `zones`, returning the topmost matching zone (highest
    /// `z_index`, tie-breaking by later slice index) and its resolved [`DropEffect`].
    pub fn hit_test_zones<'a>(
        pointer: Point,
        payload_kind: &str,
        preferred_effect: Option<DropEffect>,
        zones: &'a [DropZone],
    ) -> Option<(&'a DropZone, DropEffect)> {
        let mut best: Option<(usize, &'a DropZone)> = None;
        for (idx, zone) in zones.iter().enumerate() {
            if !zone.rect.contains(pointer) {
                continue;
            }
            match best {
                None => best = Some((idx, zone)),
                Some((best_idx, best_zone)) => {
                    if zone.z_index > best_zone.z_index
                        || (zone.z_index == best_zone.z_index && idx > best_idx)
                    {
                        best = Some((idx, zone));
                    }
                }
            }
        }
        best.map(|(_, z)| (z, z.resolve_effect(payload_kind, preferred_effect)))
    }

    /// Updates pointer coordinates, retargets the pointer-lagged ghost card, and refreshes
    /// drop-zone hit-testing & highlight ring state.
    pub fn update_pointer(
        &mut self,
        pointer: Point,
        zones: &[DropZone],
        preferred_effect: Option<DropEffect>,
    ) -> DndOverlayEvent {
        if self.state != DndOverlayState::Dragging {
            return DndOverlayEvent::None;
        }
        self.pointer = pointer;
        self.pos_x.set_target(pointer.x - self.grab_offset.x);
        self.pos_y.set_target(pointer.y - self.grab_offset.y);

        let hit = Self::hit_test_zones(pointer, &self.payload_kind, preferred_effect, zones);
        let (next_zone, next_effect) = match hit {
            Some((z, eff)) => (Some(z.id), Some(eff)),
            None => (None, None),
        };

        self.ring_opacity
            .set_target(if next_zone.is_some() { 1.0 } else { 0.0 });

        if next_zone != self.hovered_zone || next_effect != self.hovered_effect {
            self.hovered_zone = next_zone;
            self.hovered_effect = next_effect;
            DndOverlayEvent::HoverChanged {
                zone_id: next_zone,
                effect: next_effect,
            }
        } else {
            DndOverlayEvent::None
        }
    }

    /// Attempts to drop at the current pointer location.
    ///
    /// If the hovered zone permits the drop, transitions to [`DndOverlayState::Dropped`] and
    /// emits [`DndOverlayEvent::Dropped`]. Otherwise (no zone or [`DropEffect::Forbidden`]),
    /// automatically initiates [`DndOverlay::cancel_snap_back`].
    pub fn commit_drop(
        &mut self,
        zones: &[DropZone],
        preferred_effect: Option<DropEffect>,
    ) -> DndOverlayEvent {
        if self.state != DndOverlayState::Dragging {
            return DndOverlayEvent::None;
        }
        if let Some((zone, effect)) =
            Self::hit_test_zones(self.pointer, &self.payload_kind, preferred_effect, zones)
        {
            if effect.is_allowed() {
                self.state = DndOverlayState::Dropped;
                self.hovered_zone = Some(zone.id);
                self.hovered_effect = Some(effect);
                self.ring_opacity.set_target(0.0);
                return DndOverlayEvent::Dropped {
                    zone_id: zone.id,
                    effect,
                };
            }
        }
        self.cancel_snap_back();
        DndOverlayEvent::None
    }

    /// Cancels the active drag and animates the ghost card back to `origin_rect`.
    pub fn cancel_snap_back(&mut self) {
        if self.state != DndOverlayState::Dragging {
            return;
        }
        self.state = DndOverlayState::SnappingBack;
        self.hovered_zone = None;
        self.hovered_effect = None;

        let snap = SpringSpec::dnd_snap_back();
        let snap_cfg = snap.to_spring_config(self.policy);
        let norm_cfg = snap
            .with_settle_threshold(1e-3, 1e-2)
            .to_spring_config(self.policy);

        self.pos_x.set_config(snap_cfg);
        self.pos_y.set_config(snap_cfg);
        self.width.set_config(snap_cfg);
        self.height.set_config(snap_cfg);
        self.scale.set_config(norm_cfg);
        self.opacity.set_config(norm_cfg);
        self.ring_opacity.set_config(norm_cfg);

        self.pos_x.set_target(self.origin_rect.x);
        self.pos_y.set_target(self.origin_rect.y);
        self.width.set_target(self.origin_rect.w.max(1.0));
        self.height.set_target(self.origin_rect.h.max(1.0));
        self.scale.set_target(1.0);
        self.opacity.set_target(1.0);
        self.ring_opacity.set_target(0.0);
    }

    /// Resets the overlay immediately to [`DndOverlayState::Hidden`].
    pub fn reset(&mut self) {
        self.state = DndOverlayState::Hidden;
        self.hovered_zone = None;
        self.hovered_effect = None;
        self.item_count = 0;
    }

    /// Advances all overlay springs by one 240 Hz frame.
    pub fn step_240hz(&mut self) -> DndOverlayEvent {
        self.advance_ms(FRAME_DT_MS)
    }

    /// Advances all overlay springs by `dt_ms` milliseconds using 240 Hz sub-stepping.
    pub fn advance_ms(&mut self, dt_ms: f32) -> DndOverlayEvent {
        if matches!(self.state, DndOverlayState::Hidden | DndOverlayState::Dropped) {
            return DndOverlayEvent::None;
        }
        if self.policy.is_reduced() {
            self.pos_x.step(0.0);
            self.pos_y.step(0.0);
            self.width.step(0.0);
            self.height.step(0.0);
            self.scale.step(0.0);
            self.opacity.step(0.0);
            self.ring_opacity.step(0.0);
        } else {
            substep_240hz(dt_ms, |dt| {
                self.pos_x.step(dt);
                self.pos_y.step(dt);
                self.width.step(dt);
                self.height.step(dt);
                self.scale.step(dt);
                self.opacity.step(dt);
                self.ring_opacity.step(dt);
            });
        }

        if self.state == DndOverlayState::SnappingBack
            && self.pos_x.is_settled()
            && self.pos_y.is_settled()
            && self.width.is_settled()
            && self.height.is_settled()
            && self.scale.is_settled()
        {
            self.state = DndOverlayState::Hidden;
            return DndOverlayEvent::SnapBackCompleted;
        }

        DndOverlayEvent::None
    }

    /// Returns the current ghost preview card layout (including liquid-glass metadata and
    /// multi-item badge when `item_count > 1`), or `None` when hidden/dropped.
    pub fn ghost_card(&self) -> Option<GhostCardLayout> {
        if !matches!(
            self.state,
            DndOverlayState::Dragging | DndOverlayState::SnappingBack
        ) {
            return None;
        }

        let rect = Rect::new(
            self.pos_x.position(),
            self.pos_y.position(),
            self.width.position().max(0.0),
            self.height.position().max(0.0),
        );

        let tilt_deg = if self.policy.is_reduced() || self.state == DndOverlayState::SnappingBack {
            0.0
        } else {
            (self.pos_x.velocity() * 0.004).clamp(-6.0, 6.0)
        };

        let mut glass = if self.hovered_effect == Some(DropEffect::Forbidden) {
            LiquidGlassStyle::forbidden_card()
        } else {
            LiquidGlassStyle::default_card()
        };
        glass.opacity = self.opacity.position().clamp(0.0, 1.0);

        let (badge_rect, badge_text) = if self.item_count > 1 {
            let text = if self.item_count > 99 {
                String::from("99+")
            } else {
                format!("{}", self.item_count)
            };
            let badge_w = if text.len() >= 3 { 32.0 } else { 22.0 };
            let badge_h = 22.0;
            let bx = rect.right() - badge_w * 0.5;
            let by = rect.y - badge_h * 0.5;
            (Some(Rect::new(bx, by, badge_w, badge_h)), Some(text))
        } else {
            (None, None)
        };

        Some(GhostCardLayout {
            rect,
            tilt_deg,
            scale: self.scale.position().max(0.0),
            item_count: self.item_count,
            badge_rect,
            badge_text,
            effect: self.hovered_effect,
            glass,
        })
    }

    /// Computes the active drop-target highlight ring, if hovering a zone while dragging.
    pub fn highlight_ring(&self, zones: &[DropZone]) -> Option<HighlightRing> {
        if self.state != DndOverlayState::Dragging {
            return None;
        }
        let zone_id = self.hovered_zone?;
        let effect = self.hovered_effect?;
        let zone = zones.iter().find(|z| z.id == zone_id)?;
        let opacity = self.ring_opacity.position().clamp(0.0, 1.0);
        if opacity <= 0.001 && !self.policy.is_reduced() {
            return None;
        }

        let expand = 2.0;
        let ring_rect = Rect::new(
            zone.rect.x - expand,
            zone.rect.y - expand,
            zone.rect.w + expand * 2.0,
            zone.rect.h + expand * 2.0,
        );
        Some(HighlightRing {
            zone_id,
            rect: ring_rect,
            corner_radius: zone.corner_radius + expand,
            stroke_width: if effect == DropEffect::Forbidden {
                2.5
            } else {
                2.0
            },
            effect,
            opacity: if self.policy.is_reduced() { 1.0 } else { opacity },
            accent_color: effect.ring_color(),
        })
    }

    /// Computes auto-scroll delta for `viewport` at the current pointer position while dragging.
    pub fn auto_scroll(
        &self,
        viewport: Rect,
        config: AutoScrollConfig,
        dt_ms: f32,
    ) -> AutoScrollDelta {
        if self.state != DndOverlayState::Dragging {
            return AutoScrollDelta::default();
        }
        compute_auto_scroll(self.pointer, viewport, config, dt_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dnd_overlay_hit_testing_and_forbidden_zone_feedback() {
        let zones = [
            DropZone::new(1, Rect::new(0.0, 0.0, 300.0, 300.0), DropEffect::Move)
                .with_accepted_kinds(["text/*"])
                .with_z_index(1),
            DropZone::new(2, Rect::new(100.0, 100.0, 150.0, 150.0), DropEffect::Copy)
                .with_accepted_kinds(["image/*"])
                .with_z_index(2),
        ];

        let mut overlay = DndOverlay::new(MotionPolicy::Full);
        overlay.begin_drag(
            Rect::new(10.0, 10.0, 120.0, 48.0),
            Point::new(20.0, 20.0),
            "text/plain",
            1,
        );

        // Hover zone 1 (accepts text/* -> Move).
        let ev1 = overlay.update_pointer(Point::new(50.0, 50.0), &zones, None);
        assert_eq!(
            ev1,
            DndOverlayEvent::HoverChanged {
                zone_id: Some(1),
                effect: Some(DropEffect::Move),
            }
        );
        overlay.advance_ms(200.0);
        let ring1 = overlay.highlight_ring(&zones).expect("ring for zone 1");
        assert_eq!(ring1.zone_id, 1);
        assert_eq!(ring1.effect, DropEffect::Move);
        assert_eq!(ring1.accent_color, DropEffect::Move.ring_color());

        // Move into overlapping higher-z zone 2 (only accepts image/* -> Forbidden).
        let ev2 = overlay.update_pointer(Point::new(150.0, 150.0), &zones, None);
        assert_eq!(
            ev2,
            DndOverlayEvent::HoverChanged {
                zone_id: Some(2),
                effect: Some(DropEffect::Forbidden),
            }
        );
        let ring2 = overlay.highlight_ring(&zones).expect("ring for forbidden zone");
        assert_eq!(ring2.zone_id, 2);
        assert_eq!(ring2.effect, DropEffect::Forbidden);
        assert_eq!(ring2.accent_color, DropEffect::Forbidden.ring_color());
        let card = overlay.ghost_card().expect("ghost card visible");
        assert_eq!(card.glass.border_color, LiquidGlassStyle::forbidden_card().border_color);

        // Dropping on a forbidden zone triggers cancel snap-back instead of Dropped.
        let drop_ev = overlay.commit_drop(&zones, None);
        assert_eq!(drop_ev, DndOverlayEvent::None);
        assert_eq!(overlay.state(), DndOverlayState::SnappingBack);
    }

    #[test]
    fn dnd_overlay_multi_item_badge_and_spring_lag() {
        let mut overlay = DndOverlay::new(MotionPolicy::Full);
        let origin = Rect::new(20.0, 30.0, 160.0, 44.0);
        overlay.begin_drag(origin, Point::new(40.0, 45.0), "text/uri-list", 7);

        let card_start = overlay.ghost_card().unwrap();
        assert_eq!(card_start.item_count, 7);
        assert_eq!(card_start.badge_text.as_deref(), Some("7"));
        assert!(card_start.badge_rect.is_some());
        assert!(card_start.glass.blur_radius > 0.0);

        // Move pointer quickly to the right; after 1 frame ghost card should lag smoothly behind target.
        overlay.update_pointer(Point::new(340.0, 245.0), &[], None);
        overlay.step_240hz();
        let card_lag = overlay.ghost_card().unwrap();
        let target_x = 340.0 - 20.0;
        assert!(card_lag.rect.x > origin.x && card_lag.rect.x < target_x);
        assert!(card_lag.tilt_deg > 0.0);

        // After settling, ghost card reaches pointer-attached target.
        overlay.advance_ms(900.0);
        let card_settled = overlay.ghost_card().unwrap();
        assert!((card_settled.rect.x - target_x).abs() < 0.2);

        // 150-item drag formats badge as "99+".
        overlay.begin_drag(origin, Point::new(40.0, 45.0), "text/uri-list", 150);
        assert_eq!(overlay.ghost_card().unwrap().badge_text.as_deref(), Some("99+"));
    }

    #[test]
    fn dnd_overlay_cancel_snap_back_returns_to_origin_rect() {
        let origin = Rect::new(80.0, 120.0, 140.0, 40.0);
        let mut overlay = DndOverlay::new(MotionPolicy::Full);
        overlay.begin_drag(origin, Point::new(100.0, 130.0), "text/plain", 1);
        overlay.update_pointer(Point::new(500.0, 400.0), &[], None);
        overlay.advance_ms(400.0);

        // Verify card moved away from origin.
        let away = overlay.ghost_card().unwrap();
        assert!((away.rect.x - origin.x).abs() > 200.0);

        // Cancel and advance until SnapBackCompleted.
        overlay.cancel_snap_back();
        assert_eq!(overlay.state(), DndOverlayState::SnappingBack);

        let mut completed = false;
        let mut last_rect = away.rect;
        for _ in 0..720 {
            if let Some(c) = overlay.ghost_card() {
                last_rect = c.rect;
            }
            if overlay.step_240hz() == DndOverlayEvent::SnapBackCompleted {
                completed = true;
                break;
            }
        }
        assert!(completed, "snap-back should converge and emit SnapBackCompleted");
        assert_eq!(overlay.state(), DndOverlayState::Hidden);
        assert!((last_rect.x - origin.x).abs() < 0.2);
        assert!((last_rect.y - origin.y).abs() < 0.2);
        assert!(overlay.ghost_card().is_none());
    }

    #[test]
    fn dnd_overlay_auto_scroll_edge_zones_and_reduced_motion_snap_back() {
        let viewport = Rect::new(0.0, 0.0, 600.0, 400.0);
        let cfg = AutoScrollConfig {
            edge_thickness: 40.0,
            max_speed_px_per_sec: 400.0,
        };

        let mut overlay = DndOverlay::new(MotionPolicy::ReducedMotion);
        let origin = Rect::new(50.0, 50.0, 100.0, 40.0);
        overlay.begin_drag(origin, Point::new(60.0, 60.0), "text/plain", 2);

        // Center of viewport: no auto-scroll.
        overlay.update_pointer(Point::new(300.0, 200.0), &[], None);
        let center_scroll = overlay.auto_scroll(viewport, cfg, 16.0);
        assert!(!center_scroll.active_edges.any());
        assert_eq!(center_scroll.dx, 0.0);
        assert_eq!(center_scroll.dy, 0.0);

        // Near bottom-right corner: scrolls right (+vx) and down (+vy).
        overlay.update_pointer(Point::new(590.0, 390.0), &[], None);
        let corner_scroll = overlay.auto_scroll(viewport, cfg, 100.0);
        assert!(corner_scroll.active_edges.right && corner_scroll.active_edges.bottom);
        assert!(corner_scroll.vx > 0.0 && corner_scroll.vy > 0.0);
        assert!(corner_scroll.dx > 0.0 && corner_scroll.dy > 0.0);

        // ReducedMotion snap-back snaps immediately to origin and completes on first step.
        overlay.cancel_snap_back();
        let card = overlay.ghost_card().unwrap();
        assert_eq!(card.rect, origin);
        assert_eq!(card.tilt_deg, 0.0);
        assert_eq!(overlay.step_240hz(), DndOverlayEvent::SnapBackCompleted);
        assert_eq!(overlay.state(), DndOverlayState::Hidden);
    }
}
