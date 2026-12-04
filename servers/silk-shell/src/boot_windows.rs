// SPDX-License-Identifier: GPL-3.0-only
//! Seed normal desktop frames minimized, before registration, tiling or first paint.
use super::*;

pub(super) fn quiet() -> bool {
    sex_pdx::display_boot::quiet_desktop() && sex_pdx::crash_log::restarts() == 0
}

static mut WHORL_PENDING: bool = false;

pub(super) unsafe fn initialize() {
    if !quiet() { return; }
    for sid in [SURFACE_ID_LINEN, SURFACE_ID_QUIL] {
        if let Some(frame) = frame_for_surface(sid) {
            set_frame_minimized(frame, true);
            set_lifecycle_state(sid, LifecycleState::Minimized);
        }
    }
    FOCUSED_SURFACE_ID = 0;
    WHORL_PENDING = true;
}

/// Whorl owns the first normal window. Its content may register after Shell.
pub(super) unsafe fn poll() {
    if !WHORL_PENDING || crate::lock::locked() { return; }
    if FOCUSED_SURFACE_ID != 0 && FOCUSED_SURFACE_ID != SURFACE_ID_SPINDLE {
        WHORL_PENDING = false;
    } else if open_spindle_in_active_scene() {
        WHORL_PENDING = false;
        sex_pdx::serial_record!("[shell.boot.whorl] open=1 surface={}", SURFACE_ID_SPINDLE);
    }
}

/// An existing Loom owns the shortcut even while its window is being created.
pub(super) unsafe fn loom_surface() -> Option<u64> {
    APP_CUSTODY.iter().flatten().find(|entry| {
        !entry.dead && !entry.retired && !entry.close_pending &&
            (crate::program_notify::name(entry.target) == Some("loom") ||
             bg_apps_glue::launch_title(entry.target).is_some_and(|name| name.starts_with(b"Loom\0")))
    }).map(|entry| entry.shell_surface().unwrap_or(entry.surface))
}

pub(super) unsafe fn focus_loom(sid: u64) -> bool {
    if !surface_is_alive(sid) { return false; }
    let Some(frame_id) = frame_for_surface(sid) else { return false; };
    let Some(frame) = FRAMES.iter().flatten().find(|frame| frame.frame_id == frame_id) else {
        return false;
    };
    if frame.flags & FRAME_FLAG_PARKED != 0 { return reopen_parked_surface(sid); }
    if frame.scene_id != ACTIVE_SCENE_IDX && (frame.scene_id as usize) < WORKSPACE_COUNT as usize {
        switch_scene(frame.scene_id);
    }
    if frame_is_minimized(frame_id) { return restore_minimized_frame(frame_id); }
    try_set_focus(sid)
}
