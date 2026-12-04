// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Unified Desktop Hub for Silk Shell.
//!
//! Coordinates the Wave 2–6 Silk Shell desktop engines behind one state machine:
//! - `NotificationCenter` (notifications + Do-Not-Disturb)
//! - `WindowSwitcher` (MRU `Alt+Tab` / `Alt+Shift+Tab` / `Alt+Grave`)
//! - `SpacesManager` (up to 16 named Spaces + per-Space window counts)
//! - `OverviewLayout` (Mission Control / Exposé grid + Space strip)
//! - `ClipboardHistory` (bounded history + pin + sensitive auto-expiry)
//! - `ScratchpadManager` (`Super+Grave` dropdown Spindle, `Super+Shift+A` Vegavis)
//! - `LockScreenState` (`Super+L` instant lock, idle grace, constant-time unlock)
//! - `SessionSnapshot` (deterministic FNV-1a-protected save/restore round-trip)
//!
//! Host-testable directly with:
//! `rustc --edition=2021 --test servers/silk-shell/src/desktop_hub.rs -o /tmp/desktop_hub_test && /tmp/desktop_hub_test`

#![allow(dead_code, unused_imports)]

#[cfg(test)]
extern crate alloc;

#[cfg(test)]
#[path = "notifications.rs"]
pub mod notifications;
#[cfg(test)]
#[path = "switcher.rs"]
pub mod switcher;
#[cfg(test)]
#[path = "spaces_mgr.rs"]
pub mod spaces_mgr;
#[cfg(test)]
#[path = "overview.rs"]
pub mod overview;
#[cfg(test)]
#[path = "clipboard_history.rs"]
pub mod clipboard_history;
#[cfg(test)]
#[path = "scratchpad.rs"]
pub mod scratchpad;
#[cfg(test)]
#[path = "lock_screen.rs"]
pub mod lock_screen;
#[cfg(test)]
#[path = "session_restore.rs"]
pub mod session_restore;

#[path = "window_rules.rs"]
pub mod window_rules;
#[path = "monitor_workspaces.rs"]
pub mod monitor_workspaces;
#[path = "universal_palette.rs"]
pub mod command_palette;
#[path = "quick_settings.rs"]
pub mod quick_settings;
#[path = "shell_router.rs"]
pub mod shell_router;
#[path = "semantic_spotlight.rs"]
pub mod semantic_spotlight;
#[path = "oobe_wizard.rs"]
pub mod oobe_wizard;
#[path = "x9_continuity.rs"]
pub mod x9_continuity;
#[path = "shell_ui_actions.rs"]
pub mod shell_ui_actions;
#[path = "hotswap_state.rs"]
pub mod hotswap_state;

#[cfg(not(test))]
use crate::{
    clipboard_history, lock_screen, notifications, overview, scratchpad, session_restore,
    spaces_mgr, switcher,
};

use alloc::string::String;
use alloc::vec::Vec;

pub use clipboard_history::ClipboardHistory;
pub use command_palette::{
    CommandPalette, PaletteAction, PaletteCategory, PaletteEntry, PaletteMatch, PaletteTrigger,
    SystemActionKind,
};
pub use lock_screen::{LockPhase, LockScreenState, UnlockOutcome};
pub use monitor_workspaces::{
    DisconnectReport, MonitorError, MonitorId, MonitorInfo, MonitorRect,
    MonitorWorkspaceManager, ReconnectReport, WindowId, WorkspaceBinding, WorkspaceId,
};
pub use notifications::{DndMode, NotificationCenter, Urgency};
pub use oobe_wizard::{
    AutoFallbackOutcome, BootMenuError, BootSlot, BootSlotId, CollarTrustProfile, HotswapBootMenu,
    HotswapBootSummary, OobeConfig, OobeStep, OobeSummary, OobeValidationError, OobeWizard,
    RebootAction, SlotHealth, TatamiImportSource, WallpaperAccent,
};
pub use overview::{OverviewAction, OverviewConfig, OverviewKey, OverviewLayout, OverviewWindow, SpaceInfo};
pub use quick_settings::{
    AudioOutputDevice, AudioOutputKind, PowerProfile, QuickSettingsCenter, QuickSlider, QuickTile,
    StatusPillSummary,
};
pub use scratchpad::{ScratchpadAction, ScratchpadManager};
pub use semantic_spotlight::{
    NlIntent, ParsedIntent, SemanticSpotlight, SpotlightExecution, SpotlightHit, SpotlightSource,
    parse_nl_intent, trigram_cosine_permille,
};
pub use shell_router::{
    CollarConsentState, CollarDecision, CollarDeferReason, CollarPromptEntry, MonitorProfile,
    ShellEffect, ShellEvent, ShellEventRouter, SystemIpcCommand,
};
pub use shell_ui_actions::{
    AccentThemeTokens, ActiveShellOverlay, ShellOverlayState, ShellUiCommand, ShellUiDispatcher,
    ShellUiError, ShellUiOutcome, WCAG_AA_MIN_CONTRAST_X100,
};
pub use session_restore::{
    DecodeError, ScratchpadSnapshot, SessionSnapshot, WindowPlacement, WindowSnapshot,
};
pub use spaces_mgr::{SpaceError, SpacesManager};
pub use switcher::{SwitcherAction, SwitcherWindow, WindowSwitcher};
pub use window_rules::{
    MatchPattern, MatchSpec, PlacementMode, RuleAction, RuleEngine, WindowActions, WindowRule,
};
pub use hotswap_state::{
    HotswapCapsuleError, HydrationReport, PreservedLockState, PreservedOobeState,
    PreservedWindowEntry, PreservedWindowRule, PreservedWorkspace, PreservedX9Peer,
    ShellHotswapCapsule, export_shell_state, hydrate_shell_state, hydrate_shell_state_bytes,
};
pub use x9_continuity::{
    ClipboardOffer, ContinuityError, ContinuityLimits, ContinuitySummary, DragCancelReason,
    DragHandoffState, OfferStatus, ScreenEdge, X9ContinuityBridge, X9DeviceClass, X9Peer,
};

/// High-level desktop keyboard chords routed by `DesktopHub::dispatch_desktop_chord`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopChord {
    /// `Alt+Tab` — step forward through MRU windows.
    AltTab,
    /// `Alt+Shift+Tab` — step backward through MRU windows.
    AltShiftTab,
    /// `Alt+Grave` — cycle windows belonging to the active application.
    AltGrave,
    /// `Alt` key released — commit the active `WindowSwitcher` selection.
    AltRelease,
    /// `Esc` — dismiss the topmost active overlay (switcher, overview, or clipboard).
    Escape,
    /// `Super+V` — toggle the Clipboard History overlay (expiring overdue sensitive entries).
    SuperV,
    /// `Super+Grave` — toggle the default dropdown Spindle scratchpad on the active Space.
    SuperGrave,
    /// `Super+Shift+A` — toggle the Vegavis scratchpad on the active Space.
    SuperShiftA,
    /// `Super+L` — immediately lock the screen and dismiss all transient overlays.
    SuperL,
    /// `Super+O` — toggle Mission Control / Exposé overview for the active Space.
    SuperO,
    /// `Super+D` — toggle Do-Not-Disturb (`Off` <-> `Manual`).
    SuperD,
    /// `Super+<N>` — switch active Space to zero-based `space_idx`.
    SuperSpace(u8),
    /// `Super+Space` — toggle the Universal Command Palette.
    SuperSpacePalette,
    /// `Super+K` — toggle the Universal Command Palette.
    SuperK,
    /// `Super+Q` — toggle the Quick Settings Control Center.
    SuperQ,
}

/// Outcome returned by `DesktopHub::dispatch_desktop_chord` for Silk Shell to act upon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubAction {
    /// Chord produced no visible state transition.
    None,
    /// Chord was blocked because the lock screen is engaged.
    LockedOut,
    /// MRU `WindowSwitcher` produced an action.
    Switcher(SwitcherAction),
    /// Clipboard History overlay visibility changed.
    ClipboardOverlay { visible: bool, entry_count: usize },
    /// Scratchpad manager produced a `Show` or `Hide` action.
    Scratchpad(ScratchpadAction),
    /// Screen locked immediately (`Super+L`).
    Locked,
    /// Mission Control Overview toggled open or closed.
    Overview {
        active: bool,
        visible_windows: usize,
    },
    /// Do-Not-Disturb mode toggled (`Super+D`).
    DndToggled { mode: DndMode },
    /// Active Space switched (`Super+<N>`).
    SpaceSwitched { index: usize },
    /// Universal Command Palette toggled open or closed (`Super+Space` / `Super+K`).
    CommandPalette { open: bool },
    /// Quick Settings Control Center toggled open or closed (`Super+Q`).
    QuickSettings { open: bool },
}

/// Lightweight desktop window descriptor synchronized across switcher, Spaces,
/// overview thumbnails, and session snapshots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopWindow {
    pub id: u64,
    pub app_id: u32,
    pub app_name: String,
    pub title: String,
    pub space: u8,
    pub width: u32,
    pub height: u32,
    pub floating_rect: Option<session_restore::Rect>,
    pub minimized: bool,
}

impl DesktopWindow {
    pub fn tiled(
        id: u64,
        app_id: u32,
        app_name: &str,
        title: &str,
        space: u8,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            id,
            app_id,
            app_name: String::from(app_name),
            title: String::from(title),
            space,
            width: width.max(1),
            height: height.max(1),
            floating_rect: None,
            minimized: false,
        }
    }

    pub fn floating(
        id: u64,
        app_id: u32,
        app_name: &str,
        title: &str,
        space: u8,
        rect: session_restore::Rect,
    ) -> Self {
        Self {
            id,
            app_id,
            app_name: String::from(app_name),
            title: String::from(title),
            space,
            width: rect.w.max(1),
            height: rect.h.max(1),
            floating_rect: Some(rect),
            minimized: false,
        }
    }
}

/// Stable 32-bit FNV-1a hash of an app name used to reconstruct `app_id` on restore.
fn app_id_from_name(name: &str) -> u32 {
    let h = session_restore::fnv1a_64(name.as_bytes());
    let folded = ((h >> 32) ^ h) as u32;
    if folded == 0 { 1 } else { folded }
}

/// Unified Silk Shell coordinator owning all Wave 2–6 desktop engines.
pub struct DesktopHub {
    pub notifications: NotificationCenter,
    pub switcher: WindowSwitcher,
    pub spaces: SpacesManager,
    pub overview: OverviewLayout,
    pub clipboard: ClipboardHistory,
    pub scratchpads: ScratchpadManager,
    pub lock: LockScreenState,
    pub window_rules: RuleEngine,
    pub monitor_workspaces: MonitorWorkspaceManager,
    pub command_palette: CommandPalette,
    pub quick_settings: QuickSettingsCenter,
    pub spotlight: SemanticSpotlight,
    pub oobe: OobeWizard,
    pub boot_menu: HotswapBootMenu,
    pub continuity: X9ContinuityBridge,
    pub ui_dispatcher: ShellUiDispatcher,
    clipboard_overlay_open: bool,
    work_area: scratchpad::Rect,
    screen_rect: session_restore::Rect,
    windows: Vec<DesktopWindow>,
    next_restored_window_id: u64,
}

impl DesktopHub {
    /// Create a new `DesktopHub` configured for a `(screen_w, screen_h)` display at `now_ms`.
    pub fn new(screen_w: u32, screen_h: u32, now_ms: u64) -> Self {
        let w = screen_w.max(1);
        let h = screen_h.max(1);
        let spaces = SpacesManager::new();
        let mut monitor_workspaces =
            MonitorWorkspaceManager::with_primary(0, "primary", MonitorRect::new(0, 0, w, h));
        for idx in 0..spaces.len() {
            let name = spaces.get(idx).map(|s| s.name()).unwrap_or("Space");
            let _ = monitor_workspaces.bind_workspace(idx as u8, name, 0);
        }
        Self {
            notifications: NotificationCenter::new(),
            switcher: WindowSwitcher::new(),
            spaces,
            overview: OverviewLayout::new(OverviewConfig::default_for_screen(w, h)),
            clipboard: ClipboardHistory::new(),
            scratchpads: ScratchpadManager::with_defaults(),
            lock: LockScreenState::new(now_ms),
            window_rules: RuleEngine::new(),
            monitor_workspaces,
            command_palette: CommandPalette::new(),
            quick_settings: QuickSettingsCenter::new(),
            spotlight: SemanticSpotlight::new(),
            oobe: OobeWizard::new(),
            boot_menu: HotswapBootMenu::default(),
            continuity: X9ContinuityBridge::new(),
            ui_dispatcher: ShellUiDispatcher::new(),
            clipboard_overlay_open: false,
            work_area: scratchpad::Rect::new(0, 0, w, h),
            screen_rect: session_restore::Rect::new(0, 0, w, h),
            windows: Vec::new(),
            next_restored_window_id: 1_000,
        }
    }

    /// Evaluate declarative window rules against `win` and apply placement, workspace,
    /// preferred size, and centering directives in place.
    pub fn apply_window_rules(&self, win: &mut DesktopWindow) -> WindowActions {
        let actions = self.window_rules.evaluate(&win.app_name, &win.title);
        if let Some(ws) = actions.pin_workspace {
            let max_space = self.spaces.len().saturating_sub(1) as u8;
            win.space = ws.min(max_space);
        }
        if let Some((pw, ph)) = actions.preferred_size {
            if pw > 0 {
                win.width = pw as u32;
            }
            if ph > 0 {
                win.height = ph as u32;
            }
        }
        match actions.placement {
            Some(PlacementMode::Float) => {
                let w = win.width.clamp(1, self.screen_rect.w.max(1));
                let h = win.height.clamp(1, self.screen_rect.h.max(1));
                let (x, y) = if actions.center_on_monitor {
                    (
                        self.screen_rect.x + ((self.screen_rect.w.saturating_sub(w)) / 2) as i32,
                        self.screen_rect.y + ((self.screen_rect.h.saturating_sub(h)) / 2) as i32,
                    )
                } else if let Some(prev) = win.floating_rect {
                    (prev.x, prev.y)
                } else {
                    (self.screen_rect.x, self.screen_rect.y)
                };
                win.floating_rect = Some(session_restore::Rect::new(x, y, w, h));
            }
            Some(PlacementMode::Tile) => {
                win.floating_rect = None;
            }
            None => {}
        }
        actions
    }

    #[inline]
    pub fn is_clipboard_overlay_open(&self) -> bool {
        self.clipboard_overlay_open
    }

    #[inline]
    pub fn is_locked(&self) -> bool {
        self.lock.is_locked()
    }

    #[inline]
    pub fn is_overview_active(&self) -> bool {
        self.overview.is_active()
    }

    #[inline]
    pub fn windows(&self) -> &[DesktopWindow] {
        &self.windows
    }

    #[inline]
    pub fn screen_rect(&self) -> session_restore::Rect {
        self.screen_rect
    }

    /// Compact summary of the 60-second First-Boot Onboarding Wizard (`OobeWizard`).
    #[inline]
    pub fn oobe_summary(&self) -> OobeSummary {
        self.oobe.summary()
    }

    /// Compact summary of the graphical A/B `hotswap` rollback boot menu (`HotswapBootMenu`).
    #[inline]
    pub fn hotswap_boot_summary(&self) -> HotswapBootSummary {
        self.boot_menu.summary()
    }

    /// Compact summary of the X9 Continuity clipboard and drag-and-drop bridge (`X9ContinuityBridge`).
    #[inline]
    pub fn continuity_summary(&self) -> ContinuitySummary {
        self.continuity.summary()
    }

    /// Dispatch a live interactive `ShellUiCommand` through `self.ui_dispatcher` against this `DesktopHub`.
    pub fn dispatch_ui_command(
        &mut self,
        cmd: ShellUiCommand,
        now_ms: u64,
    ) -> Result<ShellUiOutcome, ShellUiError> {
        let mut dispatcher = core::mem::take(&mut self.ui_dispatcher);
        let result = dispatcher.dispatch(self, cmd, now_ms);
        self.ui_dispatcher = dispatcher;
        result
    }

    /// Current live interactive shell overlay state managed by `self.ui_dispatcher`.
    #[inline]
    pub fn shell_overlay_state(&self) -> &ShellOverlayState {
        self.ui_dispatcher.state()
    }

    /// Active WCAG-AA validated wallpaper accent theme tokens.
    #[inline]
    pub fn accent_theme_tokens(&self) -> AccentThemeTokens {
        self.ui_dispatcher.accent_theme()
    }

    /// Update viewport dimensions (e.g. after monitor hotplug/resolution change).
    pub fn set_screen_size(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        self.work_area = scratchpad::Rect::new(0, 0, w, h);
        self.screen_rect = session_restore::Rect::new(0, 0, w, h);
        self.overview
            .set_config(OverviewConfig::default_for_screen(w, h));
    }

    /// Register or update a desktop window across `windows`, `WindowSwitcher`, and `SpacesManager`.
    pub fn register_window(&mut self, mut win: DesktopWindow, focus: bool) -> bool {
        if win.id == 0 {
            return false;
        }
        let max_space = self.spaces.len().saturating_sub(1) as u8;
        if win.space > max_space {
            win.space = max_space;
        }
        let sw_win = SwitcherWindow {
            id: win.id,
            app_id: win.app_id,
            space: win.space,
            minimized: win.minimized,
        };
        if !self.switcher.register_window(sw_win, focus) {
            return false;
        }
        if let Some(existing) = self.windows.iter_mut().find(|w| w.id == win.id) {
            *existing = win;
        } else {
            self.windows.push(win);
        }
        self.sync_space_window_counts();
        true
    }

    /// Remove a closed window from `windows`, `WindowSwitcher`, `ScratchpadManager`, and `SpacesManager`.
    pub fn close_window(&mut self, id: u64) -> bool {
        let before = self.windows.len();
        self.windows.retain(|w| w.id != id);
        let removed = self.windows.len() != before;
        self.switcher.remove_window(id);
        if id <= u32::MAX as u64 {
            self.scratchpads.unbind_window(id as u32);
        }
        if removed {
            self.sync_space_window_counts();
        }
        removed
    }

    /// Focus an existing window in `WindowSwitcher`.
    pub fn focus_window(&mut self, id: u64) -> bool {
        self.switcher.on_focus(id)
    }

    /// Move a window to `target_space` across `windows`, `WindowSwitcher`, and `SpacesManager`.
    pub fn move_window_to_space(&mut self, id: u64, target_space: u8) -> bool {
        if (target_space as usize) >= self.spaces.len() {
            return false;
        }
        let Some(win) = self.windows.iter_mut().find(|w| w.id == id) else {
            return false;
        };
        win.space = target_space;
        self.switcher.move_window_to_space(id, target_space);
        self.sync_space_window_counts();
        true
    }

    /// Recompute per-Space window counts in `SpacesManager` from live `windows`.
    pub fn sync_space_window_counts(&mut self) {
        for idx in 0..self.spaces.len() {
            let count = self
                .windows
                .iter()
                .filter(|w| w.space as usize == idx)
                .count()
                .min(u16::MAX as usize) as u16;
            let _ = self.spaces.set_window_count(idx, count);
        }
    }

    /// Dismiss all transient overlays (switcher, overview, clipboard history,
    /// command palette, and quick settings).
    pub fn dismiss_transient_overlays(&mut self) {
        self.clipboard_overlay_open = false;
        if self.overview.is_active() {
            self.overview.close();
        }
        if self.switcher.is_active() {
            self.switcher.cancel();
        }
        if self.command_palette.is_open() {
            self.command_palette.close();
        }
        if self.quick_settings.is_open() {
            self.quick_settings.close();
        }
    }

    /// Synchronize live desktop windows and workspaces into `self.command_palette`.
    pub fn sync_command_palette(&mut self) {
        self.command_palette.clear_category(PaletteCategory::Window);
        for win in &self.windows {
            let id = alloc::format!("win:{}", win.id);
            let sub = alloc::format!("{} — Space {}", win.app_name, win.space + 1);
            self.command_palette.upsert_entry(
                PaletteEntry::new(
                    &id,
                    PaletteCategory::Window,
                    &win.title,
                    &sub,
                    PaletteAction::FocusWindow(win.id),
                )
                .with_keywords(&[&win.app_name]),
            );
        }

        self.command_palette.clear_category(PaletteCategory::Workspace);
        for idx in 0..self.spaces.len() {
            if let Some(slot) = self.spaces.get(idx) {
                let id = alloc::format!("ws:{}", idx);
                let title = alloc::format!("Space {}: {}", idx + 1, slot.name());
                let sub = alloc::format!("{} windows", slot.window_count);
                self.command_palette.upsert_entry(
                    PaletteEntry::new(
                        &id,
                        PaletteCategory::Workspace,
                        &title,
                        &sub,
                        PaletteAction::SwitchWorkspace(idx as u8),
                    )
                    .with_keywords(&[slot.name()]),
                );
            }
        }
    }

    /// Apply a `PaletteAction` to `DesktopHub` state where handled locally
    /// (focus window, switch workspace, lock, or toggle DND).
    pub fn apply_palette_action(&mut self, action: &PaletteAction, now_ms: u64) -> HubAction {
        match action {
            PaletteAction::FocusWindow(id) => {
                if self.focus_window(*id) {
                    HubAction::Switcher(SwitcherAction::Commit(*id))
                } else {
                    HubAction::None
                }
            }
            PaletteAction::SwitchWorkspace(idx) => {
                self.dispatch_desktop_chord(DesktopChord::SuperSpace(*idx), now_ms)
            }
            PaletteAction::System(SystemActionKind::Lock) => {
                self.dispatch_desktop_chord(DesktopChord::SuperL, now_ms)
            }
            PaletteAction::System(SystemActionKind::ToggleDnd) => {
                self.dispatch_desktop_chord(DesktopChord::SuperD, now_ms)
            }
            _ => HubAction::None,
        }
    }

    /// Synchronize live desktop windows/workspaces into `command_palette` and run a
    /// blended lexical + semantic + natural-language Spotlight search.
    pub fn spotlight_search(&mut self, query: &str, now_ms: u64) -> Vec<SpotlightHit> {
        self.sync_command_palette();
        self.spotlight.search(&self.command_palette, query, now_ms)
    }

    /// Execute a parsed natural-language `NlIntent` against `DesktopHub`, enforcing
    /// lock-screen fencing and Collar-safe confirmation gating for destructive/system intents.
    pub fn execute_spotlight_intent(
        &mut self,
        intent: &NlIntent,
        collar_confirmed: bool,
        now_ms: u64,
    ) -> SpotlightExecution {
        if self.lock.is_locked() {
            return SpotlightExecution::BlockedLocked;
        }

        if intent.requires_collar_confirmation() {
            let verb = intent.collar_verb().unwrap_or("graft");
            if !collar_confirmed {
                return SpotlightExecution::ConfirmationRequired {
                    verb,
                    intent: intent.clone(),
                };
            }
            return SpotlightExecution::SystemActionConfirmed {
                verb,
                intent: intent.clone(),
            };
        }

        match intent {
            NlIntent::MuteMic => {
                if !self.quick_settings.is_mic_muted() {
                    self.quick_settings.toggle_mic_mute();
                }
                SpotlightExecution::Applied(HubAction::None)
            }
            NlIntent::SetVolume(vol) => {
                self.quick_settings.set_slider(QuickSlider::Volume, *vol);
                SpotlightExecution::Applied(HubAction::None)
            }
            NlIntent::ToggleDnd => {
                let act = self.dispatch_desktop_chord(DesktopChord::SuperD, now_ms);
                SpotlightExecution::Applied(act)
            }
            NlIntent::ToggleNightShift => {
                self.quick_settings.toggle_tile(QuickTile::NightShift);
                SpotlightExecution::Applied(HubAction::None)
            }
            NlIntent::SwitchPowerProfile(profile) => {
                self.quick_settings.set_power_profile(*profile);
                SpotlightExecution::Applied(HubAction::None)
            }
            NlIntent::LockScreen => {
                let act = self.dispatch_desktop_chord(DesktopChord::SuperL, now_ms);
                SpotlightExecution::Applied(act)
            }
            NlIntent::FindFiles(query) => {
                SpotlightExecution::FileSearchDispatched(query.clone())
            }
            NlIntent::GraftPackage(_)
            | NlIntent::PrunePackage(_)
            | NlIntent::HotswapSystem
            | NlIntent::RebootSystem => unreachable!(),
        }
    }

    /// Build `SpaceInfo` descriptors from `SpacesManager` for `OverviewLayout`.
    fn build_overview_spaces(&self) -> Vec<SpaceInfo> {
        let mut out = Vec::with_capacity(self.spaces.len());
        for idx in 0..self.spaces.len() {
            if let Some(slot) = self.spaces.get(idx) {
                out.push(SpaceInfo::new(idx as u8, slot.name(), slot.window_count));
            }
        }
        out
    }

    /// Build `OverviewWindow` descriptors from registered `windows` for `OverviewLayout`.
    fn build_overview_windows(&self) -> Vec<OverviewWindow> {
        self.windows
            .iter()
            .map(|w| {
                let mut ow =
                    OverviewWindow::new(w.id, &w.title, &w.app_name, w.space, w.width, w.height);
                ow.minimized = w.minimized;
                ow
            })
            .collect()
    }

    /// Route a unified desktop keyboard chord across all Wave 2–6 Silk Shell engines.
    pub fn dispatch_desktop_chord(&mut self, chord: DesktopChord, now_ms: u64) -> HubAction {
        if self.lock.is_locked() {
            return match chord {
                DesktopChord::SuperL => HubAction::Locked,
                _ => HubAction::LockedOut,
            };
        }

        if chord != DesktopChord::SuperL {
            self.lock.on_activity(now_ms);
        }

        let active_space = self.spaces.active_index() as u8;

        match chord {
            DesktopChord::AltTab => {
                self.clipboard_overlay_open = false;
                if self.overview.is_active() {
                    self.overview.close();
                }
                HubAction::Switcher(self.switcher.step_forward(active_space))
            }
            DesktopChord::AltShiftTab => {
                self.clipboard_overlay_open = false;
                if self.overview.is_active() {
                    self.overview.close();
                }
                HubAction::Switcher(self.switcher.step_backward(active_space))
            }
            DesktopChord::AltGrave => {
                self.clipboard_overlay_open = false;
                if self.overview.is_active() {
                    self.overview.close();
                }
                HubAction::Switcher(self.switcher.step_same_app(active_space, false))
            }
            DesktopChord::AltRelease => {
                let act = self.switcher.commit();
                if act == SwitcherAction::None {
                    HubAction::None
                } else {
                    HubAction::Switcher(act)
                }
            }
            DesktopChord::Escape => {
                if self.command_palette.is_open() {
                    self.command_palette.close();
                    HubAction::CommandPalette { open: false }
                } else if self.quick_settings.is_open() {
                    self.quick_settings.close();
                    HubAction::QuickSettings { open: false }
                } else if self.switcher.is_active() {
                    HubAction::Switcher(self.switcher.cancel())
                } else if self.overview.is_active() {
                    self.overview.close();
                    HubAction::Overview {
                        active: false,
                        visible_windows: 0,
                    }
                } else if self.clipboard_overlay_open {
                    self.clipboard_overlay_open = false;
                    HubAction::ClipboardOverlay {
                        visible: false,
                        entry_count: self.clipboard.len(),
                    }
                } else {
                    HubAction::None
                }
            }
            DesktopChord::SuperV => {
                self.clipboard.expire(now_ms);
                if self.switcher.is_active() {
                    self.switcher.cancel();
                }
                if self.overview.is_active() {
                    self.overview.close();
                }
                self.clipboard_overlay_open = !self.clipboard_overlay_open;
                HubAction::ClipboardOverlay {
                    visible: self.clipboard_overlay_open,
                    entry_count: self.clipboard.len(),
                }
            }
            DesktopChord::SuperGrave => {
                self.clipboard_overlay_open = false;
                if self.overview.is_active() {
                    self.overview.close();
                }
                match self.scratchpads.toggle_by_hotkey(
                    scratchpad::scancode::GRAVE,
                    false,
                    false,
                    active_space,
                    self.work_area,
                ) {
                    Some(act) => HubAction::Scratchpad(act),
                    None => HubAction::None,
                }
            }
            DesktopChord::SuperShiftA => {
                self.clipboard_overlay_open = false;
                if self.overview.is_active() {
                    self.overview.close();
                }
                match self.scratchpads.toggle_by_hotkey(
                    scratchpad::scancode::A,
                    true,
                    false,
                    active_space,
                    self.work_area,
                ) {
                    Some(act) => HubAction::Scratchpad(act),
                    None => HubAction::None,
                }
            }
            DesktopChord::SuperL => {
                self.dismiss_transient_overlays();
                self.lock.lock_now(now_ms);
                HubAction::Locked
            }
            DesktopChord::SuperO => {
                if self.overview.is_active() {
                    self.overview.close();
                    HubAction::Overview {
                        active: false,
                        visible_windows: 0,
                    }
                } else {
                    self.clipboard_overlay_open = false;
                    if self.switcher.is_active() {
                        self.switcher.cancel();
                    }
                    self.sync_space_window_counts();
                    let spaces = self.build_overview_spaces();
                    let windows = self.build_overview_windows();
                    self.overview.open(active_space, spaces, windows);
                    HubAction::Overview {
                        active: true,
                        visible_windows: self.overview.slots().len(),
                    }
                }
            }
            DesktopChord::SuperD => {
                let next_mode = match self.notifications.dnd_mode() {
                    DndMode::Off => DndMode::Manual,
                    DndMode::Manual | DndMode::Scheduled { .. } => DndMode::Off,
                };
                self.notifications.set_dnd(next_mode);
                self.quick_settings
                    .set_tile(QuickTile::DoNotDisturb, next_mode != DndMode::Off);
                HubAction::DndToggled { mode: next_mode }
            }
            DesktopChord::SuperSpace(idx) => {
                if self.spaces.switch_to(idx as usize).is_ok() {
                    if self.overview.is_active() {
                        self.overview.set_active_space(idx);
                    }
                    HubAction::SpaceSwitched {
                        index: idx as usize,
                    }
                } else {
                    HubAction::None
                }
            }
            DesktopChord::SuperSpacePalette => {
                let opening = !self.command_palette.is_open();
                if opening {
                    self.dismiss_transient_overlays();
                    self.sync_command_palette();
                    self.command_palette.open(PaletteTrigger::SuperSpace);
                } else {
                    self.command_palette.close();
                }
                HubAction::CommandPalette { open: opening }
            }
            DesktopChord::SuperK => {
                let opening = !self.command_palette.is_open();
                if opening {
                    self.dismiss_transient_overlays();
                    self.sync_command_palette();
                    self.command_palette.open(PaletteTrigger::SuperK);
                } else {
                    self.command_palette.close();
                }
                HubAction::CommandPalette { open: opening }
            }
            DesktopChord::SuperQ => {
                let opening = !self.quick_settings.is_open();
                if opening {
                    self.dismiss_transient_overlays();
                    self.quick_settings.open();
                } else {
                    self.quick_settings.close();
                }
                HubAction::QuickSettings { open: opening }
            }
        }
    }

    /// Advance time-based engines (notification toasts, sensitive clipboard expiry,
    /// and idle-lock timer). If the idle timer engages the lock screen, transient
    /// overlays are dismissed automatically.
    pub fn tick(&mut self, now_ms: u64) -> LockPhase {
        let _ = self.notifications.tick(now_ms);
        let _ = self.clipboard.expire(now_ms);
        let _ = self.continuity.expire_offers(now_ms);
        let was_locked = self.lock.is_locked();
        let phase = self.lock.tick(now_ms);
        if !was_locked && self.lock.is_locked() {
            self.dismiss_transient_overlays();
        }
        phase
    }

    /// Attempt to unlock the session via `LockScreenState::attempt_unlock`.
    pub fn unlock(
        &mut self,
        submitted_token: &[u8],
        expected_token: &[u8],
        now_ms: u64,
    ) -> UnlockOutcome {
        self.lock
            .attempt_unlock(submitted_token, expected_token, now_ms)
    }

    /// Capture a `SessionSnapshot` of the current Spaces, windows, focus, and scratchpads.
    pub fn capture_session(&self) -> SessionSnapshot {
        let mut space_names = Vec::with_capacity(self.spaces.len());
        for idx in 0..self.spaces.len() {
            if let Some(slot) = self.spaces.get(idx) {
                space_names.push(String::from(slot.name()));
            }
        }

        let focused_id = self.switcher.focused();
        let mut windows = Vec::with_capacity(self.windows.len());
        for win in &self.windows {
            let placement = match win.floating_rect {
                Some(r) => WindowPlacement::Floating(r),
                None => WindowPlacement::Tiled,
            };
            windows.push(WindowSnapshot {
                app_id: win.app_name.clone(),
                space: win.space as usize,
                placement,
                focused: focused_id == Some(win.id),
            });
        }

        let mut scratchpads = Vec::with_capacity(self.scratchpads.len());
        for idx in 0..self.scratchpads.len() {
            if let Some(slot) = self.scratchpads.slot(idx) {
                let geom = slot.effective_geometry(self.work_area);
                scratchpads.push(ScratchpadSnapshot {
                    name: String::from(slot.name),
                    app_id: String::from(slot.name),
                    visible: slot.visible,
                    rect: session_restore::Rect::new(geom.x, geom.y, geom.w, geom.h),
                });
            }
        }

        SessionSnapshot {
            active_space: self.spaces.active_index(),
            space_names,
            windows,
            scratchpads,
        }
    }

    /// Serialize the current desktop state into a checksum-protected `SXSESS 1` payload.
    pub fn save_session(&self) -> String {
        let snap = self.capture_session();
        session_restore::encode_session(&snap)
    }

    /// Decode, clamp to current screen bounds, and apply a serialized `SXSESS 1` session
    /// into this `DesktopHub`, rebuilding Spaces, windows, focus, and scratchpad state.
    pub fn restore_session_from_str(&mut self, payload: &str) -> Result<SessionSnapshot, DecodeError> {
        let snap = session_restore::restore_session(payload, self.screen_rect)?;
        self.apply_session_snapshot(&snap);
        Ok(snap)
    }

    /// Apply a clamped `SessionSnapshot` into `SpacesManager`, `WindowSwitcher`, `windows`,
    /// and `ScratchpadManager`.
    pub fn apply_session_snapshot(&mut self, snap: &SessionSnapshot) {
        self.dismiss_transient_overlays();

        // 1. Rebuild SpacesManager to match snapshot names and active Space.
        let mut new_spaces = SpacesManager::new();
        // Reset default 4 spaces or adjust count to match snap.space_names.
        let target_count = snap.space_names.len().clamp(1, spaces_mgr::MAX_SPACES);
        while new_spaces.len() > target_count {
            let last = new_spaces.len() - 1;
            let _ = new_spaces.close_empty(last);
        }
        while new_spaces.len() < target_count {
            let _ = new_spaces.create(None);
        }
        for (idx, name) in snap.space_names.iter().take(target_count).enumerate() {
            let _ = new_spaces.rename(idx, name);
        }
        let clamped_active = snap.active_space.min(new_spaces.len().saturating_sub(1));
        let _ = new_spaces.switch_to(clamped_active);
        self.spaces = new_spaces;

        // 2. Rebuild windows and MRU switcher order, promoting focused window last.
        self.windows.clear();
        self.switcher = WindowSwitcher::new();
        let mut focused_window_id: Option<u64> = None;

        for w in &snap.windows {
            let id = self.next_restored_window_id;
            self.next_restored_window_id = self.next_restored_window_id.saturating_add(1);
            let app_id = app_id_from_name(&w.app_id);
            let space = (w.space.min(self.spaces.len().saturating_sub(1))) as u8;
            let desktop_win = match w.placement {
                WindowPlacement::Tiled => DesktopWindow::tiled(
                    id,
                    app_id,
                    &w.app_id,
                    &w.app_id,
                    space,
                    self.screen_rect.w,
                    self.screen_rect.h,
                ),
                WindowPlacement::Floating(r) => {
                    DesktopWindow::floating(id, app_id, &w.app_id, &w.app_id, space, r)
                }
            };
            self.register_window(desktop_win, false);
            if w.focused {
                focused_window_id = Some(id);
            }
        }
        if let Some(fid) = focused_window_id {
            self.focus_window(fid);
        }

        // 3. Restore matching scratchpad geometries and visibility.
        let active_space = self.spaces.active_index() as u8;
        for sp in &snap.scratchpads {
            if let Some(slot_idx) = self.scratchpads.find_by_name(&sp.name) {
                let geom = scratchpad::Rect::new(sp.rect.x, sp.rect.y, sp.rect.w, sp.rect.h);
                self.scratchpads.set_slot_geometry(slot_idx, geom);
                let currently_visible = self
                    .scratchpads
                    .slot(slot_idx)
                    .is_some_and(|s| s.visible);
                if sp.visible != currently_visible {
                    let _ = self.scratchpads.toggle(slot_idx, active_space, self.work_area);
                }
            }
        }

        self.sync_space_window_counts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_tab_cycles_and_commits_mru_order() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        assert!(hub.register_window(
            DesktopWindow::tiled(10, 1, "Spindle", "Terminal", 0, 1200, 800),
            true
        ));
        assert!(hub.register_window(
            DesktopWindow::tiled(20, 2, "Quil", "Editor", 0, 1200, 800),
            true
        ));
        assert!(hub.register_window(
            DesktopWindow::tiled(30, 3, "Kaleidoscope", "Browser", 0, 1200, 800),
            true
        ));
        // MRU order: [30, 20, 10]
        assert_eq!(hub.switcher.focused(), Some(30));

        // Alt+Tab previews second MRU window (20).
        let act1 = hub.dispatch_desktop_chord(DesktopChord::AltTab, 1_100);
        assert_eq!(act1, HubAction::Switcher(SwitcherAction::Preview(20)));
        assert!(hub.switcher.is_active());

        // Second Alt+Tab previews third MRU window (10).
        let act2 = hub.dispatch_desktop_chord(DesktopChord::AltTab, 1_200);
        assert_eq!(act2, HubAction::Switcher(SwitcherAction::Preview(10)));

        // Releasing Alt commits window 10 to MRU head.
        let commit = hub.dispatch_desktop_chord(DesktopChord::AltRelease, 1_300);
        assert_eq!(commit, HubAction::Switcher(SwitcherAction::Commit(10)));
        assert_eq!(hub.switcher.focused(), Some(10));
        assert!(!hub.switcher.is_active());
    }

    #[test]
    fn super_v_clipboard_overlay_and_sensitive_expiry() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.clipboard.push("hello world", "Spindle", false, 1_000);
        hub.clipboard.push("s3cr3t-token", "Chastity", true, 1_000);
        assert_eq!(hub.clipboard.len(), 2);

        // Open clipboard overlay before sensitive TTL (30_000 ms) expires.
        let open = hub.dispatch_desktop_chord(DesktopChord::SuperV, 5_000);
        assert_eq!(
            open,
            HubAction::ClipboardOverlay {
                visible: true,
                entry_count: 2
            }
        );
        assert!(hub.is_clipboard_overlay_open());

        // Escape dismisses clipboard overlay.
        let esc = hub.dispatch_desktop_chord(DesktopChord::Escape, 5_500);
        assert_eq!(
            esc,
            HubAction::ClipboardOverlay {
                visible: false,
                entry_count: 2
            }
        );
        assert!(!hub.is_clipboard_overlay_open());

        // After 30s, Super+V auto-expires sensitive token before showing count.
        let reopen = hub.dispatch_desktop_chord(DesktopChord::SuperV, 32_000);
        assert_eq!(
            reopen,
            HubAction::ClipboardOverlay {
                visible: true,
                entry_count: 1
            }
        );
    }

    #[test]
    fn super_grave_toggles_spindle_scratchpad_across_spaces() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let show = hub.dispatch_desktop_chord(DesktopChord::SuperGrave, 1_100);
        match show {
            HubAction::Scratchpad(ScratchpadAction::Show {
                slot,
                name,
                space,
                geometry,
                ..
            }) => {
                assert_eq!(slot, 0);
                assert_eq!(name, "Spindle");
                assert_eq!(space, 0);
                assert!(geometry.w > 0 && geometry.h > 0);
            }
            other => panic!("expected Scratchpad::Show, got {other:?}"),
        }

        // Pressing Super+Grave again on same Space hides it.
        let hide = hub.dispatch_desktop_chord(DesktopChord::SuperGrave, 1_200);
        assert!(matches!(
            hide,
            HubAction::Scratchpad(ScratchpadAction::Hide {
                slot: 0,
                name: "Spindle",
                ..
            })
        ));
    }

    #[test]
    fn super_o_toggles_overview_with_space_windows() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.register_window(
            DesktopWindow::tiled(1, 1, "Spindle", "Shell", 0, 1280, 720),
            true,
        );
        hub.register_window(
            DesktopWindow::tiled(2, 2, "Quil", "Notes", 0, 1280, 720),
            false,
        );
        hub.register_window(
            DesktopWindow::tiled(3, 3, "Kaleidoscope", "Docs", 1, 1280, 720),
            false,
        );

        let open = hub.dispatch_desktop_chord(DesktopChord::SuperO, 1_100);
        assert_eq!(
            open,
            HubAction::Overview {
                active: true,
                visible_windows: 2
            }
        );
        assert!(hub.is_overview_active());
        assert_eq!(hub.overview.space_targets().len(), 4);

        // Switching Space while Overview is active updates visible thumbnails.
        let sw = hub.dispatch_desktop_chord(DesktopChord::SuperSpace(1), 1_200);
        assert_eq!(sw, HubAction::SpaceSwitched { index: 1 });
        assert_eq!(hub.overview.slots().len(), 1);

        // Second Super+O closes Overview.
        let close = hub.dispatch_desktop_chord(DesktopChord::SuperO, 1_300);
        assert_eq!(
            close,
            HubAction::Overview {
                active: false,
                visible_windows: 0
            }
        );
        assert!(!hub.is_overview_active());
    }

    #[test]
    fn super_d_toggles_dnd_and_suppresses_normal_toasts() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        assert_eq!(hub.notifications.dnd_mode(), DndMode::Off);

        let on = hub.dispatch_desktop_chord(DesktopChord::SuperD, 1_100);
        assert_eq!(
            on,
            HubAction::DndToggled {
                mode: DndMode::Manual
            }
        );

        let normal = hub
            .notifications
            .post("Bell", "Reminder", "Standup", Urgency::Normal, 1_200, 600, None);
        assert!(!normal.show_toast);
        assert!(normal.suppressed_by_dnd);

        let crit = hub.notifications.post(
            "Kernel",
            "Thermal",
            "CPU hot",
            Urgency::Critical,
            1_300,
            600,
            None,
        );
        assert!(crit.show_toast);

        let off = hub.dispatch_desktop_chord(DesktopChord::SuperD, 1_400);
        assert_eq!(off, HubAction::DndToggled { mode: DndMode::Off });
    }

    #[test]
    fn super_l_locks_fences_chords_and_unlocks_cleanly() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.register_window(
            DesktopWindow::tiled(1, 1, "Spindle", "Shell", 0, 1280, 720),
            true,
        );
        hub.dispatch_desktop_chord(DesktopChord::SuperO, 1_100);
        assert!(hub.is_overview_active());

        // Super+L dismisses overview and locks immediately.
        let locked = hub.dispatch_desktop_chord(DesktopChord::SuperL, 1_200);
        assert_eq!(locked, HubAction::Locked);
        assert!(hub.is_locked());
        assert!(!hub.is_overview_active());

        // All other desktop chords are fenced while locked.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperV, 1_300),
            HubAction::LockedOut
        );
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::AltTab, 1_400),
            HubAction::LockedOut
        );
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperD, 1_500),
            HubAction::LockedOut
        );

        // Wrong token fails; correct token unlocks.
        assert!(matches!(
            hub.unlock(b"wrong", b"pass1234", 1_600),
            UnlockOutcome::Failed {
                failed_attempts: 1,
                ..
            }
        ));
        assert_eq!(
            hub.unlock(b"pass1234", b"pass1234", 1_700),
            UnlockOutcome::Unlocked
        );
        assert!(!hub.is_locked());

        // Chords work again after unlock.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperD, 1_800),
            HubAction::DndToggled {
                mode: DndMode::Manual
            }
        );
    }

    #[test]
    fn session_save_and_restore_round_trip() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        let extra = hub.spaces.create(Some("Lab & AI")).unwrap();
        assert_eq!(extra, 4);
        hub.dispatch_desktop_chord(DesktopChord::SuperSpace(2), 1_050);

        hub.register_window(
            DesktopWindow::tiled(101, 1, "Spindle", "Term", 0, 1200, 800),
            false,
        );
        hub.register_window(
            DesktopWindow::floating(
                102,
                2,
                "Quil",
                "Spec",
                2,
                session_restore::Rect::new(140, 90, 960, 640),
            ),
            true,
        );
        // Toggle Spindle scratchpad visible and customize its geometry.
        hub.dispatch_desktop_chord(DesktopChord::SuperGrave, 1_100);
        hub.scratchpads
            .set_slot_geometry(0, scratchpad::Rect::new(200, 24, 1400, 560));

        let encoded = hub.save_session();
        assert!(encoded.starts_with("SXSESS 1\n"));
        assert!(encoded.contains("FNV1A "));

        // Restore into a fresh DesktopHub with a smaller screen to verify clamping too.
        let mut restored_hub = DesktopHub::new(1280, 720, 2_000);
        let applied = restored_hub
            .restore_session_from_str(&encoded)
            .expect("valid session payload must restore cleanly");

        assert_eq!(restored_hub.spaces.len(), 5);
        assert_eq!(restored_hub.spaces.active_index(), 2);
        assert_eq!(restored_hub.spaces.get(4).unwrap().name(), "Lab & AI");
        assert_eq!(restored_hub.windows().len(), 2);
        assert_eq!(restored_hub.spaces.get(0).unwrap().window_count, 1);
        assert_eq!(restored_hub.spaces.get(2).unwrap().window_count, 1);

        // Focused window on Space 2 (Quil) is restored as MRU head.
        let focused_id = restored_hub.switcher.focused().expect("focused window");
        let focused_win = restored_hub
            .windows()
            .iter()
            .find(|w| w.id == focused_id)
            .unwrap();
        assert_eq!(focused_win.app_name, "Quil");
        assert_eq!(focused_win.space, 2);

        // Scratchpad visibility preserved and width clamped to 1280.
        let sp0 = restored_hub.scratchpads.slot(0).unwrap();
        assert!(sp0.visible);
        assert!(sp0.saved_geometry.unwrap().w <= 1280);
        assert_eq!(applied.active_space, 2);

        // Tampered checksum is rejected.
        let mut tampered = encoded;
        tampered.push_str("WIN evil 0 T 0\n");
        assert!(restored_hub.restore_session_from_str(&tampered).is_err());
    }

    #[test]
    fn desktop_hub_applies_window_rules_and_tracks_multi_monitor_hotplug() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.window_rules.add_rule(
            WindowRule::new(0, "float-spindle-prefs", MatchSpec::app_exact("Spindle"))
                .with_priority(10)
                .with_actions(&[
                    RuleAction::Float,
                    RuleAction::PreferredSize(800, 600),
                    RuleAction::CenterOnMonitor,
                    RuleAction::PinWorkspace(2),
                    RuleAction::FocusStealGuard,
                ]),
        );

        let mut win = DesktopWindow::tiled(201, 1, "Spindle", "Preferences", 0, 1200, 800);
        let actions = hub.apply_window_rules(&mut win);
        assert!(actions.is_floating());
        assert!(actions.blocks_focus_steal());
        assert_eq!(win.space, 2);
        assert_eq!(
            win.floating_rect,
            Some(session_restore::Rect::new(560, 240, 800, 600))
        );

        // Connect external monitor, bind workspace 5, attach window, disconnect & reconnect.
        hub.monitor_workspaces
            .connect_monitor(1, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false)
            .unwrap();
        hub.monitor_workspaces.bind_workspace(5, "External", 1).unwrap();
        hub.monitor_workspaces.attach_window(201, 5).unwrap();
        assert_eq!(hub.monitor_workspaces.window_monitor(201), Some(1));

        let disc = hub.monitor_workspaces.disconnect_monitor(1).unwrap();
        assert_eq!(disc.fallback_monitor, 0);
        assert_eq!(hub.monitor_workspaces.window_monitor(201), Some(0));

        let rec = hub
            .monitor_workspaces
            .connect_monitor(1, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false)
            .unwrap();
        assert_eq!(rec.restored_workspaces, alloc::vec![5]);
        assert_eq!(hub.monitor_workspaces.window_monitor(201), Some(1));
    }

    #[test]
    fn desktop_hub_command_palette_and_quick_settings_integration() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);
        hub.register_window(
            DesktopWindow::tiled(501, 1, "Spindle", "Kernel Console", 0, 1280, 720),
            true,
        );
        hub.register_window(
            DesktopWindow::tiled(502, 2, "Quil", "Architecture Notes", 1, 1280, 720),
            false,
        );

        // Super+Space opens the universal command palette and syncs windows/workspaces.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperSpacePalette, 1_100),
            HubAction::CommandPalette { open: true }
        );
        assert!(hub.command_palette.is_open());
        assert_eq!(
            hub.command_palette.active_trigger(),
            Some(PaletteTrigger::SuperSpace)
        );

        // Fuzzy search for "an" / "arch" finds "Architecture Notes" and focuses it on execute.
        hub.command_palette.set_query("arch");
        let action = hub
            .command_palette
            .execute_selected(1_200)
            .expect("must match Architecture Notes");
        assert_eq!(action, PaletteAction::FocusWindow(502));
        assert!(!hub.command_palette.is_open());
        assert_eq!(
            hub.apply_palette_action(&action, 1_200),
            HubAction::Switcher(SwitcherAction::Commit(502))
        );
        assert_eq!(hub.switcher.focused(), Some(502));

        // Super+K opens palette; executing ToggleDnd syncs both NotificationCenter and QuickSettings.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperK, 1_300),
            HubAction::CommandPalette { open: true }
        );
        hub.command_palette.set_query("dnd");
        let dnd_action = hub
            .command_palette
            .execute_selected(1_350)
            .expect("must match Toggle Do Not Disturb");
        assert_eq!(dnd_action, PaletteAction::System(SystemActionKind::ToggleDnd));
        assert_eq!(
            hub.apply_palette_action(&dnd_action, 1_350),
            HubAction::DndToggled {
                mode: DndMode::Manual
            }
        );
        assert!(hub.quick_settings.tile_enabled(QuickTile::DoNotDisturb));

        // Super+Q opens Quick Settings; Airplane Mode + slider clamping update status pill.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::SuperQ, 1_400),
            HubAction::QuickSettings { open: true }
        );
        assert!(hub.quick_settings.is_open());
        hub.quick_settings.set_tile(QuickTile::AirplaneMode, true);
        hub.quick_settings.set_slider(QuickSlider::Volume, 150);
        assert_eq!(hub.quick_settings.slider_value(QuickSlider::Volume), 100);
        assert_eq!(
            hub.quick_settings.status_pill().format_compact(),
            "Air | Vol 100% | DND | Bal | Shield"
        );

        // Escape dismisses Quick Settings cleanly.
        assert_eq!(
            hub.dispatch_desktop_chord(DesktopChord::Escape, 1_500),
            HubAction::QuickSettings { open: false }
        );
        assert!(!hub.quick_settings.is_open());
    }

    #[test]
    fn desktop_hub_oobe_hotswap_and_x9_continuity_summaries() {
        let mut hub = DesktopHub::new(1920, 1080, 1_000);

        // OOBE starts at Welcome with 60 seconds remaining.
        let oobe0 = hub.oobe_summary();
        assert_eq!(oobe0.step, OobeStep::Welcome);
        assert_eq!(oobe0.estimated_seconds_remaining, 60);
        assert!(!oobe0.completed);
        hub.oobe.next_step().unwrap();
        assert_eq!(hub.oobe_summary().step, OobeStep::LanguageKeymap);
        assert_eq!(hub.oobe_summary().estimated_seconds_remaining, 55);

        // Hotswap boot menu summary reflects rollback selection.
        let boot0 = hub.hotswap_boot_summary();
        assert_eq!(boot0.active_slot, BootSlotId::SlotA);
        assert_eq!(boot0.selected_slot, BootSlotId::SlotA);
        assert!(!boot0.pending_reboot_confirmation);
        hub.boot_menu.select_rollback(Some("Verify rollback")).unwrap();
        let boot1 = hub.hotswap_boot_summary();
        assert_eq!(boot1.selected_slot, BootSlotId::SlotB);
        assert!(boot1.pending_reboot_confirmation);

        // X9 Continuity summary reflects peers, pending offers, and tick() TTL expiration.
        hub.continuity
            .register_peer(X9Peer::new(
                7,
                "SilkPad",
                X9DeviceClass::Tablet,
                Some(ScreenEdge::Right),
                true,
                1_000,
            ))
            .unwrap();
        hub.continuity
            .offer_clipboard(7, "text/plain", 42, Some(2_000), 1_000)
            .unwrap();
        let c1 = hub.continuity_summary();
        assert_eq!(c1.trusted_peers, 1);
        assert_eq!(c1.pending_clipboard_offers, 1);
        assert_eq!(c1.drag_state_label, "Idle");

        // Advancing hub.tick() past TTL expires the pending clipboard offer.
        let _ = hub.tick(3_500);
        assert_eq!(hub.continuity_summary().pending_clipboard_offers, 0);
    }
}
