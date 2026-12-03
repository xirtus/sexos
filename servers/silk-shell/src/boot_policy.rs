// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-heap declarative Boot Desktop Policy for Silk Shell.
//!
//! Replaces the ad-hoc "paint legacy windows, wait 1,500 ms, then minimize" loop
//! with an explicit, profile-driven policy:
//!
//! - [`BootProfile::VmGateLegacy`]: keeps the exact legacy gate surfaces
//!   (`Linen`, `Quil`, `Kaleidoscope`, `Spindle`) untouched so all QEMU CI gates
//!   remain 100% green.
//! - [`BootProfile::BareMetalModern`]: marks obsolete boot windows (`Linen`,
//!   `Quil`) and unrequested boot surfaces (`Kaleidoscope`) as
//!   [`BootAction::SuppressBeforePaint`] (0 ms settle delay, zero flicker),
//!   focuses **Spindle** immediately on frame 0, and maps modern canonical
//!   replacements (`Linen -> Loom (apps/files)`, `Quil -> Jot/Assuit`,
//!   `Web -> Kaleidoscope`) for instant launcher and session restore.
//! - [`BootProfile::KioskMinimal`]: suppresses all non-essential boot windows
//!   before paint and locks initial focus to **Spindle** on frame 0.
//! - [`BootProfile::CrashRecovery`]: preserves every running user window
//!   untouched across a Silk Shell restart or `hotswap`.
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/boot_policy.rs -o /tmp/boot_policy_test && /tmp/boot_policy_test`

#![allow(dead_code)]

/// Legacy Linen object-system boot surface ID (`SURFACE_ID_LINEN`).
pub const SURFACE_LINEN: u64 = 200;
/// Legacy Quil workstation boot surface ID (`SURFACE_ID_QUIL`).
pub const SURFACE_QUIL: u64 = 201;
/// Kaleidoscope browser boot surface ID.
pub const SURFACE_KALEIDOSCOPE: u64 = 300;
/// Spindle terminal console surface ID (`SURFACE_ID_SPINDLE`).
pub const SURFACE_SPINDLE: u64 = 0x99;

/// Maximum time (in 1 ms ticks) to watch for late-registering boot windows
/// before declaring boot policy reconciliation complete.
pub const GIVE_UP_TICKS: u64 = 60_000;

/// Known boot-time desktop surfaces governed by [`BootProfile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootSurface {
    Linen,
    Quil,
    Kaleidoscope,
    Spindle,
}

impl BootSurface {
    /// Canonical Silk Shell surface ID for this boot surface.
    #[inline]
    pub const fn surface_id(self) -> u64 {
        match self {
            Self::Linen => SURFACE_LINEN,
            Self::Quil => SURFACE_QUIL,
            Self::Kaleidoscope => SURFACE_KALEIDOSCOPE,
            Self::Spindle => SURFACE_SPINDLE,
        }
    }

    /// Resolve a surface ID to its known [`BootSurface`], if any.
    #[inline]
    pub const fn from_surface_id(sid: u64) -> Option<Self> {
        match sid {
            SURFACE_LINEN => Some(Self::Linen),
            SURFACE_QUIL => Some(Self::Quil),
            SURFACE_KALEIDOSCOPE => Some(Self::Kaleidoscope),
            SURFACE_SPINDLE => Some(Self::Spindle),
            _ => None,
        }
    }

    /// Stable lowercase identifier for serial receipts and telemetry.
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linen => "linen",
            Self::Quil => "quil",
            Self::Kaleidoscope => "kaleidoscope",
            Self::Spindle => "spindle",
        }
    }

    /// Whether this surface is a legacy boot window superseded on modern bare metal.
    #[inline]
    pub const fn is_legacy_obsolete(self) -> bool {
        matches!(self, Self::Linen | Self::Quil)
    }
}

/// Ordered boot surfaces evaluated for suppression/minimization during startup.
pub const MANAGED_BOOT_SURFACES: [BootSurface; 3] = [
    BootSurface::Linen,
    BootSurface::Quil,
    BootSurface::Kaleidoscope,
];

/// Declarative desktop boot profile selected once at Silk Shell startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootProfile {
    /// Virtual machine / QEMU CI gate desktop: keep legacy surfaces untouched.
    VmGateLegacy,
    /// Bare-metal modern desktop: suppress obsolete Linen/Quil before paint,
    /// focus Spindle immediately on frame 0, and map canonical replacements.
    BareMetalModern,
    /// Single-purpose kiosk / minimal desktop: suppress all non-essential boot
    /// windows before paint and focus Spindle immediately on frame 0.
    KioskMinimal,
    /// Silk Shell started again after a crash or hotswap: preserve every user
    /// window untouched.
    CrashRecovery,
}

/// Declarative startup action for a single [`BootSurface`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootAction {
    /// Leave the surface visible and untouched (VM gates, crash recovery).
    KeepVisible,
    /// Suppress / minimize the window before first paint (0 ms settle, no flicker).
    SuppressBeforePaint,
    /// Minimize once the surface has registered and settled for `settle_ms` ticks.
    MinimizeAfterSettle { settle_ms: u64 },
    /// Map, tile, and focus immediately on frame 0.
    FocusOnFrameZero,
}

impl BootProfile {
    /// Select the active boot profile from hardware and lifecycle facts.
    ///
    /// Precedence:
    /// 1. `restarts > 0` always selects [`BootProfile::CrashRecovery`] so live
    ///    user windows are never disturbed across a Shell restart.
    /// 2. `in_vm` selects [`BootProfile::VmGateLegacy`] so QEMU CI desktop gates
    ///    observe the exact reference layout.
    /// 3. `kiosk_mode` selects [`BootProfile::KioskMinimal`].
    /// 4. Otherwise [`BootProfile::BareMetalModern`] is active.
    #[inline]
    pub const fn detect(in_vm: bool, restarts: u64, kiosk_mode: bool) -> Self {
        if restarts > 0 {
            Self::CrashRecovery
        } else if in_vm {
            Self::VmGateLegacy
        } else if kiosk_mode {
            Self::KioskMinimal
        } else {
            Self::BareMetalModern
        }
    }

    /// Stable identifier for serial logs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VmGateLegacy => "vm_gate_legacy",
            Self::BareMetalModern => "bare_metal_modern",
            Self::KioskMinimal => "kiosk_minimal",
            Self::CrashRecovery => "crash_recovery",
        }
    }

    /// Reason string used when boot window tidying is intentionally skipped.
    #[inline]
    pub const fn skip_reason(self) -> Option<&'static str> {
        match self {
            Self::VmGateLegacy => Some("virtual_machine"),
            Self::CrashRecovery => Some("restarted"),
            Self::BareMetalModern | Self::KioskMinimal => None,
        }
    }

    /// Whether this profile preserves every existing window untouched.
    #[inline]
    pub const fn preserves_all_windows(self) -> bool {
        matches!(self, Self::VmGateLegacy | Self::CrashRecovery)
    }

    /// Whether Spindle should be focused immediately on frame 0.
    #[inline]
    pub const fn focus_spindle_on_frame_zero(self) -> bool {
        matches!(self, Self::BareMetalModern | Self::KioskMinimal)
    }

    /// Declarative action for a given [`BootSurface`].
    #[inline]
    pub const fn action_for(self, surface: BootSurface) -> BootAction {
        match self {
            Self::VmGateLegacy | Self::CrashRecovery => BootAction::KeepVisible,
            Self::BareMetalModern | Self::KioskMinimal => match surface {
                BootSurface::Linen | BootSurface::Quil | BootSurface::Kaleidoscope => {
                    BootAction::SuppressBeforePaint
                }
                BootSurface::Spindle => BootAction::FocusOnFrameZero,
            },
        }
    }

    /// Declarative action for an arbitrary surface ID.
    /// Unknown user surfaces are always left [`BootAction::KeepVisible`].
    #[inline]
    pub const fn action_for_surface_id(self, sid: u64) -> BootAction {
        match BootSurface::from_surface_id(sid) {
            Some(surface) => self.action_for(surface),
            None => BootAction::KeepVisible,
        }
    }

    /// Returns `true` if `sid` should be suppressed before its first paint.
    #[inline]
    pub const fn should_suppress_before_paint(self, sid: u64) -> bool {
        matches!(self.action_for_surface_id(sid), BootAction::SuppressBeforePaint)
    }

    /// Bitmask over [`MANAGED_BOOT_SURFACES`] of surfaces this profile will
    /// suppress or minimize at boot.
    #[inline]
    pub const fn managed_suppress_mask(self) -> u8 {
        let mut mask = 0u8;
        let mut i = 0usize;
        while i < MANAGED_BOOT_SURFACES.len() {
            match self.action_for(MANAGED_BOOT_SURFACES[i]) {
                BootAction::SuppressBeforePaint | BootAction::MinimizeAfterSettle { .. } => {
                    mask |= 1u8 << i;
                }
                BootAction::KeepVisible | BootAction::FocusOnFrameZero => {}
            }
            i += 1;
        }
        mask
    }
}

/// Modern canonical replacement for a legacy boot app or session identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanonicalReplacement {
    /// Legacy identifier or alias (lowercase ASCII).
    pub legacy_id: &'static str,
    /// Primary canonical SexOS app identifier.
    pub canonical_id: &'static str,
    /// User-facing canonical label following `docs/DESIGN_GUARDRAILS.md`.
    pub display_name: &'static str,
    /// Optional companion app identifier (e.g. `"assuit"` alongside `"jot"`).
    pub companion_id: Option<&'static str>,
    /// Target workspace / program role (e.g. `"apps/files"`).
    pub target_role: &'static str,
}

/// Canonical replacement table for launcher and session restore migration:
/// - `Linen -> Loom (apps/files)`
/// - `Quil -> Jot/Assuit`
/// - `Web -> Kaleidoscope`
pub const CANONICAL_REPLACEMENTS: [CanonicalReplacement; 3] = [
    CanonicalReplacement {
        legacy_id: "linen",
        canonical_id: "loom",
        display_name: "Loom",
        companion_id: None,
        target_role: "apps/files",
    },
    CanonicalReplacement {
        legacy_id: "quil",
        canonical_id: "jot",
        display_name: "Jot/Assuit",
        companion_id: Some("assuit"),
        target_role: "apps/jot",
    },
    CanonicalReplacement {
        legacy_id: "web",
        canonical_id: "kaleidoscope",
        display_name: "Kaleidoscope",
        companion_id: None,
        target_role: "apps/kaleidoscope",
    },
];

/// Case-insensitive ASCII equality helper for `#![no_std]`.
#[inline]
fn eq_ascii_ignore_case(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i].to_ascii_lowercase() != bb[i].to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

/// Look up the modern canonical replacement for a legacy app name or alias.
///
/// Matches `"linen"`, `"quil"`, `"web"`, and `"browser"` (case-insensitive ASCII).
pub fn resolve_canonical_replacement(legacy_name: &str) -> Option<&'static CanonicalReplacement> {
    let trimmed = legacy_name.trim();
    if eq_ascii_ignore_case(trimmed, "linen") {
        Some(&CANONICAL_REPLACEMENTS[0])
    } else if eq_ascii_ignore_case(trimmed, "quil") {
        Some(&CANONICAL_REPLACEMENTS[1])
    } else if eq_ascii_ignore_case(trimmed, "web") || eq_ascii_ignore_case(trimmed, "browser") {
        Some(&CANONICAL_REPLACEMENTS[2])
    } else {
        None
    }
}

/// Map a legacy [`BootSurface`] to its modern canonical replacement, if any.
#[inline]
pub const fn canonical_for_surface(surface: BootSurface) -> Option<&'static CanonicalReplacement> {
    match surface {
        BootSurface::Linen => Some(&CANONICAL_REPLACEMENTS[0]),
        BootSurface::Quil => Some(&CANONICAL_REPLACEMENTS[1]),
        BootSurface::Kaleidoscope => Some(&CANONICAL_REPLACEMENTS[2]),
        BootSurface::Spindle => None,
    }
}

/// Translate a launcher or session-restore `app_id` to its modern canonical ID
/// when `profile` enables modern canonical mapping (`BareMetalModern` /
/// `KioskMinimal`), or preserve it untouched under `VmGateLegacy` / `CrashRecovery`.
pub fn canonical_app_id_for_profile<'a>(profile: BootProfile, app_id: &'a str) -> &'a str {
    if profile.preserves_all_windows() {
        return app_id;
    }
    match resolve_canonical_replacement(app_id) {
        Some(rep) => rep.canonical_id,
        None => app_id,
    }
}

/// Output of one deterministic reconciliation tick from [`BootTracker::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootStep {
    /// Bitmask over [`MANAGED_BOOT_SURFACES`] of windows to suppress/minimize now.
    pub suppress_mask: u8,
    /// `true` when the shell should immediately focus Spindle (frame 0).
    pub focus_spindle: bool,
    /// `true` once all boot policy work is complete (or timed out).
    pub finished: bool,
}

/// Deterministic, zero-heap state machine driving `boot_windows::poll()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootTracker {
    profile: BootProfile,
    started_tick: u64,
    ready_at: [u64; 3],
    left_mask: u8,
    suppressed_mask: u8,
    spindle_focused: bool,
    done: bool,
}

impl BootTracker {
    /// Construct a new tracker for `profile` starting at `started_tick`.
    pub const fn new(profile: BootProfile, started_tick: u64) -> Self {
        let started = if started_tick == 0 { 1 } else { started_tick };
        let preserves = profile.preserves_all_windows();
        let left_mask = if preserves { 0 } else { profile.managed_suppress_mask() };
        Self {
            profile,
            started_tick: started,
            ready_at: [0; 3],
            left_mask,
            suppressed_mask: 0,
            spindle_focused: false,
            done: preserves,
        }
    }

    #[inline]
    pub const fn profile(&self) -> BootProfile {
        self.profile
    }

    #[inline]
    pub const fn is_done(&self) -> bool {
        self.done
    }

    #[inline]
    pub const fn left_mask(&self) -> u8 {
        self.left_mask
    }

    #[inline]
    pub const fn suppressed_mask(&self) -> u8 {
        self.suppressed_mask
    }

    #[inline]
    pub const fn spindle_focused(&self) -> bool {
        self.spindle_focused
    }

    #[inline]
    pub const fn elapsed_ms(&self, now_tick: u64) -> u64 {
        now_tick.wrapping_sub(self.started_tick)
    }

    /// Record whether a surface in `MANAGED_BOOT_SURFACES` was actually hidden
    /// by the shell.
    #[inline]
    pub fn record_suppressed(&mut self, index: usize) {
        if index < MANAGED_BOOT_SURFACES.len() {
            self.suppressed_mask |= 1u8 << index;
        }
    }

    /// Record whether `open_spindle_in_active_scene()` succeeded.
    #[inline]
    pub fn record_spindle_focused(&mut self, focused: bool) {
        if focused {
            self.spindle_focused = true;
            if self.left_mask == 0 {
                self.done = true;
            }
        }
    }

    /// Advance the boot policy by one tick.
    ///
    /// `ready_mask` has bit `i` set when `MANAGED_BOOT_SURFACES[i]` has a live
    /// frame and completed registration.
    pub fn step(&mut self, now_tick: u64, ready_mask: u8) -> BootStep {
        if self.done {
            return BootStep {
                suppress_mask: 0,
                focus_spindle: false,
                finished: true,
            };
        }

        let now = if now_tick == 0 { 1 } else { now_tick };
        let mut suppress_mask = 0u8;

        let mut i = 0usize;
        while i < MANAGED_BOOT_SURFACES.len() {
            let bit = 1u8 << i;
            if (self.left_mask & bit) != 0 && (ready_mask & bit) != 0 {
                match self.profile.action_for(MANAGED_BOOT_SURFACES[i]) {
                    BootAction::SuppressBeforePaint => {
                        suppress_mask |= bit;
                        self.left_mask &= !bit;
                    }
                    BootAction::MinimizeAfterSettle { settle_ms } => {
                        if settle_ms == 0 {
                            suppress_mask |= bit;
                            self.left_mask &= !bit;
                        } else if self.ready_at[i] == 0 {
                            self.ready_at[i] = now;
                        } else if now.wrapping_sub(self.ready_at[i]) >= settle_ms {
                            suppress_mask |= bit;
                            self.left_mask &= !bit;
                        }
                    }
                    BootAction::KeepVisible | BootAction::FocusOnFrameZero => {
                        self.left_mask &= !bit;
                    }
                }
            }
            i += 1;
        }

        // Focus Spindle immediately on frame 0 without waiting for legacy apps
        // to paint or settle.
        let focus_spindle = !self.spindle_focused && self.profile.focus_spindle_on_frame_zero();

        let timed_out = now.wrapping_sub(self.started_tick) >= GIVE_UP_TICKS;
        if timed_out || (self.left_mask == 0 && !focus_spindle) {
            self.done = true;
        }

        BootStep {
            suppress_mask,
            focus_spindle,
            finished: self.done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_detection_precedence() {
        // CrashRecovery always wins over VM, kiosk, or bare metal.
        assert_eq!(BootProfile::detect(false, 1, false), BootProfile::CrashRecovery);
        assert_eq!(BootProfile::detect(true, 2, false), BootProfile::CrashRecovery);
        assert_eq!(BootProfile::detect(false, 1, true), BootProfile::CrashRecovery);

        // VM stays VmGateLegacy so QEMU CI gates are untouched.
        assert_eq!(BootProfile::detect(true, 0, false), BootProfile::VmGateLegacy);
        assert_eq!(BootProfile::detect(true, 0, true), BootProfile::VmGateLegacy);

        // Bare metal selects BareMetalModern unless kiosk_mode is enabled.
        assert_eq!(BootProfile::detect(false, 0, false), BootProfile::BareMetalModern);
        assert_eq!(BootProfile::detect(false, 0, true), BootProfile::KioskMinimal);
    }

    #[test]
    fn vm_gate_legacy_and_crash_recovery_preserve_all_windows() {
        for profile in [BootProfile::VmGateLegacy, BootProfile::CrashRecovery] {
            assert!(profile.preserves_all_windows());
            assert!(!profile.focus_spindle_on_frame_zero());
            assert_eq!(profile.managed_suppress_mask(), 0);
            for surface in [
                BootSurface::Linen,
                BootSurface::Quil,
                BootSurface::Kaleidoscope,
                BootSurface::Spindle,
            ] {
                assert_eq!(profile.action_for(surface), BootAction::KeepVisible);
                assert!(!profile.should_suppress_before_paint(surface.surface_id()));
            }

            let mut tracker = BootTracker::new(profile, 10);
            assert!(tracker.is_done());
            let step = tracker.step(10, 0b111);
            assert_eq!(
                step,
                BootStep {
                    suppress_mask: 0,
                    focus_spindle: false,
                    finished: true,
                }
            );
        }
        assert_eq!(BootProfile::VmGateLegacy.skip_reason(), Some("virtual_machine"));
        assert_eq!(BootProfile::CrashRecovery.skip_reason(), Some("restarted"));
    }

    #[test]
    fn bare_metal_modern_suppresses_before_paint_and_focuses_spindle_frame_zero() {
        let profile = BootProfile::BareMetalModern;
        assert!(!profile.preserves_all_windows());
        assert!(profile.focus_spindle_on_frame_zero());
        assert_eq!(profile.skip_reason(), None);
        assert_eq!(profile.action_for(BootSurface::Linen), BootAction::SuppressBeforePaint);
        assert_eq!(profile.action_for(BootSurface::Quil), BootAction::SuppressBeforePaint);
        assert_eq!(
            profile.action_for(BootSurface::Kaleidoscope),
            BootAction::SuppressBeforePaint
        );
        assert_eq!(profile.action_for(BootSurface::Spindle), BootAction::FocusOnFrameZero);
        assert!(profile.should_suppress_before_paint(SURFACE_LINEN));
        assert!(profile.should_suppress_before_paint(SURFACE_QUIL));
        assert!(!profile.should_suppress_before_paint(SURFACE_SPINDLE));
        assert!(!profile.should_suppress_before_paint(999));

        // Frame 0: Linen + Quil are ready immediately; Kaleidoscope registers later.
        let mut tracker = BootTracker::new(profile, 100);
        assert!(!tracker.is_done());

        let frame0 = tracker.step(100, 0b011);
        assert_eq!(frame0.suppress_mask, 0b011);
        assert!(frame0.focus_spindle);
        assert!(!frame0.finished);

        tracker.record_suppressed(0);
        tracker.record_suppressed(1);
        tracker.record_spindle_focused(true);
        assert!(tracker.spindle_focused());
        assert_eq!(tracker.left_mask(), 0b100);

        // Kaleidoscope registers at tick 320 -> suppressed immediately (0 ms settle!).
        let frame1 = tracker.step(320, 0b111);
        assert_eq!(frame1.suppress_mask, 0b100);
        assert!(!frame1.focus_spindle);
        assert!(frame1.finished);
        tracker.record_suppressed(2);
        assert_eq!(tracker.suppressed_mask(), 0b111);
        assert_eq!(tracker.elapsed_ms(320), 220);
    }

    #[test]
    fn bare_metal_finishes_on_frame_zero_when_all_three_ready_and_spindle_focuses() {
        let mut tracker = BootTracker::new(BootProfile::BareMetalModern, 50);
        let step = tracker.step(50, 0b111);
        assert_eq!(step.suppress_mask, 0b111);
        assert!(step.focus_spindle);
        // Not finished until caller confirms Spindle focused.
        assert!(!step.finished);
        tracker.record_spindle_focused(true);
        assert!(tracker.is_done());
    }

    #[test]
    fn kiosk_minimal_suppresses_legacy_and_focuses_spindle_immediately() {
        let profile = BootProfile::KioskMinimal;
        let mut tracker = BootTracker::new(profile, 1);
        let step = tracker.step(1, 0b011);
        assert_eq!(step.suppress_mask, 0b011);
        assert!(step.focus_spindle);
        tracker.record_spindle_focused(true);

        // If Kaleidoscope never registers, timeout completes cleanly at GIVE_UP_TICKS.
        let mid = tracker.step(1 + GIVE_UP_TICKS - 1, 0b011);
        assert!(!mid.finished);
        let end = tracker.step(1 + GIVE_UP_TICKS, 0b011);
        assert!(end.finished);
        assert!(tracker.is_done());
    }

    #[test]
    fn canonical_replacements_map_legacy_names_for_launcher_and_session_restore() {
        let linen = resolve_canonical_replacement("Linen").expect("linen replacement");
        assert_eq!(linen.canonical_id, "loom");
        assert_eq!(linen.target_role, "apps/files");
        assert_eq!(linen.companion_id, None);

        let quil = resolve_canonical_replacement("QUIL").expect("quil replacement");
        assert_eq!(quil.canonical_id, "jot");
        assert_eq!(quil.display_name, "Jot/Assuit");
        assert_eq!(quil.companion_id, Some("assuit"));

        let web = resolve_canonical_replacement("Web").expect("web replacement");
        assert_eq!(web.canonical_id, "kaleidoscope");
        assert_eq!(resolve_canonical_replacement("browser"), Some(web));
        assert_eq!(resolve_canonical_replacement("spindle"), None);

        // Profile-aware translation: modern rewrites, VM legacy / crash recovery preserves.
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::BareMetalModern, "Linen"),
            "loom"
        );
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::BareMetalModern, "Quil"),
            "jot"
        );
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::BareMetalModern, "Web"),
            "kaleidoscope"
        );
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::BareMetalModern, "qupid"),
            "qupid"
        );
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::VmGateLegacy, "Linen"),
            "Linen"
        );
        assert_eq!(
            canonical_app_id_for_profile(BootProfile::CrashRecovery, "Quil"),
            "Quil"
        );
    }

    #[test]
    fn surface_roundtrip_and_obsolete_classification() {
        for s in [
            BootSurface::Linen,
            BootSurface::Quil,
            BootSurface::Kaleidoscope,
            BootSurface::Spindle,
        ] {
            assert_eq!(BootSurface::from_surface_id(s.surface_id()), Some(s));
        }
        assert_eq!(BootSurface::from_surface_id(100), None);
        assert!(BootSurface::Linen.is_legacy_obsolete());
        assert!(BootSurface::Quil.is_legacy_obsolete());
        assert!(!BootSurface::Kaleidoscope.is_legacy_obsolete());
        assert!(!BootSurface::Spindle.is_legacy_obsolete());
        assert_eq!(canonical_for_surface(BootSurface::Linen).unwrap().canonical_id, "loom");
        assert_eq!(canonical_for_surface(BootSurface::Quil).unwrap().canonical_id, "jot");
        assert_eq!(
            canonical_for_surface(BootSurface::Kaleidoscope).unwrap().canonical_id,
            "kaleidoscope"
        );
        assert_eq!(canonical_for_surface(BootSurface::Spindle), None);
    }
}
