// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Unified Event Router for Silk Shell.
//!
//! `ShellEventRouter` is the single deterministic event-dispatch hub over `DesktopHub`.
//! It routes compositor, input, hotplug, palette, and Collar consent events into
//! `DesktopHub` subsystems (`window_rules`, `monitor_workspaces`, `command_palette`,
//! `quick_settings`, `notifications`, `switcher`, `clipboard`, `scratchpads`, `lock`)
//! and emits structured `ShellEffect` records for the compositor / IPC layer.

#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{
    DesktopChord, DesktopHub, DesktopWindow, DndMode, HubAction, MonitorError, MonitorId,
    MonitorRect, PaletteAction, PaletteTrigger, QuickTile, ScratchpadAction, SwitcherAction,
    SystemActionKind, Urgency, WindowId, WorkspaceId, session_restore,
};

/// Maximum number of queued Collar consent prompts (matches `collar_card::MAX_PENDING_CARDS`).
pub const MAX_QUEUED_COLLAR_PROMPTS: usize = 16;

/// Canonical SexOS system IPC command emitted when the Universal Command Palette
/// executes a system action that must cross into the compositor or kernel/service layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemIpcCommand {
    /// Canonical SexOS `graft` — grant a scoped Collar right.
    Graft,
    /// Canonical SexOS `prune` — revoke a scoped Collar right.
    Prune,
    /// Canonical SexOS `hotswap` — live-update a running service.
    Hotswap,
    /// Canonical SexOS `Reboot` — power-cycle the system cleanly.
    Reboot,
    /// Suspend the system to low-power sleep.
    Sleep,
    /// Capture a desktop screenshot to clipboard/storage.
    Screenshot,
}

impl SystemIpcCommand {
    /// Canonical SexOS verb label for IPC/audit logging.
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Graft => "graft",
            Self::Prune => "prune",
            Self::Hotswap => "hotswap",
            Self::Reboot => "Reboot",
            Self::Sleep => "sleep",
            Self::Screenshot => "screenshot",
        }
    }
}

/// User decision on a pending Collar consent prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollarDecision {
    /// Grant the requested right once (`graft` ephemeral).
    ApproveOnce,
    /// Grant and persist a Collar rule (`graft` persistent).
    ApproveRemember,
    /// Deny / refuse the requested right (`prune` / reject).
    Deny,
}

impl CollarDecision {
    /// Canonical SexOS Collar action verb corresponding to this decision.
    pub const fn canonical_verb(self) -> &'static str {
        match self {
            Self::ApproveOnce | Self::ApproveRemember => "graft",
            Self::Deny => "prune",
        }
    }
}

/// Reason a Collar consent prompt was deferred instead of immediately stealing focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollarDeferReason {
    /// Session is locked; interactive consent cards cannot display over the lock screen.
    SessionLocked,
    /// Do-Not-Disturb is active; prompt is queued without stealing focus.
    DoNotDisturb,
    /// Another Collar consent card is already active; prompt is queued FIFO.
    PromptAlreadyActive,
}

/// A tracked Collar consent prompt managed by `CollarConsentRouter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollarPromptEntry {
    pub prompt_id: u64,
    pub app_id: String,
    pub capability: String,
    pub requested_at_ms: u64,
    pub deferred_by_dnd: bool,
}

/// Deterministic Collar consent queue with active card + DND/focus awareness.
#[derive(Clone, Debug, Default)]
pub struct CollarConsentState {
    next_prompt_id: u64,
    active: Option<CollarPromptEntry>,
    queue: Vec<CollarPromptEntry>,
    previous_focused_window: Option<WindowId>,
}

impl CollarConsentState {
    pub fn new() -> Self {
        Self {
            next_prompt_id: 1,
            active: None,
            queue: Vec::new(),
            previous_focused_window: None,
        }
    }

    #[inline]
    pub fn active_prompt(&self) -> Option<&CollarPromptEntry> {
        self.active.as_ref()
    }

    #[inline]
    pub fn queued_prompts(&self) -> &[CollarPromptEntry] {
        &self.queue
    }

    #[inline]
    pub fn pending_count(&self) -> usize {
        self.queue.len() + usize::from(self.active.is_some())
    }

    #[inline]
    pub fn previous_focused_window(&self) -> Option<WindowId> {
        self.previous_focused_window
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_prompt_id;
        self.next_prompt_id = self.next_prompt_id.saturating_add(1);
        id
    }
}

/// Optional geometry/primary profile registered for a monitor before hotplug connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorProfile {
    pub monitor_id: MonitorId,
    pub name: String,
    pub rect: MonitorRect,
    pub make_primary: bool,
}

/// Unified Silk Shell input event handled by `ShellEventRouter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// A new client window mapped in the compositor.
    WindowOpened {
        id: WindowId,
        app_id: String,
        title: String,
    },
    /// A desktop keyboard chord was pressed (or released for `AltRelease`).
    KeyChord(DesktopChord),
    /// A physical monitor was connected or disconnected.
    MonitorHotplug {
        monitor_id: MonitorId,
        connected: bool,
    },
    /// The user executed an action from the Universal Command Palette.
    PaletteExecute(PaletteAction),
    /// An application requested a Collar-guarded capability.
    CollarPrompt {
        app_id: String,
        capability: String,
    },
    /// The user decided on an active or queued Collar consent prompt.
    CollarDecide {
        prompt_id: u64,
        decision: CollarDecision,
    },
}

/// Structured side-effect emitted by `ShellEventRouter::dispatch` for the compositor / IPC layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEffect {
    /// Place a newly mapped window on its resolved workspace/monitor with rule geometry.
    WindowPlaced {
        id: WindowId,
        workspace: WorkspaceId,
        monitor: MonitorId,
        floating: bool,
        rect: Option<session_restore::Rect>,
        opacity: Option<u8>,
        focused: bool,
    },
    /// Focus a specific window in the compositor.
    FocusWindow(WindowId),
    /// A window's unsolicited focus request was blocked by `FocusStealGuard` or modal policy.
    FocusStealBlocked {
        id: WindowId,
        app_id: String,
    },
    /// Toggle Universal Command Palette overlay visibility.
    SetPaletteVisible {
        open: bool,
        trigger: Option<PaletteTrigger>,
    },
    /// Toggle Quick Settings Control Center visibility.
    SetQuickSettingsVisible {
        open: bool,
    },
    /// Toggle Clipboard History overlay visibility.
    SetClipboardVisible {
        visible: bool,
        entry_count: usize,
    },
    /// Execute a scratchpad show/hide transition.
    Scratchpad(ScratchpadAction),
    /// Execute an MRU window switcher preview/commit/cancel transition.
    Switcher(SwitcherAction),
    /// Toggle Mission Control / Overview visibility.
    SetOverviewVisible {
        active: bool,
        visible_windows: usize,
    },
    /// Active workspace changed.
    WorkspaceSwitched {
        workspace: WorkspaceId,
        monitor: MonitorId,
    },
    /// Do-Not-Disturb mode changed.
    DndChanged {
        mode: DndMode,
    },
    /// Engage the Silk Shell lock screen.
    LockSession,
    /// Input event was fenced because the session is locked.
    InputBlockedLocked,
    /// A monitor disconnected and its workspaces migrated to the fallback monitor.
    MonitorDisconnected {
        monitor_id: MonitorId,
        fallback_monitor: MonitorId,
        migrated_workspaces: Vec<WorkspaceId>,
        migrated_windows: Vec<WindowId>,
    },
    /// A monitor connected (or reconnected) and restored its home workspaces.
    MonitorConnected {
        monitor_id: MonitorId,
        restored_workspaces: Vec<WorkspaceId>,
        restored_windows: Vec<WindowId>,
    },
    /// A monitor hotplug transition was rejected (e.g., last connected monitor).
    MonitorHotplugRejected {
        monitor_id: MonitorId,
        connected: bool,
        error: MonitorError,
    },
    /// Forward a canonical SexOS system command (`graft`, `prune`, `hotswap`, `Reboot`, etc.) to IPC.
    SystemIpc(SystemIpcCommand),
    /// Launch an application selected in the Universal Command Palette.
    LaunchApp(String),
    /// Open a Tatami settings page selected in the Universal Command Palette.
    OpenSetting(String),
    /// Paste a clipboard history entry by index.
    PasteClipboard(usize),
    /// Copy a calculated value into the clipboard.
    CopyToClipboard(String),
    /// Present an interactive Collar consent card immediately.
    PresentCollarCard {
        prompt_id: u64,
        app_id: String,
        capability: String,
        steals_focus: bool,
    },
    /// Queue a Collar consent prompt without stealing focus (DND, locked, or card already active).
    CollarPromptDeferred {
        prompt_id: u64,
        app_id: String,
        capability: String,
        reason: CollarDeferReason,
    },
    /// Forward a resolved Collar consent decision to the Collar IPC server.
    CollarDecisionIpc {
        prompt_id: u64,
        app_id: String,
        capability: String,
        decision: CollarDecision,
    },
}

/// Stable 32-bit FNV-1a hash of an `app_id` string for `DesktopWindow::app_id`.
fn hash_app_id(app_id: &str) -> u32 {
    let h = session_restore::fnv1a_64(app_id.as_bytes());
    let folded = ((h >> 32) ^ h) as u32;
    if folded == 0 { 1 } else { folded }
}

/// Single deterministic event-dispatch hub over `DesktopHub`.
pub struct ShellEventRouter {
    hub: DesktopHub,
    collar: CollarConsentState,
    monitor_profiles: Vec<MonitorProfile>,
}

impl ShellEventRouter {
    /// Wrap an existing `DesktopHub` in a `ShellEventRouter`.
    pub fn new(hub: DesktopHub) -> Self {
        Self {
            hub,
            collar: CollarConsentState::new(),
            monitor_profiles: Vec::new(),
        }
    }

    /// Construct a fresh `ShellEventRouter` with a new `DesktopHub` for `(screen_w, screen_h)`.
    pub fn with_screen(screen_w: u32, screen_h: u32, now_ms: u64) -> Self {
        Self::new(DesktopHub::new(screen_w, screen_h, now_ms))
    }

    #[inline]
    pub fn hub(&self) -> &DesktopHub {
        &self.hub
    }

    #[inline]
    pub fn hub_mut(&mut self) -> &mut DesktopHub {
        &mut self.hub
    }

    #[inline]
    pub fn collar(&self) -> &CollarConsentState {
        &self.collar
    }

    /// Register preferred monitor metadata (name, geometry, primary flag) used when
    /// `ShellEvent::MonitorHotplug { monitor_id, connected: true }` arrives.
    pub fn register_monitor_profile(
        &mut self,
        monitor_id: MonitorId,
        name: &str,
        rect: MonitorRect,
        make_primary: bool,
    ) {
        let profile = MonitorProfile {
            monitor_id,
            name: String::from(name),
            rect,
            make_primary,
        };
        if let Some(existing) = self
            .monitor_profiles
            .iter_mut()
            .find(|p| p.monitor_id == monitor_id)
        {
            *existing = profile;
        } else {
            self.monitor_profiles.push(profile);
        }
    }

    /// Deterministically dispatch a single `ShellEvent` at `now_ms` and return the ordered
    /// list of `ShellEffect`s for the compositor / IPC layer.
    pub fn dispatch(&mut self, event: ShellEvent, now_ms: u64) -> Vec<ShellEffect> {
        match event {
            ShellEvent::WindowOpened { id, app_id, title } => {
                self.handle_window_opened(id, app_id, title)
            }
            ShellEvent::KeyChord(chord) => self.handle_key_chord(chord, now_ms),
            ShellEvent::MonitorHotplug {
                monitor_id,
                connected,
            } => self.handle_monitor_hotplug(monitor_id, connected),
            ShellEvent::PaletteExecute(action) => self.handle_palette_execute(action, now_ms),
            ShellEvent::CollarPrompt { app_id, capability } => {
                self.handle_collar_prompt(app_id, capability, now_ms)
            }
            ShellEvent::CollarDecide {
                prompt_id,
                decision,
            } => self.handle_collar_decide(prompt_id, decision, now_ms),
        }
    }

    // ── Event Handlers ───────────────────────────────────────────────────────

    fn handle_window_opened(
        &mut self,
        id: WindowId,
        app_id: String,
        title: String,
    ) -> Vec<ShellEffect> {
        if id == 0 {
            return Vec::new();
        }

        let default_ws = self
            .hub
            .monitor_workspaces
            .focused_workspace()
            .unwrap_or(self.hub.spaces.active_index() as WorkspaceId);
        let screen = self.hub.screen_rect();

        let mut win = DesktopWindow::tiled(
            id,
            hash_app_id(&app_id),
            &app_id,
            &title,
            default_ws,
            screen.w,
            screen.h,
        );

        let actions = self.hub.apply_window_rules(&mut win);

        // Resolve target workspace in MonitorWorkspaceManager.
        // Honor explicit PinWorkspace if it exists in monitor_workspaces (even beyond spaces.len()),
        // otherwise fall back to `win.space` or the focused workspace.
        let target_ws = match actions.pin_workspace {
            Some(pinned) if self.hub.monitor_workspaces.workspace(pinned).is_some() => pinned,
            _ if self.hub.monitor_workspaces.workspace(win.space).is_some() => win.space,
            _ => default_ws,
        };

        let target_monitor = self
            .hub
            .monitor_workspaces
            .workspace(target_ws)
            .map(|ws| ws.current_monitor)
            .or_else(|| self.hub.monitor_workspaces.focused_monitor())
            .or_else(|| self.hub.monitor_workspaces.primary_monitor_id())
            .unwrap_or(0);

        // Re-center floating window onto the target monitor's geometry when requested.
        if actions.center_on_monitor && actions.is_floating() {
            if let Some(mon) = self.hub.monitor_workspaces.monitor(target_monitor) {
                let w = win.width.clamp(1, mon.rect.width.max(1));
                let h = win.height.clamp(1, mon.rect.height.max(1));
                let x = mon.rect.x + ((mon.rect.width.saturating_sub(w)) / 2) as i32;
                let y = mon.rect.y + ((mon.rect.height.saturating_sub(h)) / 2) as i32;
                win.floating_rect = Some(session_restore::Rect::new(x, y, w, h));
            }
        }

        // Enforce FocusStealGuard (and never steal focus from lock screen or active Collar card).
        let blocked_by_rule = actions.blocks_focus_steal();
        let blocked_by_modal = self.hub.is_locked() || self.collar.active.is_some();
        let focus_allowed = !blocked_by_rule && !blocked_by_modal;

        let floating = win.floating_rect.is_some();
        let rect = win.floating_rect;

        self.hub.register_window(win, focus_allowed);
        let _ = self.hub.monitor_workspaces.attach_window(id, target_ws);

        if let Some(slot) = actions.scratchpad {
            if id <= u32::MAX as u64 {
                let _ = self.hub.scratchpads.bind_window(slot as usize, id as u32);
            }
        }

        let mut effects = Vec::new();
        effects.push(ShellEffect::WindowPlaced {
            id,
            workspace: target_ws,
            monitor: target_monitor,
            floating,
            rect,
            opacity: actions.opacity,
            focused: focus_allowed,
        });

        if focus_allowed {
            effects.push(ShellEffect::FocusWindow(id));
        } else {
            effects.push(ShellEffect::FocusStealBlocked { id, app_id });
        }

        effects
    }

    fn handle_key_chord(&mut self, chord: DesktopChord, now_ms: u64) -> Vec<ShellEffect> {
        let action = self.hub.dispatch_desktop_chord(chord, now_ms);
        self.translate_hub_action(action, now_ms)
    }

    fn handle_monitor_hotplug(
        &mut self,
        monitor_id: MonitorId,
        connected: bool,
    ) -> Vec<ShellEffect> {
        if !connected {
            match self.hub.monitor_workspaces.disconnect_monitor(monitor_id) {
                Ok(report) => {
                    // Keep primary viewport and active Space synchronized with fallback monitor.
                    if let Some(fb) = self
                        .hub
                        .monitor_workspaces
                        .monitor(report.fallback_monitor)
                        .cloned()
                    {
                        if fb.is_primary {
                            self.hub.set_screen_size(fb.rect.width, fb.rect.height);
                        }
                        if let Some(ws) = fb.active_workspace {
                            if (ws as usize) < self.hub.spaces.len() {
                                let _ = self.hub.spaces.switch_to(ws as usize);
                            }
                        }
                    }
                    alloc::vec![ShellEffect::MonitorDisconnected {
                        monitor_id,
                        fallback_monitor: report.fallback_monitor,
                        migrated_workspaces: report.migrated_workspaces,
                        migrated_windows: report.migrated_windows,
                    }]
                }
                Err(error) => alloc::vec![ShellEffect::MonitorHotplugRejected {
                    monitor_id,
                    connected: false,
                    error,
                }],
            }
        } else {
            let (name, rect, make_primary) = self.resolve_monitor_connect_params(monitor_id);
            match self
                .hub
                .monitor_workspaces
                .connect_monitor(monitor_id, &name, rect, make_primary)
            {
                Ok(report) => {
                    if make_primary {
                        self.hub.set_screen_size(rect.width, rect.height);
                    }
                    alloc::vec![ShellEffect::MonitorConnected {
                        monitor_id,
                        restored_workspaces: report.restored_workspaces,
                        restored_windows: report.restored_windows,
                    }]
                }
                Err(error) => alloc::vec![ShellEffect::MonitorHotplugRejected {
                    monitor_id,
                    connected: true,
                    error,
                }],
            }
        }
    }

    fn resolve_monitor_connect_params(
        &self,
        monitor_id: MonitorId,
    ) -> (String, MonitorRect, bool) {
        if let Some(prof) = self
            .monitor_profiles
            .iter()
            .find(|p| p.monitor_id == monitor_id)
        {
            return (prof.name.clone(), prof.rect, prof.make_primary);
        }
        if let Some(existing) = self.hub.monitor_workspaces.monitor(monitor_id) {
            return (existing.name.clone(), existing.rect, existing.is_primary);
        }
        let default_x = self.hub.screen_rect().w as i32;
        (
            format!("DP-{}", monitor_id),
            MonitorRect::new(default_x, 0, 1920, 1080),
            false,
        )
    }

    fn handle_palette_execute(&mut self, action: PaletteAction, now_ms: u64) -> Vec<ShellEffect> {
        if self.hub.is_locked() {
            return alloc::vec![ShellEffect::InputBlockedLocked];
        }

        if self.hub.command_palette.is_open() {
            self.hub.command_palette.close();
        }

        match action {
            PaletteAction::System(SystemActionKind::Graft) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Graft)]
            }
            PaletteAction::System(SystemActionKind::Prune) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Prune)]
            }
            PaletteAction::System(SystemActionKind::Hotswap) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Hotswap)]
            }
            PaletteAction::System(SystemActionKind::Reboot) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Reboot)]
            }
            PaletteAction::System(SystemActionKind::Sleep) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Sleep)]
            }
            PaletteAction::System(SystemActionKind::Screenshot) => {
                alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Screenshot)]
            }
            PaletteAction::System(SystemActionKind::Lock)
            | PaletteAction::System(SystemActionKind::ToggleDnd)
            | PaletteAction::FocusWindow(_)
            | PaletteAction::SwitchWorkspace(_) => {
                let hub_act = self.hub.apply_palette_action(&action, now_ms);
                self.translate_hub_action(hub_act, now_ms)
            }
            PaletteAction::LaunchApp(app) => alloc::vec![ShellEffect::LaunchApp(app)],
            PaletteAction::OpenSetting(setting) => alloc::vec![ShellEffect::OpenSetting(setting)],
            PaletteAction::PasteClipboard(idx) => alloc::vec![ShellEffect::PasteClipboard(idx)],
            PaletteAction::CopyCalculation(val) => {
                self.hub.clipboard.push(&val, "Calculator", false, now_ms);
                alloc::vec![ShellEffect::CopyToClipboard(val)]
            }
        }
    }

    fn handle_collar_prompt(
        &mut self,
        app_id: String,
        capability: String,
        now_ms: u64,
    ) -> Vec<ShellEffect> {
        let prompt_id = self.collar.alloc_id();
        let dnd_active = self.hub.notifications.dnd_mode() != DndMode::Off;
        let locked = self.hub.is_locked();
        let already_active = self.collar.active.is_some();

        let entry = CollarPromptEntry {
            prompt_id,
            app_id: app_id.clone(),
            capability: capability.clone(),
            requested_at_ms: now_ms,
            deferred_by_dnd: dnd_active,
        };

        if locked {
            self.enqueue_collar(entry);
            return alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id,
                app_id,
                capability,
                reason: CollarDeferReason::SessionLocked,
            }];
        }

        if dnd_active {
            // Respect DND: never steal focus during a focus session; queue for review and
            // record a notification entry in NotificationCenter (suppressed by DND).
            let body = format!("{} requested Collar right: {}", app_id, capability);
            let _ = self.hub.notifications.post(
                "Collar",
                "Collar Consent Queued",
                &body,
                Urgency::Normal,
                now_ms,
                5_000,
                None,
            );
            self.enqueue_collar(entry);
            return alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id,
                app_id,
                capability,
                reason: CollarDeferReason::DoNotDisturb,
            }];
        }

        if already_active {
            self.enqueue_collar(entry);
            return alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id,
                app_id,
                capability,
                reason: CollarDeferReason::PromptAlreadyActive,
            }];
        }

        // Present immediately: dismiss non-essential overlays and remember previous focus.
        self.hub.dismiss_transient_overlays();
        self.collar.previous_focused_window = self.hub.switcher.focused();
        self.collar.active = Some(entry);

        alloc::vec![ShellEffect::PresentCollarCard {
            prompt_id,
            app_id,
            capability,
            steals_focus: true,
        }]
    }

    fn handle_collar_decide(
        &mut self,
        prompt_id: u64,
        decision: CollarDecision,
        _now_ms: u64,
    ) -> Vec<ShellEffect> {
        let resolved = if self
            .collar
            .active
            .as_ref()
            .is_some_and(|p| p.prompt_id == prompt_id)
        {
            self.collar.active.take()
        } else if let Some(pos) = self
            .collar
            .queue
            .iter()
            .position(|p| p.prompt_id == prompt_id)
        {
            Some(self.collar.queue.remove(pos))
        } else {
            None
        };

        let Some(entry) = resolved else {
            return Vec::new();
        };

        let mut effects = alloc::vec![ShellEffect::CollarDecisionIpc {
            prompt_id: entry.prompt_id,
            app_id: entry.app_id,
            capability: entry.capability,
            decision,
        }];

        // If no active card remains, promote the next queued prompt when unlocked & DND off,
        // otherwise restore focus to the previously focused window.
        if self.collar.active.is_none() {
            if let Some(promoted) = self.try_promote_next_collar_prompt() {
                effects.push(promoted);
            } else if let Some(prev_win) = self.collar.previous_focused_window.take() {
                if self.hub.focus_window(prev_win) {
                    effects.push(ShellEffect::FocusWindow(prev_win));
                }
            }
        }

        effects
    }

    fn enqueue_collar(&mut self, entry: CollarPromptEntry) {
        if self.collar.queue.len() >= MAX_QUEUED_COLLAR_PROMPTS {
            self.collar.queue.remove(0);
        }
        self.collar.queue.push(entry);
    }

    fn try_promote_next_collar_prompt(&mut self) -> Option<ShellEffect> {
        if self.hub.is_locked()
            || self.hub.notifications.dnd_mode() != DndMode::Off
            || self.collar.active.is_some()
            || self.collar.queue.is_empty()
        {
            return None;
        }
        let next = self.collar.queue.remove(0);
        let effect = ShellEffect::PresentCollarCard {
            prompt_id: next.prompt_id,
            app_id: next.app_id.clone(),
            capability: next.capability.clone(),
            steals_focus: true,
        };
        if self.collar.previous_focused_window.is_none() {
            self.collar.previous_focused_window = self.hub.switcher.focused();
        }
        self.collar.active = Some(next);
        Some(effect)
    }

    fn translate_hub_action(&mut self, action: HubAction, _now_ms: u64) -> Vec<ShellEffect> {
        match action {
            HubAction::None => Vec::new(),
            HubAction::LockedOut => alloc::vec![ShellEffect::InputBlockedLocked],
            HubAction::Locked => alloc::vec![ShellEffect::LockSession],
            HubAction::CommandPalette { open } => alloc::vec![ShellEffect::SetPaletteVisible {
                open,
                trigger: self.hub.command_palette.active_trigger(),
            }],
            HubAction::QuickSettings { open } => {
                alloc::vec![ShellEffect::SetQuickSettingsVisible { open }]
            }
            HubAction::ClipboardOverlay {
                visible,
                entry_count,
            } => alloc::vec![ShellEffect::SetClipboardVisible {
                visible,
                entry_count,
            }],
            HubAction::Scratchpad(act) => alloc::vec![ShellEffect::Scratchpad(act)],
            HubAction::Switcher(act) => {
                let mut effects = alloc::vec![ShellEffect::Switcher(act)];
                if let SwitcherAction::Commit(wid) = act {
                    effects.push(ShellEffect::FocusWindow(wid));
                }
                effects
            }
            HubAction::Overview {
                active,
                visible_windows,
            } => alloc::vec![ShellEffect::SetOverviewVisible {
                active,
                visible_windows,
            }],
            HubAction::DndToggled { mode } => {
                let mut effects = alloc::vec![ShellEffect::DndChanged { mode }];
                // Turning DND off surfaces any queued Collar consent prompt automatically.
                if mode == DndMode::Off {
                    if let Some(promoted) = self.try_promote_next_collar_prompt() {
                        effects.push(promoted);
                    }
                }
                effects
            }
            HubAction::SpaceSwitched { index } => {
                let ws = index as WorkspaceId;
                let monitor = self
                    .hub
                    .monitor_workspaces
                    .focus_workspace(ws)
                    .ok()
                    .or_else(|| self.hub.monitor_workspaces.focused_monitor())
                    .unwrap_or(0);
                alloc::vec![ShellEffect::WorkspaceSwitched {
                    workspace: ws,
                    monitor,
                }]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::window_rules::{MatchSpec, RuleAction, WindowRule};

    #[test]
    fn window_opened_evaluates_rules_assigns_monitor_workspace_and_enforces_focus_guard() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);

        // Attach a second monitor with dedicated workspace 5.
        router.register_monitor_profile(1, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false);
        let conn = router.dispatch(
            ShellEvent::MonitorHotplug {
                monitor_id: 1,
                connected: true,
            },
            1_050,
        );
        assert!(matches!(
            conn.as_slice(),
            [ShellEffect::MonitorConnected { monitor_id: 1, .. }]
        ));
        router
            .hub_mut()
            .monitor_workspaces
            .bind_workspace(5, "Studio", 1)
            .unwrap();

        // Normal editor window opens on primary monitor workspace 0 and receives focus.
        let e1 = router.dispatch(
            ShellEvent::WindowOpened {
                id: 100,
                app_id: String::from("org.sexos.quil"),
                title: String::from("notes.md"),
            },
            1_100,
        );
        assert_eq!(router.hub().switcher.focused(), Some(100));
        assert!(e1.contains(&ShellEffect::FocusWindow(100)));

        // Add declarative rule: float + center + pin to workspace 5 (monitor 1) + FocusStealGuard.
        router.hub_mut().window_rules.add_rule(
            WindowRule::new(0, "pip-studio", MatchSpec::app_exact("org.sexos.bell"))
                .with_priority(20)
                .with_actions(&[
                    RuleAction::Float,
                    RuleAction::PreferredSize(600, 400),
                    RuleAction::CenterOnMonitor,
                    RuleAction::PinWorkspace(5),
                    RuleAction::Opacity(235),
                    RuleAction::FocusStealGuard,
                ]),
        );

        let e2 = router.dispatch(
            ShellEvent::WindowOpened {
                id: 101,
                app_id: String::from("org.sexos.bell"),
                title: String::from("Incoming Alert"),
            },
            1_200,
        );

        // Centered on monitor 1 (1920..4480, 0..1440) -> x = 1920 + (2560-600)/2 = 2900, y = 520.
        assert_eq!(
            e2,
            alloc::vec![
                ShellEffect::WindowPlaced {
                    id: 101,
                    workspace: 5,
                    monitor: 1,
                    floating: true,
                    rect: Some(session_restore::Rect::new(2900, 520, 600, 400)),
                    opacity: Some(235),
                    focused: false,
                },
                ShellEffect::FocusStealBlocked {
                    id: 101,
                    app_id: String::from("org.sexos.bell"),
                },
            ]
        );
        // FocusStealGuard preserved focus on window 100.
        assert_eq!(router.hub().switcher.focused(), Some(100));
        assert_eq!(router.hub().monitor_workspaces.window_workspace(101), Some(5));
        assert_eq!(router.hub().monitor_workspaces.window_monitor(101), Some(1));
    }

    #[test]
    fn key_chord_dispatch_routes_palette_quick_settings_clipboard_scratchpad_and_mru() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);
        router.dispatch(
            ShellEvent::WindowOpened {
                id: 10,
                app_id: String::from("Spindle"),
                title: String::from("Shell"),
            },
            1_010,
        );
        router.dispatch(
            ShellEvent::WindowOpened {
                id: 20,
                app_id: String::from("Quil"),
                title: String::from("Editor"),
            },
            1_020,
        );
        router
            .hub_mut()
            .clipboard
            .push("copied-text", "Quil", false, 1_030);

        // Super+Space -> Universal Command Palette open
        let p_open = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperSpacePalette), 1_100);
        assert_eq!(
            p_open,
            alloc::vec![ShellEffect::SetPaletteVisible {
                open: true,
                trigger: Some(PaletteTrigger::SuperSpace),
            }]
        );
        assert!(router.hub().command_palette.is_open());

        // Super+K -> toggles palette closed
        let p_close = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperK), 1_150);
        assert_eq!(
            p_close,
            alloc::vec![ShellEffect::SetPaletteVisible {
                open: false,
                trigger: None,
            }]
        );

        // Super+Q -> Quick Settings Control Center
        let qs = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperQ), 1_200);
        assert_eq!(
            qs,
            alloc::vec![ShellEffect::SetQuickSettingsVisible { open: true }]
        );
        assert!(router.hub().quick_settings.is_open());

        // Super+V -> Clipboard History overlay
        let clip = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperV), 1_250);
        assert_eq!(
            clip,
            alloc::vec![ShellEffect::SetClipboardVisible {
                visible: true,
                entry_count: 1,
            }]
        );

        // Super+Grave -> Spindle dropdown scratchpad
        let sp = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperGrave), 1_300);
        assert!(matches!(
            sp.as_slice(),
            [ShellEffect::Scratchpad(ScratchpadAction::Show {
                slot: 0,
                name: "Spindle",
                ..
            })]
        ));

        // Alt+Tab + AltRelease -> MRU switcher previews then commits window 10
        let tab = router.dispatch(ShellEvent::KeyChord(DesktopChord::AltTab), 1_350);
        assert_eq!(
            tab,
            alloc::vec![ShellEffect::Switcher(SwitcherAction::Preview(10))]
        );
        let commit = router.dispatch(ShellEvent::KeyChord(DesktopChord::AltRelease), 1_400);
        assert_eq!(
            commit,
            alloc::vec![
                ShellEffect::Switcher(SwitcherAction::Commit(10)),
                ShellEffect::FocusWindow(10),
            ]
        );
        assert_eq!(router.hub().switcher.focused(), Some(10));
    }

    #[test]
    fn monitor_hotplug_migrates_on_disconnect_and_restores_on_reconnect() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);
        router.register_monitor_profile(2, "DP-2", MonitorRect::new(1920, 0, 2560, 1440), false);

        // Connect external monitor 2 and bind workspace 6 with window 777.
        let c1 = router.dispatch(
            ShellEvent::MonitorHotplug {
                monitor_id: 2,
                connected: true,
            },
            1_100,
        );
        assert_eq!(
            c1,
            alloc::vec![ShellEffect::MonitorConnected {
                monitor_id: 2,
                restored_workspaces: Vec::new(),
                restored_windows: Vec::new(),
            }]
        );
        router
            .hub_mut()
            .monitor_workspaces
            .bind_workspace(6, "External", 2)
            .unwrap();
        router
            .hub_mut()
            .monitor_workspaces
            .attach_window(777, 6)
            .unwrap();
        assert_eq!(router.hub().monitor_workspaces.window_monitor(777), Some(2));

        // Disconnect monitor 2 -> migrates workspace 6 and window 777 to primary monitor 0.
        let disc = router.dispatch(
            ShellEvent::MonitorHotplug {
                monitor_id: 2,
                connected: false,
            },
            1_200,
        );
        assert_eq!(
            disc,
            alloc::vec![ShellEffect::MonitorDisconnected {
                monitor_id: 2,
                fallback_monitor: 0,
                migrated_workspaces: alloc::vec![6],
                migrated_windows: alloc::vec![777],
            }]
        );
        assert_eq!(router.hub().monitor_workspaces.window_monitor(777), Some(0));

        // Disconnecting the last remaining monitor 0 is cleanly rejected.
        let rej = router.dispatch(
            ShellEvent::MonitorHotplug {
                monitor_id: 0,
                connected: false,
            },
            1_250,
        );
        assert_eq!(
            rej,
            alloc::vec![ShellEffect::MonitorHotplugRejected {
                monitor_id: 0,
                connected: false,
                error: MonitorError::CannotDisconnectLastMonitor,
            }]
        );

        // Reconnect monitor 2 -> automatically restores workspace 6 and window 777.
        let rec = router.dispatch(
            ShellEvent::MonitorHotplug {
                monitor_id: 2,
                connected: true,
            },
            1_300,
        );
        assert_eq!(
            rec,
            alloc::vec![ShellEffect::MonitorConnected {
                monitor_id: 2,
                restored_workspaces: alloc::vec![6],
                restored_windows: alloc::vec![777],
            }]
        );
        assert_eq!(router.hub().monitor_workspaces.window_monitor(777), Some(2));
    }

    #[test]
    fn palette_execute_handles_canonical_sexos_system_actions_dnd_and_lock() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);

        let graft = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Graft)),
            1_100,
        );
        assert_eq!(
            graft,
            alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Graft)]
        );
        assert_eq!(SystemIpcCommand::Graft.verb(), "graft");

        let prune = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Prune)),
            1_110,
        );
        assert_eq!(
            prune,
            alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Prune)]
        );
        assert_eq!(SystemIpcCommand::Prune.verb(), "prune");

        let hotswap = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Hotswap)),
            1_120,
        );
        assert_eq!(
            hotswap,
            alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Hotswap)]
        );
        assert_eq!(SystemIpcCommand::Hotswap.verb(), "hotswap");

        let reboot = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Reboot)),
            1_130,
        );
        assert_eq!(
            reboot,
            alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Reboot)]
        );
        assert_eq!(SystemIpcCommand::Reboot.verb(), "Reboot");

        // ToggleDnd updates both NotificationCenter and QuickSettings.
        let dnd = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::ToggleDnd)),
            1_140,
        );
        assert_eq!(
            dnd,
            alloc::vec![ShellEffect::DndChanged {
                mode: DndMode::Manual,
            }]
        );
        assert!(router.hub().quick_settings.tile_enabled(QuickTile::DoNotDisturb));

        // Lock engages lock screen and fences subsequent palette executions.
        let lock = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Lock)),
            1_150,
        );
        assert_eq!(lock, alloc::vec![ShellEffect::LockSession]);
        assert!(router.hub().is_locked());

        let blocked = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::System(SystemActionKind::Graft)),
            1_160,
        );
        assert_eq!(blocked, alloc::vec![ShellEffect::InputBlockedLocked]);
    }

    #[test]
    fn collar_prompt_routing_respects_dnd_focus_restoration_and_lock_state() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);

        // Open and focus a work window.
        router.dispatch(
            ShellEvent::WindowOpened {
                id: 50,
                app_id: String::from("org.sexos.quil"),
                title: String::from("design.md"),
            },
            1_050,
        );
        assert_eq!(router.hub().switcher.focused(), Some(50));

        // 1. DND off -> Collar prompt presents immediately, remembers focus (50).
        let p1 = router.dispatch(
            ShellEvent::CollarPrompt {
                app_id: String::from("org.sexos.kaleidoscope"),
                capability: String::from("camera.capture"),
            },
            1_100,
        );
        assert_eq!(
            p1,
            alloc::vec![ShellEffect::PresentCollarCard {
                prompt_id: 1,
                app_id: String::from("org.sexos.kaleidoscope"),
                capability: String::from("camera.capture"),
                steals_focus: true,
            }]
        );
        assert_eq!(router.collar().previous_focused_window(), Some(50));

        // Background window opening while Collar card is active cannot steal focus.
        let bg = router.dispatch(
            ShellEvent::WindowOpened {
                id: 51,
                app_id: String::from("org.sexos.spindle"),
                title: String::from("bg"),
            },
            1_120,
        );
        assert!(bg.contains(&ShellEffect::FocusStealBlocked {
            id: 51,
            app_id: String::from("org.sexos.spindle"),
        }));

        // Approving prompt 1 emits CollarDecisionIpc and restores focus to window 50.
        let d1 = router.dispatch(
            ShellEvent::CollarDecide {
                prompt_id: 1,
                decision: CollarDecision::ApproveOnce,
            },
            1_150,
        );
        assert_eq!(
            d1,
            alloc::vec![
                ShellEffect::CollarDecisionIpc {
                    prompt_id: 1,
                    app_id: String::from("org.sexos.kaleidoscope"),
                    capability: String::from("camera.capture"),
                    decision: CollarDecision::ApproveOnce,
                },
                ShellEffect::FocusWindow(50),
            ]
        );
        assert_eq!(CollarDecision::ApproveOnce.canonical_verb(), "graft");
        assert_eq!(CollarDecision::Deny.canonical_verb(), "prune");

        // 2. Enable DND -> Collar prompt is deferred without stealing focus.
        router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperD), 1_200);
        let p2 = router.dispatch(
            ShellEvent::CollarPrompt {
                app_id: String::from("org.sexos.moan"),
                capability: String::from("audio.input"),
            },
            1_250,
        );
        assert_eq!(
            p2,
            alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id: 2,
                app_id: String::from("org.sexos.moan"),
                capability: String::from("audio.input"),
                reason: CollarDeferReason::DoNotDisturb,
            }]
        );
        assert!(router.collar().active_prompt().is_none());
        assert_eq!(router.collar().queued_prompts().len(), 1);

        // 3. Turning DND off automatically promotes the queued Collar prompt.
        let dnd_off = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperD), 1_300);
        assert_eq!(
            dnd_off,
            alloc::vec![
                ShellEffect::DndChanged { mode: DndMode::Off },
                ShellEffect::PresentCollarCard {
                    prompt_id: 2,
                    app_id: String::from("org.sexos.moan"),
                    capability: String::from("audio.input"),
                    steals_focus: true,
                },
            ]
        );

        // Deny prompt 2 cleanly.
        let d2 = router.dispatch(
            ShellEvent::CollarDecide {
                prompt_id: 2,
                decision: CollarDecision::Deny,
            },
            1_350,
        );
        assert_eq!(
            d2[0],
            ShellEffect::CollarDecisionIpc {
                prompt_id: 2,
                app_id: String::from("org.sexos.moan"),
                capability: String::from("audio.input"),
                decision: CollarDecision::Deny,
            }
        );

        // 4. Locking the session defers new Collar prompts with SessionLocked.
        router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperL), 1_400);
        let p3 = router.dispatch(
            ShellEvent::CollarPrompt {
                app_id: String::from("org.sexos.sexfiles"),
                capability: String::from("fs.write"),
            },
            1_450,
        );
        assert_eq!(
            p3,
            alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id: 3,
                app_id: String::from("org.sexos.sexfiles"),
                capability: String::from("fs.write"),
                reason: CollarDeferReason::SessionLocked,
            }]
        );
    }

    #[test]
    fn end_to_end_palette_search_execute_clipboard_workspace_and_collar_fifo() {
        let mut router = ShellEventRouter::with_screen(1920, 1080, 1_000);
        router.dispatch(
            ShellEvent::WindowOpened {
                id: 300,
                app_id: String::from("org.sexos.spindle"),
                title: String::from("Main Shell"),
            },
            1_010,
        );

        // Open palette via Super+Space, search "hotswap", execute selected -> SystemIpc(Hotswap).
        let open = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperSpacePalette), 1_050);
        assert_eq!(
            open,
            alloc::vec![ShellEffect::SetPaletteVisible {
                open: true,
                trigger: Some(PaletteTrigger::SuperSpace),
            }]
        );
        router.hub_mut().command_palette.set_query("hotswap");
        let chosen = router
            .hub_mut()
            .command_palette
            .execute_selected(1_060)
            .expect("hotswap action must match");
        let exec = router.dispatch(ShellEvent::PaletteExecute(chosen), 1_060);
        assert_eq!(
            exec,
            alloc::vec![ShellEffect::SystemIpc(SystemIpcCommand::Hotswap)]
        );

        // Calculator CopyCalculation pushes into clipboard history; Super+V reflects it.
        let calc = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::CopyCalculation(String::from("42"))),
            1_070,
        );
        assert_eq!(
            calc,
            alloc::vec![ShellEffect::CopyToClipboard(String::from("42"))]
        );
        let clip = router.dispatch(ShellEvent::KeyChord(DesktopChord::SuperV), 1_080);
        assert_eq!(
            clip,
            alloc::vec![ShellEffect::SetClipboardVisible {
                visible: true,
                entry_count: 1,
            }]
        );

        // SwitchWorkspace via PaletteExecute syncs both SpacesManager and MonitorWorkspaceManager.
        let sw = router.dispatch(
            ShellEvent::PaletteExecute(PaletteAction::SwitchWorkspace(2)),
            1_090,
        );
        assert_eq!(
            sw,
            alloc::vec![ShellEffect::WorkspaceSwitched {
                workspace: 2,
                monitor: 0,
            }]
        );
        assert_eq!(router.hub().spaces.active_index(), 2);
        assert_eq!(router.hub().monitor_workspaces.focused_workspace(), Some(2));

        // Two concurrent Collar prompts queue FIFO; deciding first promotes second; deciding second restores focus.
        let c1 = router.dispatch(
            ShellEvent::CollarPrompt {
                app_id: String::from("org.sexos.app1"),
                capability: String::from("net.outbound"),
            },
            1_100,
        );
        assert!(matches!(
            c1.as_slice(),
            [ShellEffect::PresentCollarCard { prompt_id: 1, .. }]
        ));
        let c2 = router.dispatch(
            ShellEvent::CollarPrompt {
                app_id: String::from("org.sexos.app2"),
                capability: String::from("usb.hid"),
            },
            1_110,
        );
        assert_eq!(
            c2,
            alloc::vec![ShellEffect::CollarPromptDeferred {
                prompt_id: 2,
                app_id: String::from("org.sexos.app2"),
                capability: String::from("usb.hid"),
                reason: CollarDeferReason::PromptAlreadyActive,
            }]
        );
        assert_eq!(router.collar().pending_count(), 2);

        let dec1 = router.dispatch(
            ShellEvent::CollarDecide {
                prompt_id: 1,
                decision: CollarDecision::ApproveRemember,
            },
            1_120,
        );
        assert_eq!(
            dec1,
            alloc::vec![
                ShellEffect::CollarDecisionIpc {
                    prompt_id: 1,
                    app_id: String::from("org.sexos.app1"),
                    capability: String::from("net.outbound"),
                    decision: CollarDecision::ApproveRemember,
                },
                ShellEffect::PresentCollarCard {
                    prompt_id: 2,
                    app_id: String::from("org.sexos.app2"),
                    capability: String::from("usb.hid"),
                    steals_focus: true,
                },
            ]
        );

        let dec2 = router.dispatch(
            ShellEvent::CollarDecide {
                prompt_id: 2,
                decision: CollarDecision::Deny,
            },
            1_130,
        );
        assert_eq!(
            dec2,
            alloc::vec![
                ShellEffect::CollarDecisionIpc {
                    prompt_id: 2,
                    app_id: String::from("org.sexos.app2"),
                    capability: String::from("usb.hid"),
                    decision: CollarDecision::Deny,
                },
                ShellEffect::FocusWindow(300),
            ]
        );
        assert_eq!(router.collar().pending_count(), 0);
        assert_eq!(router.hub().switcher.focused(), Some(300));
    }
}
