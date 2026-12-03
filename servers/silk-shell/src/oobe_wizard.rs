// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable 60-Second First-Boot Onboarding Wizard
//! (`OobeWizard`) and Graphical A/B `hotswap` Rollback Boot Menu (`HotswapBootMenu`)
//! for Silk Shell.
//!
//! Uses pure integer arithmetic only (no floating-point operations, compatible with
//! `x86_64-sex.json` `+soft-float`).
//!
//! All user-facing labels follow canonical SexOS terminology:
//! `graft`, `prune`, `hotswap`, `Reboot`.

#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Supported display scale percentages (integer percent, e.g. `100` = 1x, `150` = 1.5x).
pub const MIN_DISPLAY_SCALE_PERCENT: u16 = 100;
pub const MAX_DISPLAY_SCALE_PERCENT: u16 = 300;
pub const DEFAULT_DISPLAY_SCALE_PERCENT: u16 = 100;

/// Default auto-fallback threshold for A/B `hotswap` boot attempts.
pub const DEFAULT_AUTO_FALLBACK_THRESHOLD: u8 = 3;

/// Ordered steps of the 60-second First-Boot Onboarding Wizard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OobeStep {
    Welcome,
    LanguageKeymap,
    NetworkWifi,
    DisplayTheme,
    CollarTrust,
    TatamiMigration,
    Ready,
}

impl OobeStep {
    /// Complete ordered list of onboarding steps.
    pub const ALL: [OobeStep; 7] = [
        OobeStep::Welcome,
        OobeStep::LanguageKeymap,
        OobeStep::NetworkWifi,
        OobeStep::DisplayTheme,
        OobeStep::CollarTrust,
        OobeStep::TatamiMigration,
        OobeStep::Ready,
    ];

    /// Zero-based index of this step.
    pub const fn index(self) -> usize {
        match self {
            Self::Welcome => 0,
            Self::LanguageKeymap => 1,
            Self::NetworkWifi => 2,
            Self::DisplayTheme => 3,
            Self::CollarTrust => 4,
            Self::TatamiMigration => 5,
            Self::Ready => 6,
        }
    }

    /// Construct a step from its zero-based index.
    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::Welcome),
            1 => Some(Self::LanguageKeymap),
            2 => Some(Self::NetworkWifi),
            3 => Some(Self::DisplayTheme),
            4 => Some(Self::CollarTrust),
            5 => Some(Self::TatamiMigration),
            6 => Some(Self::Ready),
            _ => None,
        }
    }

    /// Estimated seconds allocated to this step (total across all steps = 60 seconds).
    pub const fn estimated_seconds(self) -> u16 {
        match self {
            Self::Welcome => 5,
            Self::LanguageKeymap => 10,
            Self::NetworkWifi => 12,
            Self::DisplayTheme => 10,
            Self::CollarTrust => 13,
            Self::TatamiMigration => 10,
            Self::Ready => 0,
        }
    }

    /// Returns `true` when the user may skip this step during onboarding.
    pub const fn is_optional(self) -> bool {
        matches!(self, Self::NetworkWifi | Self::TatamiMigration)
    }

    /// Canonical user-facing step title.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Welcome => "Welcome to SexOS",
            Self::LanguageKeymap => "Language & Keymap",
            Self::NetworkWifi => "Network & Wi-Fi",
            Self::DisplayTheme => "Display Scale & Wallpaper Accent",
            Self::CollarTrust => "Collar Trust Profile",
            Self::TatamiMigration => "Tatami Migration (Optional)",
            Self::Ready => "Ready for Silk Shell",
        }
    }

    /// Canonical user-facing step subtitle.
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Welcome => "60-second setup for your capability-first desktop",
            Self::LanguageKeymap => "Choose your display language and keyboard layout",
            Self::NetworkWifi => "Connect to Wi-Fi now or continue offline",
            Self::DisplayTheme => "Pick integer display scaling and Weft wallpaper accent",
            Self::CollarTrust => "Configure least-privilege Collar capability defaults",
            Self::TatamiMigration => "Import bookmarks, themes, and keybinds via Tatami",
            Self::Ready => "Your desktop is configured and ready to launch",
        }
    }

    /// Canonical primary button label for this step.
    pub const fn primary_action_label(self) -> &'static str {
        match self {
            Self::Welcome => "Begin Setup",
            Self::Ready => "Enter Desktop",
            _ => "Continue",
        }
    }
}

/// Weft wallpaper accent preset selectable during onboarding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallpaperAccent {
    Noir,
    Alabaster,
    Nord,
    TokyoNight,
    RosePine,
    SilkCrimson,
}

impl WallpaperAccent {
    /// Canonical UI label for the accent preset.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Noir => "Noir",
            Self::Alabaster => "Alabaster",
            Self::Nord => "Nord",
            Self::TokyoNight => "Tokyo Night",
            Self::RosePine => "Rose Pine",
            Self::SilkCrimson => "Silk Crimson",
        }
    }

    /// Packed 0xAARRGGBB accent swatch color.
    pub const fn swatch_argb(self) -> u32 {
        match self {
            Self::Noir => 0xFF1E1E2E,
            Self::Alabaster => 0xFFF2EFE9,
            Self::Nord => 0xFF88C0D0,
            Self::TokyoNight => 0xFF7AA2F7,
            Self::RosePine => 0xFFEBBCBA,
            Self::SilkCrimson => 0xFFE05263,
        }
    }
}

/// Collar Trust Profile controlling capability defaults (no ambient privilege escalation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollarTrustProfile {
    /// Maximum isolation: every `graft`, `prune`, `hotswap`, `Reboot`, and continuity share
    /// requires explicit Collar confirmation.
    Strict,
    /// Balanced desktop defaults: safe read-only queries allowed; `graft`, `prune`, `hotswap`,
    /// and `Reboot` always require Collar confirmation.
    Balanced,
    /// Developer convenience: allows trusted local toolchains and X9 clipboard offers from
    /// paired peers while still gating `graft`, `prune`, `hotswap`, and `Reboot` via Collar.
    Developer,
}

impl CollarTrustProfile {
    /// Canonical UI label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Strict => "Strict Collar",
            Self::Balanced => "Balanced Collar",
            Self::Developer => "Developer Collar",
        }
    }

    /// Canonical UI description.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Strict => {
                "Prompt Collar for every graft, prune, hotswap, Reboot, and X9 continuity share"
            }
            Self::Balanced => {
                "Least-privilege capability defaults with Collar prompts for graft, prune, hotswap, and Reboot"
            }
            Self::Developer => {
                "Streamlined toolchain capabilities while gating graft, prune, hotswap, and Reboot through Collar"
            }
        }
    }

    /// Whether explicit Collar confirmation is required for package `graft` operations.
    pub const fn require_confirm_graft(self) -> bool {
        true
    }

    /// Whether explicit Collar confirmation is required for package `prune` operations.
    pub const fn require_confirm_prune(self) -> bool {
        true
    }

    /// Whether explicit Collar confirmation is required for A/B `hotswap` and `Reboot`.
    pub const fn require_confirm_hotswap_reboot(self) -> bool {
        true
    }

    /// Whether X9 continuity clipboard offers are permitted from paired peers by default.
    pub const fn allow_x9_continuity_offers(self) -> bool {
        !matches!(self, Self::Strict)
    }
}

/// Optional source system for Tatami first-boot migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TatamiImportSource {
    OmarchyLinux,
    MacOs,
    Windows,
    BrowserBookmarksOnly,
}

impl TatamiImportSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::OmarchyLinux => "Omarchy / Linux",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::BrowserBookmarksOnly => "Browser Bookmarks",
        }
    }
}

/// Validation failure when attempting to advance past an OOBE step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OobeValidationError {
    EmptyLanguage,
    EmptyKeymap,
    InvalidDisplayScale(u16),
    StepNotOptional(OobeStep),
    AlreadyAtFirstStep,
    AlreadyAtLastStep,
    NotReadyToComplete,
}

impl OobeValidationError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::EmptyLanguage => "Select a display language before continuing",
            Self::EmptyKeymap => "Select a keyboard layout before continuing",
            Self::InvalidDisplayScale(_) => "Display scale must be between 100% and 300%",
            Self::StepNotOptional(_) => "This onboarding step cannot be skipped",
            Self::AlreadyAtFirstStep => "Already at the first onboarding step",
            Self::AlreadyAtLastStep => "Already at the final onboarding step",
            Self::NotReadyToComplete => "Complete all required steps before entering Silk Shell",
        }
    }
}

/// Collected onboarding configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OobeConfig {
    pub language: String,
    pub keymap: String,
    pub wifi_ssid: Option<String>,
    pub wifi_connected: bool,
    pub display_scale_percent: u16,
    pub wallpaper_accent: WallpaperAccent,
    pub collar_profile: CollarTrustProfile,
    pub tatami_source: Option<TatamiImportSource>,
    pub tatami_imported_items: u16,
}

impl Default for OobeConfig {
    fn default() -> Self {
        Self {
            language: String::from("en-US"),
            keymap: String::from("us"),
            wifi_ssid: None,
            wifi_connected: false,
            display_scale_percent: DEFAULT_DISPLAY_SCALE_PERCENT,
            wallpaper_accent: WallpaperAccent::Noir,
            collar_profile: CollarTrustProfile::Balanced,
            tatami_source: None,
            tatami_imported_items: 0,
        }
    }
}

/// Compact summary of `OobeWizard` state for `DesktopHub` status displays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OobeSummary {
    pub step: OobeStep,
    pub completed: bool,
    pub progress_permille: u16,
    pub estimated_seconds_remaining: u16,
}

/// 60-Second First-Boot Onboarding Wizard state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OobeWizard {
    step: OobeStep,
    config: OobeConfig,
    completed_steps: [bool; 7],
    skipped_steps: [bool; 7],
    finished: bool,
}

impl Default for OobeWizard {
    fn default() -> Self {
        Self::new()
    }
}

impl OobeWizard {
    /// Create a fresh OOBE wizard starting on `OobeStep::Welcome`.
    pub fn new() -> Self {
        Self {
            step: OobeStep::Welcome,
            config: OobeConfig::default(),
            completed_steps: [false; 7],
            skipped_steps: [false; 7],
            finished: false,
        }
    }

    #[inline]
    pub const fn current_step(&self) -> OobeStep {
        self.step
    }

    #[inline]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    #[inline]
    pub fn config(&self) -> &OobeConfig {
        &self.config
    }

    #[inline]
    pub fn is_step_completed(&self, step: OobeStep) -> bool {
        self.completed_steps[step.index()]
    }

    #[inline]
    pub fn is_step_skipped(&self, step: OobeStep) -> bool {
        self.skipped_steps[step.index()]
    }

    /// Configure language and keymap for `OobeStep::LanguageKeymap`.
    pub fn set_language_keymap(&mut self, language: &str, keymap: &str) {
        self.config.language = String::from(language.trim());
        self.config.keymap = String::from(keymap.trim());
    }

    /// Configure Wi-Fi connection status for `OobeStep::NetworkWifi`.
    pub fn set_wifi(&mut self, ssid: Option<&str>, connected: bool) {
        self.config.wifi_ssid = ssid.map(|s| String::from(s.trim())).filter(|s| !s.is_empty());
        self.config.wifi_connected = connected && self.config.wifi_ssid.is_some();
        if self.config.wifi_connected {
            self.skipped_steps[OobeStep::NetworkWifi.index()] = false;
        }
    }

    /// Configure display scale percentage and wallpaper accent for `OobeStep::DisplayTheme`.
    pub fn set_display_theme(
        &mut self,
        scale_percent: u16,
        accent: WallpaperAccent,
    ) -> Result<(), OobeValidationError> {
        if !(MIN_DISPLAY_SCALE_PERCENT..=MAX_DISPLAY_SCALE_PERCENT).contains(&scale_percent) {
            return Err(OobeValidationError::InvalidDisplayScale(scale_percent));
        }
        self.config.display_scale_percent = scale_percent;
        self.config.wallpaper_accent = accent;
        Ok(())
    }

    /// Configure Collar trust profile for `OobeStep::CollarTrust`.
    pub fn set_collar_profile(&mut self, profile: CollarTrustProfile) {
        self.config.collar_profile = profile;
    }

    /// Configure optional Tatami migration source for `OobeStep::TatamiMigration`.
    pub fn set_tatami_migration(
        &mut self,
        source: Option<TatamiImportSource>,
        imported_items: u16,
    ) {
        self.config.tatami_source = source;
        self.config.tatami_imported_items = if source.is_some() { imported_items } else { 0 };
        if source.is_some() {
            self.skipped_steps[OobeStep::TatamiMigration.index()] = false;
        }
    }

    /// Validate the fields required for `step`.
    pub fn validate_step(&self, step: OobeStep) -> Result<(), OobeValidationError> {
        match step {
            OobeStep::Welcome => Ok(()),
            OobeStep::LanguageKeymap => {
                if self.config.language.trim().is_empty() {
                    return Err(OobeValidationError::EmptyLanguage);
                }
                if self.config.keymap.trim().is_empty() {
                    return Err(OobeValidationError::EmptyKeymap);
                }
                Ok(())
            }
            OobeStep::NetworkWifi => Ok(()),
            OobeStep::DisplayTheme => {
                let s = self.config.display_scale_percent;
                if !(MIN_DISPLAY_SCALE_PERCENT..=MAX_DISPLAY_SCALE_PERCENT).contains(&s) {
                    return Err(OobeValidationError::InvalidDisplayScale(s));
                }
                Ok(())
            }
            OobeStep::CollarTrust => Ok(()),
            OobeStep::TatamiMigration => Ok(()),
            OobeStep::Ready => Ok(()),
        }
    }

    /// Validate the current step, mark it completed, and advance to the next step.
    pub fn next_step(&mut self) -> Result<OobeStep, OobeValidationError> {
        if self.step == OobeStep::Ready {
            return Err(OobeValidationError::AlreadyAtLastStep);
        }
        self.validate_step(self.step)?;
        let idx = self.step.index();
        self.completed_steps[idx] = true;
        self.skipped_steps[idx] = false;
        let next = OobeStep::from_index(idx + 1).ok_or(OobeValidationError::AlreadyAtLastStep)?;
        self.step = next;
        Ok(next)
    }

    /// Skip the current step if it is optional (`NetworkWifi` or `TatamiMigration`),
    /// advancing to the next step.
    pub fn skip_optional(&mut self) -> Result<OobeStep, OobeValidationError> {
        if !self.step.is_optional() {
            return Err(OobeValidationError::StepNotOptional(self.step));
        }
        let idx = self.step.index();
        self.skipped_steps[idx] = true;
        self.completed_steps[idx] = false;
        let next = OobeStep::from_index(idx + 1).ok_or(OobeValidationError::AlreadyAtLastStep)?;
        self.step = next;
        Ok(next)
    }

    /// Navigate back one step without discarding previously entered settings.
    pub fn previous_step(&mut self) -> Result<OobeStep, OobeValidationError> {
        let idx = self.step.index();
        if idx == 0 {
            return Err(OobeValidationError::AlreadyAtFirstStep);
        }
        let prev = OobeStep::from_index(idx - 1).ok_or(OobeValidationError::AlreadyAtFirstStep)?;
        self.step = prev;
        self.finished = false;
        Ok(prev)
    }

    /// Complete the wizard once on `OobeStep::Ready` and all required steps validate.
    pub fn finish(&mut self) -> Result<&OobeConfig, OobeValidationError> {
        if self.step != OobeStep::Ready {
            return Err(OobeValidationError::NotReadyToComplete);
        }
        for step in OobeStep::ALL {
            if !step.is_optional() {
                self.validate_step(step)?;
            }
        }
        self.completed_steps[OobeStep::Ready.index()] = true;
        self.finished = true;
        Ok(&self.config)
    }

    /// Estimated seconds remaining across uncompleted, unskipped steps (integer `0..=60`).
    pub fn estimated_seconds_remaining(&self) -> u16 {
        if self.finished || self.step == OobeStep::Ready {
            return 0;
        }
        let cur = self.step.index();
        let mut remaining: u16 = 0;
        for step in OobeStep::ALL {
            let idx = step.index();
            if idx >= cur && !self.completed_steps[idx] && !self.skipped_steps[idx] {
                remaining = remaining.saturating_add(step.estimated_seconds());
            }
        }
        remaining
    }

    /// Completion progress in permille (`0..=1000`), computed with pure integer math.
    pub fn progress_permille(&self) -> u16 {
        if self.finished {
            return 1000;
        }
        // 6 actionable steps before Ready.
        let actionable: u32 = 6;
        let mut done: u32 = 0;
        for idx in 0..6 {
            if self.completed_steps[idx] || self.skipped_steps[idx] {
                done += 1;
            }
        }
        ((done * 1000) / actionable) as u16
    }

    /// Compact status summary for `DesktopHub`.
    pub fn summary(&self) -> OobeSummary {
        OobeSummary {
            step: self.step,
            completed: self.finished,
            progress_permille: self.progress_permille(),
            estimated_seconds_remaining: self.estimated_seconds_remaining(),
        }
    }

    /// Collect all canonical user-facing strings exposed by the OOBE wizard.
    pub fn collect_ui_strings(&self) -> Vec<String> {
        let mut out = Vec::new();
        for step in OobeStep::ALL {
            out.push(String::from(step.title()));
            out.push(String::from(step.subtitle()));
            out.push(String::from(step.primary_action_label()));
        }
        for profile in [
            CollarTrustProfile::Strict,
            CollarTrustProfile::Balanced,
            CollarTrustProfile::Developer,
        ] {
            out.push(String::from(profile.label()));
            out.push(String::from(profile.description()));
        }
        for accent in [
            WallpaperAccent::Noir,
            WallpaperAccent::Alabaster,
            WallpaperAccent::Nord,
            WallpaperAccent::TokyoNight,
            WallpaperAccent::RosePine,
            WallpaperAccent::SilkCrimson,
        ] {
            out.push(String::from(accent.label()));
        }
        for src in [
            TatamiImportSource::OmarchyLinux,
            TatamiImportSource::MacOs,
            TatamiImportSource::Windows,
            TatamiImportSource::BrowserBookmarksOnly,
        ] {
            out.push(String::from(src.label()));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Graphical A/B `hotswap` Rollback Boot Menu Model
// ---------------------------------------------------------------------------

/// Identifier of an A/B immutable system slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootSlotId {
    SlotA,
    SlotB,
}

impl BootSlotId {
    /// Returns the alternate slot (`SlotA <-> SlotB`).
    pub const fn alternate(self) -> Self {
        match self {
            Self::SlotA => Self::SlotB,
            Self::SlotB => Self::SlotA,
        }
    }

    /// Canonical short label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::SlotA => "Slot A",
            Self::SlotB => "Slot B",
        }
    }
}

/// Health state of an A/B boot slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotHealth {
    Healthy,
    Unverified,
    Degraded,
    Failed,
}

impl SlotHealth {
    /// Returns `true` if this slot can safely be selected as a rollback target.
    pub const fn is_bootable(self) -> bool {
        !matches!(self, Self::Failed)
    }

    /// Canonical UI badge.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Unverified => "Unverified",
            Self::Degraded => "Degraded",
            Self::Failed => "Failed",
        }
    }
}

/// Metadata for one A/B system slot in the graphical `hotswap` boot menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootSlot {
    pub id: BootSlotId,
    pub version: String,
    pub build_hash: String,
    pub health: SlotHealth,
    pub boot_attempts: u8,
    pub is_active: bool,
}

impl BootSlot {
    pub fn new(
        id: BootSlotId,
        version: &str,
        build_hash: &str,
        health: SlotHealth,
        is_active: bool,
    ) -> Self {
        Self {
            id,
            version: String::from(version),
            build_hash: String::from(build_hash),
            health,
            boot_attempts: 0,
            is_active,
        }
    }
}

/// Errors returned by `HotswapBootMenu` actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootMenuError {
    StandbySlotUnbootable(BootSlotId),
    NoRollbackSelected,
}

impl BootMenuError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::StandbySlotUnbootable(_) => "Standby hotswap slot is marked Failed",
            Self::NoRollbackSelected => "Select a rollback hotswap slot before Reboot",
        }
    }
}

/// Outcome of recording a boot attempt against a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoFallbackOutcome {
    /// Slot is healthy or still below the auto-fallback attempt threshold.
    WithinThreshold { slot: BootSlotId, attempts: u8 },
    /// Slot hit the auto-fallback threshold; menu automatically selected the healthy alternate slot.
    FallbackTriggered {
        failed_slot: BootSlotId,
        fallback_slot: BootSlotId,
        attempts: u8,
    },
    /// Slot hit the threshold, but the alternate slot is also unbootable.
    NoHealthyFallback { failed_slot: BootSlotId, attempts: u8 },
}

/// Outcome of confirming a `Reboot` from the graphical `hotswap` rollback boot menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebootAction {
    /// Collar confirmation is required before executing `Reboot`.
    RequiresCollarConfirmation {
        verb: &'static str,
        target: BootSlotId,
        prompt: String,
    },
    /// Collar confirmed; Silk Shell may dispatch the A/B `hotswap` `Reboot`.
    ExecuteReboot {
        verb: &'static str,
        target: BootSlotId,
        is_rollback: bool,
    },
}

/// Compact summary of `HotswapBootMenu` state for `DesktopHub`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotswapBootSummary {
    pub active_slot: BootSlotId,
    pub selected_slot: BootSlotId,
    pub pending_reboot_confirmation: bool,
    pub auto_fallback_threshold: u8,
}

/// Graphical A/B `hotswap` rollback boot menu model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapBootMenu {
    slot_a: BootSlot,
    slot_b: BootSlot,
    selected: BootSlotId,
    auto_fallback_threshold: u8,
    pending_reboot_confirmation: bool,
    rollback_reason: Option<String>,
}

impl Default for HotswapBootMenu {
    fn default() -> Self {
        Self::new(
            BootSlot::new(
                BootSlotId::SlotA,
                "0.9.4-silk",
                "a1b2c3d4",
                SlotHealth::Healthy,
                true,
            ),
            BootSlot::new(
                BootSlotId::SlotB,
                "0.9.3-silk",
                "9f8e7d6c",
                SlotHealth::Healthy,
                false,
            ),
            DEFAULT_AUTO_FALLBACK_THRESHOLD,
        )
    }
}

impl HotswapBootMenu {
    /// Create a new A/B `hotswap` boot menu with an explicit auto-fallback attempt threshold.
    pub fn new(slot_a: BootSlot, slot_b: BootSlot, auto_fallback_threshold: u8) -> Self {
        let active = if slot_b.is_active && !slot_a.is_active {
            BootSlotId::SlotB
        } else {
            BootSlotId::SlotA
        };
        Self {
            slot_a,
            slot_b,
            selected: active,
            auto_fallback_threshold: auto_fallback_threshold.max(1),
            pending_reboot_confirmation: false,
            rollback_reason: None,
        }
    }

    /// Borrow a slot by identifier.
    pub fn slot(&self, id: BootSlotId) -> &BootSlot {
        match id {
            BootSlotId::SlotA => &self.slot_a,
            BootSlotId::SlotB => &self.slot_b,
        }
    }

    fn slot_mut(&mut self, id: BootSlotId) -> &mut BootSlot {
        match id {
            BootSlotId::SlotA => &mut self.slot_a,
            BootSlotId::SlotB => &mut self.slot_b,
        }
    }

    /// Currently booted active slot.
    pub fn active_slot(&self) -> &BootSlot {
        if self.slot_b.is_active && !self.slot_a.is_active {
            &self.slot_b
        } else {
            &self.slot_a
        }
    }

    /// Standby slot (alternate to `active_slot`).
    pub fn standby_slot(&self) -> &BootSlot {
        self.slot(self.active_slot().id.alternate())
    }

    /// Currently highlighted/selected slot in the graphical boot menu.
    pub fn selected_slot(&self) -> &BootSlot {
        self.slot(self.selected)
    }

    #[inline]
    pub const fn auto_fallback_threshold(&self) -> u8 {
        self.auto_fallback_threshold
    }

    #[inline]
    pub const fn is_reboot_confirmation_pending(&self) -> bool {
        self.pending_reboot_confirmation
    }

    #[inline]
    pub fn rollback_reason(&self) -> Option<&str> {
        self.rollback_reason.as_deref()
    }

    /// Select the standby A/B slot for `hotswap` rollback and arm `Reboot` confirmation.
    pub fn select_rollback(&mut self, reason: Option<&str>) -> Result<BootSlotId, BootMenuError> {
        let target = self.active_slot().id.alternate();
        if !self.slot(target).health.is_bootable() {
            return Err(BootMenuError::StandbySlotUnbootable(target));
        }
        self.selected = target;
        self.pending_reboot_confirmation = true;
        self.rollback_reason = reason.map(String::from);
        Ok(target)
    }

    /// Cancel a pending rollback selection and return highlight to the active slot.
    pub fn cancel_rollback(&mut self) {
        self.selected = self.active_slot().id;
        self.pending_reboot_confirmation = false;
        self.rollback_reason = None;
    }

    /// Record a boot attempt for `id`. If an unverified or degraded slot reaches
    /// `auto_fallback_threshold`, it is marked `Failed` and the healthy alternate slot
    /// is automatically selected for `hotswap` rollback.
    pub fn record_boot_attempt(&mut self, id: BootSlotId) -> AutoFallbackOutcome {
        let threshold = self.auto_fallback_threshold;
        let (health, attempts) = {
            let slot = self.slot_mut(id);
            slot.boot_attempts = slot.boot_attempts.saturating_add(1);
            (slot.health, slot.boot_attempts)
        };

        if health == SlotHealth::Healthy || attempts < threshold {
            return AutoFallbackOutcome::WithinThreshold { slot: id, attempts };
        }

        // Threshold reached on a non-healthy slot: mark Failed and attempt fallback.
        self.slot_mut(id).health = SlotHealth::Failed;
        let alt = id.alternate();
        if self.slot(alt).health.is_bootable() {
            self.selected = alt;
            self.pending_reboot_confirmation = true;
            self.rollback_reason = Some(format!(
                "Auto-fallback triggered after {} failed boot attempts on {}",
                attempts,
                id.label()
            ));
            AutoFallbackOutcome::FallbackTriggered {
                failed_slot: id,
                fallback_slot: alt,
                attempts,
            }
        } else {
            AutoFallbackOutcome::NoHealthyFallback {
                failed_slot: id,
                attempts,
            }
        }
    }

    /// Mark a slot healthy after successful boot verification, resetting its boot attempt counter.
    pub fn mark_slot_healthy(&mut self, id: BootSlotId) {
        let slot = self.slot_mut(id);
        slot.health = SlotHealth::Healthy;
        slot.boot_attempts = 0;
    }

    /// Confirm and dispatch a `Reboot` into the currently selected slot.
    /// Always gates on Collar confirmation (`collar_confirmed == true`).
    pub fn confirm_reboot(&mut self, collar_confirmed: bool) -> Result<RebootAction, BootMenuError> {
        let target = self.selected;
        if !self.slot(target).health.is_bootable() {
            return Err(BootMenuError::StandbySlotUnbootable(target));
        }
        let is_rollback = target != self.active_slot().id;
        if !collar_confirmed {
            let target_slot = self.slot(target);
            let prompt = format!(
                "Confirm Collar authorization to Reboot into {} ({}, build {}) via hotswap",
                target.label(),
                target_slot.version,
                target_slot.build_hash
            );
            return Ok(RebootAction::RequiresCollarConfirmation {
                verb: "Reboot",
                target,
                prompt,
            });
        }

        self.pending_reboot_confirmation = false;
        Ok(RebootAction::ExecuteReboot {
            verb: "Reboot",
            target,
            is_rollback,
        })
    }

    /// Canonical title for the graphical A/B `hotswap` boot menu.
    pub const fn menu_title(&self) -> &'static str {
        "SexOS A/B hotswap Rollback Menu"
    }

    /// Canonical action button label.
    pub const fn reboot_button_label(&self) -> &'static str {
        "Reboot"
    }

    /// Compact summary for `DesktopHub`.
    pub fn summary(&self) -> HotswapBootSummary {
        HotswapBootSummary {
            active_slot: self.active_slot().id,
            selected_slot: self.selected,
            pending_reboot_confirmation: self.pending_reboot_confirmation,
            auto_fallback_threshold: self.auto_fallback_threshold,
        }
    }

    /// Collect canonical user-facing strings exposed by the boot menu.
    pub fn collect_ui_strings(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.push(String::from(self.menu_title()));
        out.push(String::from(self.reboot_button_label()));
        for id in [BootSlotId::SlotA, BootSlotId::SlotB] {
            let s = self.slot(id);
            out.push(format!(
                "{} — {} ({}) [{}]",
                id.label(),
                s.version,
                s.build_hash,
                s.health.badge()
            ));
        }
        if let Some(reason) = &self.rollback_reason {
            out.push(reason.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oobe_full_flow_counts_down_60_seconds_to_zero() {
        let mut wiz = OobeWizard::new();
        assert_eq!(wiz.current_step(), OobeStep::Welcome);
        assert_eq!(wiz.estimated_seconds_remaining(), 60);
        assert_eq!(wiz.progress_permille(), 0);
        assert!(!wiz.is_finished());

        // Welcome -> LanguageKeymap
        assert_eq!(wiz.next_step(), Ok(OobeStep::LanguageKeymap));
        assert_eq!(wiz.estimated_seconds_remaining(), 55);

        // LanguageKeymap validation rejects blank values, accepts valid ones.
        wiz.set_language_keymap("", "us");
        assert_eq!(wiz.next_step(), Err(OobeValidationError::EmptyLanguage));
        wiz.set_language_keymap("en-US", "");
        assert_eq!(wiz.next_step(), Err(OobeValidationError::EmptyKeymap));
        wiz.set_language_keymap("en-US", "colemak");
        assert_eq!(wiz.next_step(), Ok(OobeStep::NetworkWifi));
        assert_eq!(wiz.estimated_seconds_remaining(), 45);

        // NetworkWifi -> DisplayTheme
        wiz.set_wifi(Some("SilkLab-5G"), true);
        assert_eq!(wiz.next_step(), Ok(OobeStep::DisplayTheme));
        assert_eq!(wiz.estimated_seconds_remaining(), 33);

        // DisplayTheme enforces integer bounds 100..=300.
        assert_eq!(
            wiz.set_display_theme(50, WallpaperAccent::Nord),
            Err(OobeValidationError::InvalidDisplayScale(50))
        );
        assert_eq!(
            wiz.set_display_theme(150, WallpaperAccent::TokyoNight),
            Ok(())
        );
        assert_eq!(wiz.next_step(), Ok(OobeStep::CollarTrust));
        assert_eq!(wiz.estimated_seconds_remaining(), 23);

        // CollarTrust -> TatamiMigration
        wiz.set_collar_profile(CollarTrustProfile::Strict);
        assert!(!wiz.config().collar_profile.allow_x9_continuity_offers());
        assert!(wiz.config().collar_profile.require_confirm_graft());
        assert!(wiz.config().collar_profile.require_confirm_prune());
        assert!(wiz.config().collar_profile.require_confirm_hotswap_reboot());
        assert_eq!(wiz.next_step(), Ok(OobeStep::TatamiMigration));
        assert_eq!(wiz.estimated_seconds_remaining(), 10);

        // TatamiMigration -> Ready
        wiz.set_tatami_migration(Some(TatamiImportSource::OmarchyLinux), 24);
        assert_eq!(wiz.next_step(), Ok(OobeStep::Ready));
        assert_eq!(wiz.estimated_seconds_remaining(), 0);
        assert_eq!(wiz.progress_permille(), 1000);

        // Finish succeeds on Ready.
        let cfg = wiz.finish().expect("wizard must finish on Ready");
        assert_eq!(cfg.keymap, "colemak");
        assert_eq!(cfg.display_scale_percent, 150);
        assert_eq!(cfg.tatami_imported_items, 24);
        assert!(wiz.is_finished());
        assert_eq!(wiz.estimated_seconds_remaining(), 0);
    }

    #[test]
    fn oobe_skip_optional_and_back_navigation_preserve_state() {
        let mut wiz = OobeWizard::new();
        // Required steps cannot be skipped.
        assert_eq!(
            wiz.skip_optional(),
            Err(OobeValidationError::StepNotOptional(OobeStep::Welcome))
        );
        assert_eq!(wiz.previous_step(), Err(OobeValidationError::AlreadyAtFirstStep));

        assert_eq!(wiz.next_step(), Ok(OobeStep::LanguageKeymap));
        assert_eq!(
            wiz.skip_optional(),
            Err(OobeValidationError::StepNotOptional(OobeStep::LanguageKeymap))
        );
        assert_eq!(wiz.next_step(), Ok(OobeStep::NetworkWifi));

        // NetworkWifi is optional and skippable.
        assert_eq!(wiz.skip_optional(), Ok(OobeStep::DisplayTheme));
        assert!(wiz.is_step_skipped(OobeStep::NetworkWifi));

        // Back returns to NetworkWifi; advancing again still works.
        assert_eq!(wiz.previous_step(), Ok(OobeStep::NetworkWifi));
        assert_eq!(wiz.skip_optional(), Ok(OobeStep::DisplayTheme));
        assert_eq!(wiz.next_step(), Ok(OobeStep::CollarTrust));
        assert_eq!(wiz.next_step(), Ok(OobeStep::TatamiMigration));

        // Cannot finish before reaching Ready.
        assert_eq!(wiz.finish(), Err(OobeValidationError::NotReadyToComplete));

        // TatamiMigration is optional and skippable.
        assert_eq!(wiz.skip_optional(), Ok(OobeStep::Ready));
        assert!(wiz.is_step_skipped(OobeStep::TatamiMigration));
        assert!(wiz.finish().is_ok());
    }

    #[test]
    fn hotswap_boot_menu_select_rollback_and_collar_reboot_confirmation() {
        let mut menu = HotswapBootMenu::default();
        assert_eq!(menu.active_slot().id, BootSlotId::SlotA);
        assert_eq!(menu.standby_slot().id, BootSlotId::SlotB);
        assert!(!menu.is_reboot_confirmation_pending());

        // Select rollback to standby Slot B.
        let target = menu
            .select_rollback(Some("User requested hotswap rollback"))
            .expect("healthy standby slot must be selectable");
        assert_eq!(target, BootSlotId::SlotB);
        assert!(menu.is_reboot_confirmation_pending());

        // Without Collar confirmation, Reboot returns RequiresCollarConfirmation.
        let gate = menu.confirm_reboot(false).expect("must return Collar gate");
        match gate {
            RebootAction::RequiresCollarConfirmation {
                verb,
                target: t,
                prompt,
            } => {
                assert_eq!(verb, "Reboot");
                assert_eq!(t, BootSlotId::SlotB);
                assert!(prompt.contains("hotswap"));
                assert!(prompt.contains("Reboot"));
            }
            other => panic!("expected RequiresCollarConfirmation, got {other:?}"),
        }

        // With Collar confirmation, Reboot executes rollback.
        let exec = menu.confirm_reboot(true).expect("confirmed Reboot");
        assert_eq!(
            exec,
            RebootAction::ExecuteReboot {
                verb: "Reboot",
                target: BootSlotId::SlotB,
                is_rollback: true,
            }
        );
        assert!(!menu.is_reboot_confirmation_pending());
    }

    #[test]
    fn hotswap_boot_menu_auto_fallback_triggers_at_threshold() {
        let slot_a = BootSlot::new(
            BootSlotId::SlotA,
            "0.9.5-canary",
            "deadbeef",
            SlotHealth::Unverified,
            true,
        );
        let slot_b = BootSlot::new(
            BootSlotId::SlotB,
            "0.9.4-silk",
            "cafe0123",
            SlotHealth::Healthy,
            false,
        );
        let mut menu = HotswapBootMenu::new(slot_a, slot_b, 3);

        assert_eq!(
            menu.record_boot_attempt(BootSlotId::SlotA),
            AutoFallbackOutcome::WithinThreshold {
                slot: BootSlotId::SlotA,
                attempts: 1,
            }
        );
        assert_eq!(
            menu.record_boot_attempt(BootSlotId::SlotA),
            AutoFallbackOutcome::WithinThreshold {
                slot: BootSlotId::SlotA,
                attempts: 2,
            }
        );
        // Third failed attempt triggers automatic fallback to healthy Slot B.
        assert_eq!(
            menu.record_boot_attempt(BootSlotId::SlotA),
            AutoFallbackOutcome::FallbackTriggered {
                failed_slot: BootSlotId::SlotA,
                fallback_slot: BootSlotId::SlotB,
                attempts: 3,
            }
        );
        assert_eq!(menu.slot(BootSlotId::SlotA).health, SlotHealth::Failed);
        assert_eq!(menu.selected_slot().id, BootSlotId::SlotB);
        assert!(menu.is_reboot_confirmation_pending());

        // Marking a slot healthy clears attempt counter.
        menu.mark_slot_healthy(BootSlotId::SlotA);
        assert_eq!(menu.slot(BootSlotId::SlotA).health, SlotHealth::Healthy);
        assert_eq!(menu.slot(BootSlotId::SlotA).boot_attempts, 0);
    }

    #[test]
    fn oobe_and_boot_menu_canonical_ui_terminology_audit() {
        let wiz = OobeWizard::new();
        let mut menu = HotswapBootMenu::default();
        let _ = menu.select_rollback(Some("Verify hotswap rollback label"));

        let mut all_strings = wiz.collect_ui_strings();
        all_strings.extend(menu.collect_ui_strings());
        if let Ok(RebootAction::RequiresCollarConfirmation { prompt, .. }) =
            menu.confirm_reboot(false)
        {
            all_strings.push(prompt);
        }

        let banned = [
            ["su", "do"].concat(),
            ["uid", " 0"].concat(),
            ["hot", "wire"].concat(),
            ["in", "ject"].concat(),
        ];

        for text in &all_strings {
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
    }
}
