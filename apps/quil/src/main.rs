// SPDX-License-Identifier: GPL-3.0-only
//! Quil: the SexOS text and code editor, Kate-style. The window (toolbar, document
//! tabs, folder sidebar, find bar, menus, status bar) is `crates/quil-ui` and the
//! editing `crates/quil-core`, both proven by host tests; this file connects them to
//! SexOS: the window, Files, the clipboard and the file picker.
//!
//! Keys are KDE's (Kate's defaults): Ctrl+N new, Ctrl+O open, Ctrl+S save, Ctrl+W
//! close, Ctrl+F find, Ctrl+R replace, Ctrl+G go to line, Ctrl+D comment, Ctrl+Z /
//! Ctrl+Shift+Z undo and redo, Ctrl+Alt+O (or Ctrl+P) go to file, Ctrl+Alt+I (or
//! Ctrl+Shift+P) all commands, Ctrl+= / Ctrl+- zoom, F9 sidebar. `quil vscode`,
//! `quil vim` and `quil emacs` start with those keys instead; the status bar switches.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::vec;
use quil_core::buffer::Source;
use quil_core::editor::Motion;
use quil_core::keymap::{Keymap, Named, K};
use quil_core::project::Entry;
use quil_ui::{App, Host, KeyIn, Overlay, Pick, PtrIn, PtrKind, Stat};
use sex_app::{clipboard, dnd, files, Event, Window};
use sex_pdx::app_key::{us_char, Key};
use sex_pdx::app_pointer::{Kind as PKind, ALT as PTR_ALT, CONTROL as PTR_CTRL, SHIFT as PTR_SHIFT};

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[quil.code.fatal] {}", info);
    sex_pdx::task_finish(1);
}

/// A file read on demand through Files.
struct FileSource { path: Vec<u8>, len: usize }
impl Source for FileSource {
    fn len(&self) -> usize { self.len }
    fn read(&self, at: usize, out: &mut [u8]) -> usize { files::direct::read_at(&self.path, at as u64, out).unwrap_or(0) }
}

/// SexOS under Quil's window.
struct Sys<'a> { window: &'a mut Window }

impl Host for Sys<'_> {
    fn stat(&mut self, path: &[u8]) -> Result<Stat, u8> { files::direct::stat(path).map(|s| Stat { size: s.size, dir: s.dir }) }
    fn read_at(&mut self, path: &[u8], at: u64, out: &mut [u8]) -> Result<usize, u8> { files::direct::read_at(path, at, out) }
    fn lazy(&mut self, path: &[u8], len: usize) -> Box<dyn Source> { Box::new(FileSource { path: path.to_vec(), len }) }
    fn list(&mut self, path: &[u8]) -> Option<Vec<Entry>> {
        files::direct::list(path).ok().map(|v| v.into_iter().map(|e| Entry { name: e.name, dir: e.dir, size: e.size }).collect())
    }
    fn create(&mut self, path: &[u8]) -> Result<(), u8> { files::direct::create(path) }
    fn truncate(&mut self, path: &[u8], len: u64) -> Result<(), u8> { files::direct::truncate(path, len) }
    fn write_at(&mut self, path: &[u8], at: u64, data: &[u8]) -> Result<usize, u8> { files::direct::write_at(path, at, data) }
    fn remove(&mut self, path: &[u8]) -> Result<(), u8> { files::direct::remove(path) }
    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), u8> { files::direct::rename(from, to) }
    fn sync(&mut self) { let _ = files::direct::sync(); }
    fn not_found(&self) -> u8 { files::NOT_FOUND }
    fn no_space(&self) -> u8 { sex_pdx::fs::NO_SPACE }
    fn message(&self, e: u8) -> String { String::from_utf8_lossy(files::message(e)).into_owned() }
    fn pick(&mut self, kind: Pick, name: &[u8]) -> Option<Vec<u8>> {
        let mut out = [0u8; sex_pdx::fs::PATH_BYTES];
        let mode = match kind { Pick::Open => files::Pick::Open, Pick::Save => files::Pick::Save, Pick::Folder => files::Pick::Folder };
        files::pick(self.window, mode, name, &mut out).ok().map(|p| p.to_vec())
    }
    fn copy(&mut self, text: &str) { let _ = clipboard::copy(self.window, text); }
    fn paste(&mut self) -> Option<String> { clipboard::paste(self.window).ok().map(String::from) }
    fn ticks(&self) -> u64 { sex_pdx::get_ticks() }
    fn log(&mut self, line: &str) { sex_pdx::serial_record!("{}", line); }
    fn quit(&mut self) {
        sex_pdx::serial_record!("[quil.code.closed] target={} task={}", self.window.target, self.window.task);
        sex_pdx::task_finish(0);
    }
    fn save_document(&mut self, path: &[u8], data: &[u8], auto: bool) -> Option<Result<(), u8>> {
        let how = if auto { files::Saved::Auto } else { files::Saved::ByHand };
        Some(files::save_document(self.window, path, data, how))
    }
    fn autosave(&self) -> bool { sex_app::doc::autosave_on() }
}

/// A SexOS key as Quil sees it. `sup` is the Super key held (Mac-style Cmd chords).
fn key_in(key: Key, sup: bool) -> Option<KeyIn> {
    let named = match key.code {
        0x01 => Some(Named::Esc), 0x0E => Some(Named::Backspace), 0x0F => Some(Named::Tab), 0x1C => Some(Named::Enter),
        0x48 | 0x67 => Some(Named::Up), 0x50 | 0x6C => Some(Named::Down), 0x4B | 0x69 => Some(Named::Left), 0x4D | 0x6A => Some(Named::Right),
        0x47 | 0x66 => Some(Named::Home), 0x4F | 0x6B => Some(Named::End), 0x49 | 0x68 => Some(Named::PageUp), 0x51 | 0x6D => Some(Named::PageDown),
        0x53 | 0x6F => Some(Named::Delete), 0x52 | 0x6E => Some(Named::Insert),
        0x3B..=0x44 => Some(Named::F(key.code - 0x3A)), 0x57 => Some(Named::F(11)), 0x58 => Some(Named::F(12)),
        _ => None,
    };
    // A keypad digit with Num Lock types its digit.
    let named = if key.keypad && key.char().is_some() && !key.control { None } else { named };
    let base = KeyIn { k: K::Char(' '), ctrl: key.control, shift: key.shift, alt: key.alt, sup };
    if let Some(n) = named { return Some(KeyIn { k: K::Named(n), ..base }); }
    if key.control || key.alt || sup {
        // The letter the key is, whatever Ctrl/Alt/Super does to its text.
        let c = us_char(Key::new(key.code, false, false))? as char;
        let c = if key.shift && c == '-' { '_' } else { c };
        return Some(KeyIn { k: K::Char(c), ..base });
    }
    key.char().map(|c| KeyIn { k: K::Char(c), ctrl: false, shift: false, alt: false, sup: false })
}

fn ptr_in(p: sex_pdx::app_pointer::Pointer) -> PtrIn {
    let kind = match p.kind {
        PKind::Move => PtrKind::Move, PKind::Down { button } => PtrKind::Down(button), PKind::Up { button } => PtrKind::Up(button),
        PKind::Wheel { steps } => PtrKind::Wheel(steps as i32), PKind::Leave => PtrKind::Leave,
    };
    PtrIn { x: p.x as i32, y: p.y as i32, kind, left_held: p.buttons & 1 != 0, shift: p.mods & PTR_SHIFT != 0, ctrl: p.mods & PTR_CTRL != 0, alt: p.mods & PTR_ALT != 0 }
}

/// The palette's "Developer: Large File Check": writes a file of `mb` MiB, opens it
/// lazily, jumps to the end, types there, saves, and reports the saved hash.
fn large_file_check(app: &mut App, h: &mut Sys, mb: usize) {
    let path = b"large-check.txt".to_vec();
    let len = mb << 20;
    let _ = files::direct::remove(&path);
    if files::direct::create(&path).is_err() { app.status = String::from("Cannot create large-check.txt"); return; }
    let mut chunk = vec![0u8; sex_pdx::fs::IO_MAX];
    let mut at = 0;
    let t0 = sex_pdx::get_ticks();
    while at < len {
        let n = chunk.len().min(len - at);
        for (k, b) in chunk[..n].iter_mut().enumerate() { let i = at + k; *b = if i % 80 == 79 { b'\n' } else { b'a' + (i % 26) as u8 }; }
        match files::direct::write_at(&path, at as u64, &chunk[..n]) { Ok(w) if w == n => at += n, _ => { app.status = String::from("Disk full."); return; } }
    }
    let wrote_ms = sex_pdx::get_ticks().saturating_sub(t0);
    let t1 = sex_pdx::get_ticks();
    app.open(&path, h);
    let open_ms = sex_pdx::get_ticks().saturating_sub(t1);
    let t = app.tab();
    t.ed.move_all(Motion::DocEnd, false);
    t.ed.type_text(b"quil was here\n");
    t.ed.move_all(Motion::DocStart, false);
    t.ed.type_text(b"// top\n");
    sex_pdx::serial_record!("[quil.code.large] mb={} write_ms={} open_ms={} pieces={}", mb, wrote_ms, open_ms, t.ed.buf.pieces());
    app.save(false, h);
}

fn paint(app: &mut App, window: &mut Window, title: &mut Vec<u8>) {
    let (w, h) = window.size();
    // The page to paint changes at every show (Display shows the other one).
    let px = window.pixels();
    app.draw(px, w, h);
    window.show_pixels(w, h);
    let t = &app.tabs.list[app.tabs.active];
    let mut want = Vec::from(&b"Quil"[..]);
    if !app.welcome() {
        want = t.name().to_vec();
        if t.ed.modified() { want.extend_from_slice(" •".as_bytes()); }
        want.extend_from_slice(" — Quil".as_bytes());
    }
    if *title != want { window.title(&want); *title = want; }
}

extern "C" fn main() -> ! {
    let mut window = Window::open();
    window.title(b"Quil");
    let mut title = Vec::from(&b"Quil"[..]);
    let mut app = App::new();
    let (w, h) = window.size();
    app.layout(w, h);
    // `quil @/path` opens a file or a folder; `vscode`, `vim` or `emacs` pick the keys.
    let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
    let given = files::args(&mut window, &mut args).to_vec();
    {
        let mut host = Sys { window: &mut window };
        for word in given.split(|b| *b == b' ').filter(|w| !w.is_empty()) {
            match word {
                b"vim" => app.keymap = Keymap::Vim,
                b"emacs" => app.keymap = Keymap::Emacs,
                b"vscode" => app.keymap = Keymap::VsCode,
                b"kde" => app.keymap = Keymap::Kde,
                // `@/path` is the file the person gave this run: Files only knows it
                // spelled with its `@` (without it the name is inside Quil's own folder).
                w => app.dropped_file(w, &mut host),
            }
        }
        // The program's own folder, when it has files, shows in the sidebar.
        if !app.show_tree && files::direct::list(b"").is_ok_and(|v| !v.is_empty()) { app.set_root(b"", &mut host); }
    }
    app.tab();
    paint(&mut app, &mut window, &mut title);
    sex_pdx::serial_record!("[quil.code.ready] target={} task={} keymap={}", window.target, window.task, app.keymap.label());
    let mut super_down = 0u8;
    // Menus are the system's (Ruffle): above every window, never clipped.
    app.native_menus = true;
    let mut menu: Option<(u32, i32, i32)> = None;
    loop {
        let redraw = match window.next_within(100) {
            Some(Event::Close) => {
                if app.close_requested() { sex_pdx::serial_record!("[quil.code.closed] target={} task={}", window.target, window.task); window.close() }
                else { decline_close(&window); sex_pdx::serial_record!("[quil.code.close_asked] target={} task={}", window.target, window.task); true }
            }
            Some(Event::Resize { .. }) => true,
            Some(Event::Drop { kind, .. }) => {
                let bytes = dnd::dropped().to_vec();
                let mut host = Sys { window: &mut window };
                if kind == sex_pdx::dnd::FILE { app.dropped_file(&bytes, &mut host); } else { app.tab().ed.type_text(&bytes); }
                true
            }
            Some(Event::DragEnded { .. }) => false,
            Some(Event::Menu(m)) => match menu {
                Some((token, x, y)) if token == m.token() => {
                    menu = None;
                    match m {
                        sex_app::menu::Event::Chosen { id, .. } => {
                            sex_pdx::serial_record!("[quil.menu] chose={}", id);
                            let mut host = Sys { window: &mut window };
                            app.native_chosen((id as usize).wrapping_sub(1), &mut host);
                        }
                        sex_app::menu::Event::Dismissed { .. } => { sex_pdx::serial_record!("[quil.menu] dismissed=1"); app.native_dismissed() }
                        sex_app::menu::Event::Refused { .. } => { sex_pdx::serial_record!("[quil.menu] refused=1"); app.native_refused(x, y) }
                    }
                    true
                }
                _ => false,
            },
            Some(Event::KeyUp(k)) => {
                if matches!(k.code, 0x5B | 0x5C) { super_down &= if k.code == 0x5B { !1 } else { !2 }; }
                false
            }
            Some(Event::Pointer(p)) => { let mut host = Sys { window: &mut window }; app.pointer(ptr_in(p), &mut host) }
            Some(Event::Key(key)) => {
                if matches!(key.code, 0x5B | 0x5C) { super_down |= if key.code == 0x5B { 1 } else { 2 }; continue; }
                let mut host = Sys { window: &mut window };
                // The palette's developer check is the one command that needs a size.
                if let Overlay::Palette { query, .. } = &app.overlay {
                    if key.code == 0x1C && query.starts_with("large") {
                        let mb = query.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(200);
                        app.overlay = Overlay::None;
                        large_file_check(&mut app, &mut host, mb);
                        paint(&mut app, &mut window, &mut title);
                        continue;
                    }
                }
                // The Menu key and Shift+F10: the editor's menu at the text cursor.
                if (key.code == 0x5D || key.code == 0x44 && key.shift) && !key.control && !key.alt && app.menu.is_none() && matches!(app.overlay, Overlay::None) {
                    app.edit_menu_at_cursor();
                } else if let Some(k) = key_in(key, super_down != 0) { app.key(k, &mut host); }
                true
            }
            None => app.idle(),
        };
        if let Some(m) = app.take_native_menu() {
            if let Some((old, ..)) = menu.take() { let _ = sex_app::menu::close(old); }
            let mut sys = system_menu(&m);
            let token = sex_app::menu::show(&mut sys);
            sex_pdx::serial_record!("[quil.menu] shown={} rows={}", (token != 0) as u8, m.rows.len());
            if token != 0 { menu = Some((token, m.at.x, m.at.y)); } else { app.native_refused(m.at.x, m.at.y); }
        }
        // Named documents save themselves after a rest (revision history keeps the old text).
        let saved = app.autosave(&mut Sys { window: &mut window });
        if redraw || saved { paint(&mut app, &mut window, &mut title); }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! { main() }

/// A Quil menu as the system's (`sex_pdx::ruffle`): rows keep their keys, icons and
/// checks; row `i` gets id `i + 1`; Quil's own colour lights the rows.
fn system_menu(m: &quil_ui::Menu) -> sex_app::menu::Menu {
    use sex_app::menu::{Anchor, Menu, TOP};
    let mut sys = Menu::new().at(Anchor::point(m.at.x, m.at.y)).accent(QUIL_ACCENT);
    for (i, r) in m.rows.iter().enumerate() {
        if r.cmd.is_none() && r.label.is_empty() { sys.separator(TOP); continue; }
        let row = sys.item((i + 1) as u16, &r.label).hint(&r.keys).icon(sex_pdx::ruffle::icon::by_name(r.icon)).enabled(r.cmd.is_some());
        let _ = if r.checked { row.checked(true) } else { row };
    }
    sys
}

/// Unsaved work: keep the window open this once so the Close Document question can be
/// answered (Shell's next Close is final). Same call as `sex_app::doc::decline_close`.
fn decline_close(window: &Window) {
    for _ in 0..200 {
        match sex_pdx::pdx_call_checked(sex_pdx::SLOT_SHELL, sex_pdx::app_lifecycle::OP_APP_CLOSE_DECLINED,
            window.target as u64, window.task as u64, sex_pdx::app_lifecycle::DECLINE_UNSAVED) {
            Err(sex_pdx::ERR_SERVICE_NOT_READY) => sex_pdx::sys_yield(),
            _ => return,
        }
    }
}

/// Quil's own colour (docs/BRAND.md, App colours: Gold).
const QUIL_ACCENT: u32 = 0xE2B42A;
