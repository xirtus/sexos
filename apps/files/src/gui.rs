// SPDX-License-Identifier: GPL-3.0-only
//! Loom's window as a desktop file manager: mouse first, with Dolphin's keys.
//!
//! Click selects (Ctrl+click adds, Shift+click a range), a double click opens, a right
//! click opens the item's (or the folder's) menu, the wheel scrolls, and dragging carries
//! the selection to another program or onto a folder. The sidebar, path bar, back and
//! forward, Icons / Details / Columns and the preview panel are all clickable.
//!
//! Keys added to Files' own (Dolphin's defaults): Alt+Left / Alt+Right back and
//! forward, Alt+Up parent, Alt+Home home, Ctrl+L location, Ctrl+Shift+N and F10 new
//! folder, Ctrl+A select all, Shift+arrows extend the selection, Alt+. hidden files,
//! F9 sidebar, Alt+Return properties, Page Up / Page Down, type-ahead to jump to a name.
//! Text fields edit like KDE's: caret, Shift selection, Ctrl+arrows by word,
//! Ctrl+Backspace / Ctrl+Delete a word, Ctrl+A all.
//!
//! Every action ends in the same `App` code the keys always used, so the records the
//! gates read stay the same.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_app::files::{self, Pick};
use sex_app::Window;
use sex_pdx::app_key::Key;
use sex_pdx::app_pointer::{Kind as P, Pointer, CONTROL as M_CTRL, SHIFT as M_SHIFT};

use crate::look::{self, Banner, Button, Canvas, Cmd, Field, Hit, Layout, Menu, MenuRow, Painter, Row, Scene, Sheet, Sort, Style, View};
use crate::{at, base, disk_root, join, parent, shown, App, Confirm, Input, Secret, BACKSPACE, ENTER, ESC, F2, F5, TRASH};

const DELETE: u8 = 0x53;
const LEFT: u8 = 0x4B;
const RIGHT: u8 = 0x4D;
const UP: u8 = 0x48;
const HOME_KEY: u8 = 0x47;
const PAGE_UP: u8 = 0x49;
const PAGE_DOWN: u8 = 0x51;
const F9: u8 = 0x43;
const F10: u8 = 0x44;
const F3: u8 = 0x3D;
const KEY_W: u8 = 0x11;
const KEY_A: u8 = 0x1E;
const KEY_DOT: u8 = 0x34;
const KEY_L: u8 = 0x26;
const KEY_N: u8 = 0x31;
/// Two clicks this close (ms) on the same thing are a double click.
const DOUBLE_MS: u64 = 500;
/// Where Files keeps how its window was last set up.
const LOOK_FILE: &[u8] = b"look";

/// Work on several selected items, one after another.
enum Op { Paste(Vec<u8>, bool), Trash(Vec<u8>), DeleteForever(Vec<u8>) }

struct PlaceRow { label: String, path: Vec<u8>, icon: &'static str, section: &'static str, eject: bool, trash: bool, network: bool }

struct MenuState { x: i32, y: i32, rows: Vec<(String, &'static str, Option<Cmd>, bool, bool)> }

/// A menu the system shows (Ruffle): its token, the command of each id (id - 1), and
/// the same menu for the window to show itself if the Shell refuses it.
struct SystemMenu { token: u32, cmds: Vec<Cmd>, fallback: MenuState }

pub struct Gui {
    painter: Painter,
    layout: Layout,
    pub view: View,
    sidebar: bool,
    preview: bool,
    pub hidden: bool,
    pub sort: (Sort, bool),
    pub(crate) back: Vec<Vec<u8>>,
    pub(crate) forward: Vec<Vec<u8>>,
    /// A back/forward step is under way: the move is not new history.
    pub(crate) stepping: bool,
    pub(crate) last_cwd: Vec<u8>,
    /// Selected names in the folder shown.
    pub(crate) sel: BTreeSet<Vec<u8>>,
    pub(crate) anchor: usize,
    pub(crate) scroll: i32,
    pub(crate) follow: bool,
    hover: Option<Hit>,
    menu: Option<MenuState>,
    ruffle: Option<SystemMenu>,
    press: Option<(i32, i32, Option<Hit>)>,
    last_click: (u64, Option<Hit>),
    /// The text field being typed into: its caret and the other end of its selection.
    caret: usize,
    mark: Option<usize>,
    field_live: bool,
    places: Vec<PlaceRow>,
    places_at: u64,
    columns: Vec<(Vec<u8>, Vec<(String, bool)>, Option<usize>)>,
    mtimes: BTreeMap<Vec<u8>, u64>,
    space: String,
    accent: u32,
    typed: (Vec<u8>, u64),
    queue: VecDeque<Op>,
    /// What Ctrl+C / Ctrl+X picked when it was more than one item.
    clip: Vec<(Vec<u8>, bool)>,
    /// Several items waiting for "Delete for good?".
    ask_delete: Option<Vec<Vec<u8>>>,
    drop_target: Option<usize>,
    /// The window was drawn as the GUI at least once (pixels shown).
    drawn: bool,
    /// Folder tabs: every tab's place; the active one's is live in `App` and refreshed on a switch.
    pub(crate) tabs: Vec<crate::tabs::Tab>,
    pub(crate) tab: usize,
    /// Tabs closed this run, newest last, for Ctrl+Shift+T.
    pub(crate) closed: Vec<crate::tabs::Tab>,
    /// Split view (F3): the other pane.
    pub(crate) pane: Option<crate::tabs::Pane>,
    /// Compress dialog: the format chosen (0 zip, 1 tar.gz, 2 tar.zst, 3 tar).
    pub(crate) pack_format: usize,
}

fn key(code: u8, shift: bool, control: bool) -> Key { Key::new(code, shift, control) }

/// The Menu key (Shift+F10 opens the context menu too).
const MENU_KEY: u8 = 0x5D;

/// The icon of a menu row's command (`sex_pdx::ruffle::icon`).
fn menu_icon(cmd: Cmd) -> u8 {
    use sex_app::menu::icon;
    match cmd {
        Cmd::Open => icon::FOLDER_OPEN,
        Cmd::Cut => icon::CUT,
        Cmd::Copy => icon::COPY,
        Cmd::Paste => icon::PASTE,
        Cmd::Rename | Cmd::BatchRename => icon::EDIT,
        Cmd::Trash | Cmd::EmptyTrash => icon::TRASH,
        Cmd::DeleteForever => icon::CLOSE,
        Cmd::NewFolder => icon::FOLDER,
        Cmd::Properties => icon::INFO,
        Cmd::Compress => icon::DOWNLOAD,
        Cmd::Extract => icon::UPLOAD,
        Cmd::Tags => icon::STAR,
        Cmd::Restore | Cmd::Undo => icon::UNDO,
        Cmd::Eject => icon::ARROW_UP,
        Cmd::ShowHidden => icon::EYE,
        Cmd::Reload => icon::REFRESH,
        Cmd::Find => icon::SEARCH,
        Cmd::Network => icon::GLOBE,
        Cmd::LockHome => icon::LOCK,
        Cmd::Disks => icon::SAVE,
        _ => icon::NONE,
    }
}

impl Gui {
    pub fn new() -> Self {
        Gui {
            painter: Painter::new(), layout: Layout::default(), view: View::Details, sidebar: true, preview: true, hidden: false,
            sort: (Sort::Name, true), back: Vec::new(), forward: Vec::new(), stepping: false, last_cwd: Vec::new(), sel: BTreeSet::new(),
            anchor: 0, scroll: 0, follow: true, hover: None, menu: None, ruffle: None, press: None, last_click: (0, None), caret: 0, mark: None,
            field_live: false, places: Vec::new(), places_at: 0, columns: Vec::new(), mtimes: BTreeMap::new(), space: String::new(),
            accent: look::ROSE, typed: (Vec::new(), 0), queue: VecDeque::new(), clip: Vec::new(), ask_delete: None, drop_target: None, drawn: false,
            tabs: Vec::new(), tab: 0, closed: Vec::new(), pane: None, pack_format: 0,
        }
    }
    /// How the window was set up last time (view, panels, sort).
    pub fn load_look(&mut self, window: &mut Window) {
        let mut b = [0u8; 8];
        if let Ok(n) = files::read(window, LOOK_FILE, &mut b) {
            if n >= 6 {
                self.view = match b[0] { 0 => View::Icons, 2 => View::Columns, _ => View::Details };
                self.sidebar = b[1] != 0;
                self.preview = b[2] != 0;
                self.hidden = b[3] != 0;
                self.sort = (match b[4] { 1 => Sort::Size, 2 => Sort::Kind, 3 => Sort::Modified, _ => Sort::Name }, b[5] != 0);
            }
        }
        let accent = sex_app::settings::appearance().map(|(_, a)| a as u32 & 0xFF_FFFF).unwrap_or(0);
        self.accent = if accent == 0 || accent == sex_theme::DEFAULT_ACCENT { look::ROSE } else { accent };
    }
    /// Items still waiting their turn (several pasted, trashed or deleted).
    pub fn queued(&self) -> bool { !self.queue.is_empty() }
    fn save_look(&self, window: &mut Window) {
        let v = match self.view { View::Icons => 0, View::Details => 1, View::Columns => 2 };
        let s = match self.sort.0 { Sort::Name => 0, Sort::Size => 1, Sort::Kind => 2, Sort::Modified => 3 };
        let _ = files::write(window, LOOK_FILE, &[v, self.sidebar as u8, self.preview as u8, self.hidden as u8, s, self.sort.1 as u8]);
    }
}

/// The listing as the person asked for it: hidden names left out, sorted.
pub fn arrange(app: &mut App) {
    let g = &app.gui;
    if !g.hidden && app.found.is_none() { app.entries.retain(|e| e.name.first() != Some(&b'.')); }
    let (sort, asc) = g.sort;
    if sort == Sort::Name && asc { return; }
    let kind = |e: &files::Entry| look::kind_label(sex_icons::file_for(&e.name, e.dir), e.dir);
    let mtimes = &g.mtimes;
    app.entries.sort_by(|a, b| {
        let by = match sort {
            Sort::Name => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
            Sort::Size => a.size.cmp(&b.size),
            Sort::Kind => kind(a).cmp(kind(b)),
            Sort::Modified => mtimes.get(&a.name).cmp(&mtimes.get(&b.name)),
        };
        b.dir.cmp(&a.dir).then(if asc { by } else { by.reverse() })
    });
}

impl App {
    fn virtual_view(&self) -> bool { self.loom.inside.is_some() || self.loom.image.is_some() || self.loom.places.active() }
    pub(crate) fn typing(&self) -> bool { self.input.is_some() || self.loom.prompt.is_some() }
    fn tool_open(&self) -> bool { !matches!(self.loom.mode, crate::loom::Mode::None) }
    pub(crate) fn picked_names(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = self.entries.iter().filter(|e| self.gui.sel.contains(&e.name)).map(|e| e.name.clone()).collect();
        if v.is_empty() { if let Some(e) = self.entries.get(self.cursor) { v.push(e.name.clone()); } }
        v
    }

    /// Brings the GUI's own state up to date after anything happened.
    pub(crate) fn gui_observe(&mut self, window: &mut Window) {
        if self.cwd != self.gui.last_cwd {
            let old = core::mem::replace(&mut self.gui.last_cwd, self.cwd.clone());
            if !self.gui.stepping && !old.is_empty() && !self.virtual_view() {
                self.gui.back.push(old);
                if self.gui.back.len() > 64 { self.gui.back.remove(0); }
                self.gui.forward.clear();
            }
            self.gui.stepping = false;
            self.gui.sel.clear();
            self.gui.scroll = 0;
            self.gui.mtimes.clear();
            self.gui.space = files::space(window, &at(&self.cwd)).ok().filter(|s| s.0 > 0)
                .map(|(total, free)| format!("{} free of {}", look::human(free), look::human(total))).unwrap_or_default();
            self.gui_columns(window);
            self.gui.places_at = 0;
        }
        // Selected names that are gone go; the cursor is always part of the selection.
        let names: BTreeSet<&[u8]> = self.entries.iter().map(|e| e.name.as_slice()).collect();
        self.gui.sel.retain(|n| names.contains(n.as_slice()));
        if let Some(e) = self.entries.get(self.cursor) {
            if !self.gui.sel.contains(&e.name) { self.gui.sel.clear(); self.gui.sel.insert(e.name.clone()); self.gui.anchor = self.cursor; }
        }
        let now = sex_pdx::get_ticks();
        if self.gui.places_at == 0 || now.saturating_sub(self.gui.places_at) > 3000 { self.gui.places_at = now.max(1); self.gui_places(window); }
        // The text field: caret at the end when it opens, a rename selects the name without its extension.
        let text_len = self.input.as_ref().map(|(_, t)| t.len()).or(self.loom.prompt.as_ref().map(|(_, t)| t.len()));
        match text_len {
            Some(n) if !self.gui.field_live => {
                self.gui.field_live = true;
                self.gui.caret = n;
                self.gui.mark = None;
                if let Some((Input::Rename(_), t)) = &self.input {
                    let stem = t.iter().rposition(|b| *b == b'.').filter(|i| *i > 0).unwrap_or(t.len());
                    self.gui.mark = Some(0);
                    self.gui.caret = stem;
                } else if let Some((Input::Location, _)) = &self.input {
                    self.gui.mark = Some(0);
                }
            }
            Some(n) => { self.gui.caret = self.gui.caret.min(n); if let Some(m) = self.gui.mark { self.gui.mark = Some(m.min(n)); } }
            None => self.gui.field_live = false,
        }
        // Thumbnails are made for the Icons view.
        let want = self.gui.view == View::Icons;
        if self.thumbs.on != want {
            // Ctrl+G turned the grid on or off: the view follows.
            self.gui.view = if self.thumbs.on { View::Icons } else if self.gui.view == View::Icons { View::Details } else { self.gui.view };
            self.gui.save_look(window);
        }
    }

    fn gui_places(&mut self, window: &mut Window) {
        let mut p = Vec::new();
        let root = self.root.clone();
        let under = |path: &[u8]| path.starts_with(&root) || root == b"/";
        for (label, path, icon) in [("Home", crate::HOME, "home"), ("Documents", b"/documents" as &[u8], "file-text"), ("Downloads", b"/downloads", "download"),
                                    ("Pictures", b"/pictures", "image"), ("Music", b"/music", "music"), ("Videos", b"/videos", "video")] {
            if under(path) && files::stat(window, &at(path)).map_or(false, |s| s.dir) {
                p.push(PlaceRow { label: label.into(), path: path.to_vec(), icon, section: "Favorites", eject: false, trash: false, network: false });
            }
        }
        let root_label = if root == b"/" { String::from("SexOS") } else { String::from(shown(base(&root))) };
        p.push(PlaceRow { label: root_label, path: root.clone(), icon: "folder", section: "Locations", eject: false, trash: false, network: false });
        if under(sex_pdx::fs::MEDIA) {
            if let Ok(list) = files::list(window, &at(sex_pdx::fs::MEDIA)) {
                for e in list.iter().filter(|e| e.dir) {
                    p.push(PlaceRow { label: shown(&e.name).into(), path: join(sex_pdx::fs::MEDIA, &e.name), icon: "plug", section: "Locations", eject: true, trash: false, network: false });
                }
            }
        }
        if self.portal { p.push(PlaceRow { label: "Network".into(), path: Vec::new(), icon: "globe", section: "Locations", eject: false, trash: false, network: true }); }
        p.push(PlaceRow { label: "Trash".into(), path: join(&disk_root(&self.cwd), TRASH), icon: "trash", section: "Locations", eject: false, trash: true, network: false });
        self.gui.places = p;
    }

    /// Columns view: the folders above this one, listed.
    fn gui_columns(&mut self, window: &mut Window) {
        self.gui.columns.clear();
        if self.gui.view != View::Columns || self.virtual_view() || self.found.is_some() { return; }
        let mut chain = Vec::new();
        let mut d = self.cwd.clone();
        while d != self.root && d.len() > 1 && d.starts_with(&self.root) {
            let up = parent(&d);
            chain.push((up.clone(), base(&d).to_vec()));
            d = up;
            if chain.len() >= 4 { break; }
        }
        chain.reverse();
        for (dir, child) in chain {
            let Ok(mut list) = files::list(window, &at(&dir)) else { continue };
            list.retain(|e| e.name != TRASH && (self.gui.hidden || e.name.first() != Some(&b'.')));
            list.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
            let chosen = list.iter().position(|e| e.name == child);
            let rows = list.iter().map(|e| (String::from(shown(&e.name)), e.dir)).collect();
            self.gui.columns.push((dir, rows, chosen));
        }
    }

    fn set_view(&mut self, window: &mut Window, v: View) {
        if self.gui.view == v { return; }
        self.gui.view = v;
        let on = v == View::Icons;
        if self.thumbs.on != on {
            self.thumbs.on = on;
            sex_pdx::serial_record!("[files.app.grid] on={} dir={}", on as u8, shown(&self.cwd));
            if on { self.thumbs.folder(&self.cwd, &self.entries); }
        }
        self.gui.scroll = 0;
        self.gui.follow = true;
        self.gui_columns(window);
        self.gui.save_look(window);
        sex_pdx::serial_record!("[files.app.view] view={:?}", v);
    }

    fn select_only(&mut self, i: usize) {
        self.cursor = i;
        self.gui.anchor = i;
        self.gui.sel.clear();
        if let Some(e) = self.entries.get(i) { self.gui.sel.insert(e.name.clone()); }
    }
    fn select_range(&mut self, to: usize) {
        let (a, b) = (self.gui.anchor.min(to), self.gui.anchor.max(to));
        self.gui.sel.clear();
        for e in self.entries.iter().skip(a).take(b + 1 - a) { self.gui.sel.insert(e.name.clone()); }
        self.cursor = to;
    }

    /// Goes to a folder from a click: leaves an archive, disk image or network place first.
    fn gui_go(&mut self, window: &mut Window, dir: Vec<u8>) {
        for _ in 0..16 {
            if !self.virtual_view() { break; }
            self.key(window, key(ESC, false, false));
        }
        self.search = None;
        self.go(window, dir);
    }
    fn back(&mut self, window: &mut Window) {
        if self.virtual_view() { self.key(window, key(BACKSPACE, false, false)); return; }
        let Some(d) = self.gui.back.pop() else { return };
        self.gui.forward.push(self.cwd.clone());
        self.gui.stepping = true;
        self.go(window, d);
    }
    fn forward(&mut self, window: &mut Window) {
        let Some(d) = self.gui.forward.pop() else { return };
        self.gui.back.push(self.cwd.clone());
        self.gui.stepping = true;
        self.go(window, d);
    }
    fn up(&mut self, window: &mut Window) {
        if self.found.is_some() { self.load(window); return; }
        self.key(window, key(BACKSPACE, false, false));
    }

    /// Runs a menu row, button or toolbar action.
    pub(crate) fn command(&mut self, window: &mut Window, cmd: Cmd) {
        let multi = self.gui.sel.len() > 1;
        match cmd {
            Cmd::Open => self.key(window, key(ENTER, false, false)),
            Cmd::OpenWith => self.key(window, key(crate::loom::KEY_O, true, true)),
            Cmd::Cut | Cmd::Copy => {
                let cut = cmd == Cmd::Cut;
                if multi {
                    let names = self.picked_names();
                    self.gui.clip = names.iter().map(|n| (join(&self.cwd, n), cut)).collect();
                    self.clip = self.gui.clip.first().cloned();
                    self.status = format!("{} {} items: Ctrl+V pastes them.", if cut { "Cut" } else { "Copied" }, names.len());
                } else {
                    self.gui.clip.clear();
                    self.key(window, key(if cut { crate::KEY_X } else { crate::KEY_C }, false, true));
                }
            }
            Cmd::Paste => {
                if self.gui.clip.len() > 1 {
                    let cut = self.gui.clip[0].1;
                    for (p, c) in self.gui.clip.clone() { self.gui.queue.push_back(Op::Paste(p, c)); }
                    if cut { self.gui.clip.clear(); }
                    self.pump(window);
                } else { self.key(window, key(crate::KEY_V, false, true)); }
            }
            Cmd::Rename => self.key(window, key(F2, false, false)),
            Cmd::Trash => {
                if multi {
                    for n in self.picked_names() { self.gui.queue.push_back(Op::Trash(join(&self.cwd, &n))); }
                    self.pump(window);
                } else { self.key(window, key(DELETE, false, false)); }
            }
            Cmd::DeleteForever => {
                if multi { self.gui.ask_delete = Some(self.picked_names().iter().map(|n| join(&self.cwd, n)).collect()); }
                else { self.key(window, key(DELETE, true, false)); }
            }
            Cmd::Confirm => {
                if let Some(paths) = self.gui.ask_delete.take() {
                    for p in paths { self.gui.queue.push_back(Op::DeleteForever(p)); }
                    self.pump(window);
                    return;
                }
                match self.confirm {
                    Some(Confirm::DeleteForever(_)) => self.key(window, key(DELETE, true, false)),
                    Some(Confirm::EmptyTrash(_)) => self.key(window, key(crate::KEY_E, false, true)),
                    None => {}
                }
            }
            Cmd::Keep => { self.gui.ask_delete = None; if self.confirm.take().is_some() { self.status = "Kept.".into(); } }
            Cmd::NewFolder => self.key(window, key(crate::KEY_N, false, true)),
            Cmd::Properties => self.key(window, key(crate::KEY_I, false, true)),
            Cmd::Compress => self.key(window, key(crate::loom::KEY_A, true, true)),
            Cmd::Extract => self.key(window, key(crate::loom::KEY_X, true, true)),
            Cmd::Tags => self.key(window, key(crate::KEY_G, true, true)),
            Cmd::Rate(n) => self.key(window, key(if n == 0 { 0x0B } else { 1 + n }, false, true)),
            Cmd::Restore => self.key(window, key(crate::KEY_R, false, true)),
            Cmd::EmptyTrash => {
                if base(&self.cwd) != TRASH { let t = join(&disk_root(&self.cwd), TRASH); self.gui_go(window, t); }
                self.key(window, key(crate::KEY_E, false, true));
            }
            Cmd::Eject => self.key(window, key(crate::KEY_E, false, true)),
            Cmd::ShowHidden => {
                self.gui.hidden = !self.gui.hidden;
                self.gui.save_look(window);
                self.load(window);
                self.gui_columns(window);
                self.status = if self.gui.hidden { "Showing hidden files.".into() } else { "Hidden files are hidden.".into() };
            }
            Cmd::SelectAll => {
                self.gui.sel = self.entries.iter().map(|e| e.name.clone()).collect();
                self.gui.anchor = 0;
            }
            Cmd::Disks => self.key(window, key(crate::KEY_D, false, true)),
            Cmd::Network => self.key(window, key(crate::loom::KEY_P, true, true)),
            Cmd::BatchRename => self.key(window, key(crate::KEY_R, true, true)),
            Cmd::Duplicates => self.key(window, key(crate::KEY_D, true, true)),
            Cmd::Usage => self.key(window, key(crate::loom::KEY_U, false, true)),
            Cmd::Compare => self.key(window, key(crate::KEY_C, true, true)),
            Cmd::Reload => { self.key(window, key(F5, false, false)); self.gui_columns(window); }
            Cmd::Undo => self.key(window, key(crate::KEY_Z, false, true)),
            Cmd::LockHome => self.key(window, key(crate::KEY_K, false, true)),
            Cmd::Find => self.key(window, key(crate::KEY_F, false, true)),
            Cmd::ViewAs(v) => self.set_view(window, v),
            Cmd::Allow => self.key(window, key(crate::KEY_Y, false, false)),
            Cmd::Deny => self.key(window, key(crate::KEY_N, false, false)),
            Cmd::PickHere => match self.question.as_ref().map(|q| q.mode) {
                Some(Pick::Open) => self.key(window, key(ENTER, false, false)),
                Some(_) => self.key(window, key(crate::KEY_S, false, true)),
                None => {}
            },
            Cmd::PickCancel | Cmd::Cancel | Cmd::Stop => self.key(window, key(ESC, false, false)),
            Cmd::Ok => self.key(window, key(ENTER, false, false)),
            Cmd::NewTab => self.tab_new(window, None, false),
            Cmd::CloseTab => { let t = self.gui.tab; self.tab_close(window, t); }
            Cmd::ReopenTab => self.tab_reopen(window),
            Cmd::Split => self.split_toggle(window),
            Cmd::OpenInTab => {
                if let Some(e) = self.entries.get(self.cursor).filter(|e| e.dir) { let d = join(&self.cwd, &e.name); self.tab_new(window, Some(d), true); }
            }
            Cmd::CompressAs => {
                let names = self.picked_names();
                if names.is_empty() || self.virtual_view() { return; }
                let stem = crate::archive::pack_stem(&self.entries, &names);
                let paths = names.iter().map(|n| join(&self.cwd, n)).collect();
                self.input = Some((Input::Compress(paths), stem));
            }
        }
    }

    /// Starts the next queued item when nothing else runs. True when something changed.
    pub(crate) fn pump(&mut self, window: &mut Window) -> bool {
        let mut did = false;
        while self.job.is_none() {
            let Some(op) = self.gui.queue.pop_front() else { break };
            did = true;
            match op {
                Op::Paste(p, cut) => {
                    if files::stat(window, &at(&p)).is_err() { continue; }
                    self.clip = Some((p, cut));
                    self.paste(window);
                }
                Op::Trash(p) => {
                    let name = base(&p).to_vec();
                    if parent(&p) != self.cwd { continue; }
                    self.select(&name);
                    if self.entries.get(self.cursor).map(|e| e.name == name) == Some(true) { self.trash(window); }
                }
                Op::DeleteForever(p) => {
                    if files::stat(window, &at(&p)).is_err() { continue; }
                    let name = base(&p).to_vec();
                    self.select(&name);
                    self.confirm = Some(Confirm::DeleteForever(p));
                    self.delete_forever(window);
                }
            }
        }
        did
    }

    /// A key, before Files' own handling. True when it was taken here.
    pub(crate) fn gui_key(&mut self, window: &mut Window, k: Key) -> bool {
        // A menu open: Esc closes it, anything else closes it and goes on.
        if self.gui.menu.take().is_some() && k.code == ESC { return true; }
        if self.gui.ask_delete.is_some() {
            match k.code { ENTER => self.command(window, Cmd::Confirm), ESC => self.command(window, Cmd::Keep), _ => {} }
            return true;
        }
        if self.typing() { return self.field_key(k); }
        // The Menu key and Shift+F10: the menu of the item under the cursor (or of the
        // folder when it is empty), as a right click there would open it.
        if (k.code == MENU_KEY || k.code == F10 && k.shift) && !k.control && !k.alt && self.confirm.is_none() && !self.loom.places.active() && !self.tool_open() {
            let item = (self.cursor < self.entries.len()).then_some(Hit::Item(self.cursor));
            let r = item.and_then(|h| self.gui.layout.rect(h)).or_else(|| self.gui.layout.rect(Hit::Content)).unwrap_or_default();
            let (x, y) = if item.is_some() { (r.x + 24, r.y + r.h) } else { (r.x + r.w / 2, r.y + 40) };
            return self.context_menu(window, x, y, item.or(Some(Hit::Content)), true);
        }
        // Dolphin's tabs and split view.
        if !self.tool_open() {
            if k.control && !k.alt {
                match (k.code, k.shift) {
                    (crate::KEY_T, false) => { self.command(window, Cmd::NewTab); return true; }
                    (crate::KEY_T, true) => { self.command(window, Cmd::ReopenTab); return true; }
                    (KEY_W, false) if self.gui.tabs.len() > 1 => { self.command(window, Cmd::CloseTab); return true; }
                    (PAGE_UP, false) if self.gui.tabs.len() > 1 => { self.tab_step(window, false); return true; }
                    (PAGE_DOWN, false) if self.gui.tabs.len() > 1 => { self.tab_step(window, true); return true; }
                    _ => {}
                }
            }
            if k.alt && !k.control && (0x02..=0x0A).contains(&k.code) && self.gui.tabs.len() > 1 {
                let to = (k.code - 0x02) as usize;
                self.tab_show(window, to.min(self.gui.tabs.len() - 1));
                return true;
            }
            if k.code == F3 && !k.control && !k.alt { self.command(window, Cmd::Split); return true; }
        }
        // A network place's form and lists take every key themselves.
        if self.loom.places.active() { return false; }
        if self.tool_open() || self.disk_ask.is_some() && matches!(k.code, crate::KEY_Y | crate::KEY_N) && !k.control { return false; }
        let n = self.entries.len();
        // Dolphin's navigation.
        if k.alt && !k.control {
            match k.code {
                LEFT => { self.back(window); return true; }
                RIGHT => { self.forward(window); return true; }
                UP => { self.up(window); return true; }
                HOME_KEY => { let r = self.root.clone(); self.gui_go(window, r); return true; }
                KEY_DOT => { self.command(window, Cmd::ShowHidden); return true; }
                ENTER => { self.command(window, Cmd::Properties); return true; }
                _ => {}
            }
        }
        if k.control && !k.alt {
            match (k.code, k.shift) {
                (KEY_L, false) => { self.input = Some((Input::Location, self.cwd.clone())); return true; }
                (KEY_N, true) => { self.command(window, Cmd::NewFolder); return true; }
                (KEY_A, false) => { self.command(window, Cmd::SelectAll); return true; }
                (crate::KEY_C, false) | (crate::KEY_X, false) if self.gui.sel.len() > 1 => { self.command(window, if k.code == crate::KEY_X { Cmd::Cut } else { Cmd::Copy }); return true; }
                (crate::KEY_V, false) if self.gui.clip.len() > 1 => { self.command(window, Cmd::Paste); return true; }
                _ => {}
            }
        }
        if !k.control && !k.alt {
            match k.code {
                F9 => { self.gui.sidebar = !self.gui.sidebar; self.gui.save_look(window); return true; }
                F10 => { self.command(window, Cmd::NewFolder); return true; }
                DELETE if self.gui.sel.len() > 1 => { self.command(window, if k.shift { Cmd::DeleteForever } else { Cmd::Trash }); return true; }
                _ => {}
            }
        }
        // Arrows, Home/End, Page Up/Down: the cursor, and Shift extends the selection.
        if n > 0 && !k.control && !k.alt && self.search.is_none() && self.confirm.is_none() {
            let across = if self.gui.view == View::Icons { self.gui.layout.across.max(1) } else { 1 };
            let page = self.gui.layout.page.max(1);
            let c = self.cursor.min(n - 1);
            let to = match (k.code, sex_app::nav(k)) {
                (_, Some(sex_app::Nav::Left)) if across > 1 => Some(c.saturating_sub(1)),
                (_, Some(sex_app::Nav::Right)) if across > 1 => Some((c + 1).min(n - 1)),
                (_, Some(sex_app::Nav::Up)) => Some(c.saturating_sub(across)),
                (_, Some(sex_app::Nav::Down)) => Some((c + across).min(n - 1)),
                (_, Some(sex_app::Nav::Home)) => Some(0),
                (_, Some(sex_app::Nav::End)) => Some(n - 1),
                (PAGE_UP, _) => Some(c.saturating_sub(page)),
                (PAGE_DOWN, _) => Some((c + page).min(n - 1)),
                _ => None,
            };
            if let Some(to) = to {
                if k.shift { self.select_range(to); } else { self.select_only(to); }
                self.gui.follow = true;
                return true;
            }
            // Columns view: Left goes up, Right into the folder.
            if self.gui.view == View::Columns {
                match sex_app::nav(k) {
                    Some(sex_app::Nav::Left) => { self.up(window); return true; }
                    Some(sex_app::Nav::Right) if self.entries.get(c).map_or(false, |e| e.dir) => { self.key(window, key(ENTER, false, false)); return true; }
                    _ => {}
                }
            }
        }
        // Type-ahead: letters jump to the first name that starts with them.
        if !k.control && !k.alt && self.question.is_none() && self.confirm.is_none() && self.disk_ask.is_none() {
            if let Some(ch) = sex_app::text(k).filter(|c| !c.is_control() && *c != ' ') {
                let now = sex_pdx::get_ticks();
                if now.saturating_sub(self.gui.typed.1) > 1000 { self.gui.typed.0.clear(); }
                self.gui.typed.1 = now;
                let mut b = [0u8; 4];
                self.gui.typed.0.extend_from_slice(ch.to_lowercase().next().unwrap_or(ch).encode_utf8(&mut b).as_bytes());
                let typed = self.gui.typed.0.clone();
                if let Some(i) = self.entries.iter().position(|e| e.name.to_ascii_lowercase().starts_with(&typed)) { self.select_only(i); self.gui.follow = true; }
                return true;
            }
        }
        false
    }

    /// Editing in a text field, as KDE's line edits do. Enter and Esc go to Files.
    fn field_key(&mut self, k: Key) -> bool {
        if matches!(k.code, ENTER | ESC) { return false; }
        let secret = matches!(self.input, Some((Input::Password(_), _)));
        let text: &mut Vec<u8> = match (self.input.as_mut(), self.loom.prompt.as_mut()) {
            (Some((_, t)), _) => t,
            (None, Some((_, t))) => t,
            _ => return false,
        };
        let g = &mut self.gui;
        g.caret = g.caret.min(text.len());
        let prev = |t: &[u8], mut i: usize| { while i > 0 { i -= 1; if t[i] & 0xC0 != 0x80 { break; } } i };
        let next = |t: &[u8], mut i: usize| { while i < t.len() { i += 1; if i == t.len() || t[i] & 0xC0 != 0x80 { break; } } i };
        let word_left = |t: &[u8], mut i: usize| { while i > 0 && t[i - 1] == b' ' { i -= 1; } while i > 0 && t[i - 1] != b' ' && t[i - 1] != b'/' { i -= 1; } i };
        let word_right = |t: &[u8], mut i: usize| { while i < t.len() && (t[i] == b' ' || t[i] == b'/') { i += 1; } while i < t.len() && t[i] != b' ' && t[i] != b'/' { i += 1; } i };
        let sel = |g: &Gui| g.mark.filter(|m| *m != g.caret).map(|m| (m.min(g.caret), m.max(g.caret)));
        let cut_sel = |g: &mut Gui, t: &mut Vec<u8>| -> bool {
            if let Some((a, b)) = sel(g) { t.drain(a..b); g.caret = a; g.mark = None; true } else { g.mark = None; false }
        };
        let moving = |g: &mut Gui, shift: bool, to: usize| {
            if shift { if g.mark.is_none() { g.mark = Some(g.caret); } } else { g.mark = None; }
            g.caret = to;
        };
        let nav = sex_app::nav(k);
        let words = k.control && !secret;
        match (k.code, nav) {
            (_, Some(sex_app::Nav::Left)) => {
                let to = if let (Some((a, _)), false) = (sel(g), k.shift) { a } else if words { word_left(text, g.caret) } else { prev(text, g.caret) };
                moving(g, k.shift, to);
            }
            (_, Some(sex_app::Nav::Right)) => {
                let to = if let (Some((_, b)), false) = (sel(g), k.shift) { b } else if words { word_right(text, g.caret) } else { next(text, g.caret) };
                moving(g, k.shift, to);
            }
            (_, Some(sex_app::Nav::Home)) => moving(g, k.shift, 0),
            (_, Some(sex_app::Nav::End)) => { let n = text.len(); moving(g, k.shift, n) }
            (_, Some(sex_app::Nav::Delete)) => {
                if !cut_sel(g, text) {
                    let to = if words { word_right(text, g.caret) } else { next(text, g.caret) };
                    text.drain(g.caret..to);
                }
            }
            (BACKSPACE, _) => {
                if !cut_sel(g, text) {
                    let from = if words { word_left(text, g.caret) } else { prev(text, g.caret) };
                    text.drain(from..g.caret);
                    g.caret = from;
                }
            }
            (KEY_A, _) if k.control => { g.mark = Some(0); g.caret = text.len(); }
            (_, Some(_)) => {}
            _ if k.control || k.alt => {}
            _ => if let Some(ch) = sex_app::text(k).filter(|c| !c.is_control()) {
                cut_sel(g, text);
                let mut b = [0u8; 4];
                let s = ch.encode_utf8(&mut b).as_bytes();
                if text.len() + s.len() <= 255 {
                    let at = g.caret;
                    text.splice(at..at, s.iter().copied());
                    g.caret += s.len();
                }
            },
        }
        true
    }

    /// The mouse. True when the window should be drawn again.
    pub(crate) fn gui_pointer(&mut self, window: &mut Window, p: Pointer) -> bool {
        let (x, y) = (p.x as i32, p.y as i32);
        let hit = self.gui.layout.at(x, y);
        match p.kind {
            P::Move => {
                if p.buttons & 1 != 0 {
                    if let Some((x0, y0, h)) = self.gui.press {
                        if (x - x0).abs() + (y - y0).abs() > 8 && matches!(h, Some(Hit::Item(_)) | Some(Hit::Content)) && !self.typing() {
                            self.gui.press = None;
                            return self.drag_out(window);
                        }
                    }
                }
                let changed = self.gui.hover != hit;
                self.gui.hover = hit;
                changed
            }
            P::Leave => { let had = self.gui.hover.is_some(); self.gui.hover = None; had }
            P::Wheel { steps } => {
                if self.gui.menu.is_some() { return false; }
                let k = 1;
                let step = if self.gui.view == View::Icons { 60 } else { 28 * 3 } * k;
                self.gui.scroll = (self.gui.scroll - steps as i32 * step).max(0);
                self.gui.follow = false;
                true
            }
            P::Up { .. } => { self.gui.press = None; false }
            P::Down { button } => {
                self.gui.press = Some((x, y, hit));
                // An open menu takes the click.
                if let Some(menu) = self.gui.menu.take() {
                    if let Some(Hit::MenuItem(i)) = hit {
                        if let Some((_, _, Some(cmd), true, _)) = menu.rows.get(i).map(|r| (r.0.clone(), r.1, r.2, r.3, r.4)) { self.command(window, cmd); }
                    }
                    return true;
                }
                let modal = self.typing() && !matches!(self.input, Some((Input::Search | Input::Location, _))) || self.confirm.is_some() || self.gui.ask_delete.is_some();
                if modal {
                    match hit {
                        Some(Hit::Button(cmd)) => self.command(window, cmd),
                        Some(Hit::Choice(i)) => self.gui.pack_format = i.min(crate::archive::FORMATS.len() - 1),
                        _ => {}
                    }
                    return true;
                }
                // Clicking away from the toolbar field ends it, as Esc would.
                if matches!(self.input, Some((Input::Search | Input::Location, _))) && !matches!(hit, Some(Hit::Field) | Some(Hit::Search)) {
                    self.key(window, key(ESC, false, false));
                }
                if button == 2 { return self.context_menu(window, x, y, hit, false); }
                // A middle click on a folder opens it in a tab behind this one, as in Dolphin.
                if button == 1 {
                    if let Some(Hit::Item(i)) = hit {
                        if let Some(e) = self.entries.get(i).filter(|e| e.dir && !self.virtual_view()) {
                            let dir = join(&self.cwd, &e.name);
                            self.tab_new(window, Some(dir), true);
                            return true;
                        }
                    }
                    return false;
                }
                if button != 0 { return false; }
                let now = sex_pdx::get_ticks();
                let double = self.gui.last_click.1 == hit && hit.is_some() && now.saturating_sub(self.gui.last_click.0) <= DOUBLE_MS;
                self.gui.last_click = (if double { 0 } else { now }, hit);
                self.click(window, hit, p.mods, double);
                true
            }
        }
    }

    fn click(&mut self, window: &mut Window, hit: Option<Hit>, mods: u8, double: bool) {
        let Some(hit) = hit else { return };
        match hit {
            Hit::Place(i) => {
                let Some(pl) = self.gui.places.get(i) else { return };
                let (path, trash, network) = (pl.path.clone(), pl.trash, pl.network);
                if network { self.command(window, Cmd::Network); }
                else if trash { let t = join(&disk_root(&self.cwd), TRASH); self.gui_go(window, t); }
                else { self.gui_go(window, path); }
            }
            Hit::Tab(i) => self.tab_show(window, i),
            Hit::TabClose(i) => self.tab_close(window, i),
            Hit::NewTab => self.tab_new(window, None, false),
            Hit::OtherPane => self.split_focus(window),
            Hit::Choice(i) => self.gui.pack_format = i.min(crate::archive::FORMATS.len() - 1),
            Hit::Back => self.back(window),
            Hit::Forward => self.forward(window),
            Hit::Up => self.up(window),
            Hit::Crumb(i) => {
                let dirs = self.crumb_dirs();
                let Some(d) = dirs.get(i).cloned() else { return };
                if d == self.cwd && !self.virtual_view() { return; }
                // Going up a few levels selects the folder that was come out of.
                let here = self.cwd.clone();
                self.gui_go(window, d);
                if let Some(rest) = here.get(self.cwd.len()..).filter(|_| here.starts_with(&self.cwd)) {
                    if let Some(child) = rest.split(|b| *b == b'/').find(|s| !s.is_empty()) { let c = child.to_vec(); self.select(&c); }
                }
            }
            Hit::PathBar => if !self.virtual_view() { self.input = Some((Input::Location, self.cwd.clone())); },
            Hit::View(v) => self.set_view(window, v),
            Hit::Preview => { self.gui.preview = !self.gui.preview; self.gui.save_look(window); }
            Hit::Sidebar => { self.gui.sidebar = !self.gui.sidebar; self.gui.save_look(window); }
            Hit::Search => if self.input.is_none() { self.key(window, key(crate::KEY_F, false, true)); },
            Hit::More => {
                let r = self.gui.layout.rect(Hit::More).unwrap_or_default();
                self.context_menu(window, r.x, r.y + r.h + 4, Some(Hit::Content), false);
            }
            Hit::Item(i) => {
                if i >= self.entries.len() { return; }
                if mods & M_CTRL != 0 {
                    let name = self.entries[i].name.clone();
                    if !self.gui.sel.remove(&name) { self.gui.sel.insert(name); }
                    self.cursor = i;
                    self.gui.anchor = i;
                    // Keep the cursor on something selected, when anything is.
                    if !self.gui.sel.contains(&self.entries[i].name) {
                        if let Some(j) = self.entries.iter().position(|e| self.gui.sel.contains(&e.name)) { self.cursor = j; }
                    }
                } else if mods & M_SHIFT != 0 {
                    self.select_range(i);
                } else {
                    if !(self.gui.sel.contains(&self.entries[i].name) && self.gui.sel.len() > 1 && !double) { self.select_only(i); }
                    self.cursor = i;
                    if double || (self.gui.view == View::Columns && self.entries[i].dir) {
                        sex_pdx::serial_record!("[files.app.click.open] name={}", shown(&self.entries[i].name));
                        self.select_only(i);
                        self.key(window, key(ENTER, false, false));
                    }
                }
                self.gui.follow = false;
            }
            Hit::Column(ci, ri) => {
                let Some((dir, rows, _)) = self.gui.columns.get(ci) else { return };
                let Some((name, is_dir)) = rows.get(ri) else { return };
                let (dir, name, is_dir) = (dir.clone(), name.clone(), *is_dir);
                if is_dir { self.gui_go(window, join(&dir, name.as_bytes())); } else { self.gui_go(window, dir); self.select(name.as_bytes()); }
            }
            Hit::Header(s) => {
                self.gui.sort = if self.gui.sort.0 == s { (s, !self.gui.sort.1) } else { (s, true) };
                if s == Sort::Modified { self.stat_all(window); }
                let name = self.entries.get(self.cursor).map(|e| e.name.clone());
                arrange(self);
                if let Some(n) = name { self.select(&n); }
                self.gui.save_look(window);
            }
            Hit::Content => {
                if mods & (M_CTRL | M_SHIFT) == 0 { self.gui.sel.clear(); }
                if double && self.found.is_none() { self.up(window); }
            }
            Hit::Button(cmd) => self.command(window, cmd),
            Hit::MenuItem(_) | Hit::Field | Hit::Scrim => {}
        }
    }

    /// The folders the path bar names, root first.
    fn crumb_dirs(&self) -> Vec<Vec<u8>> {
        let mut out = vec![self.root.clone()];
        if self.virtual_view() || !self.cwd.starts_with(&self.root) { return out; }
        let mut d = self.root.clone();
        for seg in self.cwd[self.root.len()..].split(|b| *b == b'/').filter(|s| !s.is_empty()) {
            d = join(&d, seg);
            out.push(d.clone());
        }
        out
    }

    fn stat_all(&mut self, window: &mut Window) {
        for e in &self.entries {
            if self.gui.mtimes.contains_key(&e.name) { continue; }
            let m = files::stat(window, &at(&join(&self.cwd, &e.name))).map(|s| s.mtime).unwrap_or(0);
            self.gui.mtimes.insert(e.name.clone(), m);
        }
    }

    /// Dragging out of the window carries the item to another program or onto a folder.
    fn drag_out(&mut self, window: &mut Window) -> bool {
        let Some(path) = self.selected() else { return false };
        let token = at(&path);
        match sex_app::dnd::drag_file(window, &token) {
            Ok(()) => {
                sex_pdx::serial_record!("[files.app.drag] path={}", shown(&path));
                let more = self.gui.sel.len().saturating_sub(1);
                self.status = if more > 0 { format!("Dragging {} (one item at a time).", shown(base(&path))) } else { format!("Drop {} on a folder or a program window.", shown(base(&path))) };
            }
            Err(e) => { sex_pdx::serial_record!("[files.app.drag.refused] why={:?}", e); self.status = "That can't be dragged.".into(); }
        }
        true
    }

    /// Something dropped on the window: a file goes into the folder under it (moved on
    /// the same disk, copied from another).
    pub(crate) fn gui_dropped(&mut self, window: &mut Window, kind: u8, x: i16, y: i16) -> bool {
        if kind != sex_pdx::dnd::FILE || self.virtual_view() || self.found.is_some() { return false; }
        let raw = sex_app::dnd::dropped().to_vec();
        let from = raw.strip_prefix(b"@").unwrap_or(&raw).to_vec();
        if from.first() != Some(&b'/') { return false; }
        let into = match self.gui.layout.at(x as i32, y as i32) {
            Some(Hit::Item(i)) if self.entries.get(i).map_or(false, |e| e.dir) => join(&self.cwd, &self.entries[i].name),
            Some(Hit::Place(i)) if self.gui.places.get(i).map_or(false, |p| !p.trash && !p.network) => self.gui.places[i].path.clone(),
            _ => self.cwd.clone(),
        };
        if parent(&from) == into || into.starts_with(&from) { return false; }
        let cut = disk_root(&from) == disk_root(&into);
        let to = self.free_name(window, &into, base(&from), "copy");
        sex_pdx::serial_record!("[files.app.drop.into] from={} to={} cut={}", shown(&from), shown(&to), cut as u8);
        if cut {
            match self.move_path(window, &from, &to) {
                Ok(()) => { self.meta_moved(window, &from, &to); self.undo.push(crate::Undo::Moved { from: from.clone(), to: to.clone() }); self.status = format!("Moved {} to {}.", shown(base(&from)), shown(base(&into))); let _ = files::sync(window); self.load(window); }
                Err(e) => self.status = format!("Couldn't move it: {}.", shown(files::message(e))),
            }
        } else {
            let job = crate::jobs::Job::copy(window, &from, &to);
            self.start(window, job, Some(crate::Undo::Copied { to: to.clone() }), (into == self.cwd).then(|| base(&to).to_vec()));
        }
        true
    }

    fn context_menu(&mut self, window: &mut Window, x: i32, y: i32, hit: Option<Hit>, keyboard: bool) -> bool {
        let _ = window;
        let mut rows: Vec<(String, &'static str, Option<Cmd>, bool, bool)> = Vec::new();
        let sep = |rows: &mut Vec<(String, &'static str, Option<Cmd>, bool, bool)>| rows.push((String::new(), "", None, false, false));
        let in_trash = base(&self.cwd) == TRASH;
        let virt = self.virtual_view();
        let busy = self.job.is_some();
        match hit {
            Some(Hit::Item(i)) if i < self.entries.len() => {
                if !self.gui.sel.contains(&self.entries[i].name) { self.select_only(i); } else { self.cursor = i; }
                let e = &self.entries[i];
                let n = self.gui.sel.len();
                let archive = !e.dir && crate::archive::is_archive(&e.name);
                rows.push((if e.dir { "Open".into() } else { "Open".into() }, "Enter", Some(Cmd::Open), n == 1, false));
                if !e.dir && !virt { rows.push(("Open With\u{2026}".into(), "Ctrl+Shift+O", Some(Cmd::OpenWith), n == 1, false)); }
                if e.dir && !virt { rows.push(("Open in New Tab".into(), "Middle click", Some(Cmd::OpenInTab), n == 1, false)); }
                sep(&mut rows);
                if in_trash {
                    rows.push(("Put Back".into(), "Ctrl+R", Some(Cmd::Restore), n == 1 && !busy, false));
                    rows.push(("Delete Permanently".into(), "Shift+Del", Some(Cmd::DeleteForever), !busy, true));
                    sep(&mut rows);
                    rows.push(("Empty Trash".into(), "Ctrl+E", Some(Cmd::EmptyTrash), !busy, true));
                } else if virt {
                    rows.push(("Copy Out".into(), "Ctrl+Shift+X", Some(Cmd::Extract), !busy, false));
                } else {
                    rows.push(("Cut".into(), "Ctrl+X", Some(Cmd::Cut), true, false));
                    rows.push(("Copy".into(), "Ctrl+C", Some(Cmd::Copy), true, false));
                    rows.push(("Paste".into(), "Ctrl+V", Some(Cmd::Paste), self.clip.is_some() && !busy, false));
                    sep(&mut rows);
                    rows.push(("Rename\u{2026}".into(), "F2", Some(Cmd::Rename), n == 1 && !busy, false));
                    if archive && n == 1 { rows.push(("Extract Here".into(), "Ctrl+Shift+X", Some(Cmd::Extract), !busy, false)); }
                    rows.push(("Compress to Zip".into(), "Ctrl+Shift+A", Some(Cmd::Compress), !busy, false));
                    rows.push(("Compress\u{2026}".into(), "", Some(Cmd::CompressAs), !busy, false));
                    rows.push(("Tags\u{2026}".into(), "Ctrl+Shift+G", Some(Cmd::Tags), n == 1, false));
                    rows.push(("Rate \u{2605}\u{2605}\u{2605}\u{2605}\u{2605}".into(), "Ctrl+5", Some(Cmd::Rate(5)), n == 1, false));
                    rows.push(("Rate \u{2605}\u{2605}\u{2605}".into(), "Ctrl+3", Some(Cmd::Rate(3)), n == 1, false));
                    rows.push(("Clear Rating".into(), "Ctrl+0", Some(Cmd::Rate(0)), n == 1, false));
                    sep(&mut rows);
                    rows.push(("Properties".into(), "Alt+Return", Some(Cmd::Properties), n == 1 && !busy, false));
                    sep(&mut rows);
                    rows.push(("Move to Trash".into(), "Del", Some(Cmd::Trash), !busy, true));
                    rows.push(("Delete Permanently".into(), "Shift+Del", Some(Cmd::DeleteForever), !busy, true));
                }
            }
            _ => {
                if !virt && !in_trash {
                    rows.push(("New Folder\u{2026}".into(), "Ctrl+Shift+N", Some(Cmd::NewFolder), !busy, false));
                    rows.push(("Paste".into(), "Ctrl+V", Some(Cmd::Paste), self.clip.is_some() && !busy, false));
                    sep(&mut rows);
                }
                rows.push(("Select All".into(), "Ctrl+A", Some(Cmd::SelectAll), !self.entries.is_empty(), false));
                rows.push((if self.gui.hidden { "Hide Hidden Files".into() } else { "Show Hidden Files".into() }, "Alt+.", Some(Cmd::ShowHidden), !virt, false));
                rows.push(("Reload".into(), "F5", Some(Cmd::Reload), true, false));
                sep(&mut rows);
                rows.push(("New Tab".into(), "Ctrl+T", Some(Cmd::NewTab), true, false));
                if self.gui.tabs.len() > 1 { rows.push(("Close Tab".into(), "Ctrl+W", Some(Cmd::CloseTab), true, false)); }
                if !self.gui.closed.is_empty() { rows.push(("Reopen Closed Tab".into(), "Ctrl+Shift+T", Some(Cmd::ReopenTab), true, false)); }
                rows.push((if self.gui.pane.is_some() { "Close Split View".into() } else { "Split View".into() }, "F3", Some(Cmd::Split), true, false));
                sep(&mut rows);
                rows.push(("Undo".into(), "Ctrl+Z", Some(Cmd::Undo), !self.undo.is_empty() && !busy, false));
                sep(&mut rows);
                rows.push(("View as Icons".into(), "Ctrl+G", Some(Cmd::ViewAs(View::Icons)), self.gui.view != View::Icons, false));
                rows.push(("View as Details".into(), "", Some(Cmd::ViewAs(View::Details)), self.gui.view != View::Details, false));
                rows.push(("View as Columns".into(), "", Some(Cmd::ViewAs(View::Columns)), self.gui.view != View::Columns, false));
                sep(&mut rows);
                rows.push(("Find\u{2026}".into(), "Ctrl+F", Some(Cmd::Find), !busy, false));
                if !virt {
                    rows.push(("Rename All\u{2026}".into(), "Ctrl+Shift+R", Some(Cmd::BatchRename), !busy, false));
                    rows.push(("Find Duplicates".into(), "Ctrl+Shift+D", Some(Cmd::Duplicates), !busy, false));
                    rows.push(("Disk Usage".into(), "Ctrl+U", Some(Cmd::Usage), !busy, false));
                    rows.push(("Compare With\u{2026}".into(), "Ctrl+Shift+C", Some(Cmd::Compare), !busy, false));
                }
                sep(&mut rows);
                rows.push(("Disks".into(), "Ctrl+D", Some(Cmd::Disks), !busy, false));
                if self.portal { rows.push(("Network Places".into(), "Ctrl+Shift+P", Some(Cmd::Network), !busy, false)); }
                if disk_root(&self.cwd) != b"/" && !in_trash { rows.push(("Eject This Disk".into(), "Ctrl+E", Some(Cmd::Eject), !busy, false)); }
                if in_trash { rows.push(("Empty Trash".into(), "Ctrl+E", Some(Cmd::EmptyTrash), !busy && !self.entries.is_empty(), true)); }
                if self.portal { rows.push(("Lock or Encrypt Home\u{2026}".into(), "Ctrl+K", Some(Cmd::LockHome), !busy, false)); }
            }
        }
        // No separator first, last or twice.
        let mut clean: Vec<(String, &'static str, Option<Cmd>, bool, bool)> = Vec::new();
        for r in rows { if r.0.is_empty() && clean.last().map_or(true, |l| l.0.is_empty()) { continue; } clean.push(r); }
        while clean.last().map_or(false, |l| l.0.is_empty()) { clean.pop(); }
        let kind = if matches!(hit, Some(Hit::Item(_))) { "item" } else { "folder" };
        let menu = MenuState { x, y, rows: clean };
        self.gui.hover = None;
        match self.show_system_menu(menu, keyboard) {
            Ok(n) => sex_pdx::serial_record!("[files.app.menu] shown=1 kind={} rows={} keyboard={}", kind, n, keyboard as u8),
            Err(menu) => { sex_pdx::serial_record!("[files.app.menu] shown=0 kind={}", kind); self.gui.menu = Some(menu); }
        }
        true
    }

    /// Shows `menu` through the system's menu (Ruffle): ratings and views become
    /// submenus, the default action is bold, trash rows are red. Gives the menu back
    /// when the Shell would not take it.
    fn show_system_menu(&mut self, menu: MenuState, keyboard: bool) -> Result<usize, MenuState> {
        use sex_app::menu::{icon, Anchor, Menu as Sys, TOP};
        let anchor = if keyboard { Anchor::rect(menu.x, menu.y - 22, 1, 22) } else { Anchor::point(menu.x, menu.y) };
        let mut m = Sys::new().at(anchor).accent(self.gui.accent & 0xFF_FFFF);
        let mut cmds: Vec<Cmd> = Vec::new();
        let (mut rating, mut views) = (None, None);
        for r in &menu.rows {
            let Some(cmd) = r.2 else { m.separator(TOP); continue };
            cmds.push(cmd);
            let id = cmds.len() as u16;
            match cmd {
                Cmd::Rate(n) => {
                    let p = *rating.get_or_insert_with(|| m.submenu(TOP, "Rating").icon(icon::STAR).index());
                    let label = match n { 0 => "No Rating", 1 => "1 Star", 2 => "2 Stars", 3 => "3 Stars", 4 => "4 Stars", _ => "5 Stars" };
                    let _ = m.child(p, id, label).hint(r.1).enabled(r.3);
                }
                Cmd::ViewAs(v) => {
                    let p = *views.get_or_insert_with(|| m.submenu(TOP, "View As").icon(icon::GRID).index());
                    let label = r.0.strip_prefix("View as ").unwrap_or(&r.0);
                    let _ = m.child(p, id, label).hint(r.1).radio(v == self.gui.view);
                }
                _ => {
                    let row = m.item(id, &r.0).hint(r.1).icon(menu_icon(cmd)).enabled(r.3);
                    let row = if r.4 { row.danger() } else { row };
                    let _ = if cmd == Cmd::Open { row.default() } else { row };
                }
            }
        }
        let token = sex_app::menu::show(&mut m);
        if token == 0 { return Err(menu); }
        if let Some(old) = self.gui.ruffle.take() { let _ = sex_app::menu::close(old.token); }
        let n = m.count as usize;
        self.gui.ruffle = Some(SystemMenu { token, cmds, fallback: menu });
        Ok(n)
    }

    /// The answer to the system menu ([`sex_app::Event::Menu`]). True when the window
    /// should be drawn again.
    pub(crate) fn gui_menu_event(&mut self, window: &mut Window, e: sex_app::menu::Event) -> bool {
        let Some(sm) = self.gui.ruffle.take() else { return false };
        if e.token() != sm.token { self.gui.ruffle = Some(sm); return false; }
        match e {
            sex_app::menu::Event::Chosen { id, .. } => {
                let Some(cmd) = sm.cmds.get((id as usize).wrapping_sub(1)).copied() else { return false };
                sex_pdx::serial_record!("[files.app.menu] chose={} cmd={:?}", id, cmd);
                self.command(window, cmd);
            }
            sex_app::menu::Event::Dismissed { .. } => sex_pdx::serial_record!("[files.app.menu] dismissed=1"),
            sex_app::menu::Event::Refused { .. } => { sex_pdx::serial_record!("[files.app.menu] refused=1"); self.gui.menu = Some(sm.fallback); }
        }
        true
    }

    /// Draws the window.
    pub(crate) fn gui_render(&mut self, window: &mut Window) {
        self.gui_observe(window);
        let (w, h) = window.size();
        // The window's real size: a short tile gets the compact layout, never a cropped one.
        let (w, h) = (w.max(240), h.max(48));
        if w * h > window.room() { return; }
        let k = 1i32;
        // Modified times for the rows that can show, once per folder.
        if self.gui.view == View::Details || self.gui.preview {
            let first = (self.gui.scroll / (28 * k)).max(0) as usize;
            let rows = h / 28 + 2;
            let names: Vec<Vec<u8>> = self.entries.iter().skip(first).take(rows).map(|e| e.name.clone())
                .chain(self.entries.get(self.cursor).map(|e| e.name.clone())).collect();
            if !self.virtual_view() && self.found.is_none() {
                for n in names {
                    if self.gui.mtimes.contains_key(&n) { continue; }
                    let m = files::stat(window, &at(&join(&self.cwd, &n))).map(|s| s.mtime).unwrap_or(0);
                    self.gui.mtimes.insert(n, m);
                }
            }
        }
        let tool = self.loom_tool();
        let notes: Vec<String> = self.entries.iter().enumerate().map(|(i, e)| {
            let mut s = match self.origins.get(i) { Some(Some(o)) => format!("from {}", shown(o)), _ => String::new() };
            let b = self.loom_badge(&e.name);
            let b = b.trim();
            if !b.is_empty() { if !s.is_empty() { s.push_str("  "); } s.push_str(&stars(b)); }
            s
        }).collect();
        let names: Vec<&str> = self.entries.iter().map(|e| shown(&e.name)).collect();
        let crumbs_owned: Vec<String> = self.crumb_labels();
        let crumbs: Vec<&str> = crumbs_owned.iter().map(|s| s.as_str()).collect();
        let thumbs = &self.thumbs;
        let cwd = &self.cwd;
        let rows: Vec<Row> = self.entries.iter().enumerate().map(|(i, e)| Row {
            name: names[i], dir: e.dir, size: e.size, selected: self.gui.sel.contains(&e.name), cursor: i == self.cursor,
            target: self.gui.drop_target == Some(i), note: &notes[i], kind: sex_icons::file_for(&e.name, e.dir),
            modified: self.gui.mtimes.get(&e.name).copied().filter(|m| *m > 1_000_000_000),
            thumb: thumbs.picture(&join(cwd, &e.name)),
        }).collect();
        let place_rows: Vec<look::Place> = {
            let mut best: Option<usize> = None;
            for (i, p) in self.gui.places.iter().enumerate() {
                if p.network || p.path.is_empty() { continue; }
                let inside = self.cwd == p.path || (self.cwd.starts_with(&p.path) && self.cwd.get(p.path.len()) == Some(&b'/')) || p.path == b"/";
                if inside && best.map_or(true, |b| self.gui.places[b].path.len() < p.path.len()) { best = Some(i); }
            }
            if self.loom.places.active() { best = self.gui.places.iter().position(|p| p.network); }
            self.gui.places.iter().enumerate().map(|(i, p)| look::Place { label: &p.label, icon: p.icon, active: best == Some(i), section: p.section, eject: p.eject }).collect()
        };
        let columns: Vec<look::Column> = self.gui.columns.iter().map(|(_, rows, chosen)| look::Column { rows: rows.iter().map(|(n, d)| (n.as_str(), *d)).collect(), chosen: *chosen }).collect();
        let field_text: Option<(String, bool)> = match (&self.input, &self.loom.prompt) {
            (Some((kind, t)), _) => Some((String::from(shown(t)), matches!(kind, Input::Password(_)))),
            (None, Some((_, t))) => Some((String::from(shown(t)), false)),
            _ => None,
        };
        let mk_field = |hint: &'static str| field_text.as_ref().map(|(t, secret)| Field { text: t.as_str(), caret: self.gui.caret.min(t.len()), select: self.gui.mark.map(|m| (m.min(t.len()), self.gui.caret.min(t.len()))), secret: *secret, hint });
        let (search, location) = match &self.input {
            Some((Input::Search, _)) => (mk_field("Names and words in files"), None),
            Some((Input::Location, _)) => (None, mk_field("A folder, like /documents")),
            _ => (None, None),
        };
        let (sheet_title, sheet_msg, sheet_ok, sheet_hint): (String, String, &str, &'static str) = match (&self.input, &self.loom.prompt) {
            (Some((Input::Rename(p), _)), _) => ("Rename".into(), format!("A new name for \u{201c}{}\u{201d}.", shown(base(p))), "Rename", ""),
            (Some((Input::NewFolder, _)), _) => ("New Folder".into(), format!("Make a folder in {}.", shown(base(&self.cwd)).trim().is_empty().then_some("this folder").unwrap_or(shown(base(&self.cwd)))), "Create", "Untitled folder"),
            (Some((Input::SaveAs, _)), _) => ("Save As".into(), format!("{} will save the file here, in {}.", self.question.as_ref().map_or("The program", |q| shown(&q.program)), shown(&self.cwd)), "Save", "File name"),
            (Some((Input::Password(sec), _)), _) => match sec {
                Secret::Unlock => ("Unlock Home".into(), "Type the password of your encrypted home.".into(), "Unlock", "Password"),
                Secret::New => ("Encrypt Home".into(), self.status.clone(), "Continue", "8 or more characters"),
                Secret::Repeat(_) => ("Encrypt Home".into(), "Type the same password again.".into(), "Encrypt", "Password again"),
                Secret::Current => ("Change Home Password".into(), "Type the current password.".into(), "Continue", "Current password"),
                Secret::ChangeTo(_) => ("Change Home Password".into(), "Type a new password, 8 or more characters.".into(), "Continue", "New password"),
                Secret::ChangeRepeat(..) => ("Change Home Password".into(), "Type the new password again.".into(), "Change", "New password again"),
            },
            (None, Some((crate::loom::Prompt::Tags(p), _))) => ("Tags".into(), format!("Tags for \u{201c}{}\u{201d}, with commas between.", shown(base(p))), "Save", "work, holiday"),
            (None, Some((crate::loom::Prompt::Compare, _))) => ("Compare Folders".into(), "Compare this folder with another (a path).".into(), "Compare", "/media/STICK/backup"),
            (Some((Input::Compress(paths), _)), _) => ("Compress".into(), match paths.as_slice() {
                [one] => format!("Pack \u{201c}{}\u{201d} into an archive here. Name it, then pick a format.", shown(base(one))),
                many => format!("Pack {} items into one archive here. Name it, then pick a format.", many.len()),
            }, "Compress", "Archive name"),
            _ => (String::new(), String::new(), "", ""),
        };
        let delete_msg = self.gui.ask_delete.as_ref().map(|p| format!("Delete {} items for good? They won't go to the Trash.", p.len()));
        let sheet = if let Some(msg) = &delete_msg {
            Some(Sheet { title: "Delete Permanently?", message: msg, field: None, icon: "trash", choices: Vec::new(), chosen: 0,
                buttons: vec![Button { label: "Keep", cmd: Cmd::Keep, style: Style::Plain }, Button { label: "Delete", cmd: Cmd::Confirm, style: Style::Danger }] })
        } else if let Some(c) = &self.confirm {
            let (title, ok) = match c { Confirm::DeleteForever(_) => ("Delete Permanently?", "Delete"), Confirm::EmptyTrash(_) => ("Empty the Trash?", "Empty Trash") };
            Some(Sheet { title, message: &self.status, field: None, icon: "trash", choices: Vec::new(), chosen: 0,
                buttons: vec![Button { label: "Keep", cmd: Cmd::Keep, style: Style::Plain }, Button { label: ok, cmd: Cmd::Confirm, style: Style::Danger }] })
        } else if !sheet_title.is_empty() {
            let packing = matches!(self.input, Some((Input::Compress(_), _)));
            let choices = if packing { crate::archive::FORMATS.iter().map(|(_, l, d)| (*l, *d)).collect() } else { Vec::new() };
            Some(Sheet { title: &sheet_title, message: &sheet_msg, field: mk_field(sheet_hint), icon: "edit", choices, chosen: self.gui.pack_format,
                buttons: vec![Button { label: "Cancel", cmd: Cmd::Cancel, style: Style::Plain }, Button { label: sheet_ok, cmd: Cmd::Ok, style: Style::Primary }] })
        } else { None };
        let banner_text: Option<String>;
        let banner = if let Some(q) = &self.disk_ask {
            banner_text = Some(format!("{} asks to use the whole disk {} directly: it can change or erase everything on it until it closes.", shown(&q.program), shown(&q.disk)));
            Some(Banner { text: banner_text.as_deref().unwrap_or(""), buttons: vec![Button { label: "Don't Allow", cmd: Cmd::Deny, style: Style::Plain }, Button { label: "Allow", cmd: Cmd::Allow, style: Style::Danger }] })
        } else if let Some(q) = &self.question {
            let (t, ok) = match q.mode {
                Pick::Open => (format!("{} asks you to pick a file to open.", shown(&q.program)), "Open"),
                Pick::Save => (format!("{} asks where to save a file.", shown(&q.program)), "Save Here\u{2026}"),
                Pick::Folder => (format!("{} asks you to pick a folder.", shown(&q.program)), "Choose This Folder"),
            };
            banner_text = Some(t);
            Some(Banner { text: banner_text.as_deref().unwrap_or(""), buttons: vec![Button { label: "Cancel", cmd: Cmd::PickCancel, style: Style::Plain }, Button { label: ok, cmd: Cmd::PickHere, style: Style::Primary }] })
        } else { banner_text = None; let _ = &banner_text; None };
        let menu = self.gui.menu.as_ref().map(|m| Menu { x: m.x, y: m.y, rows: m.rows.iter().map(|r| MenuRow { label: &r.0, keys: r.1, enabled: r.3, danger: r.4 }).collect() });
        let n = self.entries.len();
        let counts = if let Some(q) = &self.found { format!("{} found for \u{201c}{}\u{201d}", n, shown(q)) }
            else if self.gui.sel.len() > 1 { format!("{} of {} selected", self.gui.sel.len(), n) }
            else { format!("{} item{}", n, if n == 1 { "" } else { "s" }) };
        let job_label = self.job.as_ref().map(|j| j.label());
        let search_label = self.search.as_ref().map(|sr| format!("Searching: {} found in {} files", sr.results.len(), sr.looked));
        let progress = match (&self.job, &job_label, &search_label) {
            (Some(j), Some(l), _) => Some((j.percent(), l.as_str())),
            (None, _, Some(l)) => Some((0, l.as_str())),
            _ => None,
        };
        let cursor_entry = self.entries.get(self.cursor);
        let preview = cursor_entry.filter(|_| self.gui.preview).map(|e| look::Preview {
            name: shown(&e.name), kind: sex_icons::file_for(&e.name, e.dir), kind_label: look::kind_label(sex_icons::file_for(&e.name, e.dir), e.dir),
            dir: e.dir, size: e.size, modified: self.gui.mtimes.get(&e.name).copied().filter(|m| *m > 1_000_000_000),
            thumb: thumbs.picture(&join(cwd, &e.name)), note: notes.get(self.cursor).map_or("", |s| s.as_str()),
        });
        let empty = if self.found.is_some() { "Nothing found" } else if base(&self.cwd) == TRASH { "The Trash is empty" } else { "This folder is empty" };
        let follow = self.gui.follow.then_some(self.cursor);
        let tab_labels = self.tab_labels();
        let tabs: Vec<look::TabLabel> = tab_labels.iter().map(|(l, a)| look::TabLabel { label: l.as_str(), active: *a }).collect();
        let pane_title = self.gui.pane.as_ref().map(crate::tabs::pane_title).unwrap_or_default();
        let pane_names: Vec<&str> = self.gui.pane.as_ref().map(|p| p.entries.iter().map(|e| shown(&e.name)).collect()).unwrap_or_default();
        let other = self.gui.pane.as_ref().map(|p| look::OtherPane {
            title: &pane_title, right: p.right, scroll: p.tab.scroll,
            rows: p.entries.iter().enumerate().map(|(i, e)| Row {
                name: pane_names[i], dir: e.dir, size: e.size, selected: p.tab.sel.contains(&e.name), cursor: false, target: false,
                note: "", kind: sex_icons::file_for(&e.name, e.dir), modified: None, thumb: None,
            }).collect(),
        });
        let scene = Scene {
            crumbs, can_back: !self.gui.back.is_empty() || self.virtual_view(), can_forward: !self.gui.forward.is_empty(),
            can_up: self.found.is_some() || (self.cwd != self.root && self.cwd.len() > 1) || self.virtual_view(),
            view: self.gui.view, sidebar: self.gui.sidebar, preview_on: self.gui.preview, places: place_rows, rows, columns,
            follow, scroll: self.gui.scroll, sort: self.gui.sort, search, location, search_label: "Search",
            status: &self.status, counts: &counts, space: &self.gui.space, progress, banner, sheet, menu,
            tool: tool.as_ref().map(|(t, s)| (*t, s.as_str())), preview, empty, hover: self.gui.hover, accent: self.gui.accent, scale: k,
            tabs, other,
        };
        let px = window.frame(w, h);
        let mut canvas = Canvas { px: &mut px[..w * h], w, h };
        let layout = self.gui.painter.paint(&mut canvas, &scene);
        drop(scene);
        self.gui.scroll = layout.scroll;
        self.gui.layout = layout;
        window.show_frame(w, h);
        if !self.gui.drawn { self.gui.drawn = true; sex_pdx::serial_record!("[files.app.gui] w={} h={} view={:?}", w, h, self.gui.view); }
    }

    fn crumb_labels(&self) -> Vec<String> {
        let root = if self.root == b"/" { String::from("SexOS") } else { String::from(shown(base(&self.root))) };
        let mut out = vec![root];
        if let Some(inside) = &self.loom.inside { out.push(String::from(shown(base(&inside.file)))); out.extend(inside.dir.split('/').filter(|s| !s.is_empty()).map(String::from)); return out; }
        if self.virtual_view() { out.push(String::from(shown(&self.cwd))); return out; }
        if self.cwd.starts_with(&self.root) {
            for seg in self.cwd[self.root.len()..].split(|b| *b == b'/').filter(|s| !s.is_empty()) { out.push(String::from(shown(seg))); }
        }
        out
    }
}

/// Files' rating marks (`***`) as stars, tags as they are.
fn stars(badge: &str) -> String {
    let mut out = String::new();
    for part in badge.split_whitespace() {
        if !out.is_empty() { out.push_str("  "); }
        if !part.is_empty() && part.bytes().all(|b| b == b'*') { for _ in 0..part.len() { out.push('\u{2605}'); } } else { out.push_str(part); }
    }
    out
}

