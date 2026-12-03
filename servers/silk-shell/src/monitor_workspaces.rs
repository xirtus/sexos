// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Per-Monitor Workspace Manager for Silk Shell.
//!
//! Features:
//! - Independent per-monitor workspace bindings (`WorkspaceId -> MonitorId`)
//! - Instant monitor focus switching and cycling across connected monitors
//! - Moving individual windows or entire workspaces across monitors
//! - Graceful hotplug disconnect/reconnect:
//!   - On disconnect, migrates orphaned workspaces (and their windows) to the primary
//!     monitor while preserving each workspace's `home_monitor`.
//!   - If the primary monitor itself disconnects, promotes another connected monitor to
//!     primary first.
//!   - On reconnect, automatically restores workspaces whose `home_monitor` matches the
//!     reconnected monitor along with its last active workspace.
//!
//! Host-testable directly with:
//! `rustc --edition=2021 --test servers/silk-shell/src/monitor_workspaces.rs -o /tmp/monitor_workspaces_test && /tmp/monitor_workspaces_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

pub type MonitorId = u32;
pub type WorkspaceId = u8;
pub type WindowId = u64;

/// Axis-aligned monitor geometry in virtual desktop coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl MonitorRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Physical monitor state tracked by `MonitorWorkspaceManager`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub id: MonitorId,
    pub name: String,
    pub rect: MonitorRect,
    pub is_primary: bool,
    pub connected: bool,
    pub active_workspace: Option<WorkspaceId>,
    last_active_workspace: Option<WorkspaceId>,
}

/// Binding of a workspace to its current and home physical monitors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceBinding {
    pub id: WorkspaceId,
    pub name: String,
    /// Monitor currently hosting this workspace.
    pub current_monitor: MonitorId,
    /// Preferred home monitor to restore to upon hotplug reconnect.
    pub home_monitor: MonitorId,
    /// Windows currently residing on this workspace.
    pub windows: Vec<WindowId>,
}

/// Summary returned when a monitor disconnects and its workspaces migrate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisconnectReport {
    pub disconnected_monitor: MonitorId,
    pub fallback_monitor: MonitorId,
    pub migrated_workspaces: Vec<WorkspaceId>,
    pub migrated_windows: Vec<WindowId>,
}

/// Summary returned when a monitor connects or reconnects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconnectReport {
    pub reconnected_monitor: MonitorId,
    pub restored_workspaces: Vec<WorkspaceId>,
    pub restored_windows: Vec<WindowId>,
}

/// Fallible operation errors for `MonitorWorkspaceManager`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorError {
    MonitorNotFound,
    MonitorDisconnected,
    DuplicateMonitor,
    WorkspaceNotFound,
    DuplicateWorkspace,
    WorkspaceNotOnMonitor,
    TargetMonitorHasNoWorkspace,
    WindowNotFound,
    CannotDisconnectLastMonitor,
}

/// Per-monitor independent workspace manager with hotplug migration and restoration.
#[derive(Clone, Debug, Default)]
pub struct MonitorWorkspaceManager {
    monitors: Vec<MonitorInfo>,
    workspaces: Vec<WorkspaceBinding>,
    focused_monitor: Option<MonitorId>,
}

impl MonitorWorkspaceManager {
    pub fn new() -> Self {
        Self {
            monitors: Vec::new(),
            workspaces: Vec::new(),
            focused_monitor: None,
        }
    }

    /// Create a manager initialized with a single primary monitor.
    pub fn with_primary(id: MonitorId, name: &str, rect: MonitorRect) -> Self {
        let mut mgr = Self::new();
        let _ = mgr.connect_monitor(id, name, rect, true);
        mgr
    }

    /// Connect a new physical monitor, or reconnect a previously disconnected monitor.
    ///
    /// On reconnect, any workspaces whose `home_monitor == id` that were migrated away
    /// during disconnect are restored back to `id`.
    pub fn connect_monitor(
        &mut self,
        id: MonitorId,
        name: &str,
        rect: MonitorRect,
        make_primary: bool,
    ) -> Result<ReconnectReport, MonitorError> {
        let existing_idx = self.monitors.iter().position(|m| m.id == id);

        if let Some(idx) = existing_idx {
            if self.monitors[idx].connected {
                return Err(MonitorError::DuplicateMonitor);
            }

            if make_primary {
                for m in &mut self.monitors {
                    m.is_primary = false;
                }
            }

            let saved_active = self.monitors[idx].last_active_workspace;
            {
                let mon = &mut self.monitors[idx];
                mon.connected = true;
                mon.name = String::from(name);
                mon.rect = rect;
                if make_primary {
                    mon.is_primary = true;
                }
            }

            // Restore workspaces whose home_monitor is `id`.
            let mut restored_workspaces = Vec::new();
            let mut restored_windows = Vec::new();
            let mut affected_monitors = Vec::new();

            for ws in &mut self.workspaces {
                if ws.home_monitor == id && ws.current_monitor != id {
                    let prev_mon = ws.current_monitor;
                    ws.current_monitor = id;
                    restored_workspaces.push(ws.id);
                    restored_windows.extend_from_slice(&ws.windows);
                    if !affected_monitors.contains(&prev_mon) {
                        affected_monitors.push(prev_mon);
                    }
                }
            }

            // Repair active_workspace on any fallback monitor that gave workspaces back.
            for prev_mon_id in affected_monitors {
                self.repair_active_workspace(prev_mon_id);
            }

            // Restore previously active workspace on the reconnected monitor if present.
            let target_active = saved_active
                .filter(|&ws_id| self.is_workspace_on_monitor(ws_id, id))
                .or_else(|| restored_workspaces.first().copied())
                .or_else(|| self.first_workspace_on_monitor(id));
            if let Some(mon) = self.monitors.iter_mut().find(|m| m.id == id) {
                mon.active_workspace = target_active;
                mon.last_active_workspace = target_active;
            }

            if self.focused_monitor.is_none() {
                self.focused_monitor = Some(id);
            }

            return Ok(ReconnectReport {
                reconnected_monitor: id,
                restored_workspaces,
                restored_windows,
            });
        }

        let has_connected = self.monitors.iter().any(|m| m.connected);
        let is_primary = make_primary || !has_connected;
        if is_primary {
            for m in &mut self.monitors {
                m.is_primary = false;
            }
        }

        self.monitors.push(MonitorInfo {
            id,
            name: String::from(name),
            rect,
            is_primary,
            connected: true,
            active_workspace: None,
            last_active_workspace: None,
        });

        if self.focused_monitor.is_none() {
            self.focused_monitor = Some(id);
        }

        Ok(ReconnectReport {
            reconnected_monitor: id,
            restored_workspaces: Vec::new(),
            restored_windows: Vec::new(),
        })
    }

    /// Gracefully disconnect `id`, migrating all of its workspaces to the primary monitor
    /// while preserving `home_monitor` for automatic restoration upon reconnect.
    pub fn disconnect_monitor(&mut self, id: MonitorId) -> Result<DisconnectReport, MonitorError> {
        let idx = self
            .monitors
            .iter()
            .position(|m| m.id == id)
            .ok_or(MonitorError::MonitorNotFound)?;

        if !self.monitors[idx].connected {
            return Err(MonitorError::MonitorDisconnected);
        }

        let connected_count = self.monitors.iter().filter(|m| m.connected).count();
        if connected_count <= 1 {
            return Err(MonitorError::CannotDisconnectLastMonitor);
        }

        let was_primary = self.monitors[idx].is_primary;
        let saved_active = self.monitors[idx].active_workspace;
        self.monitors[idx].connected = false;
        self.monitors[idx].active_workspace = None;
        self.monitors[idx].last_active_workspace = saved_active;

        // If the primary monitor disconnected, promote another connected monitor to primary.
        if was_primary {
            self.monitors[idx].is_primary = false;
            if let Some(new_primary_id) = self
                .monitors
                .iter()
                .filter(|m| m.connected)
                .map(|m| m.id)
                .min()
            {
                if let Some(m) = self.monitors.iter_mut().find(|m| m.id == new_primary_id) {
                    m.is_primary = true;
                }
            }
        }

        let fallback_id = self
            .primary_monitor_id()
            .ok_or(MonitorError::CannotDisconnectLastMonitor)?;

        let mut migrated_workspaces = Vec::new();
        let mut migrated_windows = Vec::new();

        for ws in &mut self.workspaces {
            if ws.current_monitor == id {
                ws.current_monitor = fallback_id;
                migrated_workspaces.push(ws.id);
                migrated_windows.extend_from_slice(&ws.windows);
            }
        }

        // Ensure fallback monitor has an active workspace if it previously had none.
        if let Some(fb) = self.monitors.iter_mut().find(|m| m.id == fallback_id) {
            if fb.active_workspace.is_none() {
                fb.active_workspace = migrated_workspaces.first().copied();
                fb.last_active_workspace = fb.active_workspace;
            }
        }

        if self.focused_monitor == Some(id) {
            self.focused_monitor = Some(fallback_id);
        }

        Ok(DisconnectReport {
            disconnected_monitor: id,
            fallback_monitor: fallback_id,
            migrated_workspaces,
            migrated_windows,
        })
    }

    /// Bind a new workspace to `monitor_id` (sets both `home_monitor` and `current_monitor`).
    pub fn bind_workspace(
        &mut self,
        ws_id: WorkspaceId,
        name: &str,
        monitor_id: MonitorId,
    ) -> Result<(), MonitorError> {
        let mon_idx = self.connected_monitor_index(monitor_id)?;
        if self.workspaces.iter().any(|w| w.id == ws_id) {
            return Err(MonitorError::DuplicateWorkspace);
        }

        self.workspaces.push(WorkspaceBinding {
            id: ws_id,
            name: String::from(name),
            current_monitor: monitor_id,
            home_monitor: monitor_id,
            windows: Vec::new(),
        });

        if self.monitors[mon_idx].active_workspace.is_none() {
            self.monitors[mon_idx].active_workspace = Some(ws_id);
            self.monitors[mon_idx].last_active_workspace = Some(ws_id);
        }

        Ok(())
    }

    /// Switch the active workspace displayed on `monitor_id`.
    pub fn switch_workspace_on_monitor(
        &mut self,
        monitor_id: MonitorId,
        ws_id: WorkspaceId,
    ) -> Result<WorkspaceId, MonitorError> {
        let mon_idx = self.connected_monitor_index(monitor_id)?;
        let ws = self
            .workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .ok_or(MonitorError::WorkspaceNotFound)?;

        if ws.current_monitor != monitor_id {
            return Err(MonitorError::WorkspaceNotOnMonitor);
        }

        self.monitors[mon_idx].active_workspace = Some(ws_id);
        self.monitors[mon_idx].last_active_workspace = Some(ws_id);
        Ok(ws_id)
    }

    /// Focus the monitor currently hosting `ws_id` and activate `ws_id` on it.
    pub fn focus_workspace(&mut self, ws_id: WorkspaceId) -> Result<MonitorId, MonitorError> {
        let mon_id = self
            .workspaces
            .iter()
            .find(|w| w.id == ws_id)
            .map(|w| w.current_monitor)
            .ok_or(MonitorError::WorkspaceNotFound)?;

        let mon_idx = self.connected_monitor_index(mon_id)?;
        self.monitors[mon_idx].active_workspace = Some(ws_id);
        self.monitors[mon_idx].last_active_workspace = Some(ws_id);
        self.focused_monitor = Some(mon_id);
        Ok(mon_id)
    }

    /// Instant focus switch to another connected monitor.
    pub fn focus_monitor(&mut self, monitor_id: MonitorId) -> Result<MonitorId, MonitorError> {
        let _ = self.connected_monitor_index(monitor_id)?;
        self.focused_monitor = Some(monitor_id);
        Ok(monitor_id)
    }

    /// Cycle focus to the next or previous connected monitor.
    pub fn cycle_monitor_focus(&mut self, forward: bool) -> Option<MonitorId> {
        let connected: Vec<MonitorId> = self
            .monitors
            .iter()
            .filter(|m| m.connected)
            .map(|m| m.id)
            .collect();
        if connected.is_empty() {
            return None;
        }
        let next = match self
            .focused_monitor
            .and_then(|cur| connected.iter().position(|&id| id == cur))
        {
            Some(pos) => {
                if forward {
                    connected[(pos + 1) % connected.len()]
                } else {
                    connected[(pos + connected.len() - 1) % connected.len()]
                }
            }
            None => connected[0],
        };
        self.focused_monitor = Some(next);
        Some(next)
    }

    /// Attach a window to `ws_id` (detaching it from any previous workspace first).
    pub fn attach_window(
        &mut self,
        window_id: WindowId,
        ws_id: WorkspaceId,
    ) -> Result<(), MonitorError> {
        if !self.workspaces.iter().any(|w| w.id == ws_id) {
            return Err(MonitorError::WorkspaceNotFound);
        }
        for ws in &mut self.workspaces {
            ws.windows.retain(|&w| w != window_id);
        }
        if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == ws_id) {
            ws.windows.push(window_id);
        }
        Ok(())
    }

    /// Remove a window from whichever workspace currently owns it.
    pub fn detach_window(&mut self, window_id: WindowId) -> bool {
        let mut removed = false;
        for ws in &mut self.workspaces {
            let before = ws.windows.len();
            ws.windows.retain(|&w| w != window_id);
            if ws.windows.len() != before {
                removed = true;
            }
        }
        removed
    }

    /// Move an existing window to `target_ws`, returning the monitor hosting `target_ws`.
    pub fn move_window_to_workspace(
        &mut self,
        window_id: WindowId,
        target_ws: WorkspaceId,
    ) -> Result<MonitorId, MonitorError> {
        if self.window_workspace(window_id).is_none() {
            return Err(MonitorError::WindowNotFound);
        }
        let target_mon = self
            .workspaces
            .iter()
            .find(|w| w.id == target_ws)
            .map(|w| w.current_monitor)
            .ok_or(MonitorError::WorkspaceNotFound)?;

        self.attach_window(window_id, target_ws)?;
        Ok(target_mon)
    }

    /// Move an existing window to the active workspace of `target_monitor`.
    pub fn move_window_to_monitor(
        &mut self,
        window_id: WindowId,
        target_monitor: MonitorId,
    ) -> Result<WorkspaceId, MonitorError> {
        if self.window_workspace(window_id).is_none() {
            return Err(MonitorError::WindowNotFound);
        }
        let mon_idx = self.connected_monitor_index(target_monitor)?;
        let target_ws = self.monitors[mon_idx]
            .active_workspace
            .or_else(|| self.first_workspace_on_monitor(target_monitor))
            .ok_or(MonitorError::TargetMonitorHasNoWorkspace)?;

        self.attach_window(window_id, target_ws)?;
        Ok(target_ws)
    }

    /// Move an entire workspace (and all its windows) to `target_monitor`.
    ///
    /// When `update_home` is `true`, the workspace's `home_monitor` is updated to
    /// `target_monitor` (explicit user reassignment). When `false`, `home_monitor`
    /// is preserved.
    pub fn move_workspace_to_monitor(
        &mut self,
        ws_id: WorkspaceId,
        target_monitor: MonitorId,
        update_home: bool,
    ) -> Result<(), MonitorError> {
        let target_idx = self.connected_monitor_index(target_monitor)?;
        let ws_idx = self
            .workspaces
            .iter()
            .position(|w| w.id == ws_id)
            .ok_or(MonitorError::WorkspaceNotFound)?;

        let old_monitor = self.workspaces[ws_idx].current_monitor;
        self.workspaces[ws_idx].current_monitor = target_monitor;
        if update_home {
            self.workspaces[ws_idx].home_monitor = target_monitor;
        }

        if old_monitor != target_monitor {
            self.repair_active_workspace(old_monitor);
        }
        if self.monitors[target_idx].active_workspace.is_none() {
            self.monitors[target_idx].active_workspace = Some(ws_id);
            self.monitors[target_idx].last_active_workspace = Some(ws_id);
        }

        Ok(())
    }

    // ── Query Helpers ────────────────────────────────────────────────────────

    #[inline]
    pub fn focused_monitor(&self) -> Option<MonitorId> {
        self.focused_monitor
    }

    pub fn primary_monitor_id(&self) -> Option<MonitorId> {
        self.monitors
            .iter()
            .find(|m| m.connected && m.is_primary)
            .map(|m| m.id)
    }

    pub fn monitor(&self, id: MonitorId) -> Option<&MonitorInfo> {
        self.monitors.iter().find(|m| m.id == id)
    }

    pub fn connected_monitor_count(&self) -> usize {
        self.monitors.iter().filter(|m| m.connected).count()
    }

    pub fn active_workspace_on(&self, monitor_id: MonitorId) -> Option<WorkspaceId> {
        self.monitors
            .iter()
            .find(|m| m.id == monitor_id && m.connected)
            .and_then(|m| m.active_workspace)
    }

    pub fn focused_workspace(&self) -> Option<WorkspaceId> {
        self.focused_monitor
            .and_then(|id| self.active_workspace_on(id))
    }

    pub fn workspace(&self, ws_id: WorkspaceId) -> Option<&WorkspaceBinding> {
        self.workspaces.iter().find(|w| w.id == ws_id)
    }

    pub fn workspaces_on_monitor(&self, monitor_id: MonitorId) -> Vec<WorkspaceId> {
        self.workspaces
            .iter()
            .filter(|w| w.current_monitor == monitor_id)
            .map(|w| w.id)
            .collect()
    }

    pub fn window_workspace(&self, window_id: WindowId) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|w| w.windows.contains(&window_id))
            .map(|w| w.id)
    }

    pub fn window_monitor(&self, window_id: WindowId) -> Option<MonitorId> {
        self.workspaces
            .iter()
            .find(|w| w.windows.contains(&window_id))
            .map(|w| w.current_monitor)
    }

    // ── Internal Helpers ─────────────────────────────────────────────────────

    fn connected_monitor_index(&self, monitor_id: MonitorId) -> Result<usize, MonitorError> {
        let idx = self
            .monitors
            .iter()
            .position(|m| m.id == monitor_id)
            .ok_or(MonitorError::MonitorNotFound)?;
        if !self.monitors[idx].connected {
            return Err(MonitorError::MonitorDisconnected);
        }
        Ok(idx)
    }

    fn is_workspace_on_monitor(&self, ws_id: WorkspaceId, monitor_id: MonitorId) -> bool {
        self.workspaces
            .iter()
            .any(|w| w.id == ws_id && w.current_monitor == monitor_id)
    }

    fn first_workspace_on_monitor(&self, monitor_id: MonitorId) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|w| w.current_monitor == monitor_id)
            .map(|w| w.id)
    }

    fn repair_active_workspace(&mut self, monitor_id: MonitorId) {
        let active_still_valid = self
            .monitors
            .iter()
            .find(|m| m.id == monitor_id)
            .and_then(|m| m.active_workspace)
            .map(|ws_id| self.is_workspace_on_monitor(ws_id, monitor_id))
            .unwrap_or(false);

        if !active_still_valid {
            let fallback = self.first_workspace_on_monitor(monitor_id);
            if let Some(mon) = self.monitors.iter_mut().find(|m| m.id == monitor_id) {
                mon.active_workspace = fallback;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_monitor_workspace_binding_and_independent_switching() {
        let mut mgr = MonitorWorkspaceManager::with_primary(
            1,
            "eDP-1",
            MonitorRect::new(0, 0, 1920, 1080),
        );
        mgr.connect_monitor(2, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false)
            .unwrap();

        mgr.bind_workspace(0, "Main", 1).unwrap();
        mgr.bind_workspace(1, "Docs", 1).unwrap();
        mgr.bind_workspace(2, "Code", 2).unwrap();
        mgr.bind_workspace(3, "Web", 2).unwrap();

        assert_eq!(mgr.active_workspace_on(1), Some(0));
        assert_eq!(mgr.active_workspace_on(2), Some(2));
        assert_eq!(mgr.focused_monitor(), Some(1));
        assert_eq!(mgr.focused_workspace(), Some(0));

        // Switching workspace on monitor 2 does not disturb monitor 1
        mgr.switch_workspace_on_monitor(2, 3).unwrap();
        assert_eq!(mgr.active_workspace_on(1), Some(0));
        assert_eq!(mgr.active_workspace_on(2), Some(3));

        // Cannot switch monitor 1 to a workspace bound to monitor 2
        assert_eq!(
            mgr.switch_workspace_on_monitor(1, 3),
            Err(MonitorError::WorkspaceNotOnMonitor)
        );

        // Instant monitor focus switch and cycling
        assert_eq!(mgr.focus_monitor(2), Ok(2));
        assert_eq!(mgr.focused_workspace(), Some(3));
        assert_eq!(mgr.cycle_monitor_focus(true), Some(1));
        assert_eq!(mgr.focused_workspace(), Some(0));
    }

    #[test]
    fn move_windows_and_workspaces_across_monitors() {
        let mut mgr = MonitorWorkspaceManager::with_primary(
            1,
            "eDP-1",
            MonitorRect::new(0, 0, 1920, 1080),
        );
        mgr.connect_monitor(2, "HDMI-1", MonitorRect::new(1920, 0, 1920, 1080), false)
            .unwrap();

        mgr.bind_workspace(0, "Main", 1).unwrap();
        mgr.bind_workspace(1, "Chat", 1).unwrap();
        mgr.bind_workspace(2, "Code", 2).unwrap();

        mgr.attach_window(101, 0).unwrap();
        mgr.attach_window(102, 1).unwrap();
        assert_eq!(mgr.window_monitor(101), Some(1));

        // Move window 101 to monitor 2's active workspace (2)
        assert_eq!(mgr.move_window_to_monitor(101, 2), Ok(2));
        assert_eq!(mgr.window_workspace(101), Some(2));
        assert_eq!(mgr.window_monitor(101), Some(2));

        // Move entire workspace 1 (with window 102) to monitor 2 permanently
        mgr.move_workspace_to_monitor(1, 2, true).unwrap();
        assert_eq!(mgr.window_monitor(102), Some(2));
        assert_eq!(mgr.workspace(1).unwrap().home_monitor, 2);
        assert_eq!(mgr.workspaces_on_monitor(2), alloc::vec![1, 2]);
    }

    #[test]
    fn hotplug_disconnect_migrates_to_primary_and_reconnect_restores() {
        let mut mgr = MonitorWorkspaceManager::with_primary(
            1,
            "eDP-1",
            MonitorRect::new(0, 0, 1920, 1080),
        );
        mgr.connect_monitor(2, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false)
            .unwrap();

        mgr.bind_workspace(0, "Main", 1).unwrap();
        mgr.bind_workspace(1, "Code", 2).unwrap();
        mgr.bind_workspace(2, "Term", 2).unwrap();
        mgr.switch_workspace_on_monitor(2, 2).unwrap();

        mgr.attach_window(500, 0).unwrap();
        mgr.attach_window(501, 1).unwrap();
        mgr.attach_window(502, 2).unwrap();

        // Focus external monitor before unplugging
        mgr.focus_monitor(2).unwrap();

        // Unplug external monitor 2
        let disc = mgr.disconnect_monitor(2).unwrap();
        assert_eq!(disc.disconnected_monitor, 2);
        assert_eq!(disc.fallback_monitor, 1);
        assert_eq!(disc.migrated_workspaces, alloc::vec![1, 2]);
        assert_eq!(disc.migrated_windows, alloc::vec![501, 502]);

        // Focus fell back to primary monitor 1; workspaces now live on monitor 1
        assert_eq!(mgr.focused_monitor(), Some(1));
        assert_eq!(mgr.window_monitor(501), Some(1));
        assert_eq!(mgr.window_monitor(502), Some(1));
        assert_eq!(mgr.workspaces_on_monitor(1), alloc::vec![0, 1, 2]);
        // home_monitor is still preserved as 2
        assert_eq!(mgr.workspace(1).unwrap().home_monitor, 2);
        assert_eq!(mgr.workspace(2).unwrap().home_monitor, 2);

        // Cannot disconnect the last remaining connected monitor
        assert_eq!(
            mgr.disconnect_monitor(1),
            Err(MonitorError::CannotDisconnectLastMonitor)
        );

        // User temporarily views migrated workspace 2 on primary monitor 1
        mgr.switch_workspace_on_monitor(1, 2).unwrap();
        assert_eq!(mgr.active_workspace_on(1), Some(2));

        // Reconnect external monitor 2 -> workspaces 1 & 2 return home automatically
        let rec = mgr
            .connect_monitor(2, "DP-1", MonitorRect::new(1920, 0, 2560, 1440), false)
            .unwrap();
        assert_eq!(rec.reconnected_monitor, 2);
        assert_eq!(rec.restored_workspaces, alloc::vec![1, 2]);
        assert_eq!(rec.restored_windows, alloc::vec![501, 502]);

        // External monitor 2 restored its last active workspace (2)
        assert_eq!(mgr.active_workspace_on(2), Some(2));
        // Primary monitor 1 repaired its active workspace back to 0
        assert_eq!(mgr.active_workspace_on(1), Some(0));
        assert_eq!(mgr.window_monitor(501), Some(2));
        assert_eq!(mgr.window_monitor(502), Some(2));
    }

    #[test]
    fn disconnecting_primary_promotes_secondary_and_migrates_cleanly() {
        let mut mgr = MonitorWorkspaceManager::with_primary(
            1,
            "DP-1",
            MonitorRect::new(0, 0, 2560, 1440),
        );
        mgr.connect_monitor(2, "eDP-1", MonitorRect::new(2560, 0, 1920, 1080), false)
            .unwrap();

        mgr.bind_workspace(0, "PrimaryWS", 1).unwrap();
        mgr.bind_workspace(1, "LaptopWS", 2).unwrap();
        mgr.attach_window(900, 0).unwrap();

        let disc = mgr.disconnect_monitor(1).unwrap();
        assert_eq!(disc.fallback_monitor, 2);
        assert_eq!(mgr.primary_monitor_id(), Some(2));
        assert_eq!(mgr.focused_monitor(), Some(2));
        assert_eq!(mgr.window_monitor(900), Some(2));

        // Reconnecting monitor 1 with make_primary=true restores workspace 0 and primary role
        let rec = mgr
            .connect_monitor(1, "DP-1", MonitorRect::new(0, 0, 2560, 1440), true)
            .unwrap();
        assert_eq!(rec.restored_workspaces, alloc::vec![0]);
        assert_eq!(mgr.primary_monitor_id(), Some(1));
        assert_eq!(mgr.window_monitor(900), Some(1));
    }
}
