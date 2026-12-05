// SPDX-License-Identifier: GPL-3.0-only
//! Quil's window, apart from SexOS: a Kate-style editor GUI over `quil-core`.
//!
//! A toolbar (sidebar, new, open, save, undo, redo, find, replace, a Go to File search
//! field and the ☰ menu), document tabs with close buttons, a folder sidebar with file
//! icons, the text with a line-number gutter and a scroll bar, Kate's find and replace
//! bar, right-click menus, a "save changes?" dialog and a status bar. Mouse first; the
//! keys are KDE's (Kate's defaults) unless the person picks VS Code, Vim or Emacs.
//!
//! The program (`apps/quil`) feeds it keys and pointer events through [`App::key`] and
//! [`App::pointer`], paints with [`App::draw`], and implements [`Host`]. Host tests and
//! `examples/snap.rs` drive the same code over memory.
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

mod draw;
pub mod host;
pub mod mem;
mod pointer;
#[cfg(test)]
mod tests;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use quil_core::buffer::{Buffer, MemSource};
use quil_core::editor::{After, Editor, Motion, Sel};
use quil_core::fuzzy;
use quil_core::highlight::{self, Lang};
use quil_core::{git, lsp};
use quil_core::keymap::{self, Command, Keymap, Keys, Lookup, Named, Press, K};
use quil_core::project::{self, Query, Tree};
use quil_core::vim::{self, VKey, Vim};
use quil_core::workspace::{Tab, Tabs};
use sex_theme::candy_ui::CandyPalette;
use sex_theme::noir_chrome::{Ink, Rect, TabParts};

pub use host::{Host, HostFs, Pick, Stat};

/// Files up to this size are read into memory when opened (so undo survives saving);
/// bigger ones stay on disk and are read a block at a time.
pub const IN_MEMORY: u64 = 32 << 20;
/// Autosave: this long after the last edit, or this long after the first unsaved edit
/// while typing goes on (as `sex_app::doc::Autosave`).
pub const AUTOSAVE_IDLE_MS: u64 = 2_000;
pub const AUTOSAVE_MAX_MS: u64 = 30_000;
fn fnv(data: &[u8]) -> u64 { data.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3)) }
/// Matches are counted for the find bar only in documents up to this size.
const COUNT_LIMIT: usize = 8 << 20;
/// Editor text sizes: (cell width, cell height) of Geist Mono.
pub const ZOOMS: [(usize, usize); 8] = [(7, 15), (8, 16), (9, 18), (10, 20), (11, 22), (12, 24), (14, 28), (16, 32)];
pub const ZOOM_DEFAULT: usize = 2;
/// Space between lines, added to the cell height.
const LEADING: usize = 4;

pub const TOOLBAR_H: i32 = 48;
pub const TABS_H: i32 = 38;
pub const STATUS_H: i32 = 28;
pub const SIDEBAR_W: i32 = 248;
const SIDEBAR_HEAD: i32 = 36;

/// One key press, as the program saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyIn { pub k: K, pub ctrl: bool, pub shift: bool, pub alt: bool, pub sup: bool }

impl KeyIn {
    pub const fn ch(c: char) -> KeyIn { KeyIn { k: K::Char(c), ctrl: false, shift: false, alt: false, sup: false } }
    pub const fn named(n: Named) -> KeyIn { KeyIn { k: K::Named(n), ctrl: false, shift: false, alt: false, sup: false } }
    pub const fn ctrl(c: char) -> KeyIn { KeyIn { k: K::Char(c), ctrl: true, shift: false, alt: false, sup: false } }
    pub const fn with(self, ctrl: bool, shift: bool, alt: bool) -> KeyIn { KeyIn { ctrl, shift, alt, ..self } }
    fn press(self) -> Press { Press { k: self.k, ctrl: self.ctrl || self.sup, shift: self.shift, alt: self.alt } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtrKind { Move, Down(u8), Up(u8), Wheel(i32), Leave }

/// One pointer event in window pixels; buttons are 0 left, 1 middle, 2 right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtrIn { pub x: i32, pub y: i32, pub kind: PtrKind, pub left_held: bool, pub shift: bool, pub ctrl: bool, pub alt: bool }

impl PtrIn {
    pub const fn at(x: i32, y: i32, kind: PtrKind) -> PtrIn { PtrIn { x, y, kind, left_held: matches!(kind, PtrKind::Down(0)), shift: false, ctrl: false, alt: false } }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Focus { Editor, Tree, Bar }

/// Kate's search bar along the bottom of the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BarMode { Find, Replace, Goto }

#[derive(Clone, Debug)]
pub struct Bar { pub mode: BarMode, pub find: String, pub with: String, pub field: usize, pub count: Option<(usize, usize)>, pub fold: bool }

/// Floating panels over the window.
pub enum Overlay {
    None,
    Palette { query: String, sel: usize },
    QuickOpen { query: String, sel: usize, files: Vec<Vec<u8>> },
    Search { query: String, with: String, field: usize, hits: Vec<project::Hit>, sel: usize, note: String },
    /// A list to pick from: symbols, completions, bracket problems, changed files.
    List { title: &'static str, query: String, sel: usize, items: Vec<ListItem> },
}

/// One row of [`Overlay::List`] and what choosing it does.
#[derive(Clone, Debug)]
pub struct ListItem { pub label: String, pub detail: String, pub icon: &'static str, pub go: Go }

#[derive(Clone, Debug)]
pub enum Go {
    /// Put the cursor at this byte of the current document.
    At(usize),
    /// Open this file.
    Open(Vec<u8>),
    /// Replace bytes `start..cursor` of the current document with this text.
    Insert { start: usize, text: String },
}

/// The rows of a list that match what is typed, as (index, item).
pub fn list_rank<'a>(query: &str, items: &'a [ListItem]) -> Vec<(usize, &'a ListItem)> {
    let q = query.to_ascii_lowercase();
    items.iter().enumerate().filter(|(_, it)| q.is_empty() || it.label.to_ascii_lowercase().contains(&q) || it.detail.to_ascii_lowercase().contains(&q)).collect()
}

/// An open menu: where, and its rows (label, shortcut, icon, checked, command).
#[derive(Clone)]
pub struct Menu { pub at: Rect, pub rows: Vec<MenuRow>, pub hover: Option<usize>, pub main: bool }
#[derive(Clone)]
pub struct MenuRow { pub label: String, pub keys: String, pub icon: &'static str, pub checked: bool, pub cmd: Option<Command> }

/// "Save changes?" before closing a document (or quitting).
pub struct Dialog { pub tab: usize, pub quit: bool }

/// Toolbar buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Sidebar, New, Open, Save, Undo, Redo, Find, Replace, Palette, Menu }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarBtn { Prev, Next, Replace, ReplaceAll, Go, Close, Fold }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusItem { Position, Keys, Lang, Zoom, Indent }

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    None, Tool(Tool), SearchBox, Tab(usize), TabClose(usize), NewTab, TabStrip, SidebarHead, Tree(usize), TreeEmpty, OpenFolder, Splitter,
    Text, Gutter, Thumb, Track, BarField(usize), BarBtn(BarBtn), Status(StatusItem), Overlay(usize), OverlayField,
    Welcome(usize), Menu(usize), Dialog(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag { None, Text, Gutter, Splitter, Thumb(i32) }

/// Where everything was drawn last, for hit testing.
#[derive(Default, Clone)]
pub struct Layout {
    pub w: i32, pub h: i32,
    pub toolbar: Rect, pub tools: Vec<(Rect, Tool)>, pub search: Rect,
    pub tab_strip: Rect, pub tabs: Vec<TabParts>, pub new_tab: Rect,
    pub sidebar: Rect, pub side_head: Rect, pub tree: Rect, pub tree_first: usize, pub open_folder: Rect, pub splitter: Rect,
    pub editor: Rect, pub gutter: Rect, pub text: Rect, pub track: Rect, pub thumb: Rect,
    pub rows: usize, pub cw: usize, pub ch: usize, pub lh: usize,
    pub bar: Rect, pub fields: [Rect; 2], pub bar_btns: Vec<(Rect, BarBtn)>,
    pub status: Rect, pub status_items: Vec<(Rect, StatusItem)>,
    pub overlay: Rect, pub overlay_field: Rect, pub overlay_rows: Vec<(Rect, usize)>,
    pub welcome: Vec<(Rect, Command)>,
    pub dialog: Rect, pub dialog_btns: Vec<Rect>,
}

/// Geist Mono glyphs for the text, one per character and size.
pub(crate) struct Mono { font: Option<sex_font::Font<'static>>, cells: BTreeMap<u32, Vec<u8>>, acc: Vec<i32>, size: (usize, usize) }

impl Mono {
    fn new() -> Mono { Mono { font: sex_font::Font::new(sex_font::GEIST_MONO), cells: BTreeMap::new(), acc: Vec::new(), size: (0, 0) } }
    pub(crate) fn cell(&mut self, c: char, (w, h): (usize, usize)) -> &[u8] {
        if self.size != (w, h) { self.cells.clear(); self.size = (w, h); self.acc = vec![0; sex_font::raster::scratch_len(w, h)]; }
        let k = c as u32;
        if !self.cells.contains_key(&k) {
            let mut cover = vec![0u8; w * h];
            self.acc.fill(0);
            let ok = self.font.as_ref().is_some_and(|f| sex_font::draw_cell(f, k, w, h, &mut self.acc, &mut cover));
            // Scripts Geist Mono lacks (Hangul, Han, Georgian...) come from the system font pack.
            let ok = ok || { cover.fill(0); self.acc.fill(0); sex_font::stack::draw_cell(c, w, h, &mut self.acc, &mut cover) };
            if !ok && c != ' ' { cover.fill(0); for y in 3..h - 3 { cover[y * w + 1] = 160; cover[y * w + w - 2] = 160; } }
            if self.cells.len() > 4096 { self.cells.clear(); }
            self.cells.insert(k, cover);
        }
        &self.cells[&k]
    }
}

pub struct App {
    pub tabs: Tabs,
    pub tree: Tree,
    pub show_tree: bool,
    pub focus: Focus,
    pub root: Vec<u8>,
    pub keymap: Keymap,
    keys: Keys,
    pub vim: Vim,
    pub overlay: Overlay,
    pub bar: Option<Bar>,
    pub menu: Option<Menu>,
    /// Menus go to the system (Ruffle on SexOS) instead of being drawn in the window:
    /// the one waiting for the host to show, and the rows of the one showing.
    pub native_menus: bool,
    native_wanted: Option<Menu>,
    native_open: Option<Vec<MenuRow>>,
    /// Where the text cursor was last drawn (x, bottom of its line), for the Menu key.
    pub(crate) caret_at: Option<(i32, i32)>,
    pub dialog: Option<Dialog>,
    clipboard: (Vec<u8>, bool),
    pub status: String,
    pub numbers: bool,
    pub find: Vec<u8>,
    /// Emacs mark: selections extend while it is set.
    mark: bool,
    pub zoom: usize,
    pub sidebar_w: i32,
    tree_scroll: usize,
    drag: Drag,
    drag_granularity: u8,
    drag_anchor: Option<(usize, usize)>,
    last_click: (u64, i32, i32),
    click_streak: u8,
    pub hover: Hit,
    pressed: Hit,
    /// The view follows the cursor (false after scrolling with the mouse).
    pub(crate) follow: bool,
    pub lay: Layout,
    pub pal: CandyPalette,
    ink: Option<Ink>,
    mono: Option<Mono>,
}

impl Default for App { fn default() -> Self { App::new() } }

impl App {
    pub fn new() -> App {
        App {
            tabs: Tabs::default(), tree: Tree::new(b""), show_tree: false, focus: Focus::Editor, root: Vec::new(), keymap: Keymap::Kde,
            keys: Keys::default(), vim: Vim::new(), overlay: Overlay::None, bar: None, menu: None, native_menus: false, native_wanted: None, native_open: None, caret_at: None, dialog: None, clipboard: (Vec::new(), false),
            status: String::new(), numbers: true, find: Vec::new(), mark: false, zoom: ZOOM_DEFAULT, sidebar_w: SIDEBAR_W, tree_scroll: 0,
            drag: Drag::None, drag_granularity: 0, drag_anchor: None, last_click: (0, -100, -100), click_streak: 0,
            hover: Hit::None, pressed: Hit::None, follow: true, lay: Layout::default(), pal: CandyPalette::noir(), ink: Some(Ink::new()), mono: Some(Mono::new()),
        }
    }

    pub fn rows(&self) -> usize { self.lay.rows.max(1) }
    pub fn cell(&self) -> (usize, usize) { ZOOMS[self.zoom.min(ZOOMS.len() - 1)] }

    pub fn tab(&mut self) -> &mut Tab {
        if self.tabs.is_empty() { self.tabs.add(Tab::new(b"", Editor::from_bytes(b""))); }
        let i = self.tabs.active.min(self.tabs.len() - 1);
        self.tabs.active = i;
        &mut self.tabs.list[i]
    }

    /// True while the only document is a new, empty, untouched one.
    pub fn welcome(&self) -> bool {
        self.tabs.len() <= 1 && self.tabs.list.first().is_none_or(|t| t.path.is_empty() && t.ed.buf.is_empty() && !t.ed.modified())
    }

    // ---- Files ----

    fn open_buffer(path: &[u8], h: &mut dyn Host) -> Result<Buffer, u8> {
        let st = h.stat(path)?;
        if st.dir { return Err(h.not_found()); }
        if st.size <= IN_MEMORY {
            let mut v = vec![0u8; st.size as usize];
            let n = h.read_at(path, 0, &mut v)?;
            v.truncate(n);
            Ok(Buffer::new(Box::new(MemSource(v))))
        } else {
            Ok(Buffer::new(h.lazy(path, st.size as usize)))
        }
    }

    /// Writes the buffer to `path`, streaming it; returns (bytes, FNV-1a hash).
    fn write_buffer(buf: &Buffer, path: &[u8], h: &mut dyn Host) -> Result<(usize, u64), u8> {
        match h.stat(path) { Ok(_) => h.truncate(path, 0)?, Err(_) => h.create(path)? }
        let mut at = 0usize;
        let mut hash = 0xcbf29ce484222325u64;
        let full = h.no_space();
        buf.chunks(|c| {
            let n = h.write_at(path, at as u64, c)?;
            if n < c.len() { return Err(full); }
            for b in c { hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3); }
            at += n;
            Ok(())
        })?;
        Ok((at, hash))
    }

    pub fn open(&mut self, path: &[u8], h: &mut dyn Host) {
        if let Some(i) = self.tabs.find(path) { self.tabs.active = i; return; }
        match Self::open_buffer(path, h) {
            Ok(buf) => {
                let len = buf.len();
                let mut ed = Editor::new(buf);
                ed.indent = b"    ".to_vec();
                // Replace an empty, untouched untitled tab rather than keep it.
                if self.welcome() && !self.tabs.is_empty() { self.tabs.close(0); }
                self.tabs.add(Tab::new(path, ed));
                h.log(&format!("[quil.code.opened] path={} bytes={} lazy={}", lossy(path), len, (len as u64 > IN_MEMORY) as u8));
                self.status = format!("Opened {}", lossy(path));
            }
            Err(e) => {
                // A new file: an empty tab that saves to that path.
                if e == h.not_found() {
                    if self.welcome() && !self.tabs.is_empty() { self.tabs.close(0); }
                    self.tabs.add(Tab::new(path, Editor::from_bytes(b"")));
                    self.status = format!("New file {}", lossy(path));
                } else { self.status = h.message(e); }
            }
        }
        self.focus = Focus::Editor;
    }

    /// Saves the active tab; false when it was not saved.
    pub fn save(&mut self, as_new: bool, h: &mut dyn Host) -> bool {
        let mut path = self.tab().path.clone();
        if path.is_empty() || as_new {
            let name = if path.is_empty() { b"untitled.txt".to_vec() } else { self.tab().name().to_vec() };
            match h.pick(Pick::Save, &name) {
                Some(p) => path = p,
                None => { self.status = String::from("Not saved."); return false; }
            }
        }
        let lazy = self.tab().ed.buf.len() as u64 > IN_MEMORY && !as_new;
        // A big file is read from the very file we would overwrite: write beside it, then
        // swap, then read from the new one.
        let target = if lazy { let mut t = path.clone(); t.extend_from_slice(b".quil-save"); t } else { path.clone() };
        let i = self.tabs.active;
        // A document that fits in memory is replaced whole and its old text kept as a version.
        if !lazy {
            let text = self.tabs.list[i].ed.text();
            if let Some(done) = h.save_document(&path, &text, false) {
                return match done {
                    Ok(()) => {
                        let t = self.tab();
                        t.path = path.clone();
                        t.lang = highlight::Lang::from_path(&path);
                        t.ed.mark_saved();
                        t.edited = None;
                        h.log(&format!("[quil.code.saved] path={} bytes={} hash={:016x} version=1", lossy(&path), text.len(), fnv(&text)));
                        self.status = format!("Saved {}", lossy(self.tab().name()));
                        true
                    }
                    Err(e) => { h.log(&format!("[quil.code.save.failed] status={}", e)); self.status = h.message(e); false }
                };
            }
        }
        match Self::write_buffer(&self.tabs.list[i].ed.buf, &target, h) {
            Ok((n, hash)) => {
                if lazy {
                    let _ = h.remove(&path);
                    if let Err(e) = h.rename(&target, &path) { self.status = format!("Saved as {}: {}", lossy(&target), h.message(e)); return false; }
                    let cursor = self.tab().ed.cursor();
                    let src = h.lazy(&path, n);
                    let t = self.tab();
                    t.ed.buf = Buffer::new(src);
                    t.ed.forget_history();
                    t.ed.set_cursor(cursor);
                }
                h.sync();
                let t = self.tab();
                t.path = path.clone();
                t.lang = highlight::Lang::from_path(&path);
                t.ed.mark_saved();
                h.log(&format!("[quil.code.saved] path={} bytes={} hash={:016x}", lossy(&path), n, hash));
                self.status = format!("Saved {}", lossy(self.tab().name()));
                true
            }
            Err(e) => { h.log(&format!("[quil.code.save.failed] status={}", e)); self.status = h.message(e); false }
        }
    }

    pub fn set_root(&mut self, root: &[u8], h: &mut dyn Host) {
        self.root = root.to_vec();
        self.tree = Tree::new(root);
        self.tree.refresh(&mut HostFs(h));
        self.tree_scroll = 0;
        self.show_tree = true;
    }

    /// Closes tab `i`, asking first when it has unsaved changes.
    pub fn close_tab(&mut self, i: usize, h: &mut dyn Host) {
        if i >= self.tabs.len() { return; }
        if self.tabs.list[i].ed.modified() { self.tabs.active = i; self.dialog = Some(Dialog { tab: i, quit: false }); return; }
        self.tabs.close(i);
        if self.tabs.is_empty() { self.tab(); }
        let _ = h;
    }

    /// Shell asked the window to close. True when nothing is unsaved and the window may
    /// go; otherwise the Close Document question is up and the caller declines the close
    /// once (`sex_app::doc::decline_close`), as KDE programs do.
    pub fn close_requested(&mut self) -> bool {
        let Some(i) = self.tabs.list.iter().position(|t| t.ed.modified()) else { return true };
        self.menu = None;
        self.overlay = Overlay::None;
        self.tabs.active = i;
        self.dialog = Some(Dialog { tab: i, quit: true });
        false
    }

    fn quit(&mut self, h: &mut dyn Host) {
        if let Some(i) = self.tabs.list.iter().position(|t| t.ed.modified()) {
            self.tabs.active = i;
            self.dialog = Some(Dialog { tab: i, quit: true });
            return;
        }
        h.quit();
    }

    /// The dialog's answer: 0 save, 1 discard, 2 cancel.
    pub fn answer(&mut self, choice: usize, h: &mut dyn Host) {
        let Some(d) = self.dialog.take() else { return };
        if d.tab >= self.tabs.len() { return; }
        self.tabs.active = d.tab;
        match choice {
            0 => { if !self.save(false, h) { return; } }
            1 => { let t = &mut self.tabs.list[d.tab]; t.ed.mark_saved(); }
            _ => { self.status = String::new(); return; }
        }
        if d.quit { self.quit(h); } else { self.close_tab(d.tab, h); }
    }

    // ---- Commands ----

    pub fn run(&mut self, c: Command, h: &mut dyn Host) {
        let rows = self.rows();
        self.tab();
        let i = self.tabs.active;
        let comment = self.tabs.list[i].lang.comment();
        self.menu = None;
        match c {
            Command::Save => { self.save(false, h); }
            Command::SaveAs => { self.save(true, h); }
            Command::Open => { if let Some(p) = h.pick(Pick::Open, b"") { self.open(&p, h); } }
            Command::OpenFolder => { if let Some(p) = h.pick(Pick::Folder, b"") { self.set_root(&p, h); } }
            Command::NewTab => { self.tabs.add(Tab::new(b"", Editor::from_bytes(b""))); self.focus = Focus::Editor; }
            Command::CloseTab => self.close_tab(i, h),
            Command::CloseOthers => {
                let keep = self.tabs.active;
                let mut at = keep;
                for j in (0..self.tabs.len()).rev() {
                    if j != keep && !self.tabs.list[j].ed.modified() { self.tabs.list.remove(j); if j < keep { at -= 1; } }
                }
                self.tabs.active = at;
            }
            Command::NextTab => self.tabs.next(),
            Command::PrevTab => self.tabs.prev(),
            Command::Quit => self.quit(h),
            Command::Undo => { self.tabs.list[i].ed.undo(); }
            Command::Redo => { self.tabs.list[i].ed.redo(); }
            Command::Copy => {
                let (t, w) = self.tabs.list[i].ed.copy();
                if let Ok(s) = core::str::from_utf8(&t) { h.copy(s); }
                self.clipboard = (t, w);
                self.mark = false;
            }
            Command::Cut => {
                let (t, w) = self.tabs.list[i].ed.cut();
                if let Ok(s) = core::str::from_utf8(&t) { h.copy(s); }
                self.clipboard = (t, w);
                self.mark = false;
            }
            Command::Paste => {
                match h.paste().filter(|s| !s.is_empty()) {
                    Some(s) => {
                        let same = self.clipboard.0.as_slice() == s.as_bytes();
                        let whole = same && self.clipboard.1;
                        self.tabs.list[i].ed.paste(s.as_bytes(), whole);
                    }
                    None => { let (t, w) = self.clipboard.clone(); self.tabs.list[i].ed.paste(&t, w); }
                }
            }
            Command::SelectAll => self.tabs.list[i].ed.select_all(),
            Command::Find | Command::Replace | Command::GotoLine => {
                let mode = match c { Command::Find => BarMode::Find, Command::Replace => BarMode::Replace, _ => BarMode::Goto };
                // KDE: the selection (one line of it) becomes what to find.
                let ed = &self.tabs.list[i].ed;
                let s = ed.primary_sel();
                let picked = if !s.is_empty() && s.end() - s.start() < 200 { Some(ed.selected(&s)).filter(|b| !b.contains(&b'\n')) } else { None };
                if let Some(p) = picked { self.find = p; }
                let mut bar = self.bar.take().unwrap_or(Bar { mode: BarMode::Find, find: String::new(), with: String::new(), field: 0, count: None, fold: true });
                bar.mode = mode;
                bar.field = 0;
                if bar.mode != BarMode::Goto { bar.find = lossy(&self.find); }
                self.bar = Some(bar);
                self.focus = Focus::Bar;
                self.count_matches();
            }
            Command::FindNext | Command::FindPrev => self.find_step(c == Command::FindNext),
            Command::Palette => self.overlay = Overlay::Palette { query: String::new(), sel: 0 },
            Command::QuickOpen => {
                let root = self.root.clone();
                let files: Vec<Vec<u8>> = project::walk(&mut HostFs(h), &root, 50_000).into_iter().map(|x| x.0).collect();
                h.log(&format!("[quil.code.quickopen] files={}", files.len()));
                self.overlay = Overlay::QuickOpen { query: String::new(), sel: 0, files };
            }
            Command::ProjectSearch => {
                let ed = &self.tabs.list[i].ed;
                let q = if ed.primary_sel().is_empty() { String::new() } else { lossy(&ed.selected(&ed.primary_sel())) };
                self.overlay = Overlay::Search { query: q, with: String::new(), field: 0, hits: Vec::new(), sel: 0, note: String::new() };
            }
            Command::ToggleTree => {
                if !self.show_tree { self.show_tree = true; self.tree.refresh(&mut HostFs(h)); self.focus = Focus::Tree; }
                else if self.focus == Focus::Tree { self.show_tree = false; self.focus = Focus::Editor; } else { self.focus = Focus::Tree; }
            }
            Command::ToggleNumbers => self.numbers = !self.numbers,
            Command::GotoSymbol | Command::GotoDefinition | Command::Complete | Command::CheckBrackets => self.code_list(c, h),
            Command::GitChanges => self.git_changes(h),
            Command::AddCursorAbove => self.tabs.list[i].ed.add_cursor(false),
            Command::AddCursorBelow => self.tabs.list[i].ed.add_cursor(true),
            Command::AddNextOccurrence => { self.tabs.list[i].ed.add_next_occurrence(); }
            Command::SelectAllOccurrences => { let n = self.tabs.list[i].ed.select_all_occurrences(); self.status = format!("{n} selections"); }
            Command::SplitIntoLines => self.tabs.list[i].ed.split_into_lines(),
            Command::Collapse => { self.tabs.list[i].ed.collapse(); self.mark = false; }
            Command::Indent => self.tabs.list[i].ed.indent_lines(),
            Command::Outdent => self.tabs.list[i].ed.outdent_lines(),
            Command::ToggleComment => self.tabs.list[i].ed.toggle_comment(comment),
            Command::DuplicateLine => self.tabs.list[i].ed.duplicate_lines(),
            Command::DeleteLine => self.tabs.list[i].ed.delete_lines(),
            Command::MoveLineUp => self.tabs.list[i].ed.move_lines(false),
            Command::MoveLineDown => self.tabs.list[i].ed.move_lines(true),
            Command::JoinLines => self.tabs.list[i].ed.join_lines(),
            Command::DeleteWordBack => self.tabs.list[i].ed.delete_word_back(),
            Command::DeleteWordForward => self.tabs.list[i].ed.delete_word_forward(),
            Command::DeleteForward => self.tabs.list[i].ed.delete_forward(),
            Command::KillLine => {
                let ed = &mut self.tabs.list[i].ed;
                let (a, e) = (ed.cursor(), ed.buf.line_end(ed.cursor()));
                let e = if e == a { ed.buf.next_char(a) } else { e };
                ed.set_selection(a, e);
                self.clipboard = ed.cut();
            }
            Command::SetMark => { self.mark = true; let a = self.tabs.list[i].ed.cursor(); self.tabs.list[i].ed.set_selection(a, a); self.status = String::from("Mark set"); }
            Command::ZoomIn => self.zoom = (self.zoom + 1).min(ZOOMS.len() - 1),
            Command::ZoomOut => self.zoom = self.zoom.saturating_sub(1),
            Command::ZoomReset => self.zoom = ZOOM_DEFAULT,
            Command::KeymapKde | Command::KeymapVsCode | Command::KeymapVim | Command::KeymapEmacs => {
                self.keymap = match c { Command::KeymapVim => Keymap::Vim, Command::KeymapEmacs => Keymap::Emacs, Command::KeymapVsCode => Keymap::VsCode, _ => Keymap::Kde };
                self.vim = Vim::new();
                h.log(&format!("[quil.code.keymap] {}", self.keymap.label()));
                self.status = String::from(keys_name(self.keymap));
            }
            Command::Left | Command::Right | Command::Up | Command::Down | Command::WordLeft | Command::WordRight | Command::LineStart | Command::LineEnd
            | Command::DocStart | Command::DocEnd | Command::PageUp | Command::PageDown => {
                let m = match c { Command::Left => Motion::Left, Command::Right => Motion::Right, Command::Up => Motion::Up, Command::Down => Motion::Down,
                    Command::WordLeft => Motion::WordLeft, Command::WordRight => Motion::WordRight, Command::LineStart => Motion::Home, Command::LineEnd => Motion::End,
                    Command::DocStart => Motion::DocStart, Command::DocEnd => Motion::DocEnd, Command::PageUp => Motion::PageUp(rows), _ => Motion::PageDown(rows) };
                let extend = self.mark;
                self.tab().ed.move_all(m, extend);
            }
        }
    }

    pub fn find_step(&mut self, forward: bool) {
        let needle = self.find.clone();
        if needle.is_empty() { return; }
        let fold = self.bar.as_ref().is_none_or(|b| b.fold);
        let ed = &mut self.tab().ed;
        let s = ed.primary_sel();
        let hit = if forward { ed.buf.find(&needle, s.end(), fold).or_else(|| ed.buf.find(&needle, 0, fold)) }
                  else { ed.buf.rfind(&needle, s.start(), fold).or_else(|| ed.buf.rfind(&needle, ed.buf.len(), fold)) };
        match hit {
            Some(at) => { ed.set_selection(at, at + needle.len()); }
            None => self.status = String::from("Not found"),
        }
        self.count_matches();
    }

    /// Updates the find bar's "n of m".
    fn count_matches(&mut self) {
        let needle = self.find.clone();
        let Some(fold) = self.bar.as_ref().map(|b| b.fold) else { return };
        let ed = &self.tab().ed;
        let count = if needle.is_empty() || ed.buf.len() > COUNT_LIMIT { None } else {
            let at = ed.primary_sel().start();
            let (mut n, mut cur, mut from) = (0usize, 0usize, 0usize);
            while let Some(h) = ed.buf.find(&needle, from, fold) {
                n += 1;
                if h == at { cur = n; }
                from = h + needle.len().max(1);
                if n > 99_999 { break; }
            }
            Some((cur, n))
        };
        if let Some(b) = self.bar.as_mut() { b.count = count; }
    }

    fn replace_one(&mut self) {
        let Some(b) = self.bar.as_ref() else { return };
        let (f, w, fold) = (b.find.as_bytes().to_vec(), b.with.as_bytes().to_vec(), b.fold);
        let ed = &mut self.tab().ed;
        let s = ed.primary_sel();
        let sel = ed.selected(&s);
        let same = if fold { sel.eq_ignore_ascii_case(&f) } else { sel == f };
        if !f.is_empty() && same { ed.edit(|_, s| (s.start()..s.end(), w.clone(), After::End)); }
        self.find_step(true);
    }

    fn replace_all(&mut self) {
        let Some(b) = self.bar.as_ref() else { return };
        let (f, w, fold) = (b.find.as_bytes().to_vec(), b.with.as_bytes().to_vec(), b.fold);
        if f.is_empty() { return; }
        let ed = &mut self.tab().ed;
        ed.set_selection(0, 0);
        let mut v = Vec::new();
        let mut at = 0;
        while let Some(h) = ed.buf.find(&f, at, fold) { v.push(Sel { anchor: h, head: h + f.len(), col: None }); at = h + f.len().max(1); }
        let n = v.len();
        if n > 0 { ed.sels = v; ed.primary = 0; ed.edit(|_, s| (s.start()..s.end(), w.clone(), After::End)); ed.collapse(); }
        self.status = format!("Replaced {n}");
        self.count_matches();
    }

    fn goto_line(&mut self, n: usize) {
        let ed = &mut self.tab().ed;
        match ed.buf.offset_of_line(n.saturating_sub(1)) {
            Some(at) => ed.set_cursor(at),
            None => {
                // The index isn't done: finish it now (a big file takes a moment).
                while !ed.buf.index_step(256) {}
                let at = ed.buf.offset_of_line(n.saturating_sub(1)).unwrap_or(ed.buf.len());
                ed.set_cursor(at);
            }
        }
    }

    fn close_bar(&mut self) { self.bar = None; if self.focus == Focus::Bar { self.focus = Focus::Editor; } }

    // ---- Keys ----

    pub fn key(&mut self, key: KeyIn, h: &mut dyn Host) {
        let p = key.press();
        self.follow = true;
        if self.menu.is_some() {
            if p.k == K::Named(Named::Esc) { self.menu = None; return; }
            self.menu_key(p, h);
            return;
        }
        if self.dialog.is_some() {
            match p.k {
                K::Named(Named::Enter) => self.answer(0, h),
                K::Named(Named::Esc) => self.answer(2, h),
                // sex_app::doc::unsaved_key: Enter or S saves, Esc or C cancels, D discards.
                K::Char('s') | K::Char('S') => self.answer(0, h),
                K::Char('d') | K::Char('D') => self.answer(1, h),
                K::Char('c') | K::Char('C') if !p.ctrl => self.answer(2, h),
                _ => {}
            }
            return;
        }
        if !matches!(self.overlay, Overlay::None) { self.overlay_key(p, h); return; }
        if self.focus == Focus::Bar && self.bar.is_some() && self.bar_key(key, h) { return; }
        if self.focus == Focus::Tree && !p.ctrl && !p.alt {
            let fs = &mut HostFs(h);
            match p.k {
                K::Named(Named::Up) => self.tree.up(),
                K::Named(Named::Down) => self.tree.down(),
                K::Named(Named::Enter) | K::Named(Named::Right) | K::Named(Named::Left) => {
                    if let Some(path) = self.tree.activate(fs) { let full = project::join(&self.root, &path); self.open(&full, h); }
                }
                K::Named(Named::Esc) => self.focus = Focus::Editor,
                _ => {}
            }
            return;
        }
        if self.keymap == Keymap::Vim {
            let vk = match p.k {
                K::Char(c) if !p.ctrl => Some(VKey::Char(c)),
                K::Char(c) if p.ctrl && !p.shift && matches!(c, 'r' | 'd' | 'u' | 'v' | 'w') => Some(VKey::Ctrl(c)),
                K::Named(Named::Esc) => Some(VKey::Esc), K::Named(Named::Enter) => Some(VKey::Enter), K::Named(Named::Backspace) if !p.ctrl => Some(VKey::Backspace),
                K::Named(Named::Delete) => Some(VKey::Delete), K::Named(Named::Tab) => Some(VKey::Tab),
                K::Named(Named::Left) if !p.ctrl => Some(VKey::Left), K::Named(Named::Right) if !p.ctrl => Some(VKey::Right),
                K::Named(Named::Up) if !p.ctrl => Some(VKey::Up), K::Named(Named::Down) if !p.ctrl => Some(VKey::Down),
                _ => None,
            };
            if let Some(vk) = vk {
                self.vim.half_page = self.rows() / 2;
                self.tab();
                let i = self.tabs.active;
                let act = self.vim.key(&mut self.tabs.list[i].ed, vk);
                h.log(&format!("[quil.code.vim] mode={} len={}", self.vim.label(), self.tab().ed.buf.len()));
                match act {
                    vim::Action::None => {}
                    vim::Action::Save => { self.save(false, h); }
                    vim::Action::SaveQuit => { if self.save(false, h) { self.quit(h); } }
                    vim::Action::Quit | vim::Action::ForceQuit => { for t in &mut self.tabs.list { if matches!(act, vim::Action::ForceQuit) { t.ed.mark_saved(); } } self.quit(h); }
                    vim::Action::Message(m) => self.status = m,
                }
                return;
            }
        }
        match self.keys.lookup(self.keymap, p) {
            Lookup::Run(c) => { self.run(c, h); return; }
            Lookup::Pending => { self.status = String::from(self.keys.pending().unwrap_or("")); return; }
            Lookup::Unbound => {}
        }
        if p.k == K::Named(Named::Esc) && self.bar.is_some() { self.close_bar(); return; }
        let rows = self.rows();
        let mark = self.mark;
        let word = key.ctrl || key.alt;
        let ed = &mut self.tab().ed;
        let extend = p.shift || mark;
        match p.k {
            K::Char(c) if !p.ctrl && !p.alt => { let mut b = [0u8; 4]; ed.type_text(c.encode_utf8(&mut b).as_bytes()); }
            K::Named(Named::Enter) => ed.type_text(b"\n"),
            K::Named(Named::Backspace) => { if key.sup { ed.delete_to_line_start(); } else if word { ed.delete_word_back(); } else { ed.backspace(); } }
            K::Named(Named::Delete) => { if word { ed.delete_word_forward(); } else { ed.delete_forward(); } }
            K::Named(Named::Tab) => if p.shift { ed.outdent_lines() } else { ed.tab() },
            K::Named(Named::Esc) => { ed.collapse(); self.mark = false; }
            K::Named(n) => {
                let m = match (n, key.sup && !key.ctrl, word) {
                    (Named::Left, true, false) => Motion::LineStart,
                    (Named::Right, true, false) => Motion::End,
                    (Named::Up, true, _) => Motion::DocStart,
                    (Named::Down, true, _) => Motion::DocEnd,
                    (Named::Left, _, true) => Motion::WordLeft,
                    (Named::Right, _, true) => Motion::WordRight,
                    (Named::Left, false, false) => Motion::Left,
                    (Named::Right, false, false) => Motion::Right,
                    (Named::Up, false, _) => Motion::Up,
                    (Named::Down, false, _) => Motion::Down,
                    (Named::Home, _, true) => Motion::DocStart,
                    (Named::End, _, true) => Motion::DocEnd,
                    (Named::Home, _, _) => Motion::Home,
                    (Named::End, _, _) => Motion::End,
                    (Named::PageUp, _, _) => Motion::PageUp(rows),
                    (Named::PageDown, _, _) => Motion::PageDown(rows),
                    _ => return,
                };
                ed.move_all(m, extend);
            }
            _ => {}
        }
    }

    /// Keys while the find bar has focus; false passes the key on to the editor.
    fn bar_key(&mut self, key: KeyIn, h: &mut dyn Host) -> bool {
        let p = key.press();
        let Some(bar) = self.bar.as_mut() else { return false };
        let two = bar.mode == BarMode::Replace;
        match p.k {
            K::Named(Named::Esc) => { self.close_bar(); return true; }
            K::Named(Named::Tab) if two => { bar.field ^= 1; return true; }
            K::Named(Named::Enter) => {
                match bar.mode {
                    BarMode::Goto => { let n = bar.find.parse().unwrap_or(1); self.close_bar(); self.goto_line(n); }
                    BarMode::Replace if bar.field == 1 => { if p.ctrl { self.replace_all(); } else { self.replace_one(); } }
                    _ => self.find_step(!p.shift),
                }
                return true;
            }
            K::Named(Named::Up) if bar.mode != BarMode::Goto => { self.find_step(false); return true; }
            K::Named(Named::Down) if bar.mode != BarMode::Goto => { self.find_step(true); return true; }
            _ => {}
        }
        let field = if bar.mode == BarMode::Replace && bar.field == 1 { &mut bar.with } else { &mut bar.find };
        let mut changed = false;
        match p.k {
            K::Char(c) if !p.ctrl && !p.alt => {
                if bar.mode == BarMode::Goto && !c.is_ascii_digit() { return true; }
                field.push(c); changed = true;
            }
            K::Named(Named::Backspace) => {
                if p.ctrl { while field.pop().is_some_and(|c| c != ' ') {} } else { field.pop(); }
                changed = true;
            }
            K::Char('v') | K::Char('V') if p.ctrl && !p.shift => {
                if let Some(s) = h.paste() { field.push_str(s.lines().next().unwrap_or("")); changed = true; }
            }
            K::Char('a') | K::Char('A') if p.ctrl && !p.shift => { field.clear(); changed = true; }
            _ => {
                // Other chords (Ctrl+S, Ctrl+F, F3...) run as usual.
                return false;
            }
        }
        if changed && (bar.mode != BarMode::Replace || bar.field == 0) && bar.mode != BarMode::Goto {
            self.find = bar.find.as_bytes().to_vec();
            // Search as you type, from the selection's start.
            let s = self.tab().ed.primary_sel().start();
            self.tab().ed.set_cursor(s);
            self.find_step(true);
        }
        true
    }

    fn overlay_key(&mut self, p: Press, h: &mut dyn Host) {
        if p.k == K::Named(Named::Esc) { self.overlay = Overlay::None; return; }
        let typed = match p.k { K::Char(c) if !p.ctrl && !p.alt => Some(c), _ => None };
        let bs = p.k == K::Named(Named::Backspace);
        let enter = p.k == K::Named(Named::Enter);
        let updown = match p.k { K::Named(Named::Up) => -1, K::Named(Named::Down) => 1, K::Named(Named::PageUp) => -8, K::Named(Named::PageDown) => 8, _ => 0 };
        let pasted = if p.ctrl && matches!(p.k, K::Char('v') | K::Char('V')) { h.paste().map(|s| String::from(s.lines().next().unwrap_or(""))) } else { None };
        let edit = |s: &mut String| { if let Some(c) = typed { s.push(c) } else if bs { s.pop(); } else if let Some(v) = &pasted { s.push_str(v); } };
        let mut take = Overlay::None;
        core::mem::swap(&mut take, &mut self.overlay);
        let mut keep = true;
        match &mut take {
            Overlay::Palette { query, sel } => {
                edit(query);
                let ranked = palette_rank(query);
                if typed.is_some() || bs { *sel = 0; }
                *sel = (*sel as isize + updown).clamp(0, ranked.len().saturating_sub(1) as isize) as usize;
                if enter {
                    keep = false;
                    if let Some(c) = ranked.get(*sel).copied() { h.log(&format!("[quil.code.palette] run={}", c.name())); self.run(c, h); }
                }
            }
            Overlay::QuickOpen { query, sel, files } => {
                edit(query);
                let ranked = fuzzy::rank(query, files, 200);
                if typed.is_some() || bs { *sel = 0; }
                *sel = (*sel as isize + updown).clamp(0, ranked.len().saturating_sub(1) as isize) as usize;
                if enter {
                    keep = false;
                    if let Some((i, _)) = ranked.get(*sel) { let f = files[*i].clone(); let path = project::join(&self.root, &f); self.open(&path, h); self.tree.reveal(&mut HostFs(h), &f); }
                }
            }
            Overlay::Search { query, with, field, hits, sel, note } => {
                if p.k == K::Named(Named::Tab) { *field ^= 1; }
                edit(if *field == 0 { query } else { with });
                if !hits.is_empty() { *sel = (*sel as isize + updown).clamp(0, hits.len() as isize - 1) as usize; }
                let q = Query { needle: query.as_bytes().to_vec(), fold_case: true, whole_word: false };
                if p.ctrl && p.k == K::Char('a') && !q.needle.is_empty() {
                    let root = self.root.clone();
                    let (f, n) = project::replace_all(&mut HostFs(h), &root, &q, with.as_bytes());
                    *note = format!("Replaced {n} in {f} files");
                    h.log(&format!("[quil.code.replace.project] files={} count={}", f, n));
                    hits.clear();
                } else if enter && (hits.is_empty() || typed.is_some()) || (enter && *field == 0 && *sel == 0 && note.is_empty()) {
                    self.search_now(query, hits, sel, note, h);
                } else if enter {
                    if let Some(hit) = hits.get(*sel).cloned() {
                        keep = false;
                        self.open_hit(&hit, q.needle.len(), h);
                    }
                }
            }
            Overlay::List { query, sel, items, .. } => {
                edit(query);
                let ranked = list_rank(query, items);
                if typed.is_some() || bs { *sel = 0; }
                *sel = (*sel as isize + updown).clamp(0, ranked.len().saturating_sub(1) as isize) as usize;
                if enter {
                    keep = false;
                    if let Some((_, it)) = ranked.get(*sel) { let go = it.go.clone(); self.list_go(go, h); }
                }
            }
            Overlay::None => keep = false,
        }
        if keep && matches!(self.overlay, Overlay::None) { self.overlay = take; }
    }

    fn search_now(&mut self, query: &str, hits: &mut Vec<project::Hit>, sel: &mut usize, note: &mut String, h: &mut dyn Host) {
        let q = Query { needle: query.as_bytes().to_vec(), fold_case: true, whole_word: false };
        let root = self.root.clone();
        let t = h.ticks();
        let (found, read) = project::search(&mut HostFs(h), &root, &q, 2000);
        let ms = h.ticks().saturating_sub(t);
        *note = format!("{} matches in {} files, {} ms", found.len(), read, ms);
        h.log(&format!("[quil.code.search] matches={} files={} ms={}", found.len(), read, ms));
        *hits = found;
        *sel = 0;
    }

    /// Symbols, the declaration under the cursor, word completion and bracket checks,
    /// from `quil_core::lsp` over the open document (no language server needed).
    fn code_list(&mut self, c: Command, h: &mut dyn Host) {
        let t = self.tab();
        let lang = match t.lang { Lang::Rust => "rust", Lang::Python => "python", Lang::Js => "javascript", _ => "" };
        let bytes = t.ed.text();
        if bytes.len() > 4 << 20 { self.status = String::from("This file is too big for the symbol list"); return; }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let cursor = t.ed.cursor().min(text.len());
        let at = |line: u32, ch: u32| lsp::offset_at_position(&text, line as u64, ch as u64).unwrap_or(0);
        let (title, items): (&'static str, Vec<ListItem>) = match c {
            Command::GotoDefinition => {
                match lsp::definition(&text, lang, cursor) {
                    Some(s) => { let to = at(s.line, s.character); self.list_go(Go::At(to), h); h.log(&format!("[quil.code.definition] name={} line={}", s.name, s.line + 1)); }
                    None => self.status = String::from(if lang.is_empty() { "Go to Definition knows Rust, Python and JavaScript" } else { "No single declaration of that name in this file" }),
                }
                return;
            }
            Command::GotoSymbol => {
                if lang.is_empty() { self.status = String::from("Symbols are listed for Rust, Python and JavaScript"); return; }
                let items = lsp::symbols(&text, lang).into_iter().map(|s| ListItem {
                    detail: format!("line {}", s.line + 1), icon: "list", go: Go::At(at(s.line, s.character)),
                    label: format!("{}{}", match s.kind { 12 => "fn ", 23 => "struct ", 10 => "enum ", 11 => "trait ", 5 => "class ", 2 => "mod ", _ => "" }, s.name),
                }).collect();
                ("Go to symbol", items)
            }
            Command::Complete => {
                let (start, mut words) = lsp::complete(&text, lang, cursor);
                // Words already in the document, as Kate's word completion offers.
                let prefix = &text[start..cursor];
                if !prefix.is_empty() {
                    for w in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                        if words.len() >= 12 { break; }
                        if w.len() > prefix.len() && w.starts_with(prefix) && !words.iter().any(|x| x == w) { words.push(String::from(w)); }
                    }
                }
                if words.is_empty() { self.status = String::from("No completions here"); return; }
                let items = words.into_iter().map(|w| ListItem { detail: String::new(), icon: "edit", go: Go::Insert { start, text: w.clone() }, label: w }).collect();
                ("Complete word", items)
            }
            _ => {
                let items: Vec<ListItem> = lsp::diagnose(&text, lang).into_iter().map(|d| ListItem {
                    detail: format!("line {}", d.line + 1), icon: "warning", go: Go::At(at(d.line, d.character)), label: d.message,
                }).collect();
                if items.is_empty() { self.status = String::from("Brackets match; no trailing spaces"); return; }
                ("Bracket and spacing problems", items)
            }
        };
        h.log(&format!("[quil.code.list] title={title} items={}", items.len()));
        self.overlay = Overlay::List { title, query: String::new(), sel: 0, items };
    }

    /// Files whose contents differ from the Git index in the open folder.
    fn git_changes(&mut self, h: &mut dyn Host) {
        let root = self.root.clone();
        let mut fs = HostFs(h);
        let Some(index) = quil_core::project::Fs::read(&mut fs, &project::join(&root, b".git/index")) else {
            self.status = String::from("The open folder is not a Git repository");
            return;
        };
        let branch = quil_core::project::Fs::read(&mut fs, &project::join(&root, b".git/HEAD")).and_then(|b| git::head_label(&b)).unwrap_or_default();
        let tracked = match git::parse_index(&index) { Ok(t) => t, Err(e) => { self.status = format!("Git index not understood ({e:?})"); return; } };
        let mut items = Vec::new();
        for t in tracked.iter().filter(|t| t.stage == 0).take(5000) {
            let path = project::join(&root, &t.path);
            let state = match fs.0.stat(&path) {
                Err(_) => Some("Deleted"),
                Ok(st) if st.size != t.size as u64 => Some("Modified"),
                Ok(st) if st.size > git::MAX_FILE => None,
                Ok(_) => match quil_core::project::Fs::read(&mut fs, &path) { Some(b) if git::blob_id(&b) != t.id => Some("Modified"), _ => None },
            };
            if let Some(state) = state {
                items.push(ListItem { label: lossy(&t.path), detail: String::from(state), icon: sex_icons::file_for(&t.path, false), go: if state == "Deleted" { Go::At(usize::MAX) } else { Go::Open(path) } });
            }
        }
        for t in tracked.iter().filter(|t| t.stage != 0) {
            if !items.iter().any(|i| i.label.as_bytes() == t.path.as_slice()) {
                items.push(ListItem { label: lossy(&t.path), detail: String::from("Conflict"), icon: "warning", go: Go::Open(project::join(&root, &t.path)) });
            }
        }
        h.log(&format!("[quil.git.changes] branch={branch} files={}", items.len()));
        if items.is_empty() { self.status = format!("No changes{}", if branch.is_empty() { String::new() } else { format!(" on {branch}") }); return; }
        self.overlay = Overlay::List { title: if branch.is_empty() { "Changed files" } else { "Changed files on this branch" }, query: String::new(), sel: 0, items };
    }

    fn list_go(&mut self, go: Go, h: &mut dyn Host) {
        match go {
            Go::At(usize::MAX) => self.status = String::from("That file was deleted"),
            Go::At(at) => { self.tab().ed.set_cursor(at); self.focus = Focus::Editor; }
            Go::Open(path) => self.open(&path, h),
            Go::Insert { start, text } => {
                let ed = &mut self.tab().ed;
                let cursor = ed.cursor();
                if start <= cursor { ed.set_selection(start, cursor); ed.type_text(text.as_bytes()); }
                self.focus = Focus::Editor;
            }
        }
    }

    fn open_hit(&mut self, hit: &project::Hit, len: usize, h: &mut dyn Host) {
        let path = project::join(&self.root, &hit.path);
        self.open(&path, h);
        self.tab().ed.set_selection(hit.offset, hit.offset + len);
    }

    fn menu_key(&mut self, p: Press, h: &mut dyn Host) {
        let Some(m) = self.menu.as_mut() else { return };
        let n = m.rows.len();
        let usable = |r: &MenuRow| r.cmd.is_some();
        let step = |from: Option<usize>, d: isize| -> Option<usize> {
            let mut i = from.map_or(if d > 0 { -1 } else { n as isize }, |i| i as isize);
            for _ in 0..n { i = (i + d).rem_euclid(n as isize); if usable(&m.rows[i as usize]) { return Some(i as usize); } }
            None
        };
        match p.k {
            K::Named(Named::Down) => m.hover = step(m.hover, 1),
            K::Named(Named::Up) => m.hover = step(m.hover, -1),
            K::Named(Named::Enter) => {
                if let Some(c) = m.hover.and_then(|i| m.rows[i].cmd) { self.menu = None; self.run(c, h); }
            }
            _ => {}
        }
    }

    // ---- Menus ----

    fn shortcut(&self, c: Command) -> String { Keys::binding(self.keymap, c).map(keymap::describe).unwrap_or_default() }

    fn row(&self, label: &str, icon: &'static str, c: Command) -> MenuRow { MenuRow { label: String::from(label), keys: self.shortcut(c), icon, checked: false, cmd: Some(c) } }

    /// The ☰ menu.
    pub fn main_menu(&self) -> Vec<MenuRow> {
        let sep = || MenuRow { label: String::new(), keys: String::new(), icon: "", checked: false, cmd: None };
        let mut sidebar = self.row("Show Sidebar", "", Command::ToggleTree); sidebar.checked = self.show_tree;
        let mut numbers = self.row("Line Numbers", "", Command::ToggleNumbers); numbers.checked = self.numbers;
        vec![
            self.row("New", "plus", Command::NewTab), self.row("Open…", "folder-open", Command::Open), self.row("Open Folder…", "folder", Command::OpenFolder),
            self.row("Save", "save", Command::Save), self.row("Save As…", "", Command::SaveAs), self.row("Close", "close", Command::CloseTab), sep(),
            self.row("Undo", "undo", Command::Undo), self.row("Redo", "redo", Command::Redo), sep(),
            self.row("Find…", "search", Command::Find), self.row("Replace…", "edit", Command::Replace), self.row("Find in Folder…", "", Command::ProjectSearch),
            self.row("Go to Line…", "", Command::GotoLine), self.row("Go to File…", "file-text", Command::QuickOpen),
            self.row("Go to Symbol…", "list", Command::GotoSymbol), self.row("Go to Definition", "", Command::GotoDefinition),
            self.row("Changed Files (Git)…", "", Command::GitChanges), sep(),
            sidebar, numbers, self.row("Zoom In", "plus", Command::ZoomIn), self.row("Zoom Out", "minus", Command::ZoomOut), sep(),
            self.row("Command Palette…", "command", Command::Palette), self.row("Quit", "power", Command::Quit),
        ]
    }

    pub fn edit_menu(&self) -> Vec<MenuRow> {
        let sep = || MenuRow { label: String::new(), keys: String::new(), icon: "", checked: false, cmd: None };
        vec![
            self.row("Cut", "cut", Command::Cut), self.row("Copy", "copy", Command::Copy), self.row("Paste", "paste", Command::Paste), sep(),
            self.row("Select All", "", Command::SelectAll), sep(),
            self.row("Complete Word", "", Command::Complete), self.row("Toggle Comment", "", Command::ToggleComment), self.row("Duplicate Line", "", Command::DuplicateLine), self.row("Find Selection", "search", Command::Find),
        ]
    }

    pub fn tab_menu(&self) -> Vec<MenuRow> {
        vec![self.row("Close Tab", "close", Command::CloseTab), self.row("Close Other Tabs", "", Command::CloseOthers), self.row("New Tab", "plus", Command::NewTab)]
    }

    pub fn keys_menu(&self) -> Vec<MenuRow> {
        let mk = |label: &str, c: Command, k: Keymap| MenuRow { label: String::from(label), keys: String::new(), icon: "", checked: self.keymap == k, cmd: Some(c) };
        vec![mk("KDE / Kate", Command::KeymapKde, Keymap::Kde), mk("VS Code", Command::KeymapVsCode, Keymap::VsCode), mk("Vim", Command::KeymapVim, Keymap::Vim), mk("Emacs", Command::KeymapEmacs, Keymap::Emacs)]
    }

    /// Opens `rows` as a menu with its corner at (x, y), kept inside the window.
    pub fn open_menu(&mut self, rows: Vec<MenuRow>, x: i32, y: i32, above: bool) {
        if self.native_menus {
            // The system shows it, above every window and never clipped; above the
            // status bar it opens upward by itself.
            self.native_wanted = Some(Menu { at: Rect::new(x, y, 0, 0), rows, hover: None, main: false });
            self.menu = None;
            return;
        }
        let ink = self.ink.as_ref().unwrap();
        let items: Vec<sex_theme::noir_chrome::MenuItem> = rows.iter().map(draw::menu_item).collect();
        let (mw, mh) = sex_theme::noir_chrome::menu_size(ink, &items);
        let x = x.min(self.lay.w - mw - 6).max(6);
        let y = if above { y - mh } else { y }.min(self.lay.h - mh - 6).max(6);
        self.menu = Some(Menu { at: Rect::new(x, y, mw, mh), rows, hover: None, main: false });
    }

    /// The editor's menu (Cut, Copy, Paste...) at the text cursor: the Menu key and
    /// Shift+F10, as a right click there would open it.
    pub fn edit_menu_at_cursor(&mut self) {
        if self.focus != Focus::Editor || self.dialog.is_some() { return; }
        let (x, y) = self.caret_at.unwrap_or((self.lay.text.x + 8, self.lay.text.y + 20));
        let rows = self.edit_menu();
        self.open_menu(rows, x, y, false);
    }

    /// The menu waiting to be shown by the system, if one was opened since the last call.
    pub fn take_native_menu(&mut self) -> Option<Menu> {
        let m = self.native_wanted.take()?;
        self.native_open = Some(m.rows.clone());
        Some(m)
    }

    /// Row `i` of the menu the system shows was chosen.
    pub fn native_chosen(&mut self, i: usize, h: &mut dyn Host) {
        if let Some(c) = self.native_open.take().and_then(|rows| rows.get(i).and_then(|r| r.cmd)) { self.run(c, h); }
    }

    /// The system's menu went away unchosen.
    pub fn native_dismissed(&mut self) { self.native_open = None; }

    /// The system would not show the menu: the window draws it after all.
    pub fn native_refused(&mut self, x: i32, y: i32) {
        let Some(rows) = self.native_open.take() else { return };
        let was = self.native_menus;
        self.native_menus = false;
        self.open_menu(rows, x, y, false);
        self.native_menus = was;
    }

    // ---- Autosave ----

    /// Saves every named, changed tab that has rested `AUTOSAVE_IDLE_MS` since its last
    /// edit, or has had unsaved edits for `AUTOSAVE_MAX_MS` while typing on. Call it often
    /// (Quil's loop wakes every 100 ms). Untitled tabs and big lazily read files wait for
    /// Ctrl+S. True when something was saved (redraw the title).
    pub fn autosave(&mut self, h: &mut dyn Host) -> bool {
        if !h.autosave() { return false; }
        let now = h.ticks();
        let mut saved = false;
        for i in 0..self.tabs.list.len() {
            let t = &mut self.tabs.list[i];
            if t.path.is_empty() || !t.ed.modified() || t.ed.buf.len() as u64 > IN_MEMORY { t.edited = None; continue; }
            let v = t.ed.version();
            let (seen, at, first) = match t.edited { Some((seen, at, first)) if seen == v => (seen, at, first), Some((_, _, first)) => (v, now, first), None => (v, now, now) };
            t.edited = Some((seen, at, first));
            if now.saturating_sub(at) < AUTOSAVE_IDLE_MS && now.saturating_sub(first) < AUTOSAVE_MAX_MS { continue; }
            let text = t.ed.text();
            let path = t.path.clone();
            match h.save_document(&path, &text, true) {
                Some(Ok(())) => {
                    let t = &mut self.tabs.list[i];
                    t.ed.mark_saved();
                    t.edited = None;
                    h.log(&format!("[quil.code.autosaved] path={} bytes={} hash={:016x}", lossy(&path), text.len(), fnv(&text)));
                    saved = true;
                }
                Some(Err(e)) => {
                    // Try again after the next rest rather than every frame.
                    self.tabs.list[i].edited = Some((v, now, now));
                    h.log(&format!("[quil.code.autosave.failed] status={}", e));
                    self.status = format!("Could not save {}: {}", lossy(self.tabs.list[i].name()), h.message(e));
                }
                None => { self.tabs.list[i].edited = None; return saved; }
            }
        }
        saved
    }

    // ---- Idle ----

    /// Idle work: count more of a big file's lines. True when there was some.
    pub fn idle(&mut self) -> bool {
        let t = self.tab();
        if t.ed.buf.indexed() { return false; }
        t.ed.buf.index_step(8);
        true
    }

    /// Text dropped on the window, or a file path.
    pub fn dropped_file(&mut self, path: &[u8], h: &mut dyn Host) {
        match h.stat(path) { Ok(st) if st.dir => self.set_root(path, h), _ => self.open(path, h) }
    }
}

pub fn keys_name(k: Keymap) -> &'static str { match k { Keymap::Kde => "KDE Keys", Keymap::VsCode => "VS Code Keys", Keymap::Vim => "Vim", Keymap::Emacs => "Emacs Keys" } }

/// Palette commands matching `query`, best first (movement commands left out).
pub fn palette_rank(query: &str) -> Vec<Command> {
    let shown: Vec<Command> = Command::ALL.iter().copied().filter(|c| !c.name().starts_with("Cursor:")).collect();
    let names: Vec<&str> = shown.iter().map(|c| c.name()).collect();
    fuzzy::rank(query, &names, 200).into_iter().map(|(i, _)| shown[i]).collect()
}

pub fn lossy(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }

pub(crate) fn display_cols(line: &[u8]) -> usize {
    let mut dc = 0;
    for &b in line { if b & 0xC0 == 0x80 { continue; } dc += if b == b'\t' { 4 - dc % 4 } else { 1 }; }
    dc
}

pub(crate) fn in_sels(sels: &[(usize, usize)], off: usize) -> bool {
    let i = sels.partition_point(|s| s.0 <= off);
    i > 0 && off < sels[i - 1].1
}
