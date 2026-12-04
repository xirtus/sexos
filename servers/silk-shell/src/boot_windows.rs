// SPDX-License-Identifier: GPL-3.0-only
//! Seed normal desktop frames minimized, before registration, tiling or first paint.
use super::*;

pub(super) fn quiet() -> bool {
    sex_pdx::display_boot::quiet_desktop() && sex_pdx::crash_log::restarts() == 0
}

pub(super) unsafe fn initialize() {
    if !quiet() { return; }
    for sid in [SURFACE_ID_LINEN, SURFACE_ID_QUIL] {
        if let Some(frame) = frame_for_surface(sid) {
            set_frame_minimized(frame, true);
            set_lifecycle_state(sid, LifecycleState::Minimized);
        }
    }
    FOCUSED_SURFACE_ID = 0;
}
