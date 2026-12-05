// SPDX-License-Identifier: GPL-3.0-only
//! Folder tabs and split view, as Dolphin has them.
//!
//! Ctrl+T opens a tab on the folder shown, Ctrl+W closes it, Ctrl+Shift+T brings back the
//! last one closed, Ctrl+PageUp / Ctrl+PageDown and Alt+1..9 switch. A middle click on a
//! folder opens it in a tab behind this one. F3 splits the window into two folders side by
//! side; a click in the other pane makes it the active one, and keys act there.
//!
//! The folder shown (`App::cwd`, its listing, selection, history) is always the active
//! pane of the active tab. A switch puts that away in a [`Tab`] and brings another one
//! back, so every other part of Files works on one folder as it always did.
//!
//! With two or more tabs open, closing the window keeps them (`tabs`, in Files' own
//! folder) and the next Files opens them again. One tab keeps nothing, so Files starts
//! where it was asked to start.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use loom_core::session::{Session, Tab as Saved, MAX_TABS};
use sex_app::files::{self, Entry};
use sex_app::Window;

use crate::{at, base, meta, shown, App, ESC, TRASH};

/// Where Files keeps the open tabs between runs.
const TABS_FILE: &[u8] = b"tabs";
/// Most tabs remembered after they close.
const CLOSED_MAX: usize = 8;

/// One tab's place: its folder and how it was left there.
pub(crate) struct Tab {
    pub cwd: Vec<u8>,
    pub back: Vec<Vec<u8>>,
    pub forward: Vec<Vec<u8>>,
    pub sel: BTreeSet<Vec<u8>>,
    pub cursor: usize,
    pub scroll: i32,
}
impl Tab {
    fn at(cwd: Vec<u8>) -> Self { Tab { cwd, back: Vec::new(), forward: Vec::new(), sel: BTreeSet::new(), cursor: 0, scroll: 0 } }
}

/// The split view's other pane: its place and its listing, kept fresh while it shows.
pub(crate) struct Pane {
    pub tab: Tab,
    pub entries: Vec<Entry>,
    /// The other pane is on the right (the active one on the left).
    pub right: bool,
}

/// What a tab is called: its folder's name.
pub(crate) fn label(cwd: &[u8]) -> String {
    if cwd == b"/" { String::from("SexOS") } else { String::from(shown(base(cwd))) }
}

fn key(code: u8) -> sex_pdx::app_key::Key { sex_pdx::app_key::Key::new(code, false, false) }

impl App {
    /// The active place, put away: archives, disk images, network places and found
    /// lists are left first, so a tab always holds a real folder.
    fn tab_take(&mut self, window: &mut Window) -> Tab {
        for _ in 0..16 {
            if !(self.loom.inside.is_some() || self.loom.image.is_some() || self.loom.places.active()) { break; }
            self.key(window, key(ESC));
        }
        self.search = None;
        if self.found.is_some() { self.load(window); }
        Tab {
            cwd: self.cwd.clone(),
            back: core::mem::take(&mut self.gui.back),
            forward: core::mem::take(&mut self.gui.forward),
            sel: core::mem::take(&mut self.gui.sel),
            cursor: self.cursor,
            scroll: self.gui.scroll,
        }
    }

    /// Brings a place back as the folder shown.
    fn tab_bring(&mut self, window: &mut Window, t: Tab) {
        // Not a new step in this tab's history: Back stays what it was there.
        self.gui.stepping = t.cwd != self.gui.last_cwd;
        self.go(window, t.cwd);
        self.gui_observe(window);
        self.gui.stepping = false;
        self.gui.back = t.back;
        self.gui.forward = t.forward;
        self.cursor = t.cursor.min(self.entries.len().saturating_sub(1));
        let names: BTreeSet<&[u8]> = self.entries.iter().map(|e| e.name.as_slice()).collect();
        self.gui.sel = t.sel.into_iter().filter(|n| names.contains(n.as_slice())).collect();
        self.gui.anchor = self.cursor;
        self.gui.scroll = t.scroll;
        self.gui.follow = false;
    }

    /// Tabs as the strip shows them: (label, active).
    pub(crate) fn tab_labels(&self) -> Vec<(String, bool)> {
        if self.gui.tabs.len() < 2 { return Vec::new(); }
        self.gui.tabs.iter().enumerate().map(|(i, t)| {
            let active = i == self.gui.tab;
            (label(if active { &self.cwd } else { &t.cwd }), active)
        }).collect()
    }

    fn tabs_ready(&mut self) {
        if self.gui.tabs.is_empty() { self.gui.tabs.push(Tab::at(self.cwd.clone())); self.gui.tab = 0; }
    }

    /// Ctrl+T, or a middle click on a folder (`behind`: the new tab opens without showing).
    pub(crate) fn tab_new(&mut self, window: &mut Window, dir: Option<Vec<u8>>, behind: bool) {
        self.tabs_ready();
        if self.gui.tabs.len() >= MAX_TABS { self.status = alloc::format!("{} tabs are open: close one first.", MAX_TABS); return; }
        let dir = dir.unwrap_or_else(|| self.cwd.clone());
        if behind {
            let at_ = self.gui.tab + 1;
            self.gui.tabs.insert(at_, Tab::at(dir.clone()));
            sex_pdx::serial_record!("[files.app.tab.opened] count={} active={} dir={} behind=1", self.gui.tabs.len(), self.gui.tab + 1, shown(&dir));
            self.status = alloc::format!("Opened {} in a new tab.", label(&dir));
            return;
        }
        let mine = self.tab_take(window);
        let i = self.gui.tab;
        self.gui.tabs[i] = mine;
        self.gui.tabs.insert(i + 1, Tab::at(dir.clone()));
        self.gui.tab = i + 1;
        let t = Tab::at(dir);
        self.tab_bring(window, t);
        sex_pdx::serial_record!("[files.app.tab.opened] count={} active={} dir={} behind=0", self.gui.tabs.len(), self.gui.tab + 1, shown(&self.cwd));
    }

    /// Ctrl+PageUp / Ctrl+PageDown, Alt+1..9, or a click on a tab.
    pub(crate) fn tab_show(&mut self, window: &mut Window, to: usize) {
        if to == self.gui.tab || to >= self.gui.tabs.len() { return; }
        let mine = self.tab_take(window);
        let from = self.gui.tab;
        self.gui.tabs[from] = mine;
        self.gui.tab = to;
        let t = core::mem::replace(&mut self.gui.tabs[to], Tab::at(Vec::new()));
        self.tab_bring(window, t);
        sex_pdx::serial_record!("[files.app.tab.shown] count={} active={} dir={}", self.gui.tabs.len(), to + 1, shown(&self.cwd));
    }

    pub(crate) fn tab_step(&mut self, window: &mut Window, forward: bool) {
        let n = self.gui.tabs.len();
        if n < 2 { return; }
        let to = if forward { (self.gui.tab + 1) % n } else { (self.gui.tab + n - 1) % n };
        self.tab_show(window, to);
    }

    /// Ctrl+W, or a tab's close button. The last tab stays.
    pub(crate) fn tab_close(&mut self, window: &mut Window, which: usize) {
        let n = self.gui.tabs.len();
        if n < 2 || which >= n { return; }
        if which != self.gui.tab {
            let t = self.gui.tabs.remove(which);
            if which < self.gui.tab { self.gui.tab -= 1; }
            self.remember_closed(t);
        } else {
            let mine = self.tab_take(window);
            self.gui.tabs.remove(which);
            self.remember_closed(mine);
            let to = which.min(self.gui.tabs.len() - 1);
            self.gui.tab = to;
            let t = core::mem::replace(&mut self.gui.tabs[to], Tab::at(Vec::new()));
            self.tab_bring(window, t);
        }
        sex_pdx::serial_record!("[files.app.tab.closed] count={} active={} dir={}", self.gui.tabs.len(), self.gui.tab + 1, shown(&self.cwd));
        if self.gui.tabs.len() < 2 { self.tabs_save(window); }
    }

    fn remember_closed(&mut self, t: Tab) {
        self.gui.closed.push(t);
        if self.gui.closed.len() > CLOSED_MAX { self.gui.closed.remove(0); }
    }

    /// Ctrl+Shift+T: the last tab closed, back where it was.
    pub(crate) fn tab_reopen(&mut self, window: &mut Window) {
        self.tabs_ready();
        if self.gui.tabs.len() >= MAX_TABS { return; }
        let Some(t) = self.gui.closed.pop() else { self.status = "No closed tab to bring back.".into(); return };
        if files::stat(window, &at(&t.cwd)).map_or(true, |s| !s.dir) { self.status = alloc::format!("{} is gone.", shown(&t.cwd)); return; }
        let mine = self.tab_take(window);
        let i = self.gui.tab;
        self.gui.tabs[i] = mine;
        self.gui.tabs.insert(i + 1, Tab::at(Vec::new()));
        self.gui.tab = i + 1;
        self.tab_bring(window, t);
        sex_pdx::serial_record!("[files.app.tab.reopened] count={} active={} dir={}", self.gui.tabs.len(), self.gui.tab + 1, shown(&self.cwd));
    }

    /// F3: split the window into two folders, or back to one.
    pub(crate) fn split_toggle(&mut self, window: &mut Window) {
        if self.gui.pane.take().is_some() {
            sex_pdx::serial_record!("[files.app.split] on=0");
            return;
        }
        let mut pane = Pane { tab: Tab::at(self.cwd.clone()), entries: Vec::new(), right: true };
        self.pane_list(window, &mut pane);
        self.gui.pane = Some(pane);
        sex_pdx::serial_record!("[files.app.split] on=1 dir={}", shown(&self.cwd));
    }

    /// A click in the other pane: it becomes the active one, this one the other.
    pub(crate) fn split_focus(&mut self, window: &mut Window) {
        let Some(mut pane) = self.gui.pane.take() else { return };
        let mine = self.tab_take(window);
        let theirs = core::mem::replace(&mut pane.tab, mine);
        pane.right = !pane.right;
        self.tab_bring(window, theirs);
        self.pane_list(window, &mut pane);
        self.gui.pane = Some(pane);
        sex_pdx::serial_record!("[files.app.split.focus] dir={} other={}", shown(&self.cwd), shown(&self.gui.pane.as_ref().unwrap().tab.cwd));
    }

    fn pane_list(&mut self, window: &mut Window, pane: &mut Pane) {
        let mut list = files::list(window, &at(&pane.tab.cwd)).unwrap_or_default();
        list.retain(|e| e.name != TRASH && e.name != meta::FILE && !(e.name.first() == Some(&b'.') && (e.name.ends_with(b".part") || !self.gui.hidden)));
        list.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
        pane.entries = list;
    }

    /// Now and then: the other pane's folder may have changed under it. True when it did.
    pub(crate) fn pane_refresh(&mut self, window: &mut Window) -> bool {
        let Some(mut pane) = self.gui.pane.take() else { return false };
        let before: Vec<(Vec<u8>, u64)> = pane.entries.iter().map(|e| (e.name.clone(), e.size)).collect();
        self.pane_list(window, &mut pane);
        let changed = pane.entries.len() != before.len() || pane.entries.iter().zip(&before).any(|(e, b)| e.name != b.0 || e.size != b.1);
        self.gui.pane = Some(pane);
        changed
    }

    /// Keeps the open tabs for the next run when there are two or more; forgets them otherwise.
    pub(crate) fn tabs_save(&mut self, window: &mut Window) {
        if self.gui.tabs.len() < 2 {
            let _ = files::remove(window, TABS_FILE);
            return;
        }
        let tabs = self.gui.tabs.iter().enumerate().map(|(i, t)| {
            let (cwd, cursor, top) = if i == self.gui.tab { (&self.cwd, self.cursor, self.gui.scroll) } else { (&t.cwd, t.cursor, t.scroll) };
            Saved { path: cwd.clone(), cursor: cursor as u32, top: top.max(0) as u32 }
        }).collect();
        let Some(bytes) = (Session { active: self.gui.tab, tabs }).encode() else { return };
        if files::write(window, TABS_FILE, &bytes).is_ok() {
            sex_pdx::serial_record!("[files.app.tabs.saved] count={}", self.gui.tabs.len());
        }
    }

    /// At start: the tabs open when Files last closed, those still there and inside what
    /// this run was given.
    pub(crate) fn tabs_restore(&mut self, window: &mut Window) {
        let mut raw = alloc::vec![0u8; 6 + MAX_TABS * (10 + 4096)];
        let Ok(n) = files::read(window, TABS_FILE, &mut raw) else { return };
        let Some(saved) = Session::decode(&raw[..n]) else { return };
        let root = self.root.clone();
        let mut active = 0;
        let mut tabs = Vec::new();
        for (i, s) in saved.tabs.into_iter().enumerate() {
            let inside = root == b"/" || s.path == root || (s.path.starts_with(&root) && s.path.get(root.len()) == Some(&b'/'));
            if !inside || files::stat(window, &at(&s.path)).map_or(true, |st| !st.dir) { continue; }
            if i == saved.active { active = tabs.len(); }
            let mut t = Tab::at(s.path);
            t.cursor = s.cursor as usize;
            t.scroll = s.top as i32;
            tabs.push(t);
        }
        if tabs.len() < 2 { return; }
        let t = core::mem::replace(&mut tabs[active], Tab::at(Vec::new()));
        self.gui.tabs = tabs;
        self.gui.tab = active;
        self.tab_bring(window, t);
        sex_pdx::serial_record!("[files.app.tabs.restored] count={} active={} dir={}", self.gui.tabs.len(), active + 1, shown(&self.cwd));
    }
}

/// The other pane's folder, for its header.
pub(crate) fn pane_title(p: &Pane) -> String { label(&p.tab.cwd) }
