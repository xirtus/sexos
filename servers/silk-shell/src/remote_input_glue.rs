// SPDX-License-Identifier: GPL-3.0-only
//! Tether's hands (`sex_pdx::remote_input`): the Shell's grant, its panel
//! indicator, and the hand-off of keys, text, pointer moves, clicks and scrolls to
//! Input, which sends them back through the normal input path.
//!
//! Rules, all checked here:
//! - Only Spindle's own run can take the grant (`silk_ctl::Request::Drive`, which
//!   Spindle sends when its tether goes live and the person has not turned the
//!   tether's input off), and only one run holds it.
//! - Keys and pointer requests come only from that run, or a run started attached
//!   to it, and never while the screen is locked.
//! - While the grant is held a red `TH` item stays in the panel (its tooltip says
//!   what it means and how to stop it). Locking the screen ends the grant, and it
//!   stays off for that Spindle until the person types `tether input on`.
//! - The grant ends when Spindle gives it back or its run ends; whatever the tether
//!   held down is let go. Every grant change and request is logged.

use crate::silk_ctl::Line;
use core::fmt::Write;
use sex_pdx::app_catalog;
use sex_pdx::remote_input::{self as ri, Event, Phase};
use sex_pdx::silk_ctl::Request;

/// The indicator's item id among the Spindle run's tray items (programs use small ids).
const ITEM: u8 = 0xFE;
const RED: u32 = 0x00E5_3935;

#[derive(Clone, Copy)]
struct Grant { pd: u32, task: u32, since: u64, sent: u32 }
static mut GRANT: Option<Grant> = None;
/// A Spindle run whose grant locking the screen ended: it gets it back only when
/// the person asks (`Drive { person: true }`).
static mut STOPPED: Option<(u32, u32)> = None;
static mut LAST_LOOK: u64 = 0;
/// Keys and clicks wait this long after the focus or the workspace changed, as a
/// person's would: on the x17 (v333) a `keys ctrl+n` sent right after `silk focus`
/// was lost while the newly focused window was still coming forward.
const SETTLE_MS: u64 = 400;
static mut SEEN: (u64, u8) = (0, 0);
static mut MOVED_AT: u64 = 0;

/// Whether the focus and workspace have stayed put for `SETTLE_MS`.
unsafe fn settled(now: u64) -> bool {
    let here = (crate::FOCUSED_SURFACE_ID, crate::ACTIVE_SCENE_IDX);
    if here != SEEN { SEEN = here; MOVED_AT = now; }
    now.saturating_sub(MOVED_AT) >= SETTLE_MS
}

fn alive(pd: u32, task: u32) -> bool { crate::running_task(pd) == Some(task) }

fn line(args: core::fmt::Arguments) -> Line { let mut l = Line::new(); let _ = l.write_fmt(args); l }

unsafe fn grant() -> Option<Grant> { *core::ptr::addr_of!(GRANT) }

/// Whether `pd`/`task` is the granted run, or a run started attached to it.
unsafe fn holds(g: &Grant, pd: u32, task: u32) -> bool {
    (pd == g.pd && task == g.task)
        || (*core::ptr::addr_of!(crate::ATTACHED_RUNS)).iter().flatten().any(|r| r.0 == pd && r.1 == task && r.2 == g.pd && r.3 == g.task)
}

unsafe fn show_indicator(g: &Grant) {
    let rows: [&[u8]; 3] = [b"Tether has hands", b"Lock (Super+Esc)", b"stops it"];
    let ok = crate::tray_items_glue::shell_item(g.pd, g.task, ITEM, b"TH", RED, b"Tether can type and click here", &rows);
    sex_pdx::serial_record!("[shell.remote_input.indicator] pd={} task={} shown={}", g.pd, g.task, ok as u8);
}

/// Hands Input one event. False when its inbox is full.
fn send(ev: Event) -> bool {
    let w = ev.wire();
    sex_pdx::pdx_call(sex_pdx::shell_ready::SLOT_SHELL_INPUT_READY, ri::OP_REMOTE_INPUT, w[0], w[1], w[2]).0 == 0
}

unsafe fn end(reason: &str) {
    let Some(g) = grant() else { return };
    GRANT = None;
    let released = send(Event::Release);
    crate::tray_items_glue::remove_shell_item(g.pd, g.task, ITEM);
    let held_ms = sex_pdx::get_ticks().saturating_sub(g.since);
    sex_pdx::serial_record!("[shell.remote_input.grant] on=0 pd={} task={} reason={} requests={} held_ms={} released={}", g.pd, g.task, reason, g.sent, held_ms, released as u8);
    let text: &[u8] = if reason == "locked" {
        b"Tether's hands are off\nThe screen was locked. Type `tether input on` in Spindle to let the tether type and click again."
    } else {
        b"Tether's hands are off\nThe tether no longer types or clicks on this computer."
    };
    crate::shell_notice(text, 1);
}

/// A `silk` request for the hands (`Drive`, or input). The answer line and whether it was done.
pub unsafe fn request(pd: u32, task: u32, req: Request) -> (bool, Line) {
    let locked = crate::lock::locked();
    if let Request::Drive { on, person } = req {
        if !app_catalog::is_spindle(pd) {
            sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind=drive reason=not_spindle", pd, task);
            return (false, line(format_args!("error drive only Spindle's tether takes the hands")));
        }
        if !on {
            if grant().is_some_and(|g| g.pd == pd && g.task == task) { end("given_back"); }
            return (true, line(format_args!("ok drive on=0")));
        }
        if person && STOPPED == Some((pd, task)) { STOPPED = None; }
        if STOPPED == Some((pd, task)) {
            sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind=drive reason=stopped_by_lock", pd, task);
            return (false, line(format_args!("error drive stopped (the screen was locked; type tether input on at the machine)")));
        }
        if locked {
            sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind=drive reason=locked", pd, task);
            return (false, line(format_args!("error drive locked (unlock the screen first)")));
        }
        match grant() {
            Some(g) if g.pd == pd && g.task == task => return (true, line(format_args!("ok drive on=1 already=1"))),
            Some(g) if alive(g.pd, g.task) => {
                sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind=drive reason=held holder={}", pd, task, g.pd);
                return (false, line(format_args!("error drive held by another Spindle (pd={})", g.pd)));
            }
            Some(_) => end("holder_ended"),
            None => {}
        }
        let g = Grant { pd, task, since: sex_pdx::get_ticks(), sent: 0 };
        GRANT = Some(g);
        show_indicator(&g);
        sex_pdx::serial_record!("[shell.remote_input.grant] on=1 pd={} task={} person={}", pd, task, person as u8);
        crate::shell_notice(b"Tether can type and click on this computer\nAn agent on the tethered computer drives the keyboard and pointer while the red TH shows in the panel. Lock the screen (Super+Escape) to stop it.", 1);
        return (true, line(format_args!("ok drive on=1")));
    }

    let Some(mut g) = grant() else {
        sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind={} reason=no_grant", pd, task, req.name());
        return (false, line(format_args!("error {} no hands (only while a tether is live; tether input on)", req.name())));
    };
    if !holds(&g, pd, task) {
        sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind={} reason=not_holder", pd, task, req.name());
        return (false, line(format_args!("error {} the hands belong to another Spindle", req.name())));
    }
    if locked {
        sex_pdx::serial_record!("[shell.remote_input.refused] pd={} task={} kind={} reason=locked", pd, task, req.name());
        return (false, line(format_args!("error {} the screen is locked", req.name())));
    }
    // Spindle sends it again shortly when the answer says `settling`.
    if !matches!(req, Request::Point { .. }) && !settled(sex_pdx::get_ticks()) {
        sex_pdx::serial_record!("[shell.remote_input.settling] kind={} focus={}", req.name(), { crate::FOCUSED_SURFACE_ID });
        return (false, line(format_args!("error {} settling (the focus just moved)", req.name())));
    }
    let ok = match req {
        Request::Keys { usages, mods, phase } => send(Event::Keys { usages, mods, phase: Phase::decode(phase as u64).unwrap_or(Phase::Tap) }),
        Request::Text { len, bytes } => send(Event::Text { len, bytes }),
        Request::Button { button, phase } => send(Event::Button { button, phase: Phase::decode(phase as u64).unwrap_or(Phase::Tap) }),
        Request::Scroll { steps } => send(Event::Wheel { steps }),
        Request::Point { x, y } => {
            let (w, h) = (crate::desktop_width(), crate::desktop_height());
            let to = ((x as i32).min(w - 1), (y as i32).min(h - 1));
            let (pts, n) = ri::path((crate::POINTER_X, crate::POINTER_Y), to, (w, h));
            pts[..n].iter().all(|p| send(Event::Abs { x: ri::to_abs(p.0, w), y: ri::to_abs(p.1, h) }))
        }
        _ => false,
    };
    g.sent = g.sent.saturating_add(1);
    GRANT = Some(g);
    match req {
        Request::Keys { usages, mods, phase } => sex_pdx::serial_record!("[shell.remote_input.request] kind=key usage={:#x} mods={:#x} phase={} ok={}", usages, mods, phase, ok as u8),
        Request::Text { len, .. } => sex_pdx::serial_record!("[shell.remote_input.request] kind=type len={} ok={}", len, ok as u8),
        Request::Point { x, y } => sex_pdx::serial_record!("[shell.remote_input.request] kind=point x={} y={} ok={}", x, y, ok as u8),
        Request::Button { button, phase } => sex_pdx::serial_record!("[shell.remote_input.request] kind=button button={} phase={} ok={}", button, phase, ok as u8),
        Request::Scroll { steps } => sex_pdx::serial_record!("[shell.remote_input.request] kind=scroll steps={} ok={}", steps, ok as u8),
        _ => {}
    }
    if ok { (true, line(format_args!("ok {}", req.name()))) } else { (false, line(format_args!("error {} busy (input is full; try again)", req.name()))) }
}

/// Main loop: the grant ends with its Spindle run or when the screen locks, and
/// the indicator stays up while it is held.
pub unsafe fn poll() {
    let Some(g) = grant() else { return };
    let now = sex_pdx::get_ticks();
    let _ = settled(now);
    if now.saturating_sub(LAST_LOOK) < 100 { return; }
    LAST_LOOK = now;
    if !alive(g.pd, g.task) { end("spindle_ended"); return; }
    if crate::lock::locked() { STOPPED = Some((g.pd, g.task)); end("locked"); return; }
    if !crate::tray_items_glue::has_item(g.pd, g.task, ITEM) { show_indicator(&g); }
}
