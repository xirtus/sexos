// SPDX-License-Identifier: GPL-3.0-only
//! The mouse: what is under it, clicks, drags, the wheel and menus.

use alloc::vec::Vec;
use quil_core::fuzzy;
use quil_core::keymap::Command;
use quil_core::project;
use sex_theme::noir_chrome::{self as ui, MenuItem, Rect};

use crate::*;

/// Clicks this close in time (ms) and place (px) make a double or triple click.
const MULTI_MS: u64 = 450;
const MULTI_PX: i32 = 5;

impl App {
    /// What is at window point (x, y), from the last layout.
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        let l = &self.lay;
        if let Some(m) = &self.menu {
            let items: Vec<MenuItem> = m.rows.iter().map(draw::menu_item).collect();
            return ui::menu_hit(m.at, &items, x, y).map_or(Hit::None, Hit::Menu);
        }
        if self.dialog.is_some() {
            return l.dialog_btns.iter().position(|r| r.contains(x, y)).map_or(Hit::None, Hit::Dialog);
        }
        if !l.overlay.is_empty() {
            if l.overlay_field.contains(x, y) { return Hit::OverlayField; }
            return l.overlay_rows.iter().find(|(r, _)| r.contains(x, y)).map_or(Hit::None, |(_, i)| Hit::Overlay(*i));
        }
        if l.toolbar.contains(x, y) {
            if let Some((_, t)) = l.tools.iter().find(|(r, _)| r.contains(x, y)) { return Hit::Tool(*t); }
            if l.search.contains(x, y) { return Hit::SearchBox; }
            return Hit::None;
        }
        if l.status.contains(x, y) {
            return l.status_items.iter().find(|(r, _)| r.contains(x, y)).map_or(Hit::None, |(_, s)| Hit::Status(*s));
        }
        if self.show_tree {
            if l.splitter.contains(x, y) { return Hit::Splitter; }
            if l.sidebar.contains(x, y) {
                if l.open_folder.contains(x, y) { return Hit::OpenFolder; }
                if l.tree.contains(x, y) {
                    let i = l.tree_first + ((y - l.tree.y) / ui::ROW_H) as usize;
                    return if i < self.tree.rows.len() { Hit::Tree(i) } else { Hit::TreeEmpty };
                }
                return Hit::SidebarHead;
            }
        }
        if l.tab_strip.contains(x, y) {
            if l.new_tab.contains(x, y) { return Hit::NewTab; }
            for (i, p) in l.tabs.iter().enumerate() {
                if p.close.contains(x, y) { return Hit::TabClose(i); }
                if p.tab.contains(x, y) { return Hit::Tab(i); }
            }
            return Hit::TabStrip;
        }
        if l.bar.contains(x, y) {
            if let Some((_, b)) = l.bar_btns.iter().find(|(r, _)| r.contains(x, y)) { return Hit::BarBtn(*b); }
            if let Some(i) = l.fields.iter().position(|r| r.contains(x, y)) { return Hit::BarField(i); }
            return Hit::None;
        }
        if let Some((k, _)) = l.welcome.iter().enumerate().find(|(_, (r, _))| r.contains(x, y)) { return Hit::Welcome(k); }
        if l.editor.contains(x, y) {
            if l.thumb.contains(x, y) { return Hit::Thumb; }
            if l.track.contains(x, y) && !l.thumb.is_empty() { return Hit::Track; }
            if l.gutter.contains(x, y) { return Hit::Gutter; }
            return Hit::Text;
        }
        Hit::None
    }

    /// Handles one pointer event; true when the window should be painted again.
    pub fn pointer(&mut self, p: PtrIn, h: &mut dyn Host) -> bool {
        match p.kind {
            PtrKind::Leave => { let changed = self.hover != Hit::None; self.hover = Hit::None; changed }
            PtrKind::Move => self.moved(p),
            PtrKind::Wheel(steps) => { self.wheel(p, steps); true }
            PtrKind::Up(_) => {
                let was = self.drag != Drag::None || self.pressed != Hit::None;
                self.drag = Drag::None;
                self.pressed = Hit::None;
                was
            }
            PtrKind::Down(button) => { self.down(p, button, h); true }
        }
    }

    fn moved(&mut self, p: PtrIn) -> bool {
        match self.drag {
            Drag::Text | Drag::Gutter if p.left_held => { self.drag_text(p); return true; }
            Drag::Splitter if p.left_held => { self.sidebar_w = p.x.clamp(160, (self.lay.w / 2).max(160)); return true; }
            Drag::Thumb(grab) if p.left_held => { self.drag_thumb(p.y - grab); return true; }
            _ => {}
        }
        let hit = self.hit(p.x, p.y);
        if let (Some(m), Hit::Menu(i)) = (self.menu.as_mut(), hit) { m.hover = Some(i); }
        if hit != self.hover { self.hover = hit; return true; }
        false
    }

    fn wheel(&mut self, p: PtrIn, steps: i32) {
        if self.menu.is_some() || self.dialog.is_some() { return; }
        let l = &self.lay;
        if !l.overlay.is_empty() {
            let d = -steps.signum() as isize;
            match &mut self.overlay {
                Overlay::Palette { sel, .. } | Overlay::QuickOpen { sel, .. } | Overlay::Search { sel, .. } | Overlay::List { sel, .. } => *sel = (*sel as isize + d).max(0) as usize,
                Overlay::None => {}
            }
            return;
        }
        if self.show_tree && l.sidebar.contains(p.x, p.y) {
            self.tree_scroll = (self.tree_scroll as isize - steps as isize * 3).max(0) as usize;
            return;
        }
        if l.editor.contains(p.x, p.y) {
            let rows = self.rows() as isize;
            if p.ctrl { self.run_quiet(if steps > 0 { Command::ZoomIn } else { Command::ZoomOut }); return; }
            let t = self.tab();
            if p.shift { t.left = (t.left as isize - steps as isize * 6).max(0) as usize; return; }
            t.scroll(-(steps as isize) * 3.min(rows));
            self.unfollow();
        }
    }

    /// Zoom and similar commands that need no host.
    fn run_quiet(&mut self, c: Command) {
        match c { Command::ZoomIn => self.zoom = (self.zoom + 1).min(ZOOMS.len() - 1), Command::ZoomOut => self.zoom = self.zoom.saturating_sub(1), _ => {} }
    }

    /// After scrolling by wheel or bar the view stays where it was put, as in Kate:
    /// the cursor keeps its place, and the next key brings the view back to it.
    fn unfollow(&mut self) { self.follow = false; }

    fn drag_thumb(&mut self, thumb_y: i32) {
        let l = self.lay.clone();
        let rows = self.rows();
        let t = self.tab();
        let span = (l.track.h - l.thumb.h).max(1);
        let frac = ((thumb_y - l.track.y).clamp(0, span)) as i64;
        match t.ed.buf.line_count() {
            Some(n) => {
                let first = (frac * n.saturating_sub(1) as i64 / span as i64) as usize;
                let first = first.min(n.saturating_sub(rows.min(n)));
                if let Some(at) = t.ed.buf.offset_of_line(first) { t.top = at; }
            }
            None => { let at = (frac * t.ed.buf.len() as i64 / span as i64) as usize; t.top = t.ed.buf.line_start(at.min(t.ed.buf.len())); }
        }
        self.unfollow();
    }

    fn drag_text(&mut self, p: PtrIn) {
        let text = self.lay.text;
        // Dragging past the top or bottom scrolls.
        if p.y < text.y { self.tab().scroll(-1); } else if p.y >= text.bottom() { self.tab().scroll(1); }
        let at = self.offset_at(p.x, p.y.clamp(text.y, text.bottom() - 1));
        let gran = if self.drag == Drag::Gutter { 2 } else { self.drag_granularity };
        let anchor = self.drag_anchor;
        let ed = &mut self.tab().ed;
        if gran == 0 {
            let a = ed.primary_sel().anchor;
            ed.set_selection(a, at);
        } else if let Some((a0, b0)) = anchor {
            let (u0, u1) = if gran == 1 { ed.word_bounds_at(at) } else { ed.line_bounds_at(at) };
            if u0 < a0 { ed.set_selection(b0, u0); } else { ed.set_selection(a0, u1.max(b0)); }
        }
    }

    fn down(&mut self, p: PtrIn, button: u8, h: &mut dyn Host) {
        let hit = self.hit(p.x, p.y);
        self.hover = hit;
        self.pressed = hit;
        self.follow = true;
        // An open menu takes the click: a row runs, anywhere else just closes it.
        if let Some(m) = self.menu.take() {
            if let Hit::Menu(i) = hit { if let Some(c) = m.rows[i].cmd { self.run(c, h); } }
            return;
        }
        if self.dialog.is_some() {
            if let Hit::Dialog(k) = hit { self.answer(k, h); }
            return;
        }
        if !self.lay.overlay.is_empty() {
            match hit {
                Hit::Overlay(i) => self.overlay_pick(i, h),
                Hit::OverlayField => {}
                _ => self.overlay = Overlay::None,
            }
            return;
        }
        let right = button == 2 || (button == 0 && p.ctrl && matches!(hit, Hit::Text));
        let now = h.ticks();
        let streak = if now.saturating_sub(self.last_click.0) <= MULTI_MS && (p.x - self.last_click.1).abs() <= MULTI_PX && (p.y - self.last_click.2).abs() <= MULTI_PX { self.click_streak.saturating_add(1).min(3) } else { 1 };
        if button == 0 { self.click_streak = streak; self.last_click = (now, p.x, p.y); }
        match hit {
            Hit::Tool(t) if button == 0 => self.tool(t, h),
            Hit::SearchBox if button == 0 => self.run(Command::QuickOpen, h),
            Hit::NewTab if button == 0 => self.run(Command::NewTab, h),
            Hit::TabStrip if button == 0 && streak == 2 => self.run(Command::NewTab, h),
            Hit::Tab(i) => {
                self.tabs.active = i;
                self.focus = Focus::Editor;
                if button == 1 { self.close_tab(i, h); }
                if button == 2 { let rows = self.tab_menu(); self.open_menu(rows, p.x, p.y, false); }
            }
            Hit::TabClose(i) if button == 0 => self.close_tab(i, h),
            Hit::OpenFolder if button == 0 => self.run(Command::OpenFolder, h),
            Hit::Tree(i) if button == 0 => {
                self.tree.selected = i;
                self.focus = Focus::Tree;
                let row = self.tree.rows[i].clone();
                // Folders open and close on one click; files open on one click, as in Kate.
                if let Some(path) = self.tree.activate(&mut HostFs(h)) { let full = project::join(&self.root, &path); self.open(&full, h); self.focus = Focus::Editor; }
                if row.dir { self.focus = Focus::Tree; }
            }
            Hit::Splitter if button == 0 => { self.drag = Drag::Splitter; if streak == 2 { self.sidebar_w = SIDEBAR_W; } }
            Hit::Thumb if button == 0 => { self.drag = Drag::Thumb(p.y - self.lay.thumb.y); }
            Hit::Track if button == 0 => {
                let rows = self.rows() as isize;
                let down = p.y > self.lay.thumb.y;
                self.tab().scroll(if down { rows - 1 } else { 1 - rows });
                self.unfollow();
            }
            Hit::Welcome(k) if button == 0 => { if let Some((_, c)) = self.lay.welcome.get(k).copied() { self.run(c, h); } }
            Hit::BarField(i) => { self.focus = Focus::Bar; if let Some(b) = self.bar.as_mut() { b.field = i; } }
            Hit::BarBtn(b) if button == 0 => self.bar_button(b),
            Hit::Status(s) if button == 0 => match s {
                StatusItem::Position => self.run(Command::GotoLine, h),
                StatusItem::Keys => { let rows = self.keys_menu(); let r = self.lay.status_items.iter().find(|x| x.1 == s).map_or(Rect::EMPTY, |x| x.0); self.open_menu(rows, r.x, r.y - 4, true); }
                StatusItem::Zoom => self.run(Command::ZoomReset, h),
                StatusItem::Lang | StatusItem::Indent => {}
            },
            Hit::Gutter if button == 0 => {
                self.focus = Focus::Editor;
                let at = self.offset_at(self.lay.text.x, p.y);
                let ed = &mut self.tab().ed;
                if p.shift { let a = ed.primary_sel().anchor; let (_, e) = ed.line_bounds_at(at); ed.set_selection(a, e); }
                else { ed.select_line_at(at); }
                let s = ed.primary_sel();
                self.drag_anchor = Some((s.start(), s.end()));
                self.drag = Drag::Gutter;
            }
            Hit::Text if right => {
                self.focus = Focus::Editor;
                let at = self.offset_at(p.x, p.y);
                let ed = &mut self.tab().ed;
                let sel = ed.primary_sel();
                if sel.is_empty() || at < sel.start() || at > sel.end() { ed.set_cursor(at); }
                let rows = self.edit_menu();
                self.open_menu(rows, p.x, p.y, false);
            }
            Hit::Text if button == 0 => {
                self.focus = Focus::Editor;
                let at = self.offset_at(p.x, p.y);
                let ed = &mut self.tab().ed;
                match streak {
                    2 => { ed.select_word_at(at); let s = ed.primary_sel(); self.drag_anchor = Some((s.start(), s.end())); self.drag_granularity = 1; }
                    3 => { ed.select_line_at(at); let s = ed.primary_sel(); self.drag_anchor = Some((s.start(), s.end())); self.drag_granularity = 2; }
                    _ => {
                        if p.shift { let a = ed.primary_sel().anchor; ed.set_selection(a, at); }
                        else if p.alt {
                            // Alt+click adds a cursor, as in Kate.
                            ed.sels.push(quil_core::editor::Sel::cursor(at));
                            ed.primary = ed.sels.len() - 1;
                            ed.normalize();
                        } else { ed.set_cursor(at); }
                        self.drag_anchor = None;
                        self.drag_granularity = 0;
                    }
                }
                self.drag = Drag::Text;
            }
            Hit::Text if button == 1 => {
                // Middle click pastes, as on every KDE desktop.
                self.focus = Focus::Editor;
                let at = self.offset_at(p.x, p.y);
                self.tab().ed.set_cursor(at);
                self.run(Command::Paste, h);
            }
            _ => {}
        }
    }

    fn tool(&mut self, t: Tool, h: &mut dyn Host) {
        let c = match t {
            Tool::Sidebar => { self.show_tree = !self.show_tree; if self.show_tree { self.tree.refresh(&mut HostFs(h)); } else if self.focus == Focus::Tree { self.focus = Focus::Editor; } return; }
            Tool::Menu => {
                let r = self.lay.tools.iter().find(|x| x.1 == Tool::Menu).map_or(Rect::EMPTY, |x| x.0);
                let rows = self.main_menu();
                self.open_menu(rows, r.right() - 260, r.bottom() + 6, false);
                if let Some(m) = self.menu.as_mut() { m.at.x = (r.right() - m.at.w).max(6); m.main = true; }
                return;
            }
            Tool::Find => { if self.bar.as_ref().is_some_and(|b| b.mode == BarMode::Find) { self.close_bar(); return; } Command::Find }
            Tool::Replace => { if self.bar.as_ref().is_some_and(|b| b.mode == BarMode::Replace) { self.close_bar(); return; } Command::Replace }
            Tool::New => Command::NewTab, Tool::Open => Command::Open, Tool::Save => Command::Save, Tool::Undo => Command::Undo, Tool::Redo => Command::Redo,
            Tool::Palette => Command::Palette,
        };
        self.run(c, h);
    }

    fn bar_button(&mut self, b: BarBtn) {
        match b {
            BarBtn::Prev => self.find_step(false),
            BarBtn::Next => self.find_step(true),
            BarBtn::Replace => self.replace_one(),
            BarBtn::ReplaceAll => self.replace_all(),
            BarBtn::Close => self.close_bar(),
            BarBtn::Fold => { if let Some(bar) = self.bar.as_mut() { bar.fold = !bar.fold; } self.count_matches(); }
            BarBtn::Go => {
                let n = self.bar.as_ref().and_then(|b| b.find.parse().ok()).unwrap_or(1);
                self.close_bar();
                self.goto_line(n);
            }
        }
    }

    fn overlay_pick(&mut self, idx: usize, h: &mut dyn Host) {
        let mut take = Overlay::None;
        core::mem::swap(&mut take, &mut self.overlay);
        match take {
            Overlay::Palette { query, .. } => { if let Some(c) = palette_rank(&query).get(idx).copied() { h.log(&alloc::format!("[quil.code.palette] run={}", c.name())); self.run(c, h); } }
            Overlay::QuickOpen { query, files, .. } => {
                if let Some((i, _)) = fuzzy::rank(&query, &files, 200).get(idx) { let f = files[*i].clone(); let path = project::join(&self.root, &f); self.open(&path, h); self.tree.reveal(&mut HostFs(h), &f); }
            }
            Overlay::Search { query, hits, .. } => {
                if let Some(hit) = hits.get(idx).cloned() { self.open_hit(&hit, query.len(), h); }
            }
            Overlay::List { query, items, .. } => {
                if let Some((_, it)) = crate::list_rank(&query, &items).get(idx) { let go = it.go.clone(); self.list_go(go, h); }
            }
            Overlay::None => {}
        }
    }
}
