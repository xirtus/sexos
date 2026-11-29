// SPDX-License-Identifier: GPL-3.0-only
//! The Save/Open dialog. A program asking Files for a file (`sex_app::files::pick`) tells
//! Shell (`OP_PICKER_SHOW`); Shell brings Loom up to answer it, focusing the Loom already
//! running or starting one. When the program has its answer (`OP_PICKER_DONE`) Shell
//! focuses the asking window again and puts away a Loom it started only for the question,
//! so the dialog comes and goes like a KDE or macOS file dialog.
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

pub(crate) unsafe fn receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != OP_PICKER_SHOW && msg.type_id != OP_PICKER_DONE { return false; }
    // Only the run itself speaks for its window.
    if msg.arg0 != msg.caller_pd as u64 || msg.arg1 != msg.caller_task as u64 { return true; }
    let Some(entry) = APP_CUSTODY.iter().flatten().find(|e| e.target == msg.caller_pd && e.task == msg.caller_task && !e.dead) else { return true };
    let (target, task, surface) = (entry.target, entry.task, entry.surface);
    if crate::program_notify::name(target) == Some("loom") { return true; }
    if msg.type_id == OP_PICKER_SHOW {
        ASKER = Some((target, task, surface));
        STARTED = false;
        START_UNTIL = 0;
        let focused = focus_loom();
        if !focused { START_UNTIL = sex_pdx::get_ticks().saturating_add(5_000); start_loom(); }
        sex_pdx::serial_record!("[shell.picker.show] target={} mode={} loom_focused={} started={}", target, msg.arg2, focused as u8, STARTED as u8);
        return true;
    }
    if ASKER.is_some_and(|(t, k, _)| t == target && k == task) {
        ASKER = None;
        START_UNTIL = 0;
        let put_away = STARTED && loom_surface().and_then(|sid| frame_for_surface(sid)).is_some_and(|f| minimize_frame(f));
        STARTED = false;
        if let Some(f) = frame_for_surface(surface) { if frame_is_minimized(f) { restore_minimized_frame(f); } }
        let back = surface_is_alive(surface) && try_set_focus(surface);
        sex_pdx::serial_record!("[shell.picker.done] target={} focus_back={} loom_put_away={}", target, back as u8, put_away as u8);
    }
    true
}

/// From the main loop: a Loom that could not be started at once is started when Shell can.
pub(crate) unsafe fn poll() {
    if START_UNTIL == 0 || ASKER.is_none() { return; }
    if sex_pdx::get_ticks() > START_UNTIL {
        START_UNTIL = 0;
        sex_pdx::serial_record!("[shell.picker.start.failed] why=busy");
        return;
    }
    start_loom();
}

unsafe fn start_loom() {
    if loom_surface().is_some() { START_UNTIL = 0; let _ = focus_loom(); return; }
    let Some(name) = sex_pdx::program_store::pack_name(b"loom") else { START_UNTIL = 0; return };
    if program_start_own(name) { STARTED = true; START_UNTIL = 0; }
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
