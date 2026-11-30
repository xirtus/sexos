// SPDX-License-Identifier: GPL-3.0-only
//! Window switcher and overview grid.
use crate::*;

unsafe fn switcher_publish() { switcher_send(SWITCHER.state()); }
pub(crate) unsafe fn switcher_send(state: sex_pdx::window_switcher::State) {
    let [a, b, c] = state.wire();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::window_switcher::OP_WINDOW_SWITCHER, a, b, c);
    sex_pdx::serial_record!("[shell.switcher] open={} count={} selected={} grid={} status={:#x}", state.visible() as u8, c & 0xF, c >> 8 & 0xF, state.grid as u8, status);
}
/// This workspace's windows, most recently focused first.
pub(crate) unsafe fn switcher_windows(ordered: &mut [u64; sex_pdx::window_switcher::MAX_ENTRIES]) -> usize {
    let mut frames = [(0u32, 0u64, wm::Rect::default()); MAX_FRAMES];
    let n = wm_visible_frames(&mut frames, false);
    let mut present = [0u64; MAX_FRAMES];
    for i in 0..n { present[i] = frames[i].1; }
    if FOCUSED_SURFACE_ID != 0 { SWITCHER_RECENT.touch(FOCUSED_SURFACE_ID); }
    SWITCHER_RECENT.order(&present[..n], ordered)
}

pub(crate) unsafe fn overview_layout() -> Option<sex_pdx::window_switcher::Layout> {
    let count = OVERVIEW.state().count as usize;
    let w = desktop_width() as usize;
    let h = desktop_height() as usize;
    let bar = desktop_bar_height() as usize;
    let scale = sex_pdx::desktop_style::ui_scale();
    let top = space_slide_glue::overview_top(w, h, bar, scale);
    sex_pdx::window_switcher::Layout::grid(w, h, top, count, scale)
}
pub(crate) unsafe fn overview_toggle() -> bool {
    if OVERVIEW.is_open() { overview_close(false); return true; }
    if space_slide_glue::is_mission_open() { space_slide_glue::close_mission_only(); return true; }
    if SWITCHER.is_open() { switcher_end(true); }
    if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
    let count = switcher_windows(&mut ordered);
    if !OVERVIEW.open_grid(&ordered[..count], FOCUSED_SURFACE_ID) {
        return space_slide_glue::open_empty_overview();
    }
    switcher_send(OVERVIEW.state());
    sex_pdx::serial_record!("[shell.overview.open] windows={}", count);
    if let Some(l) = overview_layout() {
        for (i, sid) in ordered[..count].iter().enumerate() {
            let (x, y, w, h) = l.card(i);
            sex_pdx::serial_record!("[shell.overview.card] index={} sid={} x={} y={} w={} h={}", i, sid, x, y, w, h);
        }
    }
    space_slide_glue::publish_overview_spaces();
    true
}
/// `keep`: go to the selected window; otherwise stay where focus was.
pub(crate) unsafe fn overview_close(keep: bool) {
    // The share picker closed by anything but a pick: the program hears no.
    if SHARE.picking.is_some() { share_finish(None); return; }
    let Some(sid) = OVERVIEW.end(keep) else { return };
    if keep && sid != FOCUSED_SURFACE_ID { try_set_focus(sid); }
    switcher_send(sex_pdx::window_switcher::State::HIDDEN);
    space_slide_glue::on_overview_closed();
    sex_pdx::serial_record!("[shell.overview.close] keep={} focus={}", keep as u8, FOCUSED_SURFACE_ID);
}
/// Keys while the overview is open; modifiers pass so their state stays true.
pub(crate) unsafe fn overview_key(code: u8, value: u64) -> bool {
    if space_slide_glue::overview_key(code, value) { return true; }
    if !OVERVIEW.is_open() || matches!(code, 0x1D | 0x2A | 0x36 | 0x38 | 0x5B | 0x5C | 0x61 | 0x64) { return false; }
    if value == 0 { return true; }
    let cols = overview_layout().map_or(1, |l| l.cols) as isize;
    // The share picker: Enter shares the selected window, E the entire screen.
    if SHARE.picking.is_some() && value == 1 {
        match code {
            0x1C => { let sid = OVERVIEW.end(true); share_finish(sid.map(|sid| (sex_pdx::screen_share::WINDOW, sid))); return true; }
            0x12 => { share_finish(Some((sex_pdx::screen_share::SCREEN, 0))); return true; }
            _ => {}
        }
    }
    let moved = match code {
        0x01 if value == 1 => { overview_close(false); return true; }
        0x1C if value == 1 => { overview_close(true); return true; }
        0x4B => OVERVIEW.move_by(-1),
        0x4D | 0x0F => OVERVIEW.move_by(1),
        0x48 => OVERVIEW.move_by(-cols),
        0x50 => OVERVIEW.move_by(cols),
        _ => None,
    };
    if moved.is_some() { switcher_send(OVERVIEW.state()); }
    true
}
/// A click while the overview is open: a card goes there, anywhere else closes.
#[allow(dead_code)]
unsafe fn overview_click(px: i32, py: i32) {
    if SHARE.picking.is_some() { share_click(px, py); return; }
    let hit = overview_layout().and_then(|l| if px < 0 || py < 0 { None } else { l.card_at(px as usize, py as usize) });
    match hit.and_then(|i| OVERVIEW.select(i)) {
        Some(_) => overview_close(true),
        None => overview_close(false),
    }
}

pub(crate) unsafe fn switcher_step(dir: i8) {
    if OVERVIEW.is_open() { overview_close(false); }
    let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
    // An open switcher keeps the order it opened with.
    let count = if SWITCHER.is_open() { 0 } else { switcher_windows(&mut ordered) };
    match SWITCHER.step(&ordered[..count], FOCUSED_SURFACE_ID, dir) {
        Some(sid) => { if sid != FOCUSED_SURFACE_ID { try_set_focus(sid); } switcher_publish(); }
        // No window on this workspace: the old frame walk (panels, consoles).
        None => focus_next_frame(),
    }
}
pub(crate) unsafe fn switcher_end(keep: bool) {
    let Some(sid) = SWITCHER.end(keep) else { return };
    if sid != 0 && sid != FOCUSED_SURFACE_ID { try_set_focus(sid); }
    if FOCUSED_SURFACE_ID != 0 { SWITCHER_RECENT.touch(FOCUSED_SURFACE_ID); }
    switcher_publish();
    sex_pdx::serial_record!("[shell.switcher.end] keep={} focus={}", keep as u8, FOCUSED_SURFACE_ID);
}
