// SPDX-License-Identifier: GPL-3.0-only
//! Shell glue for Ruffle, the one context menu (`sex_pdx::ruffle`).
//!
//! The Shell keeps the menu that shows: its own (the desktop background) or a
//! program's (`OP_RUFFLE`, taken only from a program whose window has focus or
//! is under the pointer, right after the person clicked or pressed a key in it).
//! It follows the pointer and the keys with `ruffle::Nav`, tells Display what to
//! draw (`OP_RUFFLE_VIEW`) and tells the program what was chosen
//! (`OP_RUFFLE_EVENT`). Only one menu shows at a time; opening one closes the
//! SilkBar dropdowns, the tray menus and the window menu.
//!
//! Keys: arrows, Home/End, Enter/Space, Esc, first letters; the Menu key and
//! Shift+F10 open the desktop menu when no window has focus, and reach the
//! focused program as the Menu key otherwise, so it opens its own menu at the
//! caret or selection.
//!
//! Kept out of main.rs so main.rs only holds hook calls.

use sex_pdx::clipboard::Participant;
use sex_pdx::ruffle::{self as rf, icon, Anchor, Event, Geometry, Menu, Nav, Outcome, Received, Receiver, Screen, View};
use sex_pdx::silkbar_menus::MenuAction;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owner {
    /// The desktop background menu.
    Desktop,
    /// A program's menu: the window it is for, who to tell, and its token.
    Program { sid: u64, pd: u32, task: u32, route: u64, token: u32 },
}

struct Open {
    owner: Owner,
    menu: Menu,
    nav: Nav,
    /// Pointer when it opened, and whether a button was still held: releasing it
    /// on a row after dragging there picks the row (press-drag-release).
    at: (i32, i32),
    armed: bool,
    last: (i32, i32),
}

static mut OPEN: Option<Open> = None;
static mut RX: Receiver = Receiver::new();
/// Who is sending pieces now (pd, task).
static mut SENDER: Option<(u32, u32)> = None;

fn open_ref() -> &'static mut Option<Open> { unsafe { &mut *core::ptr::addr_of_mut!(OPEN) } }

pub fn is_open() -> bool { open_ref().is_some() }

unsafe fn screen() -> Screen {
    Screen { w: crate::desktop_width().max(1), h: crate::desktop_height().max(1), top: crate::desktop_bar_height(), scale: crate::chrome_metrics().scale().max(1) as i32 }
}

unsafe fn geometry(o: &Open) -> Geometry { Geometry::new(&o.menu, &o.nav, screen()) }

fn display(w: [u64; 3]) -> bool { crate::pdx_call(sex_pdx::SLOT_DISPLAY, rf::OP_RUFFLE_VIEW, w[0], w[1], w[2]).0 == 0 }

unsafe fn send_state(o: &Open) {
    let top = crate::desktop_bar_height().clamp(0, 0xFFFF) as u16;
    let _ = display(View { nav: o.nav, top }.wire());
}

/// Shows `menu` (anchor in screen pixels) for `owner`.
unsafe fn show(owner: Owner, menu: Menu, keyboard: bool) {
    if let Some(prev) = open_ref().take() { finish(prev, None, "replaced"); }
    // One menu at a time.
    crate::silkbar_menus_glue::close("ruffle");
    crate::decorations_glue::menu_close("ruffle");
    crate::bg_apps_glue::close("ruffle");
    if crate::TRAY_VIEW.menu != sex_pdx::tray::Menu::None { crate::tray_close(); }
    let nav = if keyboard { Nav::keyboard(&menu) } else { Nav::new() };
    let (px, py) = (crate::POINTER_X, crate::POINTER_Y);
    let o = Open { owner, menu, nav, at: (px, py), armed: !keyboard && crate::POINTER_BUTTONS & 7 != 0, last: (px, py) };
    let sent = rf::calls(&o.menu, display);
    send_state(&o);
    sex_pdx::serial_record!("[shell.ruffle] open=1 owner={} rows={} token={} x={} y={} keyboard={} sent={}",
        owner_name(&o.owner), o.menu.count, o.menu.token, o.menu.anchor.x, o.menu.anchor.y, keyboard as u8, sent as u8);
    *open_ref() = Some(o);
}

fn owner_name(o: &Owner) -> &'static str { match o { Owner::Desktop => "desktop", Owner::Program { .. } => "program" } }

/// Closes `o`: runs or tells what was chosen (`index`), or that nothing was.
unsafe fn finish(o: Open, index: Option<u8>, reason: &str) {
    let _ = display(rf::hide_call());
    let id = index.and_then(|i| o.menu.get(i)).map(|it| it.id);
    sex_pdx::serial_record!("[shell.ruffle] open=0 owner={} reason={} chose={}", owner_name(&o.owner), reason, id.map_or(-1, |i| i as i32));
    match o.owner {
        Owner::Desktop => if let Some(id) = id { desktop_action(id) },
        Owner::Program { pd, task, route, token, .. } => {
            let e = match id { Some(id) => Event::Chosen { token, id }, None => Event::Dismissed { token } };
            tell(pd, task, route, e);
        }
    }
}

unsafe fn tell(pd: u32, task: u32, route: u64, e: Event) {
    if crate::running_task(pd) != Some(task) { return; }
    let w = e.wire();
    let mut status = 0;
    for _ in 0..256 {
        status = crate::pdx_call(route, rf::OP_RUFFLE_EVENT, w[0], w[1], w[2]).0;
        if status != sex_pdx::ERR_SERVICE_NOT_READY { break; }
        sex_pdx::sys_yield();
    }
    sex_pdx::serial_record!("[shell.ruffle.told] pd={} task={} event={:?} status={:#x}", pd, task, e, status);
}

/// Closes the menu that shows, if any, with nothing chosen.
pub unsafe fn close(reason: &str) {
    if let Some(o) = open_ref().take() { finish(o, None, reason); }
}

/// Display came back: draw the open menu again.
pub unsafe fn display_restarted() {
    if let Some(o) = open_ref().as_ref() { let _ = rf::calls(&o.menu, display); send_state(o); }
}

unsafe fn outcome(out: Outcome) {
    match out {
        Outcome::None => {}
        Outcome::Changed => if let Some(o) = open_ref().as_ref() { send_state(o) },
        Outcome::Chose(i) => if let Some(o) = open_ref().take() { finish(o, Some(i), "chose") },
        Outcome::Closed => close("dismissed"),
    }
}

// ── Desktop menu ────────────────────────────────────────────────────────────

const D_TERMINAL: u16 = 1;
const D_FILES: u16 = 2;
const D_BROWSER: u16 = 3;
const D_GRAFT: u16 = 4;
const D_SEARCH: u16 = 5;
const D_REFRESH: u16 = 6;
const D_DISPLAY: u16 = 7;
const D_SETTINGS: u16 = 8;
const D_LOCK: u16 = 9;
const D_ABOUT: u16 = 10;

fn desktop_menu(anchor: Anchor) -> Menu {
    let mut m = Menu::new().at(anchor);
    m.item(D_TERMINAL, "New Spindle Window").icon(icon::TERMINAL).hint("Super+Enter").default();
    m.item(D_FILES, "Open Loom").icon(icon::FOLDER);
    m.item(D_BROWSER, "Open Kaleidoscope").icon(icon::GLOBE);
    m.separator(rf::TOP);
    m.item(D_SEARCH, "Search…").icon(icon::SEARCH).hint("Super");
    m.item(D_GRAFT, "Graft Apps…").icon(icon::DOWNLOAD);
    m.separator(rf::TOP);
    m.item(D_REFRESH, "Refresh Desktop").icon(icon::REFRESH);
    m.item(D_DISPLAY, "Display Settings…").icon(icon::SUN);
    m.item(D_SETTINGS, "System Settings…").icon(icon::SETTINGS).hint("Super+,");
    m.separator(rf::TOP);
    m.item(D_ABOUT, "About SexOS").icon(icon::INFO);
    m.item(D_LOCK, "Lock Screen").icon(icon::LOCK).hint("Super+L");
    m.finish();
    m
}

unsafe fn desktop_action(id: u16) {
    let a = match id {
        D_TERMINAL => MenuAction::LaunchTerminal,
        D_FILES => MenuAction::LaunchFiles,
        D_BROWSER => MenuAction::LaunchBrowser,
        D_GRAFT => MenuAction::LaunchAppStore,
        D_SEARCH => MenuAction::OpenSpotlight,
        D_REFRESH => MenuAction::RefreshDesktop,
        D_DISPLAY => MenuAction::DisplaySettings,
        D_SETTINGS => MenuAction::LaunchSettings,
        D_LOCK => MenuAction::LockScreen,
        D_ABOUT => MenuAction::AboutSexOs,
        _ => return,
    };
    crate::silkbar_menus_glue::dispatch_action(a);
}

/// Opens the desktop menu at (x, y).
pub unsafe fn open_desktop(x: i32, y: i32, keyboard: bool) {
    show(Owner::Desktop, desktop_menu(Anchor::point(x, y)), keyboard);
}

// ── Programs ────────────────────────────────────────────────────────────────

/// The program window `pd`/`task` owns that the person is using now: the focused
/// one, or the one under the pointer (a right-click need not move focus).
unsafe fn program_window(pd: u32, task: u32) -> Option<(u64, Participant)> {
    for sid in [crate::FOCUSED_SURFACE_ID, crate::POINTER_HOVER, crate::POINTER_CAPTURE] {
        if sid == 0 { continue; }
        if let Some(p) = crate::program_participant(sid).filter(|p| p.subject.pd == pd && p.subject.task == task) { return Some((sid, p)); }
        // Spindle, Quil and Kaleidoscope incarnations are not catalog programs, but
        // their windows have menus too: the live custody row that owns the window.
        let live = crate::APP_CUSTODY.iter().flatten().find(|e| e.owns_surface(sid) && e.target == pd && e.task == task && !e.dead && !e.retired && !e.close_pending);
        if let Some(e) = live {
            if let Some(row) = sex_pdx::app_catalog::by_surface(e.target, e.surface) {
                return Some((sid, Participant { subject: sex_pdx::clipboard::Subject { pd, task }, surface: e.surface, route: row.close_slot, can_read: false }));
            }
        }
    }
    None
}

/// The last key or button the person pressed: where focus and the pointer were,
/// and when. A menu may open only in a window the person just used.
static mut PRESSED: (u64, u64, u64) = (0, 0, 0);
unsafe fn note_press() { PRESSED = (crate::FOCUSED_SURFACE_ID, crate::POINTER_HOVER, sex_pdx::get_ticks()); }
unsafe fn pressed_in(sid: u64) -> bool {
    let (focus, hover, at) = PRESSED;
    sid != 0 && (focus == sid || hover == sid) && sex_pdx::get_ticks().saturating_sub(at) <= sex_pdx::program_clipboard::TOUCH_TICKS
}

/// Top-left of `sid`'s pixel area on screen.
unsafe fn body_origin(sid: u64) -> Option<(i32, i32)> {
    let (x, y, w, h) = crate::get_surface_bounds(sid)?;
    let body = crate::chrome_metrics().body(w, h);
    Some((x + body.x as i32, y + body.y as i32))
}

/// A program's `OP_RUFFLE`. True when it was one.
pub unsafe fn receive(msg: &sex_pdx::PdxMessage) -> bool {
    if msg.type_id != rf::OP_RUFFLE { return false; }
    let (pd, task) = (msg.caller_pd, msg.caller_task);
    let rx = &mut *core::ptr::addr_of_mut!(RX);
    let w = [msg.arg0, msg.arg1, msg.arg2];
    // One sender's pieces at a time; a BEGIN from someone else starts over.
    if (w[0] >> 56) as u8 == rf::BEGIN { SENDER = Some((pd, task)); }
    else if (w[0] >> 56) as u8 != rf::CLOSE && SENDER != Some((pd, task)) {
        sex_pdx::serial_record!("[shell.ruffle.reject] pd={} task={} reason=not_sender", pd, task);
        return true;
    }
    match rx.push(w) {
        Received::Piece => {}
        Received::Menu => {
            SENDER = None;
            let mut menu = rx.menu;
            let token = menu.token;
            let Some((sid, p)) = program_window(pd, task) else {
                sex_pdx::serial_record!("[shell.ruffle.reject] pd={} task={} reason=no_window", pd, task);
                if let Some(route) = route_of(pd) { tell(pd, task, route, Event::Refused { token }); }
                return true;
            };
            let touched = pressed_in(sid) || crate::CLIP_TOUCH.is_some_and(|(s, t)| s == p.subject && sex_pdx::get_ticks().saturating_sub(t) <= sex_pdx::program_clipboard::TOUCH_TICKS);
            let route = route_of(pd).unwrap_or(p.route);
            if !touched || crate::lock::locked() {
                sex_pdx::serial_record!("[shell.ruffle.reject] pd={} task={} reason=not_used", pd, task);
                tell(pd, task, route, Event::Refused { token });
                return true;
            }
            let Some((ox, oy)) = body_origin(sid) else { return true };
            let a = menu.anchor;
            menu.anchor = Anchor { x: (ox + a.x as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16, y: (oy + a.y as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16, ..a };
            // Opened by a key (no button held): light the first row.
            let keyboard = crate::POINTER_BUTTONS & 7 == 0 && !pointer_near(menu.anchor);
            show(Owner::Program { sid, pd, task, route, token }, menu, keyboard);
        }
        Received::Close(token) => {
            if matches!(open_ref(), Some(Open { owner: Owner::Program { pd: p, task: t, token: k, .. }, .. }) if *p == pd && *t == task && *k == token) {
                let _ = open_ref().take();
                let _ = display(rf::hide_call());
                sex_pdx::serial_record!("[shell.ruffle] open=0 owner=program reason=taken_back");
            }
        }
        Received::Bad => {
            SENDER = None;
            sex_pdx::serial_record!("[shell.ruffle.reject] pd={} task={} reason=malformed", pd, task);
            if let Some(route) = route_of(pd) { tell(pd, task, route, Event::Refused { token: msg.arg0 as u32 }); }
        }
        Received::State(_) | Received::Hide => {}
    }
    true
}

fn route_of(pd: u32) -> Option<u64> { sex_pdx::app_catalog::by_target(pd).map(|r| r.route_slot) }

unsafe fn pointer_near(a: Anchor) -> bool {
    (crate::POINTER_X - a.x as i32).abs() <= 24 && (crate::POINTER_Y - a.y as i32).abs() <= 24
}

// ── Input ───────────────────────────────────────────────────────────────────

/// A button changed. True when the menu took it.
pub unsafe fn button(button: u8, pressed: bool) -> bool {
    if pressed { note_press(); }
    let Some(o) = open_ref().as_mut() else { return false };
    let (x, y) = (crate::POINTER_X, crate::POINTER_Y);
    let g = geometry(o);
    if pressed {
        o.armed = false;
        let out = o.nav.press(&o.menu, &g, x, y);
        let outside = out == Outcome::Closed;
        outcome(out);
        // A right-click elsewhere closes this menu and opens the one there.
        return !(outside && button == 2);
    }
    if o.armed {
        o.armed = false;
        let moved = (x - o.at.0).abs() > 6 || (y - o.at.1).abs() > 6;
        if moved { let out = o.nav.release(&o.menu, &g, x, y); outcome(out); }
    }
    true
}

fn modifier(code: u8) -> bool { matches!(code, 0x1D | 0x2A | 0x36 | 0x38 | 0x5B | 0x5C | 0x3A) }

/// Shift+F10 (or the Menu key) as the Menu key.
pub unsafe fn menu_key(code: u8) -> bool {
    code == rf::keys::MENU || (code == rf::keys::F10 && crate::APP_MODIFIERS.key(code).shift)
}

/// A key, after modifiers are noted. True when the menu took it. With no menu
/// open, the Menu key and Shift+F10 open the desktop menu when no window has focus.
pub unsafe fn key(code: u8, value: u64) -> bool {
    if value == 1 && !modifier(code) { note_press(); }
    if open_ref().is_none() {
        if value == 1 && menu_key(code) && crate::focused_program_participant().is_none() && crate::focused_clipboard_participant().is_none() {
            let (w, h) = (crate::desktop_width(), crate::desktop_height());
            let inside = crate::POINTER_X > 0 && crate::POINTER_Y > crate::desktop_bar_height() && crate::POINTER_X < w && crate::POINTER_Y < h;
            let (x, y) = if inside { (crate::POINTER_X, crate::POINTER_Y) } else { (w / 3, h / 3) };
            open_desktop(x, y, true);
            return true;
        }
        return false;
    }
    if modifier(code) { return false; }
    if value != 1 { return true; }
    // Super (launcher) and the Menu key again close the menu.
    if menu_key(code) { close("menu_key"); return true; }
    let ch = crate::keyboard_layout::typed_char(code).filter(|c| c.is_ascii()).map(|c| c as u8);
    let Some(k) = rf::key_for(code, ch) else { return true };
    let Some(o) = open_ref().as_mut() else { return true };
    let out = o.nav.key(&o.menu, k);
    outcome(out);
    true
}

/// Main loop: the lit row follows the pointer; a program's menu closes when its
/// window goes or loses focus.
pub unsafe fn poll() {
    let Some(o) = open_ref().as_mut() else { return };
    if let Owner::Program { sid, pd, task, .. } = o.owner {
        let alive = crate::program_participant(sid).is_some_and(|p| p.subject.pd == pd && p.subject.task == task);
        let away = crate::FOCUSED_SURFACE_ID != sid && crate::FOCUSED_SURFACE_ID != 0 && crate::program_participant(crate::FOCUSED_SURFACE_ID).is_some();
        if !alive || away || crate::lock::locked() { close(if alive { "focus_moved" } else { "window_gone" }); return; }
    } else if crate::lock::locked() { close("locked"); return; }
    let p = (crate::POINTER_X, crate::POINTER_Y);
    if p == o.last { return; }
    o.last = p;
    let g = geometry(o);
    let out = o.nav.pointer(&o.menu, &g, p.0, p.1);
    outcome(out);
}
