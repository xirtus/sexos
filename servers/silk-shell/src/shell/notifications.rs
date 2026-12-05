// SPDX-License-Identifier: GPL-3.0-only
//! Notifications and Shell notices.
use crate::*;

static mut NOTIFY_ASSEMBLER: sex_pdx::notify::Assembler = sex_pdx::notify::Assembler::new();
pub(crate) static mut NOTIFY_RING: [sex_pdx::notify::Text; NOTIFY_HISTORY] = [sex_pdx::notify::Text::EMPTY; NOTIFY_HISTORY];

pub(crate) fn notify_sender_name(pd: u16) -> &'static str {
    match sex_pdx::app_catalog::by_target(pd as u32).map(|r| r.app) {
        Some(sex_pdx::app_catalog::App::Spindle) => "Whorl",
        Some(sex_pdx::app_catalog::App::Quil) => "Quil",
        Some(sex_pdx::app_catalog::App::Browser) => "Browser",
        Some(sex_pdx::app_catalog::App::Program) => "Program",
        None => "System",
    }
}
/// Forgets every kept notification (the Notification Center's Clear all).
pub(crate) unsafe fn notify_clear_history() {
    NOTIFY_TOTAL = 0;
    NOTIFY_RING = [sex_pdx::notify::Text::EMPTY; NOTIFY_HISTORY];
}
/// Newest first.
pub(crate) unsafe fn notify_history() -> impl Iterator<Item = &'static sex_pdx::notify::Text> {
    let ring = &*core::ptr::addr_of!(NOTIFY_RING);
    let total = NOTIFY_TOTAL;
    (0..total.min(NOTIFY_HISTORY)).map(move |i| &ring[(total - 1 - i) % NOTIFY_HISTORY])
}
/// True when Display took every chunk.
pub(crate) unsafe fn notify_panel(text: &[u8]) -> bool {
    sex_pdx::notify::chunks(text, 0, 0, 0)
        .all(|(w, a, b)| pdx_call(SLOT_DISPLAY, sex_pdx::notify::OP_PANEL_NOTICE, w, a, b).0 == 0)
}
/// While composing with an input method, the panel shows the letters and the
/// candidates for them (`nihao  1 你好 ...`).
pub(crate) unsafe fn keyboard_preedit_notice() -> bool {
    let mut text = [0u8; 160];
    let n = keyboard_layout::preedit_line(&mut text);
    // An empty line ends the notice: the pre-edit was committed or dropped.
    notify_panel(&text[..n])
}
/// The panel names the keyboard layout just chosen, e.g. "Keyboard: DE  German".
pub(crate) unsafe fn keyboard_layout_notice(label: &str, title: &str) -> bool {
    let mut text = [0u8; 64];
    let mut n = 0;
    for part in [b"Keyboard: ".as_slice(), label.as_bytes(), b"  ", title.as_bytes()] {
        let take = part.len().min(text.len() - n);
        text[n..n + take].copy_from_slice(&part[..take]);
        n += take;
    }
    sex_pdx::serial_record!("[shell.keyboard.layout] label={} title={}", label, title);
    notify_panel(&text[..n])
}

/// A notice from the Shell itself ("System"), kept in history like Bell's.
pub(crate) unsafe fn shell_notice(text: &[u8], urgency: u8) {
    let mut t = sex_pdx::notify::Text::EMPTY;
    let n = text.len().min(sex_pdx::notify::TEXT_MAX);
    t.bytes[..n].copy_from_slice(&text[..n]);
    t.len = n as u8; t.urgency = urgency;
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = t;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut k = 0;
    for &b in b"System: ".iter().chain(t.summary()) { if k < line.len() { line[k] = b; k += 1; } }
    notify_panel(&line[..k]);
    NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    if bell_frame_id().is_some() { bell_render_lane_text(); }
}

pub(crate) unsafe fn notification_receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != sex_pdx::notify::OP_NOTIFICATION { return false; }
    if msg.caller_pd != NOTIFY_BELL_PD {
        sex_pdx::serial_record!("[shell.notify.reject] caller_pd={} reason=not_bell", msg.caller_pd);
        return true;
    }
    let assembler = &mut *core::ptr::addr_of_mut!(NOTIFY_ASSEMBLER);
    let Some(text) = assembler.push(msg.arg0, msg.arg1, msg.arg2) else { return true };
    if program_notify::hidden(text.sender) { sex_pdx::serial_record!("[shell.notify.hidden] id={} sender={}", text.id, text.sender); return true; }
    NOTIFY_RING[NOTIFY_TOTAL % NOTIFY_HISTORY] = text;
    NOTIFY_TOTAL += 1;
    notify_center_glue::history_changed();
    // Buttons and a reply field its program gave for it (slice S2).
    tray_items_glue::notification(&text);
    // Panel line: "Sender: summary".
    let name = notify_sender_name(text.sender);
    let mut line = [0u8; sex_pdx::notify::TEXT_MAX];
    let mut n = 0;
    for &b in name.as_bytes().iter().chain(b": ").chain(text.summary()) {
        if n < line.len() { line[n] = b; n += 1; }
    }
    if meta_hub_glue::dnd_suppress_banner(text.urgency) {
        sex_pdx::serial_record!("[shell.notify.dnd] id={} suppressed=1 urgency={}", text.id, text.urgency);
    } else {
        notify_panel(&line[..n]);
        NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    }
    sex_pdx::serial_record!("[shell.notify.show] id={} sender={} app={} urgency={} summary={} body_len={} history={}",
        text.id, text.sender, name, text.urgency, core::str::from_utf8(text.summary()).unwrap_or("?"),
        text.body().len(), NOTIFY_TOTAL.min(NOTIFY_HISTORY));
    if bell_frame_id().is_some() { bell_render_lane_text(); }
    true
}
/// Ends the panel notice when its time is up.
pub(crate) unsafe fn notification_poll() {
    if NOTIFY_NOTICE_UNTIL == 0 || sex_pdx::get_ticks() < NOTIFY_NOTICE_UNTIL { return; }
    // Keep the deadline until Display takes the clear, so a busy Display
    // never leaves a stale notice in the panel.
    if !notify_panel(&[]) { return; }
    NOTIFY_NOTICE_UNTIL = 0;
    sex_pdx::serial_record!("[shell.notify.hide] history={}", NOTIFY_TOTAL.min(NOTIFY_HISTORY));
}
/// The history as text for the Bell window, newest first, within `out`.
pub(crate) unsafe fn notify_history_text(out: &mut [u8]) -> usize {
    let mut n = 0;
    let cap = out.len();
    let mut put = |bytes: &[u8], n: &mut usize| for &b in bytes { if *n < cap { out[*n] = b; *n += 1; } };
    let total = NOTIFY_TOTAL;
    let mut count = [0u8; 3];
    let digits = { let mut v = total.min(NOTIFY_HISTORY); let mut i = 3; loop { i -= 1; count[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
    put(b"NOTIFICATIONS ", &mut n);
    put(&count[digits..], &mut n);
    put(b"\n", &mut n);
    // Whole entries only; what does not fit is counted in a "+N older" line.
    const OLDER_LINE: usize = 12;
    let mut older = 0usize;
    for t in notify_history() {
        let name = notify_sender_name(t.sender).as_bytes();
        let body = t.body();
        let need = name.len() + 2 + t.summary().len() + 1 + if body.is_empty() { 0 } else { body.len() + 3 };
        if older > 0 || n + need + OLDER_LINE > cap { older += 1; continue; }
        put(name, &mut n);
        put(b": ", &mut n);
        put(t.summary(), &mut n);
        put(b"\n", &mut n);
        if !body.is_empty() { put(b"  ", &mut n); put(body, &mut n); put(b"\n", &mut n); }
    }
    if older > 0 {
        let mut d = [0u8; 3];
        let at = { let mut v = older; let mut i = 3; loop { i -= 1; d[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 || i == 0 { break i; } } };
        put(b"+", &mut n);
        put(&d[at..], &mut n);
        put(b" older\n", &mut n);
    }
    n
}
