// SPDX-License-Identifier: GPL-3.0-only
//! Layout and painting. Everything is placed in pixels from the window size; the text
//! is Geist Mono cells, the chrome Geist Sans through `sex_theme::noir_chrome`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use quil_core::highlight::{self, Kind};
use quil_core::keymap::Keymap;
use quil_core::project::{self, Query};
use quil_core::vim;
use sex_theme::candy_ui::mix_rgb;
use sex_theme::noir_chrome::{self as ui, Canvas, Face, Ink, MenuItem, Rect, Touch};

use crate::*;

const PANEL_ROW: i32 = 34;

pub(crate) fn menu_item(r: &MenuRow) -> MenuItem<'_> {
    if r.cmd.is_none() && r.label.is_empty() { return MenuItem::SEPARATOR; }
    MenuItem { label: &r.label, shortcut: &r.keys, icon: r.icon, checked: r.checked, enabled: r.cmd.is_some() }
}

/// Syntax colours tuned for the Noir canvas.
fn color(k: Kind, text: u32) -> u32 {
    match k {
        Kind::Plain => text, Kind::Keyword => 0xFF7A_B2, Kind::Type => 0x7DD3_FC, Kind::String => 0xB5E8_A8, Kind::Number => 0xF5B9_7A,
        Kind::Comment => 0x6B74_89, Kind::Punct => 0x9AA4_B8, Kind::Function => 0xC4B5_FD,
    }
}

fn file_icon(name: &[u8]) -> &'static str { sex_icons::file_for(name, false) }

fn digits(mut n: usize) -> usize { let mut d = 1; while n >= 10 { n /= 10; d += 1; } d }

impl App {
    /// Places everything for a `w` x `h` window. [`App::draw`] calls it; tests may too.
    pub fn layout(&mut self, w: usize, h: usize) {
        let (w, h) = (w as i32, h as i32);
        let mut l = Layout { w, h, ..Layout::default() };
        l.toolbar = Rect::new(0, 0, w, TOOLBAR_H);
        let (bs, by) = (32, (TOOLBAR_H - 32) / 2);
        let mut x = 12;
        let groups: [&[Tool]; 4] = [&[Tool::Sidebar], &[Tool::New, Tool::Open, Tool::Save], &[Tool::Undo, Tool::Redo], &[Tool::Find, Tool::Replace]];
        for (gi, g) in groups.iter().enumerate() {
            if gi > 0 { x += 13; }
            for t in g.iter() { l.tools.push((Rect::new(x, by, bs, bs), *t)); x += bs + 2; }
        }
        let menu = Rect::new(w - 12 - bs, by, bs, bs);
        let pal_btn = Rect::new(menu.x - bs - 4, by, bs, bs);
        l.tools.push((pal_btn, Tool::Palette));
        l.tools.push((menu, Tool::Menu));
        let sw = (w / 3).clamp(180, 340);
        let mut sx = (w - sw) / 2;
        if sx < x + 16 { sx = x + 16; }
        l.search = if sx + sw <= pal_btn.x - 12 { Rect::new(sx, by, sw, bs) } else if pal_btn.x - 12 - (x + 16) >= 140 { Rect::new(x + 16, by, pal_btn.x - 12 - (x + 16), bs) } else { Rect::EMPTY };

        let body_y = TOOLBAR_H;
        let body_h = (h - TOOLBAR_H - STATUS_H).max(0);
        let mut ex = 0;
        if self.show_tree {
            let sw = self.sidebar_w.clamp(160, (w / 2).max(160));
            l.sidebar = Rect::new(0, body_y, sw, body_h);
            l.side_head = Rect::new(0, body_y, sw, SIDEBAR_HEAD);
            l.tree = Rect::new(0, body_y + SIDEBAR_HEAD, sw, body_h - SIDEBAR_HEAD);
            l.splitter = Rect::new(sw - 3, body_y, 7, body_h);
            ex = sw;
        }
        l.tab_strip = Rect::new(ex, body_y, w - ex, TABS_H);
        let bar_h = match self.bar.as_ref().map(|b| &b.mode) { Some(BarMode::Replace) => 84, Some(_) => 46, None => 0 };
        l.editor = Rect::new(ex, body_y + TABS_H, w - ex, (body_h - TABS_H - bar_h).max(0));
        l.bar = Rect::new(ex, l.editor.bottom(), w - ex, bar_h);
        l.status = Rect::new(0, h - STATUS_H, w, STATUS_H);
        let (cw, ch) = self.cell();
        let lh = ch + LEADING;
        l.cw = cw; l.ch = ch; l.lh = lh;
        let lines = self.tabs.list.get(self.tabs.active).and_then(|t| t.ed.buf.line_count()).unwrap_or(99_999);
        let gw = if self.numbers { (digits(lines).max(3) * cw) as i32 + 28 } else { 14 };
        l.gutter = Rect::new(l.editor.x, l.editor.y, gw, l.editor.h);
        l.track = Rect::new(l.editor.right() - 14, l.editor.y, 14, l.editor.h);
        l.text = Rect::new(l.gutter.right() + 8, l.editor.y + 6, (l.editor.w - gw - 8 - 16).max(cw as i32), (l.editor.h - 6).max(lh as i32));
        l.rows = (l.text.h as usize / lh).max(1);
        self.lay = l;
    }

    /// The pixel point's text offset, for a point in (or dragged past) the text area.
    pub(crate) fn offset_at(&mut self, x: i32, y: i32) -> usize {
        let (text, lh, cw) = (self.lay.text, self.lay.lh as i32, self.lay.cw as i32);
        let row = if y < text.y { 0 } else { ((y - text.y) / lh) as usize };
        let t = self.tab();
        let mut line = t.top;
        for _ in 0..row { let n = t.ed.buf.next_line(line); if n == line || (n >= t.ed.buf.len() && t.ed.buf.line_end(line) >= t.ed.buf.len()) { break; } line = n; }
        let want = (((x - text.x).max(0) + cw / 2) / cw) as usize + t.left;
        let end = t.ed.buf.line_end(line);
        let mut at = line;
        let mut dc = 0;
        while at < end {
            let wch = if t.ed.buf.byte(at) == Some(b'\t') { 4 - dc % 4 } else { 1 };
            if dc + wch > want || (wch > 1 && dc + wch / 2 >= want) { break; }
            dc += wch;
            at = t.ed.buf.next_char(at);
        }
        at
    }

    /// Paints the window into `px` (`w` x `h`, `0x00RRGGBB`).
    pub fn draw(&mut self, px: &mut [u32], w: usize, h: usize) {
        self.tab();
        // Keep the cursor in view before placing anything.
        self.layout(w, h);
        let rows = self.rows();
        let text_cols = (self.lay.text.w as usize / self.lay.cw).max(1);
        if self.follow {
            let t = self.tab();
            t.follow(rows);
            let c = t.ed.cursor();
            let ls = t.ed.buf.line_start(c);
            let line = t.ed.buf.slice(ls..c);
            let ccol = display_cols(&line);
            if ccol < t.left { t.left = ccol.saturating_sub(8); }
            if ccol >= t.left + text_cols { t.left = ccol + 8 - text_cols; }
        }
        let Some(mut c) = Canvas::new(px, w, h) else { return };
        let mut ink = self.ink.take().unwrap_or_default();
        let mut mono = self.mono.take().unwrap_or_else(Mono::new);
        c.fill(Rect::new(0, 0, w as i32, h as i32), self.pal.bg);
        self.draw_toolbar(&mut c, &mut ink);
        self.draw_sidebar(&mut c, &mut ink);
        self.draw_tabs(&mut c, &mut ink);
        self.draw_text(&mut c, &mut mono);
        if self.welcome() && self.lay.editor.h > 300 && self.lay.editor.w > 380 { self.draw_welcome(&mut c, &mut ink); } else { self.lay.welcome.clear(); }
        self.draw_bar(&mut c, &mut ink);
        self.draw_status(&mut c, &mut ink);
        self.draw_overlay(&mut c, &mut ink, &mut mono);
        self.draw_dialog(&mut c, &mut ink);
        if let Some(m) = &self.menu {
            let items: Vec<MenuItem> = m.rows.iter().map(menu_item).collect();
            ui::menu(&mut c, &mut ink, &self.pal, m.at, &items, m.hover);
        }
        self.ink = Some(ink);
        self.mono = Some(mono);
    }

    fn touch(&self, hit: Hit) -> Touch { Touch { hover: self.hover == hit, pressed: self.pressed == hit && self.hover == hit, active: false, disabled: false } }

    fn draw_toolbar(&mut self, c: &mut Canvas, ink: &mut Ink) {
        let pal = self.pal;
        ui::toolbar(c, &pal, self.lay.toolbar);
        let i = self.tabs.active;
        let ed = &self.tabs.list[i].ed;
        let modified = ed.modified();
        let mut last: Option<Rect> = None;
        for (r, t) in self.lay.tools.clone() {
            if let Some(p) = last { if r.x - p.right() > 8 && !matches!(t, Tool::Palette | Tool::Menu) { ui::divider(c, &pal, p.right() + 6, r.y, r.h); } }
            last = Some(r);
            let icon = match t {
                Tool::Sidebar => "menu", Tool::New => "plus", Tool::Open => "folder-open", Tool::Save => "save", Tool::Undo => "undo", Tool::Redo => "redo",
                Tool::Find => "search", Tool::Replace => "edit", Tool::Palette => "command", Tool::Menu => "more-vertical",
            };
            let mut touch = self.touch(Hit::Tool(t));
            touch.active = match t {
                Tool::Sidebar => self.show_tree,
                Tool::Find => self.bar.as_ref().is_some_and(|b| b.mode == BarMode::Find),
                Tool::Replace => self.bar.as_ref().is_some_and(|b| b.mode == BarMode::Replace),
                Tool::Menu => self.menu.as_ref().is_some_and(|m| m.main),
                _ => false,
            };
            touch.disabled = t == Tool::Save && !modified && !self.tabs.list[i].path.is_empty();
            ui::icon_button(c, ink, &pal, r, icon, touch);
            if t == Tool::Save && modified { c.round(Rect::new(r.right() - 9, r.y + 5, 6, 6), 3, pal.accent); }
        }
        if !self.lay.search.is_empty() {
            let r = self.lay.search;
            let hover = self.hover == Hit::SearchBox;
            c.ring(r, 8, 1, if hover { pal.rim_accent } else { pal.rim }, if hover { mix_rgb(pal.well, pal.text, 10) } else { pal.well });
            ink.icon(c, sex_icons::Kind::Line, "search", r.x + 10, r.y + (r.h - 14) / 2, 14, pal.text_dim);
            let hint = self.shortcut(Command::QuickOpen);
            let hw = ink.measure(Face::Regular, 11, &hint);
            let name = if self.root.is_empty() { String::from("Go to file") } else { format!("Go to file in {}", lossy(self.root.rsplit(|b| *b == b'/').next().unwrap_or(&self.root))) };
            ink.label(c, Rect::new(r.x + 32, r.y, r.w - 44 - hw, r.h), 0, 13, Face::Regular, pal.text_dim, &name);
            if r.w > 220 { ink.label(c, Rect::new(r.right() - hw - 12, r.y, hw + 4, r.h), 0, 11, Face::Medium, pal.text_disabled, &hint); }
        }
    }

    fn draw_sidebar(&mut self, c: &mut Canvas, ink: &mut Ink) {
        if !self.show_tree { return; }
        let pal = self.pal;
        let l = self.lay.clone();
        c.fill(l.sidebar, pal.panel);
        c.vline(l.sidebar.right() - 1, l.sidebar.y, l.sidebar.h, if self.hover == Hit::Splitter || self.drag == Drag::Splitter { pal.accent } else { pal.hairline });
        let title = if self.root.is_empty() { String::from("FILES") } else { lossy(self.root.rsplit(|b| *b == b'/').next().unwrap_or(&self.root)).to_uppercase() };
        ui::section_header(c, ink, &pal, Rect::new(l.side_head.x, l.side_head.y + 4, l.side_head.w - 40, l.side_head.h - 4), &title);
        let rr = Rect::new(l.side_head.right() - 36, l.side_head.y + 6, 26, 26);
        ui::icon_button(c, ink, &pal, rr, "folder-open", self.touch(Hit::OpenFolder));
        self.lay.open_folder = rr;
        let visible = (l.tree.h / ui::ROW_H).max(1) as usize;
        let n = self.tree.rows.len();
        self.tree_scroll = self.tree_scroll.min(n.saturating_sub(visible));
        self.lay.tree_first = self.tree_scroll;
        if n == 0 {
            ink.label(c, Rect::new(l.tree.x, l.tree.y + 8, l.tree.w, 24), 16, 13, Face::Regular, pal.text_dim, "No files here yet");
            let b = Rect::new(l.tree.x + 16, l.tree.y + 40, (l.tree.w - 32).min(180), 30);
            ui::text_button(c, ink, &pal, b, Some("folder-open"), "Open Folder…", false, self.touch(Hit::OpenFolder));
            self.lay.open_folder = b;
            return;
        }
        let active_path = self.tabs.list.get(self.tabs.active).map(|t| t.path.clone()).unwrap_or_default();
        for (k, i) in (self.tree_scroll..n).enumerate().take(visible) {
            let row = &self.tree.rows[i];
            let r = Rect::new(l.tree.x, l.tree.y + k as i32 * ui::ROW_H, l.tree.w, ui::ROW_H);
            let full = project::join(&self.root, &row.path);
            let selected = if self.focus == Focus::Tree { i == self.tree.selected } else { !row.dir && full == active_path };
            ui::tree_row(c, ink, &pal, r, row.depth, row.dir, row.open, &lossy(&row.name), file_icon(&row.name), selected, self.focus == Focus::Tree, self.hover == Hit::Tree(i));
        }
        let thumb_track = Rect::new(l.tree.right() - 12, l.tree.y, 10, l.tree.h);
        ui::scrollbar(c, &pal, thumb_track, n, visible, self.tree_scroll, false);
    }

    fn draw_tabs(&mut self, c: &mut Canvas, ink: &mut Ink) {
        let pal = self.pal;
        let strip = self.lay.tab_strip;
        c.fill(strip, pal.panel);
        c.hline(strip.x, strip.bottom() - 1, strip.w, pal.hairline);
        let mut x = strip.x + 6;
        let mut parts = Vec::new();
        let n = self.tabs.len();
        let room = strip.w - 6 - 40;
        let want: Vec<i32> = self.tabs.list.iter().map(|t| ui::tab_width(ink, &lossy(t.name()))).collect();
        let total: i32 = want.iter().sum();
        let squeeze = total > room && n > 0;
        for i in 0..n {
            let t = &self.tabs.list[i];
            let tw = if squeeze { (room / n as i32).max(60) } else { want[i] };
            let r = Rect::new(x, strip.y, tw, strip.h - 1);
            if r.x > strip.right() - 40 { parts.push(ui::TabParts { tab: Rect::EMPTY, close: Rect::EMPTY }); continue; }
            let p = ui::doc_tab(c, ink, &pal, r, &lossy(t.name()), file_icon(t.name()), i == self.tabs.active, t.ed.modified(), self.touch(Hit::Tab(i)), self.hover == Hit::TabClose(i));
            parts.push(p);
            x += tw;
        }
        // The active tab's body joins the text below.
        if let Some(p) = parts.get(self.tabs.active) { if !p.tab.is_empty() { c.fill(Rect::new(p.tab.x, strip.bottom() - 1, p.tab.w, 1), pal.bg); } }
        let nt = Rect::new((x + 4).min(strip.right() - 34), strip.y + 7, 26, 26);
        ui::icon_button(c, ink, &pal, nt, "plus", self.touch(Hit::NewTab));
        self.lay.tabs = parts;
        self.lay.new_tab = nt;
    }

    fn draw_text(&mut self, c: &mut Canvas, mono: &mut Mono) {
        let pal = self.pal;
        let l = self.lay.clone();
        let (cw, ch, lh) = (l.cw, l.ch, l.lh);
        let rows = l.rows;
        let text_cols = (l.text.w as usize / cw).max(1);
        let gutter_bg = mix_rgb(pal.bg, pal.panel, 120);
        c.fill(l.gutter, gutter_bg);
        let vim_block = self.keymap == Keymap::Vim && self.vim.block_cursor();
        let numbers = self.numbers;
        let focused = self.focus == Focus::Editor || self.focus == Focus::Bar;
        let find = self.find.clone();
        let fold = self.bar.as_ref().is_none_or(|b| b.fold);
        let show_hits = find.len() >= 2 && self.bar.is_some();
        let i = self.tabs.active;
        let t = &self.tabs.list[i];
        let first_line = t.ed.buf.line_of(t.top);
        let primary_line = t.ed.buf.line_start(t.ed.cursor());
        let mut sels: Vec<(usize, usize)> = t.ed.sels.iter().map(|s| (s.start(), s.end())).collect();
        sels.sort_unstable();
        let has_sel = sels.iter().any(|s| s.0 != s.1);
        let heads: Vec<usize> = { let mut v: Vec<usize> = t.ed.sels.iter().map(|s| s.head).collect(); v.sort_unstable(); v };
        let lang = t.lang;
        let left = t.left;
        let sel_bg = mix_rgb(pal.bg, pal.accent, if focused { 92 } else { 50 });
        let cur_bg = mix_rgb(pal.bg, pal.text, 9);
        let hit_bg = mix_rgb(pal.bg, pal.honey, 80);
        let mut spans = Vec::new();
        let mut line = t.top;
        let mut in_comment = false;
        let mut cursors: Vec<(usize, i32)> = Vec::new();
        let mut shown = 0usize;
        for r in 0..rows {
            let y = l.text.y + (r * lh) as i32;
            let end = t.ed.buf.line_end(line);
            let shown_end = end.min(line + 4096);
            let bytes = t.ed.buf.slice(line..shown_end);
            let is_cur = line == primary_line;
            if is_cur && !has_sel {
                c.fill(Rect::new(l.text.x - 8, y, l.editor.right() - l.text.x + 8, lh as i32), cur_bg);
                c.fill(Rect::new(l.gutter.x, y, l.gutter.w, lh as i32), mix_rgb(gutter_bg, pal.text, 9));
            }
            if numbers {
                let label = match first_line { Some(n) => format!("{}", n + r + 1), None => String::from("·") };
                let nx = l.gutter.right() - 14 - (label.len() * cw) as i32;
                let fg = if is_cur { pal.text } else { mix_rgb(gutter_bg, pal.text_dim, 170) };
                for (k, chr) in label.chars().enumerate() { cell(c, mono, chr, nx + (k * cw) as i32, y + 2, (cw, ch), fg); }
            }
            in_comment = highlight::line(lang, &bytes, in_comment, &mut spans);
            let hits: Vec<usize> = if show_hits { project::matches(&bytes, &Query { needle: find.clone(), fold_case: fold, whole_word: false }) } else { Vec::new() };
            let mut dc = 0usize;
            let mut k = 0usize;
            let mut si = 0;
            while k < bytes.len() {
                let off = line + k;
                let clen = match bytes[k] { 0..=0x7F => 1, 0xC0..=0xDF => 2, 0xE0..=0xEF => 3, _ => 4 }.min(bytes.len() - k);
                let chr = core::str::from_utf8(&bytes[k..k + clen]).ok().and_then(|s| s.chars().next()).unwrap_or('\u{FFFD}');
                while si < spans.len() && spans[si].1 <= k { si += 1; }
                let fg = if si < spans.len() && spans[si].0 <= k { color(spans[si].2, pal.text) } else { pal.text };
                let selected = in_sels(&sels, off);
                let hit = hits.iter().any(|h| k >= *h && k < h + find.len());
                if heads.binary_search(&off).is_ok() { cursors.push((dc, y)); }
                let width = if chr == '\t' { 4 - dc % 4 } else { 1 };
                if dc + width > left && dc < left + text_cols {
                    let x = l.text.x + (dc.max(left) - left) as i32 * cw as i32;
                    let wpx = ((dc + width).min(left + text_cols) - dc.max(left)) as i32 * cw as i32;
                    if selected { c.fill(Rect::new(x, y, wpx, lh as i32), sel_bg); } else if hit { c.round(Rect::new(x, y + 1, wpx, lh as i32 - 2), 3, hit_bg); }
                    if chr != '\t' && chr != ' ' && dc >= left { cell(c, mono, chr, x, y + 2, (cw, ch), fg); }
                }
                dc += width;
                k += clen;
            }
            // A selected line break shows as a little block, as in Kate.
            if shown_end == end && end < t.ed.buf.len() && in_sels(&sels, end) && dc >= left && dc < left + text_cols {
                c.fill(Rect::new(l.text.x + (dc - left) as i32 * cw as i32, y, (cw / 2) as i32, lh as i32), sel_bg);
            }
            if heads.binary_search(&(line + bytes.len())).is_ok() && shown_end == end { cursors.push((dc, y)); }
            shown += 1;
            if end >= t.ed.buf.len() { break; }
            line = end + 1;
        }
        let mut caret_at = None;
        if focused || self.menu.is_some() {
            for (dc, y) in cursors {
                if dc < left || dc >= left + text_cols + 1 { continue; }
                let x = l.text.x + (dc - left) as i32 * cw as i32;
                if caret_at.is_none() { caret_at = Some((x, y + lh as i32)); }
                if vim_block { c.fill(Rect::new(x, y + lh as i32 - 4, cw as i32, 3), pal.accent); } else { c.fill(Rect::new(x - 1, y + 1, 2, lh as i32 - 2), pal.accent); }
            }
        }
        self.caret_at = caret_at;
        // The scroll bar: lines when the index knows them, else bytes.
        let (total, first) = match (t.ed.buf.line_count(), first_line) {
            (Some(n), Some(f)) => (n + rows.saturating_sub(1), f),
            _ => { let len = t.ed.buf.len().max(1); (len / 64 + rows, t.top / 64) }
        };
        let _ = shown;
        let hover = matches!(self.hover, Hit::Thumb | Hit::Track) || matches!(self.drag, Drag::Thumb(_));
        self.lay.thumb = ui::scrollbar(c, &pal, l.track, total, rows, first, hover);
        // Hairline under a horizontally scrolled view's left edge.
        if left > 0 { c.vline(l.text.x - 2, l.editor.y, l.editor.h, pal.hairline); }
    }

    fn draw_welcome(&mut self, c: &mut Canvas, ink: &mut Ink) {
        let pal = self.pal;
        let e = self.lay.editor;
        let (w, h) = (380, 320);
        let r = Rect::new(e.x + (e.w - w) / 2, e.y + ((e.h - h) / 2).max(16), w, h);
        ui::panel(c, &pal, r);
        ink.icon(c, sex_icons::Kind::App, "quil", r.x + (w - 64) / 2, r.y + 24, 64, pal.text);
        ink.centered(c, Rect::new(r.x, r.y + 96, w, 30), 22, Face::SemiBold, pal.text, "Quil");
        ink.centered(c, Rect::new(r.x, r.y + 126, w, 20), 13, Face::Regular, pal.text_dim, "Write, code and take notes. Start typing, or:");
        let mut btns = Vec::new();
        let items = [("New Document", "plus", Command::NewTab), ("Open File…", "file-text", Command::Open), ("Open Folder…", "folder-open", Command::OpenFolder)];
        for (k, (label, icon, cmd)) in items.iter().enumerate() {
            let b = Rect::new(r.x + 70, r.y + 160 + k as i32 * 40, w - 140, 32);
            let mut t = self.touch(Hit::Welcome(k));
            t.active = false;
            ui::text_button(c, ink, &pal, b, Some(icon), label, k == 0, t);
            btns.push((b, *cmd));
        }
        let hint = format!("{}  Go to file      {}  All commands", self.shortcut(Command::QuickOpen), self.shortcut(Command::Palette));
        ink.centered(c, Rect::new(r.x, r.bottom() - 34, w, 20), 11, Face::Medium, pal.text_disabled, &hint);
        self.lay.welcome = btns;
    }

    fn draw_bar(&mut self, c: &mut Canvas, ink: &mut Ink) {
        let Some(bar) = self.bar.clone() else { self.lay.bar_btns.clear(); return };
        let pal = self.pal;
        let r = self.lay.bar;
        c.fill(r, pal.panel);
        c.hline(r.x, r.y, r.w, pal.hairline);
        let fw = (r.w * 2 / 5).clamp(200, 420);
        let mut btns = Vec::new();
        let focused = self.focus == Focus::Bar;
        let f0 = Rect::new(r.x + 12, r.y + 8, fw, 30);
        let (icon, placeholder) = match bar.mode { BarMode::Goto => ("arrow-right", "Go to line number"), _ => ("search", "Find") };
        ui::text_field(c, ink, &pal, f0, Some(icon), &bar.find, placeholder, (focused && bar.field == 0).then_some(bar.find.len()));
        let mut x = f0.right() + 8;
        let close = Rect::new(r.right() - 40, r.y + 8, 30, 30);
        match bar.mode {
            BarMode::Goto => {
                let go = Rect::new(x, r.y + 8, 64, 30);
                ui::text_button(c, ink, &pal, go, None, "Go", true, self.touch(Hit::BarBtn(BarBtn::Go)));
                btns.push((go, BarBtn::Go));
                let lines = self.tabs.list[self.tabs.active].ed.buf.line_count().map_or(String::new(), |n| format!("{n} lines"));
                ink.label(c, Rect::new(go.right() + 12, r.y + 8, 200, 30), 0, 12, Face::Regular, pal.text_dim, &lines);
            }
            _ => {
                for (b, icon) in [(BarBtn::Prev, "chevron-up"), (BarBtn::Next, "chevron-down")] {
                    let br = Rect::new(x, r.y + 8, 30, 30);
                    ui::icon_button(c, ink, &pal, br, icon, self.touch(Hit::BarBtn(b)));
                    btns.push((br, b));
                    x += 32;
                }
                let aa = Rect::new(x + 4, r.y + 8, 36, 30);
                let mut t = self.touch(Hit::BarBtn(BarBtn::Fold));
                t.active = !bar.fold;
                if t.active || t.hover { sex_theme::candy_ui::draw_candy_button(c.px, c.w, c.h, aa.x, aa.y, aa.w, aa.h, 7, if t.active { sex_theme::candy_ui::ButtonStyle::Active } else { sex_theme::candy_ui::ButtonStyle::Subtle }, if t.hover { sex_theme::candy_ui::ButtonState::Hover } else { sex_theme::candy_ui::ButtonState::Rest }, &pal); }
                ink.centered(c, aa, 13, Face::SemiBold, if t.active { pal.text } else { pal.text_dim }, "Aa");
                btns.push((aa, BarBtn::Fold));
                let count = match bar.count {
                    _ if bar.find.is_empty() => String::new(),
                    Some((_, 0)) => String::from("No matches"),
                    Some((0, n)) => format!("{n} matches"),
                    Some((k, n)) => format!("{k} of {n}"),
                    None => String::new(),
                };
                let warn = matches!(bar.count, Some((_, 0))) && !bar.find.is_empty();
                ink.label(c, Rect::new(aa.right() + 10, r.y + 8, 140, 30), 0, 12, Face::Medium, if warn { pal.honey } else { pal.text_dim }, &count);
                if warn { c.ring(f0, 7, 1, pal.honey, pal.well); ui::text_field(c, ink, &pal, f0.inset(1, 1), Some(icon), &bar.find, placeholder, (focused && bar.field == 0).then_some(bar.find.len())); }
                if bar.mode == BarMode::Replace {
                    let f1 = Rect::new(r.x + 12, r.y + 46, fw, 30);
                    ui::text_field(c, ink, &pal, f1, Some("edit"), &bar.with, "Replace with", (focused && bar.field == 1).then_some(bar.with.len()));
                    let mut bx = f1.right() + 8;
                    for (b, label) in [(BarBtn::Replace, "Replace"), (BarBtn::ReplaceAll, "Replace All")] {
                        let bw = ui::text_button_width(ink, false, label);
                        let br = Rect::new(bx, r.y + 46, bw, 30);
                        ui::text_button(c, ink, &pal, br, None, label, false, self.touch(Hit::BarBtn(b)));
                        btns.push((br, b));
                        bx += bw + 6;
                    }
                    self.lay.fields[1] = f1;
                }
            }
        }
        ui::icon_button(c, ink, &pal, close, "close", self.touch(Hit::BarBtn(BarBtn::Close)));
        btns.push((close, BarBtn::Close));
        self.lay.fields[0] = f0;
        if bar.mode != BarMode::Replace { self.lay.fields[1] = Rect::EMPTY; }
        self.lay.bar_btns = btns;
    }

    fn draw_status(&mut self, c: &mut Canvas, ink: &mut Ink) {
        let pal = self.pal;
        let bar = self.lay.status;
        ui::status_bar(c, &pal, bar);
        let t = &self.tabs.list[self.tabs.active];
        let cur = t.ed.cursor();
        let ln = t.ed.buf.line_of(cur).map_or(String::from("?"), |n| format!("{}", n + 1));
        let col = t.ed.buf.column(cur) + 1;
        let sel: usize = t.ed.sels.iter().map(|s| s.end() - s.start()).sum();
        let pos = if t.ed.sels.len() > 1 { format!("{} cursors", t.ed.sels.len()) } else if sel > 0 { format!("Ln {ln}, Col {col} ({sel} selected)") } else { format!("Ln {ln}, Col {col}") };
        let lang = String::from(t.lang.name());
        let zoom = format!("{}%", ZOOMS[self.zoom].1 * 100 / ZOOMS[ZOOM_DEFAULT].1);
        let indexing = !t.ed.buf.indexed();
        let mut right = bar.right() - 8;
        let mut items = Vec::new();
        for (text, item) in [(String::from(keys_name(self.keymap)), StatusItem::Keys), (zoom, StatusItem::Zoom), (String::from("UTF-8"), StatusItem::Indent), (lang, StatusItem::Lang), (pos, StatusItem::Position)] {
            let r = ui::status_item(c, ink, &pal, bar, right, &text, self.hover == Hit::Status(item));
            items.push((r, item));
            right = r.x - 2;
        }
        self.lay.status_items = items;
        let (msg, fg) = if self.keymap == Keymap::Vim {
            let m = if matches!(self.vim.mode, vim::Mode::Command | vim::Mode::Search) { format!("{}{}", if self.vim.mode == vim::Mode::Command { ":" } else { "/" }, self.vim.cmdline) } else { format!("{}  {}", self.vim.label(), self.status) };
            (m, pal.accent)
        } else if indexing {
            (format!("Counting lines… {}", self.status), pal.text_dim)
        } else { (self.status.clone(), pal.text_dim) };
        let lead = if t.ed.modified() { "●" } else { "" };
        let mut x = bar.x + 12;
        if !lead.is_empty() { x = ink.text(c, x, bar.y + (bar.h - ink.line_height(Face::Regular, 12)) / 2, 20, 12, Face::Regular, pal.accent, lead) + 6; }
        ink.label(c, Rect::new(x, bar.y, right - x - 8, bar.h), 0, 12, Face::Regular, fg, &msg);
    }

    fn draw_overlay(&mut self, c: &mut Canvas, ink: &mut Ink, mono: &mut Mono) {
        self.lay.overlay = Rect::EMPTY;
        self.lay.overlay_rows.clear();
        if matches!(self.overlay, Overlay::None) { return; }
        let pal = self.pal;
        let w = (self.lay.w - 80).clamp(300, 680);
        let x = (self.lay.w - w) / 2;
        let y = TOOLBAR_H + 8;
        let max_rows = (((self.lay.h - y - 120) / PANEL_ROW).max(3) as usize).min(10);
        // (left text, right text, icon, selected) per row, plus extra lines under the field.
        let mut rows: Vec<(String, String, &'static str, bool, usize)> = Vec::new();
        let mut extra: Vec<(String, bool)> = Vec::new();
        let (placeholder, query, second): (&str, String, Option<(String, bool)>) = match &self.overlay {
            Overlay::None => return,
            Overlay::Palette { query, sel } => {
                let ranked = palette_rank(query);
                let first = sel.saturating_sub(max_rows - 1);
                for (k, cmd) in ranked.iter().enumerate().skip(first).take(max_rows) {
                    let (group, name) = cmd.name().split_once(": ").unwrap_or(("", cmd.name()));
                    let keys = self.shortcut(*cmd);
                    rows.push((String::from(name), if keys.is_empty() { String::from(group) } else { keys }, "", k == *sel, k));
                }
                ("Type a command", query.clone(), None)
            }
            Overlay::QuickOpen { query, sel, files } => {
                let ranked = fuzzy::rank(query, files, 200);
                let first = sel.saturating_sub(max_rows - 1);
                for (k, (i, _)) in ranked.iter().enumerate().skip(first).take(max_rows) {
                    let f = &files[*i];
                    let (dir, name) = match f.iter().rposition(|b| *b == b'/') { Some(p) => (lossy(&f[..p]), lossy(&f[p + 1..])), None => (String::new(), lossy(f)) };
                    rows.push((name, dir, file_icon(f), k == *sel, k));
                }
                if files.is_empty() { extra.push((String::from("No files in this folder yet. Open a folder from the sidebar."), false)); }
                ("Go to file", query.clone(), None)
            }
            Overlay::Search { query, with, field, hits, sel, note } => {
                let first = sel.saturating_sub(max_rows.saturating_sub(2));
                for (k, hit) in hits.iter().enumerate().skip(first).take(max_rows.saturating_sub(1)) {
                    rows.push((format!("{}", lossy(&hit.preview).trim()), format!("{}:{}", lossy(&hit.path), hit.line + 1), "search", k == *sel, k));
                }
                extra.push((if note.is_empty() { String::from("Enter searches the folder. Tab: replace field. Ctrl+A replaces in every file.") } else { note.clone() }, false));
                ("Search in folder", query.clone(), Some((with.clone(), *field == 1)))
            }
            Overlay::List { title, query, sel, items } => {
                let ranked = crate::list_rank(query, items);
                let first = sel.saturating_sub(max_rows - 1);
                for (k, (_, it)) in ranked.iter().enumerate().skip(first).take(max_rows) {
                    rows.push((it.label.clone(), it.detail.clone(), it.icon, k == *sel, k));
                }
                if ranked.is_empty() { extra.push((String::from("Nothing matches"), false)); }
                (*title, query.clone(), None)
            }
        };
        let field_h = 40;
        let mut h = 12 + field_h + 8;
        if second.is_some() { h += field_h + 8; }
        h += extra.len() as i32 * 24 + rows.len() as i32 * PANEL_ROW + if rows.is_empty() && extra.is_empty() { 0 } else { 8 };
        let r = Rect::new(x, y, w, h);
        ui::panel(c, &pal, r);
        let f = Rect::new(x + 12, y + 12, w - 24, field_h);
        let first_focus = second.as_ref().is_none_or(|s| !s.1);
        ui::text_field(c, ink, &pal, f, Some(if matches!(self.overlay, Overlay::Palette { .. }) { "command" } else { "search" }), &query, placeholder, first_focus.then_some(query.len()));
        let mut yy = f.bottom() + 8;
        if let Some((with, on)) = &second {
            let f2 = Rect::new(x + 12, yy, w - 24, field_h);
            ui::text_field(c, ink, &pal, f2, Some("edit"), with, "Replace with (optional)", on.then_some(with.len()));
            yy = f2.bottom() + 8;
        }
        for (line, _) in &extra { ink.label(c, Rect::new(x + 14, yy, w - 28, 24), 2, 12, Face::Regular, pal.text_dim, line); yy += 24; }
        let mono_rows = matches!(self.overlay, Overlay::Search { .. });
        for (left, right, icon, selected, idx) in rows {
            let rr = Rect::new(x + 6, yy, w - 12, PANEL_ROW);
            let hover = self.hover == Hit::Overlay(idx);
            if selected { c.round(rr, 7, mix_rgb(pal.card, pal.accent, 110)); } else if hover { c.round(rr, 7, mix_rgb(pal.card, pal.text, 14)); }
            let mut tx = rr.x + 12;
            if !icon.is_empty() {
                let kind = if matches!(icon, "search" | "list" | "edit" | "warning") { sex_icons::Kind::Line } else { sex_icons::Kind::File };
                ink.icon(c, kind, icon, tx, rr.y + (PANEL_ROW - 16) / 2, 16, if selected { pal.text } else { pal.text_dim });
                tx += 26;
            }
            let rw = ink.measure(Face::Regular, 12, &right).min(rr.w / 2);
            if mono_rows {
                let (cw, ch) = (7usize, 15usize);
                let cols = ((rr.right() - rw - 20 - tx) / cw as i32).max(0) as usize;
                for (k, chr) in left.chars().take(cols).enumerate() { cell(c, mono, chr, tx + (k * cw) as i32, rr.y + (PANEL_ROW - ch as i32) / 2, (cw, ch), pal.text); }
            } else {
                ink.label(c, Rect::new(tx, rr.y, rr.right() - rw - 20 - tx, rr.h), 0, 13, Face::Medium, pal.text, &left);
            }
            ink.label(c, Rect::new(rr.right() - rw - 12, rr.y, rw + 4, rr.h), 0, 12, Face::Regular, if selected { pal.text } else { pal.text_dim }, &right);
            self.lay.overlay_rows.push((rr, idx));
            yy += PANEL_ROW;
        }
        self.lay.overlay = r;
        self.lay.overlay_field = f;
    }

    fn draw_dialog(&mut self, c: &mut Canvas, ink: &mut Ink) {
        self.lay.dialog_btns.clear();
        let Some(d) = &self.dialog else { return };
        let pal = self.pal;
        c.tint(Rect::new(0, 0, self.lay.w, self.lay.h), 0x000000, 130);
        let (w, h) = (460, 184);
        let r = Rect::new((self.lay.w - w) / 2, (self.lay.h - h) / 3, w, h);
        ui::panel(c, &pal, r);
        let name = self.tabs.list.get(d.tab).map(|t| lossy(t.name())).unwrap_or_default();
        // KDE's wording (sex_app::doc::UNSAVED_TITLE / unsaved_message).
        ink.icon(c, sex_icons::Kind::Line, "warning", r.x + 22, r.y + 24, 22, pal.honey);
        ink.label(c, Rect::new(r.x + 56, r.y + 18, w - 72, 32), 0, 15, Face::SemiBold, pal.text, "Close Document");
        ink.label(c, Rect::new(r.x + 56, r.y + 50, w - 72, 22), 0, 13, Face::Regular, pal.text_dim, &format!("The document “{name}” has been modified."));
        ink.label(c, Rect::new(r.x + 56, r.y + 72, w - 72, 22), 0, 13, Face::Regular, pal.text_dim, "Do you want to save your changes or discard them?");
        let by = r.bottom() - 48;
        let mut btns = Vec::new();
        let mut x = r.right() - 16;
        for (k, label) in [(0usize, "Save"), (2, "Cancel"), (1, "Discard")] {
            let bw = ui::text_button_width(ink, false, label).max(84);
            x -= bw;
            let br = Rect::new(x, by, bw, 32);
            ui::text_button(c, ink, &pal, br, None, label, k == 0, self.touch(Hit::Dialog(k)));
            btns.push((k, br));
            x -= 8;
        }
        btns.sort_by_key(|b| b.0);
        self.lay.dialog = r;
        self.lay.dialog_btns = btns.into_iter().map(|b| b.1).collect();
    }
}

/// One Geist Mono character with its cell's top-left at (x, y).
pub(crate) fn cell(c: &mut Canvas, mono: &mut Mono, chr: char, x: i32, y: i32, size: (usize, usize), fg: u32) {
    if chr == ' ' { return; }
    let (w, h) = size;
    let cover = mono.cell(chr, size);
    for row in 0..h {
        let py = y + row as i32;
        if py < 0 || py >= c.h as i32 { continue; }
        for col in 0..w {
            let a = cover[row * w + col];
            if a == 0 { continue; }
            let pxx = x + col as i32;
            if pxx < 0 || pxx >= c.w as i32 { continue; }
            let i = py as usize * c.w + pxx as usize;
            c.px[i] = mix_rgb(c.px[i], fg, a);
        }
    }
}
