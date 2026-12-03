// SPDX-License-Identifier: GPL-3.0-only
//! Shell glue for the Notification Center (`sex_pdx::spotlight::notify_center`):
//! the newest notifications as cards in one frosted panel, the modern view of
//! the history the Shell keeps (`NOTIFY_RING`). Opened by Super+N, the SilkBar
//! bell chip and the launcher's Notifications tile; keyboard first.
use sex_pdx::spotlight::notify_center::{self as nc, State, OP_NOTIFY_CENTER, OP_NOTIFY_CENTER_ROW};
use sex_pdx::spotlight::{row_part, ROW_TEXT};

static mut STATE: State = State::CLOSED;

pub unsafe fn is_open() -> bool {
    (*core::ptr::addr_of!(STATE)).open
}

/// Copies printable ASCII ('?' for anything else), cut to `ROW_TEXT`.
fn ascii(text: &[u8], out: &mut [u8; ROW_TEXT]) -> usize {
    let mut n = 0;
    for &b in text {
        if n == ROW_TEXT { break; }
        if b & 0xC0 == 0x80 { continue; }
        out[n] = if (32..=126).contains(&b) { b } else if b == b'\n' { b' ' } else { b'?' };
        n += 1;
    }
    n
}

fn send(row: u8, field: u8, text: &[u8]) {
    for part in 0..(if text.len() > 16 { 2 } else { 1 }) {
        let (a0, a1, a2) = row_part(row, field, part, text);
        let _ = crate::pdx_call(sex_pdx::SLOT_DISPLAY, OP_NOTIFY_CENTER_ROW, a0, a1, a2);
    }
}

/// Sends the newest cards and the panel state.
unsafe fn sync() {
    let st = &mut *core::ptr::addr_of_mut!(STATE);
    if st.open {
        let mut count = 0u8;
        for (i, t) in crate::notify_history().take(nc::ROWS).enumerate() {
            let mut summary = [0u8; ROW_TEXT];
            let sl = ascii(t.summary(), &mut summary);
            let app = crate::notify_sender_name(t.sender).as_bytes();
            let mut line = [0u8; 96];
            let mut n = 0;
            for part in [app, b"  -  ".as_slice(), t.body()] {
                let take = part.len().min(line.len() - n);
                line[n..n + take].copy_from_slice(&part[..take]);
                n += take;
            }
            let mut sub = [0u8; ROW_TEXT];
            let bl = ascii(&line[..n], &mut sub);
            let badge = [app.first().copied().unwrap_or(b'S').to_ascii_uppercase(), app.get(1).copied().unwrap_or(b' ').to_ascii_lowercase()];
            send(i as u8, 0, &summary[..sl]);
            send(i as u8, 1, &sub[..bl]);
            send(i as u8, 2, &badge);
            count += 1;
        }
        st.count = count;
        st.total = crate::NOTIFY_TOTAL.min(u16::MAX as usize) as u16;
        if st.selected >= count.max(1) { st.selected = count.saturating_sub(1); }
    }
    let _ = crate::pdx_call(sex_pdx::SLOT_DISPLAY, OP_NOTIFY_CENTER, st.wire(), 0, 0);
}

pub unsafe fn open() {
    crate::spotlight_glue::close("notify_center");
    STATE = State { open: true, count: 0, selected: 0, total: 0 };
    sync();
    let st = *core::ptr::addr_of!(STATE);
    // The history count line the notifications proof reads.
    sex_pdx::serial_record!("[shell.notify.history] count={} bytes=0 view=center", crate::NOTIFY_TOTAL.min(crate::NOTIFY_HISTORY));
    sex_pdx::serial_record!("[shell.notify_center] open=1 cards={} total={}", st.count, st.total);
}

pub unsafe fn close(reason: &str) {
    if !is_open() { return; }
    STATE = State::CLOSED;
    sync();
    sex_pdx::serial_record!("[shell.notify_center] open=0 reason={}", reason);
}

pub unsafe fn toggle() -> bool {
    if is_open() { close("toggle"); } else { open(); }
    true
}

/// A notification arrived while the panel is open: show it at once.
pub unsafe fn history_changed() {
    if is_open() { sync(); }
}

/// Keys while open: Up/Down select, Delete clears the history, Esc closes.
pub unsafe fn key(code: u8, value: u64) -> bool {
    if !is_open() { return false; }
    if value == 0 { return true; }
    let st = &mut *core::ptr::addr_of_mut!(STATE);
    match code {
        0x01 => close("escape"),
        0x48 | 0x67 => { if st.selected > 0 { st.selected -= 1; sync(); } }
        0x50 | 0x6C => { if st.selected + 1 < st.count { st.selected += 1; sync(); } }
        0x53 | 0x6F | 0x0E => {
            crate::notify_clear_history();
            sync();
            sex_pdx::serial_record!("[shell.notify_center] cleared=1");
        }
        0x1C | 0x9C => close("enter"),
        _ => {}
    }
    true
}

/// A left press while open: inside the panel is the panel's, outside closes it.
pub unsafe fn press(px: i32, py: i32) -> bool {
    if !is_open() { return false; }
    let l = nc::Layout::new(crate::desktop_width().max(0) as usize, crate::desktop_height().max(0) as usize,
        crate::desktop_bar_height().max(0) as usize, crate::chrome_metrics().scale());
    let inside = l.is_some_and(|l| px >= 0 && py >= 0 && sex_pdx::spotlight::rect_contains(l.panel, px as usize, py as usize));
    if !inside { close("outside"); }
    inside
}
