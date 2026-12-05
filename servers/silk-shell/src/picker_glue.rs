// SPDX-License-Identifier: GPL-3.0-only
//! The Save/Open dialog. A program asking Files for a file (`sex_app::files::pick`) tells
//! Shell (`OP_PICKER_SHOW`); Shell brings Loom up to answer it, focusing the Loom already
//! running or starting one. When the program has its answer (`OP_PICKER_DONE`) Shell
//! focuses the asking window again and puts away a Loom it started only for the question,
//! so the dialog comes and goes like a KDE or macOS file dialog.
//!
//! While it answers, Loom floats centred above the asker like a dialog instead of joining
//! the tiling: a full-screen program stays full screen (the tiling would otherwise split
//! it to make room for Loom). A Loom that was already tiled goes back afterwards.
//!
//! Before this, the question waited until the person happened to open Loom themselves,
//! so Save As and Open in every program looked dead.
use super::*;
use sex_pdx::file_chooser::{OP_PICKER_DONE, OP_PICKER_SHOW};

/// The asking run (target, task) and its window.
static mut ASKER: Option<(u32, u32, u64)> = None;
/// Shell started Loom for this question: it is put away again afterwards.
static mut STARTED: bool = false;
/// Loom must still be started (Shell was busy reading another program): until this tick.
static mut START_UNTIL: u64 = 0;
/// Shell started Loom for the question at this tick and is waiting for its window (0: not).
static mut WINDOW_DUE: u64 = 0;
/// Loom's frame floated for this question, and whether it was floating before.
static mut FLOATED: Option<(u32, bool)> = None;

pub(crate) unsafe fn receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != OP_PICKER_SHOW && msg.type_id != OP_PICKER_DONE { return false; }
    sex_pdx::serial_record!("[shell.picker.recv] op={:#x} caller={}/{} mode={}", msg.type_id, msg.caller_pd, msg.caller_task, msg.arg2);
    // Only the run itself speaks for its window.
    if msg.arg0 != msg.caller_pd as u64 || msg.arg1 != msg.caller_task as u64 {
        sex_pdx::serial_record!("[shell.picker.ignored] why=not-self caller={}/{} says={}/{}", msg.caller_pd, msg.caller_task, msg.arg0, msg.arg1);
        if msg.type_id == OP_PICKER_SHOW { shell_notice(b"Save/Open box: the asking window could not be matched (task)", 1); }
        return true;
    }
    let Some(entry) = APP_CUSTODY.iter().flatten().find(|e| e.target == msg.caller_pd && e.task == msg.caller_task && !e.dead) else {
        sex_pdx::serial_record!("[shell.picker.ignored] why=no-window caller={}/{}", msg.caller_pd, msg.caller_task);
        if msg.type_id == OP_PICKER_SHOW { shell_notice(b"Save/Open box: the asking program has no window here", 1); }
        return true;
    };
    let (target, task, surface) = (entry.target, entry.task, entry.surface);
    if crate::program_notify::name(target) == Some("loom") { return true; }
    if msg.type_id == OP_PICKER_SHOW {
        ASKER = Some((target, task, surface));
        STARTED = false;
        START_UNTIL = 0;
        unfloat_loom();
        let focused = focus_loom();
        if focused { float_loom(); }
        if !focused { START_UNTIL = sex_pdx::get_ticks().saturating_add(5_000); start_loom(); }
        sex_pdx::serial_record!("[shell.picker.show] target={} mode={} loom_focused={} started={}", target, msg.arg2, focused as u8, STARTED as u8);
        return true;
    }
    if ASKER.is_some_and(|(t, k, _)| t == target && k == task) {
        ASKER = None;
        START_UNTIL = 0;
        WINDOW_DUE = 0;
        let put_away = STARTED && loom_surface().and_then(|sid| frame_for_surface(sid)).is_some_and(|f| minimize_frame(f));
        // After putting it away, so a started Loom never flashes into the tiling.
        unfloat_loom();
        STARTED = false;
        if let Some(f) = frame_for_surface(surface) { if frame_is_minimized(f) { restore_minimized_frame(f); } }
        let back = surface_is_alive(surface) && try_set_focus(surface);
        sex_pdx::serial_record!("[shell.picker.done] target={} focus_back={} loom_put_away={}", target, back as u8, put_away as u8);
    }
    true
}

/// From the main loop: a Loom that could not be started at once is started when Shell can.
pub(crate) unsafe fn poll() {
    if ASKER.is_none() { return; }
    // A Loom started for the question floats as soon as its window is there.
    if FLOATED.is_none() && loom_surface().is_some() { float_loom(); }
    if WINDOW_DUE != 0 {
        if loom_surface().is_some() { WINDOW_DUE = 0; sex_pdx::serial_record!("[shell.picker.window] up=1"); }
        else if sex_pdx::get_ticks() > WINDOW_DUE {
            WINDOW_DUE = 0;
            sex_pdx::serial_record!("[shell.picker.window] up=0 reading={}", PROGRAM_READING as u8);
            shell_notice(b"Loom was started for Save/Open but no window came up", 1);
        }
    }
    if START_UNTIL == 0 { return; }
    if sex_pdx::get_ticks() > START_UNTIL {
        START_UNTIL = 0;
        let why = busy_reason();
        sex_pdx::serial_record!("[shell.picker.start.failed] why={}", why);
        let mut text = [0u8; 96];
        let mut n = 0;
        for &b in b"Could not open Loom for Save/Open: ".iter().chain(why.as_bytes()) { if n < text.len() { text[n] = b; n += 1; } }
        shell_notice(&text[..n], 1);
        return;
    }
    start_loom();
}

/// Why Shell cannot start a program now, in words for the notice.
unsafe fn busy_reason() -> &'static str {
    if PROGRAM_READING { "still reading another program" }
    else if restricted_routes::busy() { "a helper is starting" }
    else if PROGRAM_REBIRTH.is_some() { "a program is restarting" }
    else if LAUNCH_ASKER.is_some() { "another launch is waiting" }
    else if RECORD_SPAWN_WANTED != 0 { "copies are starting" }
    else if program_free_row().is_none() { "no free program row" }
    else { "the program store refused loom" }
}

unsafe fn start_loom() {
    if loom_surface().is_some() { START_UNTIL = 0; let _ = focus_loom(); return; }
    let Some(name) = sex_pdx::program_store::pack_name(b"loom") else {
        START_UNTIL = 0;
        sex_pdx::serial_record!("[shell.picker.start.failed] why=no-name");
        shell_notice(b"Could not open Loom for Save/Open: no program named loom", 1);
        return;
    };
    if program_start_own(name) { STARTED = true; START_UNTIL = 0; WINDOW_DUE = sex_pdx::get_ticks().saturating_add(8_000); sex_pdx::serial_record!("[shell.picker.start] asked=1"); }
}

/// The running Loom's window.
unsafe fn loom_surface() -> Option<u64> {
    APP_CUSTODY.iter().flatten()
        .find(|e| !e.dead && !e.retired && crate::program_notify::name(e.target) == Some("loom"))
        .map(|e| e.surface)
        .filter(|sid| surface_is_alive(*sid))
}

/// Shows and focuses a running Loom window. False when Loom is not running.
unsafe fn focus_loom() -> bool {
    let Some(sid) = loom_surface() else { return false };
    if let Some(f) = frame_for_surface(sid) { if frame_is_minimized(f) { restore_minimized_frame(f); } }
    try_set_focus(sid)
}

/// Floats Loom centred over the desktop and gives the tiled windows their room back.
unsafe fn float_loom() {
    let Some(sid) = loom_surface() else { return };
    let Some(fid) = frame_for_surface(sid) else { return };
    if frame_is_zoomed(fid) { FLOATED = Some((fid, true)); return; }
    let was = wm_frame_flags(fid).is_some_and(|f| f & FRAME_FLAG_FLOATING != 0);
    FLOATED = Some((fid, was));
    if !was {
        set_frame_floating(fid, true);
        wm_place_floating(fid, 70);
        tile_active_scene_frames();
    }
    let _ = try_set_focus(sid);
    sex_pdx::serial_record!("[shell.picker.float] frame={} was_floating={}", fid, was as u8);
}

/// Puts a Loom that was tiled before the question back under the tiling.
unsafe fn unfloat_loom() {
    let Some((fid, was)) = FLOATED.take() else { return };
    if !was && wm_frame_flags(fid).is_some() {
        set_frame_floating(fid, false);
        tile_active_scene_frames();
    }
}
