// SPDX-License-Identifier: GPL-3.0-only
//! Exclusive program presentation. Normal frame placement, zoom and workspace
//! membership stay in the window manager while Display presents the bitmap alone.
//!
//! Full screen works like a macOS full-screen Space: a program that goes full
//! screen stays full screen until it (or the person) leaves it. Opening or
//! focusing another window does not take that away. The full-screen program
//! steps aside (its frame is minimized, so nothing draws at the wrong size)
//! and comes back full screen as soon as it gets focus again (Alt+Tab, the
//! SilkBar, its launcher entry). Several programs can each hold full screen;
//! Display presents the focused one.
use super::*;
use sex_pdx::clipboard::Participant;
use sex_pdx::fullscreen as wire;

/// Programs that hold full screen at once (one per "full-screen Space").
const MEMBERS: usize = 4;

static mut OWNERS: [Option<Participant>; MEMBERS] = [None; MEMBERS];
/// The member Display presents right now (focused, nothing on top of it).
static mut PRESENTED: Option<Participant> = None;
static mut DISPLAY_DIRTY: bool = false;
static mut ESCAPE_DOWN: bool = false;
static mut NOTICES: [Option<(Participant, bool)>; app_catalog::COUNT] = [None; app_catalog::COUNT];
static mut LAST_SIZE: (u32, u32) = (0, 0);

/// The surface Display presents alone, if any.
pub(super) unsafe fn surface() -> Option<u64> {
    PRESENTED.map(|p| p.surface)
}
/// Whether `sid` holds full screen, presented or stepped aside.
pub(super) unsafe fn member(sid: u64) -> bool {
    sid != 0 && OWNERS.iter().flatten().any(|p| p.surface == sid)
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
unsafe fn log(event: &str, sid: u64) {
    sex_pdx::serial_record!(
        "[shell.fullscreen] event={} sid={} surface={} members={} width={} height={}",
        event,
        sid,
        surface().unwrap_or(0),
        OWNERS.iter().flatten().count(),
        desktop_width(),
        desktop_height()
    );
}
/// Change only what Display presents; full-screen membership is unchanged.
unsafe fn present(p: Option<Participant>) {
    if PRESENTED == p {
        return;
    }
    PRESENTED = p;
    POINTER_CAPTURE = 0;
    POINTER_HOVER = 0;
    HOVERED_FRAME_LIGHT = FRAME_LIGHT_NONE;
    DISPLAY_DIRTY = true;
    publish();
    log(if p.is_some() { "present" } else { "aside" }, p.map_or(0, |p| p.surface));
}
unsafe fn add(p: Participant) -> bool {
    if !OWNERS.contains(&Some(p)) {
        let Some(slot) = OWNERS.iter_mut().find(|o| o.is_none()) else {
            return false;
        };
        *slot = Some(p);
        LAST_SIZE = size();
        notice(p, true);
        resize(p.surface);
    }
    present(Some(p));
    log("enter", p.surface);
    true
}
/// The program leaves full screen and goes back to an ordinary window.
unsafe fn remove(p: Participant, live: bool) {
    let Some(slot) = OWNERS.iter_mut().find(|o| **o == Some(p)) else {
        return;
    };
    *slot = None;
    if PRESENTED == Some(p) {
        present(None);
    }
    if live {
        notice(p, false);
        // Stepped aside: bring it back as a normal window, without taking focus.
        if let Some(fid) = frame_for_surface(p.surface) {
            if frame_is_minimized(fid) {
                restore_minimized_frame_inner(fid, false);
            }
        }
        resize(p.surface);
    }
    log("leave", p.surface);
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
/// Leave full screen for the presented program (Escape, Super+F, window moves).
pub(super) unsafe fn clear() {
    if let Some(p) = PRESENTED {
        remove(p, true);
    }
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
    if PRESENTED.is_some() {
        clear();
        return true;
    }
    let Some(p) = focused_program_participant() else {
        return toggle_zoom_focused_frame();
    };
    if lock::locked() {
        return false;
    }
    if OWNERS.contains(&Some(p)) {
        // Focused but covered for a moment: Super+F still means "leave".
        remove(p, true);
        return true;
    }
    add(p)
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
        if msg.arg0 == 0 && OWNERS.contains(&Some(p)) {
            remove(p, true);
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
            add(p);
        }
    }
    notice(p, OWNERS.contains(&Some(p)));
    true
}
unsafe fn live(p: Participant) -> bool {
    // Bind to the exact run, even if a row is closed and subsequently reused.
    APP_CUSTODY.iter().flatten().any(|e| {
        e.target == p.subject.pd
            && e.task == p.subject.task
            && !e.dead
            && !e.retired
            && !e.close_pending
    })
}
/// Something the person opened sits above every window for a moment.
unsafe fn covered() -> bool {
    lock::locked()
        || OVERVIEW.is_open()
        || COMMAND_PALETTE_OPEN
        || ATLAS_MODE_ENABLED
        || SWITCHER.is_open()
        || spotlight_glue::is_open()
}
pub(super) unsafe fn poll() {
    let covered = covered();
    let focus = FOCUSED_SURFACE_ID;
    // Focus went to another window (or nowhere), not to an overlay.
    let elsewhere = !covered && (focus == 0 || frame_for_surface(focus).is_some());
    let mut show = None;
    for i in 0..MEMBERS {
        let Some(p) = OWNERS[i] else { continue };
        if !live(p) {
            remove(p, false);
            continue;
        }
        let Some(fid) = frame_for_surface(p.surface) else {
            remove(p, false);
            continue;
        };
        if focus == p.surface {
            if !covered && frame_accepts_input(fid) {
                show = Some(p);
            }
        } else if elsewhere && surface_scene_id(p.surface) == Some(ACTIVE_SCENE_IDX) && !frame_is_minimized(fid) {
            // Another window took focus: step aside like a full-screen Space,
            // so it is never drawn as a tile at full-screen size.
            if PRESENTED == Some(p) {
                present(None);
            }
            if minimize_frame(fid) {
                log("step-aside", p.surface);
            }
        }
    }
    present(show);
    if !OWNERS.iter().all(Option::is_none) && size() != LAST_SIZE {
        LAST_SIZE = size();
        for p in OWNERS.iter().flatten() {
            resize(p.surface);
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
    DISPLAY_DIRTY
        || NOTICES.iter().any(Option::is_some)
        || PRESENTED.is_some_and(|p| p.surface != FOCUSED_SURFACE_ID)
}
pub(super) unsafe fn display_restarted() {
    if PRESENTED.is_some() {
        DISPLAY_DIRTY = true;
    }
}
