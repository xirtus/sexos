// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Live Interactive Shell UI Action Dispatcher
//! (`ShellUiDispatcher`, `ShellUiCommand`, `ShellOverlayState`, `AccentThemeTokens`) for Silk Shell.
//!
//! Drives all live desktop overlays from keyboard and pointer actions:
//! - 60-Second First-Boot Onboarding Wizard (`oobe_wizard::OobeWizard`)
//! - Graphical A/B `hotswap` Rollback Boot Menu (`oobe_wizard::HotswapBootMenu`)
//! - X9 Continuity Clipboard & Cross-Edge Drag HUD (`x9_continuity::X9ContinuityBridge`)
//! - Semantic Spotlight & Natural-Language Action Router (`semantic_spotlight::SemanticSpotlight`)
//! - Weft Wallpaper Accent Theme Sync with integer WCAG-AA contrast enforcement (`>= 450`, i.e. 4.5:1)
//!
//! Uses pure integer / fixed-point arithmetic only (compatible with `x86_64-sex.json` `+soft-float`),
//! `#![forbid(unsafe_code)]`, and canonical SexOS UI terminology (`graft`, `prune`, `hotswap`, `Reboot`).

#![forbid(unsafe_code)]
#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::oobe_wizard::{
    BootMenuError, BootSlotId, CollarTrustProfile, OobeStep, OobeValidationError, RebootAction,
};
use super::semantic_spotlight::{SpotlightExecution, SpotlightHit};
use super::x9_continuity::{ContinuityError, DragHandoffState, ScreenEdge};
use super::{DesktopHub, HubAction};

/// Minimum WCAG-AA contrast ratio in hundredths (`450` = `4.50:1`).
pub const WCAG_AA_MIN_CONTRAST_X100: u16 = 450;

/// Default Silk Shell Noir primary accent (`0x7AA2F7`).
pub const DEFAULT_ACCENT_PRIMARY_RGB: u32 = 0x7A_A2_F7;
/// Default Silk Shell Noir surface (`0x1E1E2E`).
pub const DEFAULT_ACCENT_SURFACE_RGB: u32 = 0x1E_1E_2E;
/// Default high-contrast foreground on accent (`0x11111B`).
pub const DEFAULT_ON_ACCENT_RGB: u32 = 0x11_11_1B;
/// Default verified contrast ratio in hundredths (`780` = `7.80:1`, exceeds WCAG-AA `4.50:1`).
pub const DEFAULT_ACCENT_CONTRAST_X100: u16 = 780;

/// Active wallpaper-derived accent theme tokens validated against WCAG-AA (`>= 4.50:1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentThemeTokens {
    /// Packed 24-bit `0x00RRGGBB` primary accent color.
    pub primary_rgb: u32,
    /// Packed 24-bit `0x00RRGGBB` surface background color.
    pub surface_rgb: u32,
    /// Packed 24-bit `0x00RRGGBB` foreground text/icon color rendered on top of `primary_rgb`.
    pub on_accent_rgb: u32,
    /// Verified contrast ratio multiplied by 100 (e.g. `450` = `4.50:1`).
    pub contrast_x100: u16,
}

impl Default for AccentThemeTokens {
    fn default() -> Self {
        Self {
            primary_rgb: DEFAULT_ACCENT_PRIMARY_RGB,
            surface_rgb: DEFAULT_ACCENT_SURFACE_RGB,
            on_accent_rgb: DEFAULT_ON_ACCENT_RGB,
            contrast_x100: DEFAULT_ACCENT_CONTRAST_X100,
        }
    }
}

impl AccentThemeTokens {
    /// Construct and validate WCAG-AA accent tokens using pure integer comparison.
    pub const fn try_new(
        primary_rgb: u32,
        surface_rgb: u32,
        on_accent_rgb: u32,
        contrast_x100: u16,
    ) -> Result<Self, ShellUiError> {
        if contrast_x100 < WCAG_AA_MIN_CONTRAST_X100 {
            return Err(ShellUiError::InsufficientContrast {
                contrast_x100,
                min_required_x100: WCAG_AA_MIN_CONTRAST_X100,
            });
        }
        Ok(Self {
            primary_rgb: primary_rgb & 0x00FF_FFFF,
            surface_rgb: surface_rgb & 0x00FF_FFFF,
            on_accent_rgb: on_accent_rgb & 0x00FF_FFFF,
            contrast_x100,
        })
    }

    /// Returns `true` when `contrast_x100 >= 450` (WCAG-AA `>= 4.50:1`).
    #[inline]
    pub const fn is_wcag_aa_compliant(&self) -> bool {
        self.contrast_x100 >= WCAG_AA_MIN_CONTRAST_X100
    }
}

/// Which interactive Silk Shell overlay currently holds focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveShellOverlay {
    #[default]
    None,
    OobeWizard,
    HotswapBootMenu,
    X9ContinuityHud,
    SemanticSpotlight,
}

impl ActiveShellOverlay {
    /// Canonical user-facing overlay label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Desktop",
            Self::OobeWizard => "First-Boot Onboarding",
            Self::HotswapBootMenu => "A/B hotswap Boot Menu",
            Self::X9ContinuityHud => "X9 Continuity HUD",
            Self::SemanticSpotlight => "Semantic Spotlight",
        }
    }
}

/// Live overlay visibility, Spotlight query/results, Collar prompt, and accent theme state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOverlayState {
    pub active_overlay: ActiveShellOverlay,
    pub oobe_open: bool,
    pub hotswap_menu_open: bool,
    pub continuity_hud_open: bool,
    pub spotlight_open: bool,
    pub spotlight_query: String,
    pub spotlight_hits: Vec<SpotlightHit>,
    pub active_theme: AccentThemeTokens,
    pub last_status_banner: Option<String>,
    pub pending_collar_prompt: Option<String>,
}

impl Default for ShellOverlayState {
    fn default() -> Self {
        Self {
            active_overlay: ActiveShellOverlay::None,
            oobe_open: false,
            hotswap_menu_open: false,
            continuity_hud_open: false,
            spotlight_open: false,
            spotlight_query: String::new(),
            spotlight_hits: Vec::new(),
            active_theme: AccentThemeTokens::default(),
            last_status_banner: None,
            pending_collar_prompt: None,
        }
    }
}

impl ShellOverlayState {
    /// Hide all interactive overlays managed by `ShellUiDispatcher`.
    fn clear_overlays(&mut self) {
        self.active_overlay = ActiveShellOverlay::None;
        self.oobe_open = false;
        self.hotswap_menu_open = false;
        self.continuity_hud_open = false;
        self.spotlight_open = false;
    }

    /// Activate one exclusive interactive overlay.
    fn focus_overlay(&mut self, overlay: ActiveShellOverlay) {
        self.clear_overlays();
        self.active_overlay = overlay;
        match overlay {
            ActiveShellOverlay::None => {}
            ActiveShellOverlay::OobeWizard => self.oobe_open = true,
            ActiveShellOverlay::HotswapBootMenu => self.hotswap_menu_open = true,
            ActiveShellOverlay::X9ContinuityHud => self.continuity_hud_open = true,
            ActiveShellOverlay::SemanticSpotlight => self.spotlight_open = true,
        }
    }
}

/// Interactive keyboard/pointer UI actions routed by `ShellUiDispatcher`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellUiCommand {
    // ── OOBE First-Boot Wizard Overlay ──────────────────────────────────────
    /// Advance to the next onboarding step after validating the current step.
    OobeNext,
    /// Navigate back one onboarding step without discarding settings.
    OobeBack,
    /// Skip an optional onboarding step (`NetworkWifi` or `TatamiMigration`).
    OobeSkip,
    /// Select the least-privilege Collar trust profile during onboarding.
    OobeSelectProfile(CollarTrustProfile),
    /// Complete onboarding from `OobeStep::Ready` and enter Silk Shell.
    OobeComplete,

    // ── A/B `hotswap` Boot Menu Overlay ─────────────────────────────────────
    /// Open the graphical A/B `hotswap` rollback boot menu overlay.
    OpenHotswapMenu,
    /// Highlight/select a specific A/B boot slot (`SlotA` or `SlotB`).
    SelectBootSlot(BootSlotId),
    /// Select the standby A/B slot for `hotswap` rollback and arm `Reboot` confirmation.
    RequestRollback { reason: Option<String> },
    /// Confirm `Reboot` into the selected slot (always Collar-gated).
    ConfirmReboot { collar_confirmed: bool },

    // ── X9 Continuity HUD ───────────────────────────────────────────────────
    /// Approve a pending X9 clipboard offer with explicit Collar consent.
    AcceptClipboardOffer { offer_id: u64 },
    /// Decline a pending X9 clipboard offer.
    DeclineClipboardOffer { offer_id: u64 },
    /// Start a local drag and cross `edge` toward the mapped trusted X9 peer.
    /// When `collar_consented` is `true`, advances directly into `RemoteHover`;
    /// otherwise pauses in `CrossingEdge` with a Collar consent prompt.
    BeginEdgeDrag {
        edge: ScreenEdge,
        mime_type: String,
        size_bytes: u64,
        pointer_x: i32,
        pointer_y: i32,
        collar_consented: bool,
    },
    /// Resolve Collar consent for an active `CrossingEdge` drag handoff.
    ConfirmEdgeHandoff {
        collar_consented: bool,
        remote_x: i32,
        remote_y: i32,
    },
    /// Complete the remote drop (`RemoteHover` -> `Dropped`).
    CompleteRemoteDrop,

    // ── Semantic Spotlight Overlay ──────────────────────────────────────────
    /// Open the Semantic Spotlight overlay and synchronize live desktop entries.
    OpenSpotlight,
    /// Update the Spotlight query and refresh blended NL + lexical + semantic results.
    UpdateSpotlightQuery(String),
    /// Execute the highest-ranked Spotlight hit (NL intent or CommandPalette action).
    ExecuteTopIntent { collar_confirmed: bool },

    // ── Wallpaper Accent Theme Sync ─────────────────────────────────────────
    /// Apply wallpaper-derived accent tokens; rejects palettes with `contrast_x100 < 450`.
    ApplyWcagAccent {
        primary_rgb: u32,
        surface_rgb: u32,
        on_accent_rgb: u32,
        contrast_x100: u16,
    },

    // ── Overlay Lifecycle ───────────────────────────────────────────────────
    /// Dismiss whichever interactive overlay is currently active.
    CloseActiveOverlay,
}

/// Structured result produced by `ShellUiDispatcher::dispatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellUiOutcome {
    OobeStepChanged {
        step: OobeStep,
        progress_permille: u16,
        estimated_seconds_remaining: u16,
    },
    OobeProfileSelected {
        profile: CollarTrustProfile,
    },
    OobeCompleted {
        profile: CollarTrustProfile,
        display_scale_percent: u16,
    },
    HotswapMenuOpened {
        active_slot: BootSlotId,
        selected_slot: BootSlotId,
    },
    BootSlotSelected {
        slot: BootSlotId,
        pending_reboot_confirmation: bool,
    },
    RollbackRequested {
        target: BootSlotId,
        reason: Option<String>,
    },
    RebootDecision(RebootAction),
    ClipboardOfferAccepted {
        offer_id: u64,
        mime_type: String,
        size_bytes: u64,
    },
    ClipboardOfferDeclined {
        offer_id: u64,
    },
    EdgeDragStarted {
        drag_id: u64,
        target_peer_id: u64,
        edge: ScreenEdge,
        awaiting_collar_consent: bool,
        consent_prompt: Option<String>,
    },
    EdgeHandoffUpdated {
        state: DragHandoffState,
    },
    RemoteDropCompleted {
        state: DragHandoffState,
    },
    SpotlightOpened {
        initial_hit_count: usize,
    },
    SpotlightResultsUpdated {
        query: String,
        hit_count: usize,
    },
    SpotlightIntentExecuted(SpotlightExecution),
    SpotlightPaletteActionExecuted(HubAction),
    AccentThemeApplied(AccentThemeTokens),
    OverlayClosed {
        previous: ActiveShellOverlay,
    },
}

/// Errors returned by `ShellUiDispatcher::dispatch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellUiError {
    SessionLocked,
    Oobe(OobeValidationError),
    BootMenu(BootMenuError),
    Continuity(ContinuityError),
    NoSpotlightResults,
    InsufficientContrast {
        contrast_x100: u16,
        min_required_x100: u16,
    },
}

impl ShellUiError {
    /// Canonical user-facing diagnostic message.
    pub const fn message(self) -> &'static str {
        match self {
            Self::SessionLocked => "Unlock Silk Shell before interacting with desktop overlays",
            Self::Oobe(e) => e.message(),
            Self::BootMenu(e) => e.message(),
            Self::Continuity(e) => e.message(),
            Self::NoSpotlightResults => "No Semantic Spotlight results match the current query",
            Self::InsufficientContrast { .. } => {
                "Wallpaper accent rejected: contrast ratio must meet WCAG-AA (4.50:1)"
            }
        }
    }
}

/// Live Interactive Shell UI Action Dispatcher bridging keyboard/pointer UI commands
/// to `OobeWizard`, `HotswapBootMenu`, `X9ContinuityBridge`, `SemanticSpotlight`,
/// and WCAG-AA wallpaper accent theming.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellUiDispatcher {
    state: ShellOverlayState,
    dispatched_count: u64,
}

impl ShellUiDispatcher {
    /// Create a fresh `ShellUiDispatcher` with WCAG-AA default accent tokens.
    pub fn new() -> Self {
        Self::default()
    }

    /// Borrow the current interactive overlay state.
    #[inline]
    pub fn state(&self) -> &ShellOverlayState {
        &self.state
    }

    /// Active WCAG-AA validated accent theme tokens.
    #[inline]
    pub const fn accent_theme(&self) -> AccentThemeTokens {
        self.state.active_theme
    }

    /// Total number of successfully dispatched UI commands.
    #[inline]
    pub const fn dispatched_count(&self) -> u64 {
        self.dispatched_count
    }

    /// Dispatch a live `ShellUiCommand` against `hub` at timestamp `now_ms`.
    pub fn dispatch(
        &mut self,
        hub: &mut DesktopHub,
        cmd: ShellUiCommand,
        now_ms: u64,
    ) -> Result<ShellUiOutcome, ShellUiError> {
        if hub.is_locked() {
            return Err(ShellUiError::SessionLocked);
        }

        let outcome = match cmd {
            // ── OOBE First-Boot Wizard Overlay ──────────────────────────────
            ShellUiCommand::OobeNext => {
                self.state.focus_overlay(ActiveShellOverlay::OobeWizard);
                let step = hub.oobe.next_step().map_err(ShellUiError::Oobe)?;
                let summary = hub.oobe.summary();
                self.state.last_status_banner = Some(format!(
                    "Onboarding: {} ({}s remaining)",
                    step.title(),
                    summary.estimated_seconds_remaining
                ));
                ShellUiOutcome::OobeStepChanged {
                    step,
                    progress_permille: summary.progress_permille,
                    estimated_seconds_remaining: summary.estimated_seconds_remaining,
                }
            }
            ShellUiCommand::OobeBack => {
                self.state.focus_overlay(ActiveShellOverlay::OobeWizard);
                let step = hub.oobe.previous_step().map_err(ShellUiError::Oobe)?;
                let summary = hub.oobe.summary();
                self.state.last_status_banner = Some(format!("Onboarding: {}", step.title()));
                ShellUiOutcome::OobeStepChanged {
                    step,
                    progress_permille: summary.progress_permille,
                    estimated_seconds_remaining: summary.estimated_seconds_remaining,
                }
            }
            ShellUiCommand::OobeSkip => {
                self.state.focus_overlay(ActiveShellOverlay::OobeWizard);
                let step = hub.oobe.skip_optional().map_err(ShellUiError::Oobe)?;
                let summary = hub.oobe.summary();
                self.state.last_status_banner =
                    Some(format!("Skipped optional step — {}", step.title()));
                ShellUiOutcome::OobeStepChanged {
                    step,
                    progress_permille: summary.progress_permille,
                    estimated_seconds_remaining: summary.estimated_seconds_remaining,
                }
            }
            ShellUiCommand::OobeSelectProfile(profile) => {
                self.state.focus_overlay(ActiveShellOverlay::OobeWizard);
                hub.oobe.set_collar_profile(profile);
                self.state.last_status_banner = Some(format!(
                    "Collar Trust Profile set to {}",
                    profile.label()
                ));
                ShellUiOutcome::OobeProfileSelected { profile }
            }
            ShellUiCommand::OobeComplete => {
                let cfg = hub.oobe.finish().map_err(ShellUiError::Oobe)?;
                let profile = cfg.collar_profile;
                let display_scale_percent = cfg.display_scale_percent;
                self.state.clear_overlays();
                self.state.last_status_banner = Some(format!(
                    "Onboarding complete — Silk Shell ready ({}, {}% scale)",
                    profile.label(),
                    display_scale_percent
                ));
                ShellUiOutcome::OobeCompleted {
                    profile,
                    display_scale_percent,
                }
            }

            // ── A/B `hotswap` Boot Menu Overlay ─────────────────────────────
            ShellUiCommand::OpenHotswapMenu => {
                self.state.focus_overlay(ActiveShellOverlay::HotswapBootMenu);
                let summary = hub.boot_menu.summary();
                self.state.last_status_banner = Some(format!(
                    "{} — Active: {}, Selected: {}",
                    hub.boot_menu.menu_title(),
                    summary.active_slot.label(),
                    summary.selected_slot.label()
                ));
                ShellUiOutcome::HotswapMenuOpened {
                    active_slot: summary.active_slot,
                    selected_slot: summary.selected_slot,
                }
            }
            ShellUiCommand::SelectBootSlot(slot) => {
                self.state.focus_overlay(ActiveShellOverlay::HotswapBootMenu);
                if slot == hub.boot_menu.active_slot().id {
                    hub.boot_menu.cancel_rollback();
                } else {
                    hub.boot_menu
                        .select_rollback(Some("User selected standby hotswap slot"))
                        .map_err(ShellUiError::BootMenu)?;
                }
                let pending = hub.boot_menu.is_reboot_confirmation_pending();
                self.state.last_status_banner = Some(format!(
                    "Selected {} in A/B hotswap Boot Menu",
                    slot.label()
                ));
                ShellUiOutcome::BootSlotSelected {
                    slot,
                    pending_reboot_confirmation: pending,
                }
            }
            ShellUiCommand::RequestRollback { reason } => {
                self.state.focus_overlay(ActiveShellOverlay::HotswapBootMenu);
                let target = hub
                    .boot_menu
                    .select_rollback(reason.as_deref())
                    .map_err(ShellUiError::BootMenu)?;
                self.state.last_status_banner = Some(format!(
                    "Armed hotswap rollback to {} — confirm Reboot via Collar",
                    target.label()
                ));
                ShellUiOutcome::RollbackRequested { target, reason }
            }
            ShellUiCommand::ConfirmReboot { collar_confirmed } => {
                self.state.focus_overlay(ActiveShellOverlay::HotswapBootMenu);
                let decision = hub
                    .boot_menu
                    .confirm_reboot(collar_confirmed)
                    .map_err(ShellUiError::BootMenu)?;
                match &decision {
                    RebootAction::RequiresCollarConfirmation { prompt, .. } => {
                        self.state.pending_collar_prompt = Some(prompt.clone());
                        self.state.last_status_banner = Some(prompt.clone());
                    }
                    RebootAction::ExecuteReboot {
                        target,
                        is_rollback,
                        ..
                    } => {
                        self.state.pending_collar_prompt = None;
                        self.state.clear_overlays();
                        self.state.last_status_banner = Some(if *is_rollback {
                            format!("Rebooting into rollback hotswap {}", target.label())
                        } else {
                            format!("Rebooting into {}", target.label())
                        });
                    }
                }
                ShellUiOutcome::RebootDecision(decision)
            }

            // ── X9 Continuity HUD ───────────────────────────────────────────
            ShellUiCommand::AcceptClipboardOffer { offer_id } => {
                self.state.focus_overlay(ActiveShellOverlay::X9ContinuityHud);
                let offer = hub
                    .continuity
                    .approve_clipboard_offer(offer_id, now_ms)
                    .map_err(ShellUiError::Continuity)?;
                let mime_type = offer.mime_type.clone();
                let size_bytes = offer.size_bytes;
                self.state.pending_collar_prompt = None;
                self.state.last_status_banner = Some(format!(
                    "Accepted X9 clipboard offer #{} ({}, {} bytes)",
                    offer_id, mime_type, size_bytes
                ));
                ShellUiOutcome::ClipboardOfferAccepted {
                    offer_id,
                    mime_type,
                    size_bytes,
                }
            }
            ShellUiCommand::DeclineClipboardOffer { offer_id } => {
                self.state.focus_overlay(ActiveShellOverlay::X9ContinuityHud);
                hub.continuity
                    .reject_clipboard_offer(offer_id)
                    .map_err(ShellUiError::Continuity)?;
                self.state.pending_collar_prompt = None;
                self.state.last_status_banner =
                    Some(format!("Declined X9 clipboard offer #{}", offer_id));
                ShellUiOutcome::ClipboardOfferDeclined { offer_id }
            }
            ShellUiCommand::BeginEdgeDrag {
                edge,
                mime_type,
                size_bytes,
                pointer_x,
                pointer_y,
                collar_consented,
            } => {
                self.state.focus_overlay(ActiveShellOverlay::X9ContinuityHud);
                let drag_id = hub
                    .continuity
                    .begin_local_drag(&mime_type, size_bytes, pointer_x, pointer_y, now_ms)
                    .map_err(ShellUiError::Continuity)?;
                let target_peer_id = match hub.continuity.cross_screen_edge(edge) {
                    Ok(peer_id) => peer_id,
                    Err(err) => {
                        hub.continuity.reset_drag();
                        return Err(ShellUiError::Continuity(err));
                    }
                };
                if collar_consented {
                    hub.continuity
                        .confirm_edge_handoff(true, pointer_x, pointer_y)
                        .map_err(ShellUiError::Continuity)?;
                    self.state.pending_collar_prompt = None;
                    self.state.last_status_banner = Some(format!(
                        "X9 edge drag #{} hovering on peer #{} across {}",
                        drag_id,
                        target_peer_id,
                        edge.label()
                    ));
                    ShellUiOutcome::EdgeDragStarted {
                        drag_id,
                        target_peer_id,
                        edge,
                        awaiting_collar_consent: false,
                        consent_prompt: None,
                    }
                } else {
                    let prompt = hub.continuity.consent_prompt_for_drag();
                    self.state.pending_collar_prompt = prompt.clone();
                    self.state.last_status_banner = prompt.clone();
                    ShellUiOutcome::EdgeDragStarted {
                        drag_id,
                        target_peer_id,
                        edge,
                        awaiting_collar_consent: true,
                        consent_prompt: prompt,
                    }
                }
            }
            ShellUiCommand::ConfirmEdgeHandoff {
                collar_consented,
                remote_x,
                remote_y,
            } => {
                self.state.focus_overlay(ActiveShellOverlay::X9ContinuityHud);
                let drag_state = hub
                    .continuity
                    .confirm_edge_handoff(collar_consented, remote_x, remote_y)
                    .map_err(ShellUiError::Continuity)?
                    .clone();
                self.state.pending_collar_prompt = None;
                self.state.last_status_banner =
                    Some(format!("X9 Continuity drag: {}", drag_state.label()));
                ShellUiOutcome::EdgeHandoffUpdated { state: drag_state }
            }
            ShellUiCommand::CompleteRemoteDrop => {
                self.state.focus_overlay(ActiveShellOverlay::X9ContinuityHud);
                let drag_state = hub
                    .continuity
                    .complete_remote_drop(now_ms)
                    .map_err(ShellUiError::Continuity)?
                    .clone();
                self.state.pending_collar_prompt = None;
                self.state.last_status_banner =
                    Some(String::from("X9 Continuity remote drop completed"));
                ShellUiOutcome::RemoteDropCompleted { state: drag_state }
            }

            // ── Semantic Spotlight Overlay ──────────────────────────────────
            ShellUiCommand::OpenSpotlight => {
                self.state
                    .focus_overlay(ActiveShellOverlay::SemanticSpotlight);
                self.state.spotlight_query.clear();
                let hits = hub.spotlight_search("", now_ms);
                let initial_hit_count = hits.len();
                self.state.spotlight_hits = hits;
                self.state.last_status_banner =
                    Some(String::from("Semantic Spotlight ready"));
                ShellUiOutcome::SpotlightOpened { initial_hit_count }
            }
            ShellUiCommand::UpdateSpotlightQuery(query) => {
                self.state
                    .focus_overlay(ActiveShellOverlay::SemanticSpotlight);
                let hits = hub.spotlight_search(&query, now_ms);
                let hit_count = hits.len();
                self.state.spotlight_query = query.clone();
                self.state.spotlight_hits = hits;
                self.state.last_status_banner = Some(format!(
                    "Spotlight '{}' — {} results",
                    query, hit_count
                ));
                ShellUiOutcome::SpotlightResultsUpdated { query, hit_count }
            }
            ShellUiCommand::ExecuteTopIntent { collar_confirmed } => {
                let top = self
                    .state
                    .spotlight_hits
                    .first()
                    .cloned()
                    .ok_or(ShellUiError::NoSpotlightResults)?;

                if let Some(intent) = top.intent {
                    let exec = hub.execute_spotlight_intent(&intent, collar_confirmed, now_ms);
                    match &exec {
                        SpotlightExecution::BlockedLocked => {
                            return Err(ShellUiError::SessionLocked);
                        }
                        SpotlightExecution::ConfirmationRequired { verb, .. } => {
                            let prompt = format!(
                                "Collar confirmation required for '{}': {}",
                                verb,
                                intent.display_title()
                            );
                            self.state.pending_collar_prompt = Some(prompt.clone());
                            self.state.last_status_banner = Some(prompt);
                        }
                        SpotlightExecution::SystemActionConfirmed { verb, .. } => {
                            self.state.pending_collar_prompt = None;
                            self.state.clear_overlays();
                            self.state.last_status_banner = Some(format!(
                                "Confirmed Collar '{}' action: {}",
                                verb,
                                intent.display_title()
                            ));
                        }
                        SpotlightExecution::Applied(_)
                        | SpotlightExecution::FileSearchDispatched(_) => {
                            self.state.pending_collar_prompt = None;
                            self.state.clear_overlays();
                            self.state.last_status_banner =
                                Some(format!("Executed Spotlight: {}", intent.display_title()));
                        }
                    }
                    ShellUiOutcome::SpotlightIntentExecuted(exec)
                } else if let Some(action) = top.palette_action {
                    let hub_action = hub.apply_palette_action(&action, now_ms);
                    self.state.pending_collar_prompt = None;
                    self.state.clear_overlays();
                    self.state.last_status_banner =
                        Some(format!("Executed Spotlight action: {}", top.title));
                    ShellUiOutcome::SpotlightPaletteActionExecuted(hub_action)
                } else {
                    return Err(ShellUiError::NoSpotlightResults);
                }
            }

            // ── Wallpaper Accent Theme Sync ─────────────────────────────────
            ShellUiCommand::ApplyWcagAccent {
                primary_rgb,
                surface_rgb,
                on_accent_rgb,
                contrast_x100,
            } => {
                let tokens = AccentThemeTokens::try_new(
                    primary_rgb,
                    surface_rgb,
                    on_accent_rgb,
                    contrast_x100,
                )?;
                self.state.active_theme = tokens;
                self.state.last_status_banner = Some(format!(
                    "Applied WCAG-AA wallpaper accent (contrast {}.{:02}:1)",
                    tokens.contrast_x100 / 100,
                    tokens.contrast_x100 % 100
                ));
                ShellUiOutcome::AccentThemeApplied(tokens)
            }

            // ── Overlay Lifecycle ───────────────────────────────────────────
            ShellUiCommand::CloseActiveOverlay => {
                let previous = self.state.active_overlay;
                self.state.clear_overlays();
                self.state.pending_collar_prompt = None;
                ShellUiOutcome::OverlayClosed { previous }
            }
        };

        self.dispatched_count = self.dispatched_count.saturating_add(1);
        Ok(outcome)
    }

    /// Collect all canonical user-facing strings owned or emitted by `ShellUiDispatcher`.
    pub fn collect_ui_strings(&self) -> Vec<String> {
        let mut out = Vec::new();
        for overlay in [
            ActiveShellOverlay::None,
            ActiveShellOverlay::OobeWizard,
            ActiveShellOverlay::HotswapBootMenu,
            ActiveShellOverlay::X9ContinuityHud,
            ActiveShellOverlay::SemanticSpotlight,
        ] {
            out.push(String::from(overlay.label()));
        }
        for err in [
            ShellUiError::SessionLocked,
            ShellUiError::NoSpotlightResults,
            ShellUiError::InsufficientContrast {
                contrast_x100: 300,
                min_required_x100: WCAG_AA_MIN_CONTRAST_X100,
            },
        ] {
            out.push(String::from(err.message()));
        }
        if let Some(banner) = &self.state.last_status_banner {
            out.push(banner.clone());
        }
        if let Some(prompt) = &self.state.pending_collar_prompt {
            out.push(prompt.clone());
        }
        for hit in &self.state.spotlight_hits {
            out.push(hit.title.clone());
            out.push(hit.subtitle.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oobe_wizard::WallpaperAccent;
    use crate::quick_settings::{QuickSlider, QuickTile};
    use crate::semantic_spotlight::NlIntent;
    use crate::x9_continuity::{OfferStatus, X9DeviceClass, X9Peer};
    use crate::DesktopChord;

    fn hub_with_trusted_peer() -> DesktopHub {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.continuity
            .register_peer(X9Peer::new(
                42,
                "SilkBook-M5",
                X9DeviceClass::Laptop,
                Some(ScreenEdge::Right),
                true,
                1_000,
            ))
            .expect("trusted peer must register");
        hub
    }

    #[test]
    fn oobe_wizard_full_step_completion_through_dispatcher() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let mut ui = ShellUiDispatcher::new();

        // Welcome -> LanguageKeymap
        assert_eq!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeNext, 1_100),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::LanguageKeymap,
                progress_permille: 166,
                estimated_seconds_remaining: 55,
            })
        );
        assert!(ui.state().oobe_open);
        assert_eq!(ui.state().active_overlay, ActiveShellOverlay::OobeWizard);

        // LanguageKeymap -> NetworkWifi -> skip optional -> DisplayTheme
        hub.oobe.set_language_keymap("en-US", "colemak");
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeNext, 1_200),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::NetworkWifi,
                ..
            })
        ));
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeSkip, 1_300),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::DisplayTheme,
                ..
            })
        ));
        assert!(hub.oobe.is_step_skipped(OobeStep::NetworkWifi));

        // Back navigation returns to NetworkWifi, then advance again.
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeBack, 1_400),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::NetworkWifi,
                ..
            })
        ));
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeSkip, 1_500),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::DisplayTheme,
                ..
            })
        ));

        // DisplayTheme -> CollarTrust -> select Strict -> TatamiMigration -> skip -> Ready
        hub.oobe
            .set_display_theme(150, WallpaperAccent::TokyoNight)
            .expect("valid integer display scale");
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeNext, 1_600),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::CollarTrust,
                ..
            })
        ));
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::OobeSelectProfile(CollarTrustProfile::Strict),
                1_700,
            ),
            Ok(ShellUiOutcome::OobeProfileSelected {
                profile: CollarTrustProfile::Strict,
            })
        );
        assert_eq!(hub.oobe.config().collar_profile, CollarTrustProfile::Strict);

        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeNext, 1_800),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::TatamiMigration,
                ..
            })
        ));
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeSkip, 1_900),
            Ok(ShellUiOutcome::OobeStepChanged {
                step: OobeStep::Ready,
                progress_permille: 1000,
                estimated_seconds_remaining: 0,
            })
        ));

        // Complete OOBE closes overlay and finalizes wizard.
        assert_eq!(
            ui.dispatch(&mut hub, ShellUiCommand::OobeComplete, 2_000),
            Ok(ShellUiOutcome::OobeCompleted {
                profile: CollarTrustProfile::Strict,
                display_scale_percent: 150,
            })
        );
        assert!(hub.oobe.is_finished());
        assert!(!ui.state().oobe_open);
        assert_eq!(ui.state().active_overlay, ActiveShellOverlay::None);
    }

    #[test]
    fn hotswap_boot_menu_slot_selection_rollback_and_collar_gated_reboot() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let mut ui = ShellUiDispatcher::new();

        // Open A/B hotswap boot menu.
        assert_eq!(
            ui.dispatch(&mut hub, ShellUiCommand::OpenHotswapMenu, 1_100),
            Ok(ShellUiOutcome::HotswapMenuOpened {
                active_slot: BootSlotId::SlotA,
                selected_slot: BootSlotId::SlotA,
            })
        );
        assert!(ui.state().hotswap_menu_open);

        // Select standby SlotB directly, then back to SlotA, then request explicit rollback.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::SelectBootSlot(BootSlotId::SlotB),
                1_200,
            ),
            Ok(ShellUiOutcome::BootSlotSelected {
                slot: BootSlotId::SlotB,
                pending_reboot_confirmation: true,
            })
        );
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::SelectBootSlot(BootSlotId::SlotA),
                1_300,
            ),
            Ok(ShellUiOutcome::BootSlotSelected {
                slot: BootSlotId::SlotA,
                pending_reboot_confirmation: false,
            })
        );
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::RequestRollback {
                    reason: Some(String::from("Revert canary graphics stack via hotswap")),
                },
                1_400,
            ),
            Ok(ShellUiOutcome::RollbackRequested {
                target: BootSlotId::SlotB,
                reason: Some(String::from("Revert canary graphics stack via hotswap")),
            })
        );

        // Unconfirmed Reboot returns Collar confirmation gate.
        let gate = ui
            .dispatch(
                &mut hub,
                ShellUiCommand::ConfirmReboot {
                    collar_confirmed: false,
                },
                1_500,
            )
            .expect("unconfirmed Reboot must yield Collar gate");
        match gate {
            ShellUiOutcome::RebootDecision(RebootAction::RequiresCollarConfirmation {
                verb,
                target,
                prompt,
            }) => {
                assert_eq!(verb, "Reboot");
                assert_eq!(target, BootSlotId::SlotB);
                assert!(prompt.contains("hotswap"));
                assert!(ui.state().pending_collar_prompt.is_some());
            }
            other => panic!("expected RequiresCollarConfirmation, got {other:?}"),
        }

        // Collar-confirmed Reboot executes rollback and clears overlay.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ConfirmReboot {
                    collar_confirmed: true,
                },
                1_600,
            ),
            Ok(ShellUiOutcome::RebootDecision(
                RebootAction::ExecuteReboot {
                    verb: "Reboot",
                    target: BootSlotId::SlotB,
                    is_rollback: true,
                }
            ))
        );
        assert!(!ui.state().hotswap_menu_open);
        assert!(ui.state().pending_collar_prompt.is_none());
    }

    #[test]
    fn x9_continuity_clipboard_offer_accept_and_decline() {
        let mut hub = hub_with_trusted_peer();
        let mut ui = ShellUiDispatcher::new();

        let id_accept = hub
            .continuity
            .offer_clipboard(42, "text/plain", 256, Some(10_000), 1_500)
            .expect("offer 1");
        let id_decline = hub
            .continuity
            .offer_clipboard(42, "image/png", 4096, Some(10_000), 1_600)
            .expect("offer 2");
        assert_eq!(hub.continuity.pending_offer_count(), 2);

        // Accept first offer.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::AcceptClipboardOffer {
                    offer_id: id_accept,
                },
                2_000,
            ),
            Ok(ShellUiOutcome::ClipboardOfferAccepted {
                offer_id: id_accept,
                mime_type: String::from("text/plain"),
                size_bytes: 256,
            })
        );
        assert!(ui.state().continuity_hud_open);
        assert_eq!(hub.continuity.offers()[0].status, OfferStatus::Accepted);

        // Decline second offer.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::DeclineClipboardOffer {
                    offer_id: id_decline,
                },
                2_100,
            ),
            Ok(ShellUiOutcome::ClipboardOfferDeclined {
                offer_id: id_decline,
            })
        );
        assert_eq!(hub.continuity.offers()[1].status, OfferStatus::Rejected);
        assert_eq!(hub.continuity.pending_offer_count(), 0);
    }

    #[test]
    fn x9_continuity_edge_drag_and_remote_drop_lifecycle() {
        let mut hub = hub_with_trusted_peer();
        let mut ui = ShellUiDispatcher::new();

        // Begin edge drag without pre-consent pauses in CrossingEdge with Collar prompt.
        let started = ui
            .dispatch(
                &mut hub,
                ShellUiCommand::BeginEdgeDrag {
                    edge: ScreenEdge::Right,
                    mime_type: String::from("application/pdf"),
                    size_bytes: 16_384,
                    pointer_x: 1919,
                    pointer_y: 540,
                    collar_consented: false,
                },
                2_000,
            )
            .expect("edge drag must start");
        match started {
            ShellUiOutcome::EdgeDragStarted {
                target_peer_id,
                edge,
                awaiting_collar_consent,
                consent_prompt,
                ..
            } => {
                assert_eq!(target_peer_id, 42);
                assert_eq!(edge, ScreenEdge::Right);
                assert!(awaiting_collar_consent);
                assert!(consent_prompt.unwrap().contains("Collar Consent"));
            }
            other => panic!("expected EdgeDragStarted, got {other:?}"),
        }

        // Confirm edge handoff with Collar consent transitions into RemoteHover.
        let hovered = ui
            .dispatch(
                &mut hub,
                ShellUiCommand::ConfirmEdgeHandoff {
                    collar_consented: true,
                    remote_x: 12,
                    remote_y: 540,
                },
                2_100,
            )
            .expect("confirmed handoff must enter RemoteHover");
        assert!(matches!(
            hovered,
            ShellUiOutcome::EdgeHandoffUpdated {
                state: DragHandoffState::RemoteHover {
                    target_peer_id: 42,
                    ..
                }
            }
        ));

        // Complete remote drop transitions into Dropped.
        let dropped = ui
            .dispatch(&mut hub, ShellUiCommand::CompleteRemoteDrop, 2_200)
            .expect("remote drop must complete");
        assert!(matches!(
            dropped,
            ShellUiOutcome::RemoteDropCompleted {
                state: DragHandoffState::Dropped {
                    target_peer_id: 42,
                    completed_at_ms: 2_200,
                    ..
                }
            }
        ));
    }

    #[test]
    fn spotlight_overlay_executes_safe_and_collar_gated_intents() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let mut ui = ShellUiDispatcher::new();

        // Open Spotlight and execute a safe NL intent ("set volume to 35%").
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::OpenSpotlight, 1_100),
            Ok(ShellUiOutcome::SpotlightOpened { .. })
        ));
        assert!(ui.state().spotlight_open);

        assert!(matches!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::UpdateSpotlightQuery(String::from("set volume to 35%")),
                1_200,
            ),
            Ok(ShellUiOutcome::SpotlightResultsUpdated { hit_count, .. }) if hit_count >= 1
        ));
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: false,
                },
                1_300,
            ),
            Ok(ShellUiOutcome::SpotlightIntentExecuted(
                SpotlightExecution::Applied(HubAction::None)
            ))
        );
        assert_eq!(hub.quick_settings.slider_value(QuickSlider::Volume), 35);
        assert!(!ui.state().spotlight_open);

        // Destructive/system NL intent ("graft polyamour") requires Collar confirmation.
        ui.dispatch(&mut hub, ShellUiCommand::OpenSpotlight, 1_400)
            .unwrap();
        ui.dispatch(
            &mut hub,
            ShellUiCommand::UpdateSpotlightQuery(String::from("graft polyamour")),
            1_500,
        )
        .unwrap();
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: false,
                },
                1_600,
            ),
            Ok(ShellUiOutcome::SpotlightIntentExecuted(
                SpotlightExecution::ConfirmationRequired {
                    verb: "graft",
                    intent: NlIntent::GraftPackage(String::from("polyamour")),
                }
            ))
        );
        assert!(ui.state().spotlight_open);
        assert!(ui.state().pending_collar_prompt.is_some());

        // With Collar confirmation, system action is confirmed and Spotlight closes.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: true,
                },
                1_700,
            ),
            Ok(ShellUiOutcome::SpotlightIntentExecuted(
                SpotlightExecution::SystemActionConfirmed {
                    verb: "graft",
                    intent: NlIntent::GraftPackage(String::from("polyamour")),
                }
            ))
        );
        assert!(!ui.state().spotlight_open);
        assert!(ui.state().pending_collar_prompt.is_none());
    }

    #[test]
    fn wcag_accent_theme_sync_enforces_minimum_450_contrast() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let mut ui = ShellUiDispatcher::new();
        let initial = ui.accent_theme();
        assert!(initial.is_wcag_aa_compliant());

        // Reject contrast_x100 = 449 (< 450 WCAG-AA threshold) and keep previous theme intact.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ApplyWcagAccent {
                    primary_rgb: 0xAA_BB_CC,
                    surface_rgb: 0x99_AA_BB,
                    on_accent_rgb: 0xFF_FF_FF,
                    contrast_x100: 449,
                },
                1_100,
            ),
            Err(ShellUiError::InsufficientContrast {
                contrast_x100: 449,
                min_required_x100: WCAG_AA_MIN_CONTRAST_X100,
            })
        );
        assert_eq!(ui.accent_theme(), initial);

        // Accept contrast_x100 = 450 (exact WCAG-AA 4.50:1 boundary) and higher.
        let applied = ui
            .dispatch(
                &mut hub,
                ShellUiCommand::ApplyWcagAccent {
                    primary_rgb: 0xFF_E0_52_63,
                    surface_rgb: 0x12_12_1A,
                    on_accent_rgb: 0xFF_FF_FF,
                    contrast_x100: 450,
                },
                1_200,
            )
            .expect("WCAG-AA 4.50:1 boundary must be accepted");
        assert_eq!(
            applied,
            ShellUiOutcome::AccentThemeApplied(AccentThemeTokens {
                primary_rgb: 0xE0_52_63,
                surface_rgb: 0x12_12_1A,
                on_accent_rgb: 0xFF_FF_FF,
                contrast_x100: 450,
            })
        );
        assert_eq!(ui.accent_theme().contrast_x100, 450);
    }

    #[test]
    fn desktop_hub_live_dispatch_wrapper_and_lock_screen_fencing() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);

        // Dispatch via DesktopHub convenience wrapper.
        hub.dispatch_ui_command(ShellUiCommand::OpenSpotlight, 1_100)
            .unwrap();
        hub.dispatch_ui_command(
            ShellUiCommand::UpdateSpotlightQuery(String::from("enable night shift")),
            1_200,
        )
        .unwrap();
        assert_eq!(
            hub.dispatch_ui_command(
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: false,
                },
                1_300,
            ),
            Ok(ShellUiOutcome::SpotlightIntentExecuted(
                SpotlightExecution::Applied(HubAction::None)
            ))
        );
        assert!(hub.quick_settings.tile_enabled(QuickTile::NightShift));
        assert_eq!(hub.ui_dispatcher.dispatched_count(), 3);

        // Locking the desktop fences all ShellUiCommand dispatches.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperL, 1_400),
            HubAction::Locked
        );
        assert_eq!(
            hub.dispatch_ui_command(ShellUiCommand::OpenHotswapMenu, 1_500),
            Err(ShellUiError::SessionLocked)
        );
        assert_eq!(
            hub.dispatch_ui_command(ShellUiCommand::OobeNext, 1_600),
            Err(ShellUiError::SessionLocked)
        );
    }

    #[test]
    fn shell_ui_dispatcher_canonical_terminology_audit() {
        let mut hub = hub_with_trusted_peer();
        let mut ui = ShellUiDispatcher::new();

        // Populate banners, Collar prompts, and Spotlight hits across all overlays.
        ui.dispatch(&mut hub, ShellUiCommand::OpenHotswapMenu, 1_100)
            .unwrap();
        ui.dispatch(
            &mut hub,
            ShellUiCommand::RequestRollback {
                reason: Some(String::from("Rollback via hotswap")),
            },
            1_200,
        )
        .unwrap();
        ui.dispatch(
            &mut hub,
            ShellUiCommand::ConfirmReboot {
                collar_confirmed: false,
            },
            1_300,
        )
        .unwrap();

        let mut strings = ui.collect_ui_strings();

        ui.dispatch(&mut hub, ShellUiCommand::OpenSpotlight, 1_400)
            .unwrap();
        for query in ["graft polyamour", "prune old-app", "hotswap system", "reboot system"] {
            ui.dispatch(
                &mut hub,
                ShellUiCommand::UpdateSpotlightQuery(String::from(query)),
                1_500,
            )
            .unwrap();
            let _ = ui.dispatch(
                &mut hub,
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: false,
                },
                1_600,
            );
            strings.extend(ui.collect_ui_strings());
        }

        let banned = [
            ["su", "do"].concat(),
            ["uid", " 0"].concat(),
            ["hot", "wire"].concat(),
            ["in", "ject"].concat(),
        ];

        for text in &strings {
            let lower = text.to_ascii_lowercase();
            for bad in &banned {
                assert!(
                    !lower.contains(bad.as_str()),
                    "banned UI term '{}' found in '{}'",
                    bad,
                    text
                );
            }
        }

        // Verify canonical SexOS verbs appear in emitted UI strings.
        let joined = strings.join(" | ");
        assert!(joined.contains("graft"), "expected canonical `graft` verb");
        assert!(joined.contains("prune"), "expected canonical `prune` verb");
        assert!(joined.contains("hotswap"), "expected canonical `hotswap` verb");
        assert!(joined.contains("Reboot"), "expected canonical `Reboot` verb");
    }

    #[test]
    fn edge_drag_preconsented_and_error_recovery_plus_overlay_close() {
        let mut hub = hub_with_trusted_peer();
        let mut ui = ShellUiDispatcher::new();

        // Crossing an unmapped edge resets drag state back to Idle cleanly.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::BeginEdgeDrag {
                    edge: ScreenEdge::Left,
                    mime_type: String::from("text/plain"),
                    size_bytes: 64,
                    pointer_x: 0,
                    pointer_y: 200,
                    collar_consented: true,
                },
                2_000,
            ),
            Err(ShellUiError::Continuity(ContinuityError::NoTrustedPeerOnEdge(
                ScreenEdge::Left
            )))
        );
        assert_eq!(*hub.continuity.drag_state(), DragHandoffState::Idle);

        // Pre-consented edge drag on Right edge immediately enters RemoteHover and can drop.
        assert!(matches!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::BeginEdgeDrag {
                    edge: ScreenEdge::Right,
                    mime_type: String::from("text/plain"),
                    size_bytes: 128,
                    pointer_x: 1919,
                    pointer_y: 300,
                    collar_consented: true,
                },
                2_100,
            ),
            Ok(ShellUiOutcome::EdgeDragStarted {
                awaiting_collar_consent: false,
                consent_prompt: None,
                ..
            })
        ));
        assert!(matches!(
            ui.dispatch(&mut hub, ShellUiCommand::CompleteRemoteDrop, 2_200),
            Ok(ShellUiOutcome::RemoteDropCompleted {
                state: DragHandoffState::Dropped { .. }
            })
        ));

        // CloseActiveOverlay dismisses the active X9 Continuity HUD.
        assert_eq!(
            ui.dispatch(&mut hub, ShellUiCommand::CloseActiveOverlay, 2_300),
            Ok(ShellUiOutcome::OverlayClosed {
                previous: ActiveShellOverlay::X9ContinuityHud,
            })
        );
        assert_eq!(ui.state().active_overlay, ActiveShellOverlay::None);

        // Executing Spotlight top intent with no populated hits returns NoSpotlightResults.
        assert_eq!(
            ui.dispatch(
                &mut hub,
                ShellUiCommand::ExecuteTopIntent {
                    collar_confirmed: false,
                },
                2_400,
            ),
            Err(ShellUiError::NoSpotlightResults)
        );
    }
}
