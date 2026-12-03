// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-allocation, host-testable MRU `Alt+Tab` Window Switcher
//! for Silk Shell.
//!
//! Features:
//! - Maintains Most-Recently-Used (MRU) focus order across up to 64 windows
//! - `Alt+Tab` forward cycling (`step_forward`)
//! - `Alt+Shift+Tab` backward cycling (`step_backward`)
//! - `Alt+Grave` / `Alt+Shift+Grave` same-app cycling (`step_same_app`)
//! - Optional Space filtering (`current_space_only`)
//! - `Esc` cancel-restore (`cancel`) returning focus to the pre-switcher window
//!   without disturbing MRU order
//! - `Alt` release commit (`commit`) promoting the chosen window to MRU head
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silk-shell/src/switcher.rs -o /tmp/switcher_test && /tmp/switcher_test`

#![allow(dead_code)]

/// Maximum number of windows tracked by the MRU switcher.
pub const MAX_WINDOWS: usize = 64;

/// Set-1 scancodes matching `wm::code`.
pub mod scancode {
    pub const ESC: u8 = 0x01;
    pub const TAB: u8 = 0x0F;
    pub const GRAVE: u8 = 0x29;
    pub const SHIFT_LEFT: u8 = 0x2A;
    pub const SHIFT_RIGHT: u8 = 0x36;
    pub const ALT_LEFT: u8 = 0x38;
}

/// Metadata tracked per window in the MRU list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitcherWindow {
    /// Non-zero unique window / surface identifier.
    pub id: u64,
    /// Application group identifier used for `Alt+Grave` same-app cycling.
    pub app_id: u32,
    /// Zero-based Space index the window belongs to.
    pub space: u8,
    /// Whether the window is currently minimized.
    pub minimized: bool,
}

impl SwitcherWindow {
    pub const fn new(id: u64, app_id: u32, space: u8) -> Self {
        Self {
            id,
            app_id,
            space,
            minimized: false,
        }
    }
}

/// Active switcher session filtering mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherMode {
    /// `Alt+Tab` / `Alt+Shift+Tab`: all eligible windows.
    AllWindows,
    /// `Alt+Grave` / `Alt+Shift+Grave`: only windows matching `app_id`.
    SameApp(u32),
}

/// Action returned by the switcher state machine for Silk Shell to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherAction {
    /// No focus or overlay change needed.
    None,
    /// Switcher overlay is open; highlight/preview this window ID.
    Preview(u64),
    /// Switcher committed (e.g. `Alt` released); focus and raise this window ID.
    Commit(u64),
    /// Switcher cancelled (`Esc`); restore focus to the original window ID.
    Restore(u64),
}

/// Pure `#![no_std]` MRU window switcher state machine.
pub struct WindowSwitcher {
    /// MRU list: index `0` is the most recently focused window.
    mru: [Option<SwitcherWindow>; MAX_WINDOWS],
    len: usize,
    /// When `true`, only windows on `active_space` appear as switcher candidates.
    current_space_only: bool,
    /// Whether an `Alt+Tab` / `Alt+Grave` session is currently open.
    active: bool,
    mode: SwitcherMode,
    session_space: u8,
    original_focus: Option<u64>,
    candidates: [u64; MAX_WINDOWS],
    candidate_len: usize,
    selected_idx: usize,
}

impl WindowSwitcher {
    /// Create an empty switcher (`const fn` for static placement in Silk Shell).
    pub const fn new() -> Self {
        Self {
            mru: [None; MAX_WINDOWS],
            len: 0,
            current_space_only: false,
            active: false,
            mode: SwitcherMode::AllWindows,
            session_space: 0,
            original_focus: None,
            candidates: [0; MAX_WINDOWS],
            candidate_len: 0,
            selected_idx: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub fn mode(&self) -> SwitcherMode {
        self.mode
    }

    #[inline]
    pub fn current_space_only(&self) -> bool {
        self.current_space_only
    }

    #[inline]
    pub fn set_current_space_only(&mut self, current_space_only: bool) {
        self.current_space_only = current_space_only;
    }

    /// The currently focused window (MRU head), if any.
    #[inline]
    pub fn focused(&self) -> Option<u64> {
        if self.len > 0 {
            self.mru[0].map(|w| w.id)
        } else {
            None
        }
    }

    /// The currently highlighted candidate ID while the switcher is active.
    #[inline]
    pub fn selected(&self) -> Option<u64> {
        if self.active && self.selected_idx < self.candidate_len {
            Some(self.candidates[self.selected_idx])
        } else {
            None
        }
    }

    #[inline]
    pub fn selected_index(&self) -> usize {
        self.selected_idx
    }

    /// Candidate window IDs in the active switcher session (MRU order).
    #[inline]
    pub fn candidates(&self) -> &[u64] {
        if self.active {
            &self.candidates[..self.candidate_len]
        } else {
            &[]
        }
    }

    /// Copy the current MRU window IDs into `out`. Returns the number written.
    pub fn mru_ids(&self, out: &mut [u64]) -> usize {
        let count = self.len.min(out.len());
        for i in 0..count {
            if let Some(w) = self.mru[i] {
                out[i] = w.id;
            }
        }
        count
    }

    /// Register a window. If `win.id` already exists, updates its metadata and
    /// optionally promotes it to MRU head when `focus` is `true`.
    /// Returns `false` if `win.id == 0` or the table is full.
    pub fn register_window(&mut self, win: SwitcherWindow, focus: bool) -> bool {
        if win.id == 0 {
            return false;
        }
        if let Some(pos) = self.find_index(win.id) {
            self.mru[pos] = Some(win);
            if focus {
                self.promote_index(pos);
            }
            return true;
        }
        if self.len >= MAX_WINDOWS {
            return false;
        }
        if focus {
            for i in (1..=self.len).rev() {
                self.mru[i] = self.mru[i - 1];
            }
            self.mru[0] = Some(win);
        } else {
            self.mru[self.len] = Some(win);
        }
        self.len += 1;
        true
    }

    /// Remove a window from the MRU list (e.g. when closed).
    pub fn remove_window(&mut self, id: u64) -> bool {
        let Some(pos) = self.find_index(id) else {
            return false;
        };
        for i in pos..self.len - 1 {
            self.mru[i] = self.mru[i + 1];
        }
        self.len -= 1;
        self.mru[self.len] = None;

        if self.active {
            // Remove from active candidate snapshot if present.
            if let Some(cpos) = self.candidates[..self.candidate_len]
                .iter()
                .position(|&cid| cid == id)
            {
                for i in cpos..self.candidate_len - 1 {
                    self.candidates[i] = self.candidates[i + 1];
                }
                self.candidate_len -= 1;
                self.candidates[self.candidate_len] = 0;
                if self.candidate_len == 0 {
                    self.active = false;
                    self.selected_idx = 0;
                } else if self.selected_idx >= self.candidate_len {
                    self.selected_idx = 0;
                }
            }
            if self.original_focus == Some(id) {
                self.original_focus = self.focused();
            }
        }
        true
    }

    /// Record that `id` received focus, promoting it to MRU index 0.
    pub fn on_focus(&mut self, id: u64) -> bool {
        let Some(pos) = self.find_index(id) else {
            return false;
        };
        self.promote_index(pos);
        true
    }

    /// Update a window's Space assignment.
    pub fn move_window_to_space(&mut self, id: u64, space: u8) -> bool {
        if let Some(pos) = self.find_index(id) {
            if let Some(ref mut w) = self.mru[pos] {
                w.space = space;
                return true;
            }
        }
        false
    }

    /// Update a window's minimized flag.
    pub fn set_minimized(&mut self, id: u64, minimized: bool) -> bool {
        if let Some(pos) = self.find_index(id) {
            if let Some(ref mut w) = self.mru[pos] {
                w.minimized = minimized;
                return true;
            }
        }
        false
    }

    /// `Alt+Tab` — step forward through eligible windows in MRU order.
    pub fn step_forward(&mut self, active_space: u8) -> SwitcherAction {
        self.step(SwitcherMode::AllWindows, active_space, false)
    }

    /// `Alt+Shift+Tab` — step backward through eligible windows in MRU order.
    pub fn step_backward(&mut self, active_space: u8) -> SwitcherAction {
        self.step(SwitcherMode::AllWindows, active_space, true)
    }

    /// `Alt+Grave` (or `Alt+Shift+Grave` when `backward = true`) — cycle only
    /// among windows belonging to the currently focused window's `app_id`.
    pub fn step_same_app(&mut self, active_space: u8, backward: bool) -> SwitcherAction {
        let app_id = if self.active {
            match self.mode {
                SwitcherMode::SameApp(aid) => aid,
                SwitcherMode::AllWindows => {
                    // Determine app_id from currently selected or focused window.
                    let ref_id = self.selected().or_else(|| self.focused());
                    match ref_id.and_then(|id| self.find_window(id)) {
                        Some(w) => w.app_id,
                        None => return SwitcherAction::None,
                    }
                }
            }
        } else {
            // Pick app_id of the focused window (or first eligible window on active_space).
            let anchor = self.anchor_window(active_space);
            match anchor {
                Some(w) => w.app_id,
                None => return SwitcherAction::None,
            }
        };
        self.step(SwitcherMode::SameApp(app_id), active_space, backward)
    }

    /// Commit the active switcher selection (`Alt` released), promoting the
    /// selected window to MRU head.
    pub fn commit(&mut self) -> SwitcherAction {
        if !self.active {
            return SwitcherAction::None;
        }
        let chosen = self.selected();
        self.active = false;
        self.candidate_len = 0;
        self.selected_idx = 0;
        self.original_focus = None;

        if let Some(id) = chosen {
            self.on_focus(id);
            SwitcherAction::Commit(id)
        } else {
            SwitcherAction::None
        }
    }

    /// Cancel the active switcher session (`Esc`), restoring the original focus
    /// without modifying MRU order.
    pub fn cancel(&mut self) -> SwitcherAction {
        if !self.active {
            return SwitcherAction::None;
        }
        let orig = self.original_focus;
        self.active = false;
        self.candidate_len = 0;
        self.selected_idx = 0;
        self.original_focus = None;

        if let Some(id) = orig {
            if self.find_index(id).is_some() {
                return SwitcherAction::Restore(id);
            }
        }
        SwitcherAction::None
    }

    /// Convenience key dispatcher for Silk Shell's input router.
    pub fn handle_key(
        &mut self,
        code: u8,
        pressed: bool,
        alt_held: bool,
        shift_held: bool,
        active_space: u8,
    ) -> SwitcherAction {
        if pressed {
            if self.active && code == scancode::ESC {
                return self.cancel();
            }
            if alt_held {
                match code {
                    scancode::TAB => {
                        return if shift_held {
                            self.step_backward(active_space)
                        } else {
                            self.step_forward(active_space)
                        };
                    }
                    scancode::GRAVE => {
                        return self.step_same_app(active_space, shift_held);
                    }
                    _ => {}
                }
            }
        } else if self.active && code == scancode::ALT_LEFT {
            return self.commit();
        }
        SwitcherAction::None
    }

    // ── Internals ────────────────────────────────────────────────────────────

    fn step(&mut self, mode: SwitcherMode, active_space: u8, backward: bool) -> SwitcherAction {
        let need_open = !self.active || self.mode != mode || self.session_space != active_space;
        if need_open {
            if !self.active {
                self.original_focus = self.focused();
            }
            self.mode = mode;
            self.session_space = active_space;
            self.build_candidates(mode, active_space);
            if self.candidate_len == 0 {
                self.active = false;
                return SwitcherAction::None;
            }
            self.active = true;
            self.selected_idx = if self.candidate_len == 1 {
                0
            } else if backward {
                self.candidate_len - 1
            } else {
                1
            };
        } else {
            if self.candidate_len == 0 {
                self.active = false;
                return SwitcherAction::None;
            }
            if backward {
                self.selected_idx = if self.selected_idx == 0 {
                    self.candidate_len - 1
                } else {
                    self.selected_idx - 1
                };
            } else {
                self.selected_idx = (self.selected_idx + 1) % self.candidate_len;
            }
        }
        SwitcherAction::Preview(self.candidates[self.selected_idx])
    }

    fn build_candidates(&mut self, mode: SwitcherMode, active_space: u8) {
        self.candidate_len = 0;
        for i in 0..self.len {
            if let Some(w) = self.mru[i] {
                if self.current_space_only && w.space != active_space {
                    continue;
                }
                if let SwitcherMode::SameApp(aid) = mode {
                    if w.app_id != aid {
                        continue;
                    }
                }
                self.candidates[self.candidate_len] = w.id;
                self.candidate_len += 1;
            }
        }
    }

    fn anchor_window(&self, active_space: u8) -> Option<SwitcherWindow> {
        for i in 0..self.len {
            if let Some(w) = self.mru[i] {
                if !self.current_space_only || w.space == active_space {
                    return Some(w);
                }
            }
        }
        None
    }

    fn find_index(&self, id: u64) -> Option<usize> {
        for i in 0..self.len {
            if let Some(w) = self.mru[i] {
                if w.id == id {
                    return Some(i);
                }
            }
        }
        None
    }

    fn find_window(&self, id: u64) -> Option<SwitcherWindow> {
        self.find_index(id).and_then(|i| self.mru[i])
    }

    fn promote_index(&mut self, pos: usize) {
        if pos == 0 || pos >= self.len {
            return;
        }
        let item = self.mru[pos];
        for i in (1..=pos).rev() {
            self.mru[i] = self.mru[i - 1];
        }
        self.mru[0] = item;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_switcher() -> WindowSwitcher {
        let mut sw = WindowSwitcher::new();
        // Register in focus order: 1 -> 2 -> 3 -> 4, so MRU is [4, 3, 2, 1].
        assert!(sw.register_window(SwitcherWindow::new(1, 10, 0), true));
        assert!(sw.register_window(SwitcherWindow::new(2, 20, 0), true));
        assert!(sw.register_window(SwitcherWindow::new(3, 10, 1), true));
        assert!(sw.register_window(SwitcherWindow::new(4, 20, 0), true));
        sw
    }

    #[test]
    fn mru_order_forward_backward_and_commit() {
        let mut sw = sample_switcher();
        let mut ids = [0u64; 8];
        assert_eq!(sw.mru_ids(&mut ids), 4);
        assert_eq!(&ids[..4], &[4, 3, 2, 1]);

        // Alt+Tab once -> selects MRU[1] = 3.
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(3));
        assert!(sw.is_active());

        // Alt+Tab again -> selects MRU[2] = 2.
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(2));

        // Alt+Shift+Tab -> back to 3.
        assert_eq!(sw.step_backward(0), SwitcherAction::Preview(3));

        // Commit -> focuses 3 and promotes it to MRU head: [3, 4, 2, 1].
        assert_eq!(sw.commit(), SwitcherAction::Commit(3));
        assert!(!sw.is_active());
        assert_eq!(sw.focused(), Some(3));
        sw.mru_ids(&mut ids);
        assert_eq!(&ids[..4], &[3, 4, 2, 1]);
    }

    #[test]
    fn esc_cancel_restores_original_without_changing_mru() {
        let mut sw = sample_switcher();
        let mut before = [0u64; 4];
        sw.mru_ids(&mut before);
        assert_eq!(before, [4, 3, 2, 1]);

        assert_eq!(
            sw.handle_key(scancode::TAB, true, true, false, 0),
            SwitcherAction::Preview(3)
        );
        assert_eq!(
            sw.handle_key(scancode::TAB, true, true, false, 0),
            SwitcherAction::Preview(2)
        );
        // Press Esc -> restores original focus (4) and leaves MRU untouched.
        assert_eq!(
            sw.handle_key(scancode::ESC, true, true, false, 0),
            SwitcherAction::Restore(4)
        );
        assert!(!sw.is_active());
        let mut after = [0u64; 4];
        sw.mru_ids(&mut after);
        assert_eq!(after, before);
    }

    #[test]
    fn alt_grave_cycles_same_app_only() {
        let mut sw = sample_switcher();
        // MRU is [4(app=20,sp=0), 3(app=10,sp=1), 2(app=20,sp=0), 1(app=10,sp=0)].
        // Focused window 4 has app_id 20 -> same-app candidates are [4, 2].
        assert_eq!(
            sw.handle_key(scancode::GRAVE, true, true, false, 0),
            SwitcherAction::Preview(2)
        );
        assert_eq!(sw.candidates(), &[4, 2]);
        // Cycling again wraps back to 4.
        assert_eq!(
            sw.handle_key(scancode::GRAVE, true, true, false, 0),
            SwitcherAction::Preview(4)
        );
        // Step backward -> 2, release Alt -> commits 2.
        assert_eq!(
            sw.handle_key(scancode::GRAVE, true, true, true, 0),
            SwitcherAction::Preview(2)
        );
        assert_eq!(
            sw.handle_key(scancode::ALT_LEFT, false, false, false, 0),
            SwitcherAction::Commit(2)
        );
        assert_eq!(sw.focused(), Some(2));
    }

    #[test]
    fn current_space_only_filtering() {
        let mut sw = sample_switcher();
        sw.set_current_space_only(true);
        // On Space 0: MRU windows are [4, 2, 1] (window 3 is on Space 1).
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(2));
        assert_eq!(sw.candidates(), &[4, 2, 1]);
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(1));
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(4));
        assert_eq!(sw.cancel(), SwitcherAction::Restore(4));

        // On Space 1: only window 3 exists.
        assert_eq!(sw.step_forward(1), SwitcherAction::Preview(3));
        assert_eq!(sw.candidates(), &[3]);
        assert_eq!(sw.commit(), SwitcherAction::Commit(3));
    }

    #[test]
    fn window_removal_during_active_session() {
        let mut sw = sample_switcher();
        assert_eq!(sw.step_forward(0), SwitcherAction::Preview(3));
        // Close window 3 while highlighted.
        assert!(sw.remove_window(3));
        assert_eq!(sw.candidates(), &[4, 2, 1]);
        assert_eq!(sw.selected(), Some(2));
        assert_eq!(sw.commit(), SwitcherAction::Commit(2));
        assert_eq!(sw.len(), 3);
    }
}
