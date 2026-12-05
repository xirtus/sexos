// SPDX-License-Identifier: GPL-3.0-only
//! Screen sharing and screenshots.
use crate::*;

fn share_send(route: u64, w: [u64; 3]) -> bool { sex_pdx::screen_share::send(route, sex_pdx::screen_share::OP_SHARED, w) }
unsafe fn share_view(v: sex_pdx::screen_share::View) {
    let [a, b, c] = v.wire();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::screen_share::OP_SHARE_VIEW, a, b, c);
    sex_pdx::serial_record!("[shell.share.view] view={} surface={} status={:#x}", a, b, status);
}
pub(crate) unsafe fn share_effect(e: sex_pdx::screen_share::Effect<sex_pdx::clipboard::Participant>) {
    if let Some((who, w)) = e.0 {
        let ok = share_send(who.route, w);
        sex_pdx::serial_record!("[shell.share.answer] pd={} task={} status={} kind={} session={} ok={}", who.subject.pd, who.subject.task, w[0], w[1], w[2], ok as u8);
    }
    if let Some(v) = e.1 {
        share_view(v);
        if matches!(v, sex_pdx::screen_share::View::Sharing { .. }) {
            let (x, y, w, h) = sex_pdx::screen_share::stop_pill(desktop_width() as usize, desktop_height() as usize, sex_pdx::desktop_style::ui_scale());
            sex_pdx::serial_record!("[shell.share.on] stop={},{} pill={}x{}+{}+{}", x + w / 2, y + h / 2, w, h, x, y);
        }
    }
}
/// The screen-share picker is open on the overview.
pub unsafe fn share_picking() -> bool { SHARE.picking.is_some() }
/// The picker closes: `choice` is (kind, window), or None when the person said no.
pub(crate) unsafe fn share_finish(choice: Option<(u64, u64)>) {
    let _ = OVERVIEW.end(false);
    switcher_send(sex_pdx::window_switcher::State::HIDDEN);
    let target = SHARE.picking.map_or(0, |p| p.subject.pd);
    sex_pdx::serial_record!("[shell.share.picked] kind={} surface={}", choice.map_or(0, |c| c.0), choice.map_or(0, |c| c.1));
    let e = SHARE.picked(choice, target);
    share_effect(e);
    // The picker is the overview: its Desktop strip goes too (it stayed drawn before).
    space_slide_glue::on_overview_closed();
    sex_pdx::serial_record!("[shell.overview.close] keep=0 focus={} by=share", FOCUSED_SURFACE_ID);
}
pub(crate) unsafe fn share_click(px: i32, py: i32) {
    if px < 0 || py < 0 { return; }
    let (x, y) = (px as usize, py as usize);
    let picker = sex_pdx::screen_share::Picker::new(desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale());
    if picker.is_some_and(|p| p.on_button(x, y)) { share_finish(Some((sex_pdx::screen_share::SCREEN, 0))); return; }
    let hit = overview_layout().and_then(|l| l.card_at(x, y));
    // A window card shares it; anywhere else cancels (the program hears no), as Esc does.
    match hit.and_then(|i| OVERVIEW.select(i)) {
        Some(sid) => share_finish(Some((sex_pdx::screen_share::WINDOW, sid))),
        None => share_finish(None),
    }
}
/// A left press on the "Stop sharing" pill.
pub(crate) unsafe fn share_stop_hit(px: i32, py: i32) -> bool {
    if SHARE.sharing.is_none() || px < 0 || py < 0 { return false; }
    let pill = sex_pdx::screen_share::stop_pill(desktop_width() as usize, desktop_height() as usize, sex_pdx::desktop_style::ui_scale());
    if !sex_pdx::screen_share::inside(pill, px as usize, py as usize) { return false; }
    sex_pdx::serial_record!("[shell.share.stop] by=person");
    share_effect(SHARE.stop(true));
    true
}
/// A program's `OP_SHARE`: ask (only the focused program, just used) or stop.
pub(crate) unsafe fn shell_share_message(msg: &sex_pdx::PdxMessage) -> bool {
    use sex_pdx::screen_share as s;
    if msg.type_id != s::OP_SHARE { return false; }
    let subject = sex_pdx::clipboard::Subject { pd: msg.caller_pd, task: msg.caller_task };
    let Some(p) = APP_CUSTODY.iter().flatten().find(|e| e.target == subject.pd && e.task == subject.task && !e.dead && !e.retired)
        .and_then(|e| program_participant(e.surface)).filter(|p| p.subject == subject) else {
        sex_pdx::serial_record!("[shell.share.denied] caller={} task={} reason=not_program", subject.pd, subject.task); return true
    };
    match msg.arg0 {
        s::ASK => {
            let focused = focused_program_participant().is_some_and(|f| f.subject == subject);
            let used = focused && CLIP_TOUCH.is_some_and(|(t, at)| t == subject && sex_pdx::get_ticks().saturating_sub(at) <= sex_pdx::program_clipboard::TOUCH_TICKS);
            let was = SHARE.picking.is_some();
            if used && !was {
                if SWITCHER.is_open() { switcher_end(true); }
                if OVERVIEW.is_open() { overview_close(false); }
                if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
            }
            let (open, reply) = SHARE.ask(p, used);
            sex_pdx::serial_record!("[shell.share.ask] pd={} task={} focused={} used={} open={}", subject.pd, subject.task, focused as u8, used as u8, open as u8);
            if let Some((who, w)) = reply { share_send(who.route, w); }
            if open && !was {
                let mut ordered = [0u64; sex_pdx::window_switcher::MAX_ENTRIES];
                let count = switcher_windows(&mut ordered);
                if !OVERVIEW.open_grid(&ordered[..count], FOCUSED_SURFACE_ID) { share_finish(None); return true; }
                space_slide_glue::note_activity();
                switcher_send(OVERVIEW.state());
                share_view(s::View::Picking { asker: p.surface });
                if let Some(l) = overview_layout() {
                    for (i, sid) in ordered[..count].iter().enumerate() {
                        let (x, y, w, h) = l.card(i);
                        sex_pdx::serial_record!("[shell.share.card] index={} sid={} x={} y={} w={} h={}", i, sid, x, y, w, h);
                    }
                }
                if let Some(pk) = s::Picker::new(desktop_width() as usize, desktop_bar_height() as usize, sex_pdx::desktop_style::ui_scale()) {
                    let b = pk.button;
                    sex_pdx::serial_record!("[shell.share.picker] windows={} screen={},{}", count, b.0 + b.2 / 2, b.1 + b.3 / 2);
                }
            }
        }
        s::STOP => {
            if SHARE.picking.is_some_and(|w| w.subject == subject) { share_finish(None); }
            if SHARE.sharing.is_some_and(|h| h.who.subject == subject) {
                sex_pdx::serial_record!("[shell.share.stop] by=program pd={}", subject.pd);
                share_effect(SHARE.stop(false));
            }
        }
        _ => {}
    }
    true
}
/// The asker or sharer ended, or the shared window went away.
pub(crate) unsafe fn share_poll() {
    if let Some(p) = SHARE.picking { if program_participant(p.surface) != Some(p) { share_finish(None); } }
    let Some(s) = SHARE.sharing else { return };
    if program_participant(s.who.surface) != Some(s.who) { sex_pdx::serial_record!("[shell.share.stop] by=ended"); share_effect(SHARE.stop(false)); return; }
    if s.kind == sex_pdx::screen_share::WINDOW && get_surface_bounds(s.surface).is_none() {
        sex_pdx::serial_record!("[shell.share.stop] by=window_gone sid={}", s.surface);
        share_effect(SHARE.stop(true));
    }
}

pub(crate) unsafe fn screenshot_ui(show: bool) {
    let sel = SCREENSHOT.selection();
    let (status, _) = pdx_call(SLOT_DISPLAY, sex_pdx::screenshot::OP_SCREENSHOT_UI, sel.wire(), show as u64, 0);
    sex_pdx::serial_record!("[shell.screenshot.ui] show={} x={} y={} w={} h={} status={:#x}", show as u8, sel.x, sel.y, sel.w, sel.h, status);
}
pub(crate) unsafe fn screenshot_open() {
    if OVERVIEW.is_open() { overview_close(false); }
    if SWITCHER.is_open() { switcher_end(true); }
    if COMMAND_PALETTE_OPEN { toggle_command_palette(); }
    SCREENSHOT.open();
    screenshot_ui(true);
}
unsafe fn screenshot_take(region: sex_pdx::screenshot::Rect) {
    let (status, _) = pdx_call(spindle_route_slot(), sex_pdx::screenshot::OP_SCREENSHOT_TAKE, region.wire(), 0, 0);
    sex_pdx::serial_record!("[shell.screenshot.take] x={} y={} w={} h={} full={} status={:#x}", region.x, region.y, region.w, region.h, region.is_full() as u8, status);
    if status != 0 {
        notify_panel(b"Screenshot needs the terminal: open it with Scroll Lock");
        NOTIFY_NOTICE_UNTIL = sex_pdx::get_ticks() + NOTIFY_SHOW_TICKS;
    }
}
unsafe fn screenshot_finish(pick: sex_pdx::screenshot::Pick) {
    use sex_pdx::screenshot::{Pick, Rect};
    // Hide the selection first so Display paints the capture without it.
    screenshot_ui(false);
    let region = match pick {
        Pick::Cancel => { sex_pdx::serial_record!("[shell.screenshot.cancel]"); return; }
        Pick::Full => Rect::FULL,
        Pick::Region(r) => r,
        Pick::WindowAt(x, y) => match hit_test_at(x, y) {
            HitTarget::Surface(sid) => match get_surface_bounds(sid) {
                Some((wx, wy, ww, wh)) => {
                    let r = Rect::span(wx, wy, wx + ww as i32, wy + wh as i32);
                    sex_pdx::serial_record!("[shell.screenshot.window] sid={} x={} y={} w={} h={}", sid, r.x, r.y, r.w, r.h);
                    r
                }
                None => Rect::FULL,
            },
            _ => Rect::FULL,
        },
    };
    screenshot_take(region);
}
/// Print and the keys of an open selection; modifiers pass so their state stays true.
pub(crate) unsafe fn screenshot_key(code: u8, value: u64) -> bool {
    use sex_pdx::screenshot::KEY_PRINT;
    if SCREENSHOT.is_open() {
        if matches!(code, 0x1D | 0x2A | 0x36 | 0x38 | 0x5B | 0x5C | 0x61 | 0x64) { return false; }
        if value != 1 { return true; }
        match code {
            0x01 => { if let Some(p) = SCREENSHOT.key(false) { screenshot_finish(p); } }
            0x1C | KEY_PRINT => { if let Some(p) = SCREENSHOT.key(true) { screenshot_finish(p); } }
            _ => {}
        }
        return true;
    }
    if code != KEY_PRINT { return false; }
    if value == 1 {
        if APP_MODIFIERS.key(0).shift { screenshot_take(sex_pdx::screenshot::Rect::FULL); } else { screenshot_open(); }
    }
    true
}
/// A button while the selection shows: true when the selection took it.
pub(crate) unsafe fn screenshot_button(button: u8, pressed: bool) -> bool {
    // An open context menu (Ruffle) takes clicks first.
    if ruffle_glue::button(button, pressed) { return true; }
    if bg_apps_glue::button(button, pressed) { return true; }
    // The window menu: a right click on a title bar opens it (slice S1).
    if decorations_glue::button(button, pressed) { return true; }
    if meta_hub_glue::button(button, pressed) { return true; }
    // Desktop right-click context menu & open SilkBar menu dismissal.
    if silkbar_menus_glue::button(button, pressed) { return true; }
    if !SCREENSHOT.is_open() { return false; }
    if button == 1 {
        if pressed { SCREENSHOT.press(POINTER_X, POINTER_Y); screenshot_ui(true); }
        else if let Some(p) = SCREENSHOT.release(POINTER_X, POINTER_Y) { screenshot_finish(p); }
    } else if pressed && button == 3 {
        if let Some(p) = SCREENSHOT.key(false) { screenshot_finish(p); }
    }
    true
}
