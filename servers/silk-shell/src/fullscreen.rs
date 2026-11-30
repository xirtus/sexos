// SPDX-License-Identifier: GPL-3.0-only
//! Exclusive program presentation. Normal frame placement, zoom and workspace
//! membership stay in the window manager while Display presents the bitmap alone.
use super::*;
use sex_pdx::clipboard::Participant;
use sex_pdx::fullscreen as wire;

static mut OWNER: Option<Participant> = None;
static mut DISPLAY_DIRTY: bool = false;
static mut ESCAPE_DOWN: bool = false;
static mut NOTICES: [Option<(Participant, bool)>; app_catalog::COUNT] = [None; app_catalog::COUNT];
static mut LAST_SIZE: (u32, u32) = (0, 0);

pub(super) unsafe fn surface() -> Option<u64> {
    OWNER.map(|p| p.surface)
}
unsafe fn size() -> (u32, u32) {
    (desktop_width() as u32, desktop_height() as u32)
}
unsafe fn notice(p: Participant, active: bool) {
    if let Some(row) = app_catalog::by_target(p.subject.pd) {
        NOTICES[row.ordinal as usize] = Some((p, active));
    }
}
unsafe fn resize(sid: u64) {
    if let Some((_, _, w, h)) = get_surface_bounds(sid) {
        program_resize_note(sid, w, h);
    }
}
unsafe fn set(owner: Option<Participant>) {
    if OWNER == owner {
        return;
    }
    if let Some(old) = OWNER.take() {
        notice(old, false);
        resize(old.surface);
    }
    OWNER = owner;
    if let Some(p) = owner {
        LAST_SIZE = size();
        notice(p, true);
        resize(p.surface);
    }
    POINTER_CAPTURE = 0;
    POINTER_HOVER = 0;
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
    DISPLAY_DIRTY = true;
    publish();
    sex_pdx::serial_record!(
        "[shell.fullscreen] surface={} width={} height={}",
        surface().unwrap_or(0),
        desktop_width(),
        desktop_height()
    );
}
unsafe fn publish() {
    if DISPLAY_DIRTY {
        let status = pdx_call(
            SLOT_DISPLAY,
            wire::DISPLAY_SET,
            surface().unwrap_or(0),
            0,
            0,
        )
        .0;
        DISPLAY_DIRTY = status == sex_pdx::ERR_SERVICE_NOT_READY;
    }
}
pub(super) unsafe fn clear() {
    set(None);
}
/// Consume the whole key cycle: holding Escape must not close the restored player.
pub(super) unsafe fn escape(code: u8, value: u64) -> bool {
    if code != 0x01 {
        return false;
    }
    if ESCAPE_DOWN {
        if value == 0 {
            ESCAPE_DOWN = false;
        }
        return true;
    }
    if value == 1 && surface().is_some() {
        ESCAPE_DOWN = true;
        clear();
        return true;
    }
    false
}
pub(super) unsafe fn toggle() -> bool {
    if OWNER.is_some() {
        clear();
        return true;
    }
    let Some(p) = focused_program_participant() else {
        return toggle_zoom_focused_frame();
    };
    if lock::locked() {
        return false;
    }
    set(Some(p));
    true
}
pub(super) unsafe fn request(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != wire::OP_REQUEST {
        return false;
    }
    let Some(row) = app_catalog::by_target(msg.caller_pd) else {
        return true;
    };
    let Some(p) = program_participant(row.frame()) else {
        return true;
    };
    if p.subject.task != msg.caller_task || p.subject.pd != msg.caller_pd {
        return true;
    }
    if msg.arg1 == 0 && msg.arg2 == 0 {
        if msg.arg0 == 0 && OWNER == Some(p) {
            clear();
        }
        if msg.arg0 == 1
            && FOCUSED_SURFACE_ID == row.frame()
            && !lock::locked()
            && !OVERVIEW.is_open()
            && !COMMAND_PALETTE_OPEN
            && !ATLAS_MODE_ENABLED
            && !spotlight_glue::is_open()
            && frame_for_surface(row.frame()).is_some_and(|fid| frame_accepts_input(fid))
        {
            set(Some(p));
        }
    }
    notice(p, OWNER == Some(p));
    true
}
pub(super) unsafe fn poll() {
    if let Some(owner) = OWNER {
        // Bind to the exact run, even if a row is closed and subsequently reused.
        let live = APP_CUSTODY.iter().flatten().any(|e| {
            e.target == owner.subject.pd
                && e.task == owner.subject.task
                && !e.dead
                && !e.retired
                && !e.close_pending
        });
        if !live
            || FOCUSED_SURFACE_ID != owner.surface
            || lock::locked()
            || OVERVIEW.is_open()
            || COMMAND_PALETTE_OPEN
            || ATLAS_MODE_ENABLED
            || SWITCHER.is_open()
            || spotlight_glue::is_open()
            || !frame_for_surface(owner.surface).is_some_and(|f| frame_accepts_input(f))
        {
            clear();
        } else if size() != LAST_SIZE {
            LAST_SIZE = size();
            resize(owner.surface);
        }
    }
    publish();
    for n in NOTICES.iter_mut() {
        if let Some((destination, on)) = *n {
            if APP_INPUT.push(app_input::Item {
                destination,
                input: app_input::Input::Fullscreen(on),
            }) {
                *n = None;
            }
        }
    }
}
pub(super) unsafe fn pending() -> bool {
    DISPLAY_DIRTY || NOTICES.iter().any(Option::is_some)
}
pub(super) unsafe fn display_restarted() {
    if OWNER.is_some() {
        DISPLAY_DIRTY = true;
    }
}
