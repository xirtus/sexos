// SPDX-License-Identifier: GPL-3.0-only
//! Game controllers for the focused program (`sex_pdx::app_pad`). Input passes on
//! what SexUSB decodes; the Shell sends it to the program window that has focus, as
//! input events (0x202, class `app_pad::CLASS`), and to no one else.
//!
//! When focus moves to another program, the one it left hears every controller let
//! go, and the one it reached hears which controllers are there and how they stand
//! now. While a controller's states wait for a busy program, only the newest is kept.
//!
//! A program may rumble or light a controller (`app_pad::OP_PAD_OUT`) only while it
//! has focus; when focus leaves it, every controller's motors stop.
//!
//! Serial record: `[shell.pad] pad=.. event=connected|gone`, `[shell.pad.focus] ...`.
use sex_pdx::app_pad::{Outbox, Output, Pad, Table, OP_PAD_OUT, SHELL_USB_SLOT};
use sex_pdx::clipboard::Participant;

static mut TABLE: Table = Table::new();
static mut OUTBOX: Outbox = Outbox::new();
/// The program window controllers go to now, and the focused surface it was found for.
static mut DEST: Option<Participant> = None;
static mut DEST_SURFACE: u64 = u64::MAX;

/// Words from Input (`app_pad::OP_PAD`).
pub unsafe fn received(msg: &sex_pdx::PdxMessage) {
    if msg.caller_pd != sex_pdx::shell_ready::INPUT_PD_ID || msg.caller_task != sex_pdx::shell_ready::INPUT_PD_ID { return; }
    let Some(p) = Pad::decode(msg.arg0, msg.arg1, msg.arg2) else {
        sex_pdx::serial_record!("[shell.pad.reject] reason=words");
        return;
    };
    let table = unsafe { &mut *core::ptr::addr_of_mut!(TABLE) };
    if !table.note(p) { return; }
    match p {
        Pad::Connected { pad, kind, vendor, product, bluetooth } =>
            sex_pdx::serial_record!("[shell.pad] pad={} event=connected kind={} vendor={:#06x} product={:#06x} bluetooth={}", pad, kind, vendor, product, bluetooth as u8),
        Pad::Gone { pad } => sex_pdx::serial_record!("[shell.pad] pad={} event=gone", pad),
        Pad::State { .. } => {}
    }
    unsafe { refocus(); }
    let outbox = unsafe { &mut *core::ptr::addr_of_mut!(OUTBOX) };
    if unsafe { DEST.is_some() } && !outbox.push(p) { sex_pdx::serial_record!("[shell.pad.drop] reason=outbox_full"); }
    unsafe { poll(); }
}

/// Follow focus: the program losing it hears its controllers let go, the program
/// gaining it hears them arrive.
unsafe fn refocus() {
    let surface = unsafe { crate::FOCUSED_SURFACE_ID };
    if unsafe { DEST_SURFACE } == surface { return; }
    unsafe { DEST_SURFACE = surface; }
    let next = unsafe { crate::focused_program_participant() };
    let old = unsafe { DEST };
    if next == old { return; }
    let table = unsafe { &*core::ptr::addr_of!(TABLE) };
    if let Some(old) = old {
        for p in table.releases() {
            let [a, b, c] = p.wire();
            let _ = sex_pdx::pdx_call(old.route, crate::OP_HID_EVENT, a, b, c);
            let [a, b] = Output::stop(p.pad()).wire();
            let _ = sex_pdx::pdx_call(SHELL_USB_SLOT, OP_PAD_OUT, a, b, 0);
        }
    }
    let outbox = unsafe { &mut *core::ptr::addr_of_mut!(OUTBOX) };
    outbox.clear();
    unsafe { DEST = next; }
    if let Some(d) = next {
        for p in table.arrivals() { let _ = outbox.push(p); }
        sex_pdx::serial_record!("[shell.pad.focus] pd={} task={} pads={}", d.subject.pd, d.subject.task, table.arrivals().count() / 2);
    }
}

/// Every Shell loop turn: send what waits.
pub unsafe fn poll() {
    let table = unsafe { &*core::ptr::addr_of!(TABLE) };
    let outbox = unsafe { &mut *core::ptr::addr_of_mut!(OUTBOX) };
    if !table.any() && !outbox.pending() { return; }
    unsafe { refocus(); }
    let Some(d) = (unsafe { DEST }) else { return };
    while let Some(p) = outbox.front() {
        let [a, b, c] = p.wire();
        let (status, _) = sex_pdx::pdx_call(d.route, crate::OP_HID_EVENT, a, b, c);
        if status == sex_pdx::ERR_SERVICE_NOT_READY { return; }
        outbox.pop();
    }
}

/// A program's rumble or light (`app_pad::OP_PAD_OUT`): passed to SexUSB only from the
/// program window that has focus.
pub unsafe fn program_output(msg: &sex_pdx::PdxMessage) {
    unsafe { refocus(); }
    let focused = unsafe { DEST }.is_some_and(|d| d.subject.pd == msg.caller_pd && d.subject.task == msg.caller_task);
    let Some(o) = Output::decode(msg.arg0, msg.arg1).filter(|_| focused) else {
        sex_pdx::serial_record!("[shell.pad.out.denied] pd={} task={} focused={}", msg.caller_pd, msg.caller_task, focused as u8);
        return;
    };
    let [a, b] = o.wire();
    let _ = sex_pdx::pdx_call(SHELL_USB_SLOT, OP_PAD_OUT, a, b, 0);
}
