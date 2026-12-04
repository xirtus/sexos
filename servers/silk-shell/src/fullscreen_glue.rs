// SPDX-License-Identifier: GPL-3.0-only
//! Full-screen program windows (`sex_pdx::app_fullscreen`), for games.
//!
//! A program asks for full screen for its own window. Shell tells it its pixel area
//! is the whole screen (the usual resize event, kept while full screen however the
//! frame is tiled), and names the window to Display while it has focus: Display then
//! shows only its pixels, edge to edge, with no title bar and no SilkBar. Switching
//! away shows the desktop; switching back brings full screen back. The pointer goes
//! to that program in screen pixels. Full screen ends when the program asks, or when
//! its window is no longer a live program window.
//!
//! Serial record: `[shell.fullscreen] sid=.. on=..`, `[shell.fullscreen.shown] sid=..`.
use sex_pdx::app_fullscreen::{ENTER, LEAVE, OP_DISPLAY_FULLSCREEN};
use sex_pdx::clipboard::Participant;

/// The window that asked for full screen.
static mut WANT: u64 = 0;
/// The surface Display was last told (0: none).
static mut SHOWN: u64 = 0;

/// The live program window `pd`/`task` owns.
unsafe fn own_window(pd: u32, task: u32) -> Option<(u64, Participant)> {
    let e = unsafe { crate::APP_CUSTODY.iter().flatten().find(|e| e.target == pd && e.task == task && !e.dead && !e.retired && !e.close_pending) }?;
    let p = unsafe { crate::program_participant(e.surface) }?;
    Some((e.surface, p))
}

/// A program's `OP_FULLSCREEN`.
pub unsafe fn request(msg: &sex_pdx::PdxMessage) {
    let Some((sid, _)) = (unsafe { own_window(msg.caller_pd, msg.caller_task) }) else {
        sex_pdx::serial_record!("[shell.fullscreen.denied] pd={} task={} reason=no_program_window", msg.caller_pd, msg.caller_task);
        return;
    };
    let on = match msg.arg0 { ENTER => true, LEAVE => false, _ => return };
    let was = unsafe { WANT } == sid;
    if on == was { return; }
    unsafe { WANT = if on { sid } else { 0 }; }
    sex_pdx::serial_record!("[shell.fullscreen] sid={} on={}", sid, on as u8);
    // The program's area: the whole screen, or its frame's again.
    let (w, h) = unsafe { crate::get_surface_bounds(sid) }.map_or((0, 0), |(_, _, w, h)| (w, h));
    unsafe { crate::program_resize_note(sid, w, h); }
    unsafe { poll(); }
}

/// Whether window `sid` is full screen (its area is the whole screen).
pub unsafe fn wants(sid: u64) -> bool { sid != 0 && unsafe { WANT } == sid }

/// The whole screen's size.
pub fn screen() -> (u32, u32) { (crate::desktop_width().max(0) as u32, crate::desktop_height().max(0) as u32) }

/// The program shown full screen now, for the pointer: (surface, participant).
pub unsafe fn shown() -> Option<(u64, Participant)> {
    let sid = unsafe { SHOWN };
    if sid == 0 { return None; }
    unsafe { crate::program_participant(sid) }.map(|p| (sid, p))
}

/// Every Shell loop turn: tell Display which window is full screen now.
pub unsafe fn poll() {
    let want = unsafe { WANT };
    if want == 0 && unsafe { SHOWN } == 0 { return; }
    let live = want != 0 && unsafe { crate::program_participant(want) }.is_some();
    if want != 0 && !live {
        unsafe { WANT = 0; }
        sex_pdx::serial_record!("[shell.fullscreen] sid={} on=0 reason=gone", want);
    }
    let show = if live && unsafe { crate::FOCUSED_SURFACE_ID } == want { want } else { 0 };
    if show == unsafe { SHOWN } { return; }
    let owner = if show == 0 { 0 } else { unsafe { own_owner(show) } };
    let (status, _) = sex_pdx::pdx_call(crate::SLOT_DISPLAY, OP_DISPLAY_FULLSCREEN, show, owner as u64, 0);
    if status != 0 { return; }
    unsafe { SHOWN = show; }
    sex_pdx::serial_record!("[shell.fullscreen.shown] sid={} owner={}", show, owner);
}

unsafe fn own_owner(sid: u64) -> u32 {
    unsafe { crate::program_participant(sid) }.map_or(0, |p| p.subject.pd)
}
