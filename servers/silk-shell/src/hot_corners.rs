// SPDX-License-Identifier: GPL-3.0-only
//! Hot corners (slice S5): pushing the pointer into a screen corner runs that
//! corner's action, as GNOME's Activities corner and KDE's screen edges do. By
//! default the top-left corner opens the window overview; Settings
//! (`desktop.corner_*`) gives each corner one of [`ACTIONS`].
//!
//! A corner fires once when the pointer reaches its corner pixel, and again
//! only after the pointer has left it by [`REARM`] pixels. It never fires
//! while a button is held (a window or selection dragged into the corner), and
//! not for a pointer that was already in the corner when tracking began (the
//! boot pointer sits at 0,0). Pure logic, host-tested in `tests/hot_corners.rs`.

/// Corner choices, in `sex_config::CORNER_ACTIONS` order (append-only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { Nothing, Overview, Launcher, Notifications, Lock }
pub const ACTIONS: [Action; 5] = [Action::Nothing, Action::Overview, Action::Launcher, Action::Notifications, Action::Lock];

impl Action {
    /// The action for a `desktop.corner_*` setting value; unknown values do nothing.
    pub fn from_setting(v: i32) -> Action { ACTIONS.get(v as usize).copied().unwrap_or(Action::Nothing) }
    pub fn name(self) -> &'static str {
        match self { Action::Nothing => "none", Action::Overview => "overview", Action::Launcher => "launcher", Action::Notifications => "notifications", Action::Lock => "lock" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner { TopLeft, TopRight, BottomLeft, BottomRight }
pub const CORNERS: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

impl Corner {
    pub fn index(self) -> usize { self as usize }
    pub fn name(self) -> &'static str {
        match self { Corner::TopLeft => "top_left", Corner::TopRight => "top_right", Corner::BottomLeft => "bottom_left", Corner::BottomRight => "bottom_right" }
    }
    /// The corner pixel of a `w`×`h` screen.
    pub fn point(self, w: i32, h: i32) -> (i32, i32) {
        match self { Corner::TopLeft => (0, 0), Corner::TopRight => (w - 1, 0), Corner::BottomLeft => (0, h - 1), Corner::BottomRight => (w - 1, h - 1) }
    }
}

/// Pixels the pointer must move away from every corner before one fires again.
/// 32, not 8: a trackpad finger resting by the corner wobbles a few pixels and must
/// not fire it again and again (x17, 2026-11-29).
pub const REARM: i32 = 32;

/// The corner whose pixel the pointer is on.
pub fn at(x: i32, y: i32, w: i32, h: i32) -> Option<Corner> {
    if w <= 0 || h <= 0 { return None; }
    CORNERS.into_iter().find(|c| c.point(w, h) == (x, y))
}

/// How far the pointer is from the nearest corner (the larger of the two
/// distances along the axes).
pub fn distance(x: i32, y: i32, w: i32, h: i32) -> i32 {
    CORNERS.iter().map(|c| { let (cx, cy) = c.point(w, h); (x - cx).abs().max((y - cy).abs()) }).min().unwrap_or(i32::MAX)
}

/// Milliseconds the pointer must rest in a corner before it fires, so reaching
/// for something at the screen's edge (the SilkBar logo, a menu) does not.
pub const DWELL_MS: u64 = 300;

pub struct Tracker { armed: bool, since: Option<u64> }

impl Tracker {
    /// Disarmed until the pointer is first seen away from the corners.
    pub const fn new() -> Self { Tracker { armed: false, since: None } }
    pub fn armed(&self) -> bool { self.armed }
    /// Milliseconds until a corner the pointer rests in fires, if one is counting down:
    /// a still pointer sends no input, so the Shell must wake by itself to see it.
    /// Corners are off for now (the session is locked): no dwell is running.
    pub fn pause(&mut self) { self.since = None; }
    pub fn pending_ms(&self, now_ms: u64) -> Option<u64> {
        self.since.map(|t| DWELL_MS.saturating_sub(now_ms.saturating_sub(t)).max(1))
    }
    /// The pointer is at `x`,`y` on a `w`×`h` screen at `now_ms`; `held`: a button
    /// is down or something holds the pointer. The corner that fires now, if one
    /// does. A press while in the corner (a click meant for what is there) or a
    /// drag into it disarms it until the pointer leaves.
    pub fn update(&mut self, x: i32, y: i32, w: i32, h: i32, held: bool, now_ms: u64) -> Option<Corner> {
        if distance(x, y, w, h) >= REARM { self.armed = true; self.since = None; return None; }
        let Some(corner) = at(x, y, w, h) else { self.since = None; return None };
        if !self.armed { return None; }
        if held { self.armed = false; self.since = None; return None; }
        let since = *self.since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < DWELL_MS { return None; }
        self.armed = false;
        self.since = None;
        Some(corner)
    }
}
