// SPDX-License-Identifier: GPL-3.0-only
//! Assuit's window chrome: a menu bar (File, Edit, Insert, Format, Layout, Tools,
//! View, Help) with drop-down menus that show each command's shortcut, an icon
//! toolbar, and a styles panel beside the pages, laid out as KDE's word processors
//! lay theirs out. Every menu item and button is the same command as its key: the
//! chrome hands the window a [`Key`] to run, so a menu and its shortcut cannot drift.
use sex_office::{Canvas, Pen};
use sex_std::sex_pdx::app_key::Key;
use sex_std::sex_pdx::app_pointer::{Kind, Pointer};
use std::collections::HashMap;

pub const MENU_H: i32 = 28;
pub const TOOL_H: i32 = 40;
/// Where the pages start below the chrome.
pub const TOP: i32 = MENU_H + TOOL_H;
const PANEL_W: i32 = 210;
/// The styles panel shows only in a window at least this wide.
const PANEL_MIN_WINDOW: i32 = 900;
const ICON: usize = 18;
const BUTTON: i32 = 30;
const ITEM_H: i32 = 26;
const SEP_H: i32 = 9;
/// The narrowest a drop-down menu is.
const MENU_MIN_W: i32 = 220;

/// The colours the chrome draws in (the window's theme).
#[derive(Clone, Copy)]
pub struct Colors { pub bar: u32, pub tool: u32, pub ink: u32, pub dim: u32, pub line: u32, pub accent: u32, pub on_accent: u32, pub hover: u32, pub shadow: u32 }

/// What a menu item or button does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// The same as pressing this key (set-1 code, Ctrl, Shift, Alt).
    Key(u8, bool, bool, bool),
    /// Start an empty document.
    New,
    /// Show or hide the styles panel.
    Panel,
}

const fn ctrl(code: u8) -> Act { Act::Key(code, true, false, false) }
const fn ctrl_shift(code: u8) -> Act { Act::Key(code, true, true, false) }
const fn ctrl_alt(code: u8) -> Act { Act::Key(code, true, false, true) }
const fn ctrl_alt_shift(code: u8) -> Act { Act::Key(code, true, true, true) }

/// Set-1 codes of the keys the menus name.
mod k {
    pub const A: u8 = 0x1E; pub const B: u8 = 0x30; pub const C: u8 = 0x2E; pub const D: u8 = 0x20;
    pub const E: u8 = 0x12; pub const F: u8 = 0x21; pub const G: u8 = 0x22; pub const H: u8 = 0x23;
    pub const I: u8 = 0x17; pub const K: u8 = 0x25; pub const L: u8 = 0x26; pub const M: u8 = 0x32;
    pub const N: u8 = 0x31; pub const O: u8 = 0x18; pub const P: u8 = 0x19; pub const R: u8 = 0x13;
    pub const S: u8 = 0x1F; pub const T: u8 = 0x14; pub const U: u8 = 0x16; pub const V: u8 = 0x2F;
    pub const W: u8 = 0x11; pub const X: u8 = 0x2D; pub const Y: u8 = 0x15; pub const Z: u8 = 0x2C;
    pub const EQUAL: u8 = 0x0D; pub const MINUS: u8 = 0x0C; pub const ZERO: u8 = 0x0B; pub const SLASH: u8 = 0x35;
    pub const F7: u8 = 0x41; pub const F10: u8 = 0x44; pub const ESC: u8 = 0x01; pub const ENTER: u8 = 0x1C;
}

/// One menu row: (label, shortcut shown, action); `None` is a separator.
type Item = Option<(&'static str, &'static str, Act)>;

const FILE: &[Item] = &[
    Some(("New", "Ctrl+N", Act::New)),
    Some(("Open…", "Ctrl+O", ctrl(k::O))),
    None,
    Some(("Save", "Ctrl+S", ctrl(k::S))),
    Some(("Save As…", "Ctrl+Shift+S", ctrl_shift(k::S))),
    Some(("Export a Copy…", "Ctrl+Shift+E", ctrl_shift(k::E))),
    None,
    Some(("Print Preview", "Ctrl+Alt+P", ctrl_alt(k::P))),
    Some(("Export as PDF", "Ctrl+P", ctrl(k::P))),
    Some(("Export Pages as PDF…", "Ctrl+Shift+P", ctrl_shift(k::P))),
];
const EDIT: &[Item] = &[
    Some(("Undo", "Ctrl+Z", ctrl(k::Z))),
    Some(("Redo", "Ctrl+Y", ctrl(k::Y))),
    None,
    Some(("Cut", "Ctrl+X", ctrl(k::X))),
    Some(("Copy", "Ctrl+C", ctrl(k::C))),
    Some(("Paste", "Ctrl+V", ctrl(k::V))),
    Some(("Select All", "Ctrl+A", ctrl(k::A))),
    None,
    Some(("Find…", "Ctrl+F", ctrl(k::F))),
    Some(("Find and Replace…", "Ctrl+H", ctrl(k::H))),
    Some(("Go to Page…", "Ctrl+G", ctrl(k::G))),
];
const INSERT: &[Item] = &[
    Some(("Table…", "Ctrl+T", ctrl(k::T))),
    Some(("Picture…", "Ctrl+Shift+I", ctrl_shift(k::I))),
    Some(("Link…", "Ctrl+K", ctrl(k::K))),
    None,
    Some(("Footnote…", "Ctrl+Shift+N", ctrl_shift(k::N))),
    Some(("Endnote…", "Ctrl+Alt+E", ctrl_alt(k::E))),
    None,
    Some(("Table of Contents…", "Ctrl+Alt+T", ctrl_alt(k::T))),
    Some(("Page Numbers…", "Ctrl+Alt+N", ctrl_alt(k::N))),
];
const FORMAT: &[Item] = &[
    Some(("Bold", "Ctrl+B", ctrl(k::B))),
    Some(("Italic", "Ctrl+I", ctrl(k::I))),
    Some(("Underline", "Ctrl+U", ctrl(k::U))),
    None,
    Some(("Paragraph Style…", "Ctrl+Shift+Y", ctrl_shift(k::Y))),
    Some(("Line and Paragraph Spacing…", "Ctrl+Alt+S", ctrl_alt(k::S))),
    Some(("Indents…", "Ctrl+Alt+I", ctrl_alt(k::I))),
    Some(("Bullets and Numbering…", "Ctrl+Alt+L", ctrl_alt(k::L))),
    None,
    Some(("Edit Table…", "Ctrl+Shift+T", ctrl_shift(k::T))),
    Some(("Picture Alt Text…", "Ctrl+Shift+R", ctrl_shift(k::R))),
    Some(("Picture Width…", "Ctrl+Shift+O", ctrl_shift(k::O))),
    Some(("Crop Picture…", "Ctrl+Shift+C", ctrl_shift(k::C))),
    Some(("Picture Text Flow…", "Ctrl+Shift+W", ctrl_shift(k::W))),
    Some(("Remove Link", "Ctrl+Alt+K", ctrl_alt(k::K))),
];
const LAYOUT: &[Item] = &[
    Some(("Paper Size…", "Ctrl+Shift+L", ctrl_shift(k::L))),
    Some(("Margins…", "Ctrl+Shift+M", ctrl_shift(k::M))),
    None,
    Some(("Edit Header", "Ctrl+Alt+H", ctrl_alt(k::H))),
    Some(("Edit Footer", "Ctrl+Alt+F", ctrl_alt(k::F))),
    Some(("New Section Header/Footer…", "Ctrl+Alt+Shift+H", ctrl_alt_shift(k::H))),
    None,
    Some(("Edit Note at Caret", "Ctrl+Alt+Shift+E", ctrl_alt_shift(k::E))),
    Some(("Footnote and Endnote Options…", "Ctrl+Alt+Shift+F", ctrl_alt_shift(k::F))),
    Some(("Convert Notes…", "Ctrl+Alt+Shift+N", ctrl_alt_shift(k::N))),
];
const TOOLS: &[Item] = &[
    Some(("Spelling…", "F7", Act::Key(k::F7, false, false, false))),
    Some(("Show Spelling Marks", "Ctrl+Shift+U", ctrl_shift(k::U))),
    Some(("Language…", "Ctrl+Shift+K", ctrl_shift(k::K))),
    Some(("Custom Dictionary…", "Ctrl+Shift+D", ctrl_shift(k::D))),
];
const VIEW: &[Item] = &[
    Some(("Zoom In", "Ctrl+=", ctrl(k::EQUAL))),
    Some(("Zoom Out", "Ctrl+-", ctrl(k::MINUS))),
    Some(("Fit Width", "Ctrl+0", ctrl(k::ZERO))),
    None,
    Some(("Styles Panel", "", Act::Panel)),
    Some(("Print Preview", "Ctrl+Alt+P", ctrl_alt(k::P))),
];
const HELP: &[Item] = &[
    Some(("Keyboard Shortcuts", "Ctrl+Shift+/", ctrl_shift(k::SLASH))),
];

const MENUS: [(&str, &[Item]); 8] = [
    ("File", FILE), ("Edit", EDIT), ("Insert", INSERT), ("Format", FORMAT),
    ("Layout", LAYOUT), ("Tools", TOOLS), ("View", VIEW), ("Help", HELP),
];

/// A toolbar button's face.
#[derive(Clone, Copy)]
enum Face { Icon(&'static str), Bold, Italic, Underline }

/// The toolbar: (face, tooltip, action); `None` is a gap.
const BUTTONS: &[Option<(Face, &str, Act)>] = &[
    Some((Face::Icon("file"), "New (Ctrl+N)", Act::New)),
    Some((Face::Icon("folder-open"), "Open (Ctrl+O)", ctrl(k::O))),
    Some((Face::Icon("save"), "Save (Ctrl+S)", ctrl(k::S))),
    None,
    Some((Face::Icon("undo"), "Undo (Ctrl+Z)", ctrl(k::Z))),
    Some((Face::Icon("redo"), "Redo (Ctrl+Y)", ctrl(k::Y))),
    None,
    Some((Face::Icon("cut"), "Cut (Ctrl+X)", ctrl(k::X))),
    Some((Face::Icon("copy"), "Copy (Ctrl+C)", ctrl(k::C))),
    Some((Face::Icon("paste"), "Paste (Ctrl+V)", ctrl(k::V))),
    None,
    Some((Face::Bold, "Bold (Ctrl+B)", ctrl(k::B))),
    Some((Face::Italic, "Italic (Ctrl+I)", ctrl(k::I))),
    Some((Face::Underline, "Underline (Ctrl+U)", ctrl(k::U))),
    None,
    Some((Face::Icon("list"), "Bullets and Numbering (Ctrl+Alt+L)", ctrl_alt(k::L))),
    Some((Face::Icon("grid"), "Insert Table (Ctrl+T)", ctrl(k::T))),
    Some((Face::Icon("image"), "Insert Picture (Ctrl+Shift+I)", ctrl_shift(k::I))),
    Some((Face::Icon("link"), "Insert Link (Ctrl+K)", ctrl(k::K))),
    None,
    Some((Face::Icon("search"), "Find (Ctrl+F)", ctrl(k::F))),
    Some((Face::Icon("check"), "Spelling (F7)", Act::Key(k::F7, false, false, false))),
    None,
    Some((Face::Icon("minus"), "Zoom Out (Ctrl+-)", ctrl(k::MINUS))),
    Some((Face::Icon("plus"), "Zoom In (Ctrl+=)", ctrl(k::EQUAL))),
    Some((Face::Icon("font"), "Styles Panel", Act::Panel)),
];

/// Where the pointer is over the chrome.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Spot { Menu(usize), Item(usize), Button(usize), Style(usize) }

/// What a pointer event or key did to the chrome.
pub enum Hit {
    /// Not the chrome's: the page view takes it.
    Pass,
    /// The chrome took it; redraw when `true`.
    Took(bool),
    /// Run this command.
    Run(Act),
    /// Apply the panel's style at this row.
    Style(usize),
}

pub struct Chrome {
    /// The open menu and its highlighted row.
    open: Option<(usize, Option<usize>)>,
    hover: Option<Spot>,
    /// The person wants the styles panel (it shows when the window is wide enough).
    pub panel: bool,
    /// Last draw: window width, menu title x spans, button x spans, panel rows' top and height.
    width: i32,
    titles: Vec<(i32, i32)>,
    /// Each menu's width, fitted to its longest label and shortcut.
    menu_w: [i32; MENUS.len()],
    buttons: Vec<(i32, usize)>,
    styles_top: i32,
    style_rows: usize,
    bottom: i32,
    icons: HashMap<(&'static str, u32), Vec<u32>>,
    bold: Pen,
    italic: Pen,
}

impl Chrome {
    pub fn new() -> Chrome {
        Chrome {
            open: None, hover: None, panel: true, width: 0, titles: Vec::new(), menu_w: [MENU_MIN_W; MENUS.len()], buttons: Vec::new(),
            styles_top: 0, style_rows: 0, bottom: 0, icons: HashMap::new(),
            bold: Pen::new(sex_font::GEIST_SANS_BOLD, 15),
            italic: Pen::new(sex_font::GEIST_SANS_ITALIC, 15),
        }
    }

    /// How wide the styles panel is in a window `w` wide (0: hidden).
    pub fn panel_w(&self, w: i32) -> i32 { if self.panel && w >= PANEL_MIN_WINDOW { PANEL_W } else { 0 } }

    pub fn close_menu(&mut self) { self.open = None; }

    fn icon(&mut self, name: &'static str, ink: u32) -> &[u32] {
        self.icons.entry((name, ink)).or_insert_with(|| {
            let (a, m) = sex_icons::scratch(ICON);
            let (mut acc, mut mask, mut out) = (vec![0i32; a], vec![0u8; m], vec![0u32; ICON * ICON]);
            if !sex_icons::draw(sex_icons::Kind::Line, name, ICON, &sex_icons::Palette::with_ink(ink), &mut acc, &mut mask, &mut out) { out.clear(); }
            out
        })
    }

    /// Draws the menu bar, toolbar and styles panel; the open menu goes over the pages
    /// with [`Chrome::draw_menu`] once they are drawn.
    pub fn draw(&mut self, canvas: &mut Canvas, pen: &mut Pen, c: Colors, w: i32, bottom: i32, styles: &[(String, String)], current: &str) {
        self.width = w;
        self.bottom = bottom;
        // Menu bar.
        canvas.fill(0, 0, w, MENU_H, c.bar);
        self.titles.clear();
        let mut x = 8;
        let text_y = (MENU_H - pen.line_height()) / 2;
        for (i, (title, items)) in MENUS.iter().enumerate() {
            let widest = items.iter().flatten().map(|(label, keys, _)| pen.measure(label) + pen.measure(keys)).max().unwrap_or(0);
            self.menu_w[i] = (widest + 28 + 36 + 14).max(MENU_MIN_W);
            let tw = pen.measure(title) + 18;
            let lit = self.open.map(|o| o.0) == Some(i) || (self.open.is_none() && self.hover == Some(Spot::Menu(i)));
            if lit { canvas.fill(x, 3, tw, MENU_H - 6, if self.open.is_some() { c.accent } else { c.hover }); }
            pen.text(canvas, x + 9, text_y, title, if lit && self.open.is_some() { c.on_accent } else { c.ink }, Some((x, tw)));
            self.titles.push((x, tw));
            x += tw;
        }
        // Toolbar.
        canvas.fill(0, MENU_H, w, TOOL_H, c.tool);
        canvas.fill(0, TOP - 1, w, 1, c.line);
        self.buttons.clear();
        let mut x = 8;
        let by = MENU_H + (TOOL_H - BUTTON) / 2;
        for (i, b) in BUTTONS.iter().enumerate() {
            let Some((face, _, act)) = b else {
                canvas.fill(x + 4, by + 5, 1, BUTTON - 10, c.line);
                x += 9;
                continue;
            };
            if x + BUTTON > w - 4 { break; }
            let on = *act == Act::Panel && self.panel_w(w) > 0;
            if on { canvas.fill(x, by, BUTTON, BUTTON, c.hover); canvas.frame(x, by, BUTTON, BUTTON, c.line); }
            else if self.hover == Some(Spot::Button(i)) { canvas.fill(x, by, BUTTON, BUTTON, c.hover); }
            let (ix, iy) = (x + (BUTTON - ICON as i32) / 2, by + (BUTTON - ICON as i32) / 2);
            match face {
                Face::Icon(name) => {
                    let px = self.icon(name, c.ink).to_vec();
                    blend_icon(canvas, ix, iy, &px);
                }
                Face::Bold | Face::Italic | Face::Underline => {
                    let (letter, pen) = match face { Face::Bold => ("B", &mut self.bold), Face::Italic => ("I", &mut self.italic), _ => ("U", &mut *pen) };
                    let lw = pen.measure(letter);
                    let ty = by + (BUTTON - pen.line_height()) / 2;
                    pen.text(canvas, x + (BUTTON - lw) / 2, ty, letter, c.ink, Some((x, BUTTON)));
                    if matches!(face, Face::Underline) { canvas.fill(x + (BUTTON - lw) / 2 - 1, ty + pen.line_height() - 2, lw + 2, 1, c.ink); }
                }
            }
            self.buttons.push((x, i));
            x += BUTTON + 2;
        }
        // Styles panel.
        let pw = self.panel_w(w);
        self.style_rows = 0;
        if pw > 0 {
            let px = w - pw;
            canvas.fill(px, TOP, pw, bottom - TOP, c.bar);
            canvas.fill(px, TOP, 1, bottom - TOP, c.line);
            pen.text(canvas, px + 14, TOP + 10, "Paragraph Styles", c.dim, Some((px, pw - 20)));
            self.styles_top = TOP + 36;
            let fit = ((bottom - self.styles_top - 6) / ITEM_H).max(0) as usize;
            for (i, (_, name)) in styles.iter().take(fit).enumerate() {
                let y = self.styles_top + i as i32 * ITEM_H;
                let (bg, ink) = if *name == current { (Some(c.accent), c.on_accent) }
                    else if self.hover == Some(Spot::Style(i)) { (Some(c.hover), c.ink) } else { (None, c.ink) };
                if let Some(bg) = bg { canvas.fill(px + 6, y, pw - 12, ITEM_H - 2, bg); }
                pen.text(canvas, px + 14, y + (ITEM_H - 2 - pen.line_height()) / 2, name, ink, Some((px + 6, pw - 20)));
            }
            self.style_rows = styles.len().min(fit);
        }
        // Tooltip for a hovered button, in the status line's place is too far: under it.
        if let (Some(Spot::Button(i)), None) = (self.hover, self.open) {
            if let (Some(Some((_, tip, _))), Some(&(bx, _))) = (BUTTONS.get(i), self.buttons.iter().find(|b| b.1 == i)) {
                let tw = pen.measure(tip) + 16;
                let tx = bx.min(w - tw - 4).max(0);
                let ty = TOP + 4;
                canvas.fill(tx + 2, ty + 2, tw, 24, c.shadow);
                canvas.fill(tx, ty, tw, 24, c.bar);
                canvas.frame(tx, ty, tw, 24, c.line);
                pen.text(canvas, tx + 8, ty + (24 - pen.line_height()) / 2, tip, c.ink, Some((tx, tw)));
            }
        }
    }

    fn menu_box(&self, menu: usize) -> (i32, i32, i32, i32) {
        let (x, _) = self.titles.get(menu).copied().unwrap_or((8, 0));
        let items = MENUS[menu].1;
        let h = items.iter().map(|i| if i.is_some() { ITEM_H } else { SEP_H }).sum::<i32>() + 8;
        let w = self.menu_w[menu];
        (x.min((self.width - w - 4).max(0)), MENU_H, w, h)
    }

    /// The open menu, over everything else.
    pub fn draw_menu(&mut self, canvas: &mut Canvas, pen: &mut Pen, c: Colors, checked_panel: bool) {
        let Some((menu, at)) = self.open else { return };
        let (x, y, w, h) = self.menu_box(menu);
        canvas.fill(x + 3, y + 3, w, h, c.shadow);
        canvas.fill(x, y, w, h, c.bar);
        canvas.frame(x, y, w, h, c.line);
        let mut row_y = y + 4;
        for (i, item) in MENUS[menu].1.iter().enumerate() {
            let Some((label, keys, act)) = item else {
                canvas.fill(x + 10, row_y + SEP_H / 2, w - 20, 1, c.line);
                row_y += SEP_H;
                continue;
            };
            let lit = at == Some(i);
            if lit { canvas.fill(x + 4, row_y, w - 8, ITEM_H, c.accent); }
            let ink = if lit { c.on_accent } else { c.ink };
            let ty = row_y + (ITEM_H - pen.line_height()) / 2;
            if *act == Act::Panel && checked_panel { pen.text(canvas, x + 10, ty, "✓", ink, Some((x, 20))); }
            let kw = if keys.is_empty() { 0 } else { pen.measure(keys) + 24 };
            pen.text(canvas, x + 28, ty, label, ink, Some((x + 28, w - 40 - kw)));
            if !keys.is_empty() {
                let kw = pen.measure(keys);
                pen.text(canvas, x + w - 12 - kw, ty, keys, if lit { c.on_accent } else { c.dim }, Some((x + w - 12 - kw, kw + 2)));
            }
            row_y += ITEM_H;
        }
    }

    /// The menu row at (x, y), when a menu is open.
    fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        let (menu, _) = self.open?;
        let (bx, by, bw, bh) = self.menu_box(menu);
        if x < bx || x >= bx + bw || y < by + 4 || y >= by + bh - 4 { return None; }
        let mut row_y = by + 4;
        for (i, item) in MENUS[menu].1.iter().enumerate() {
            let rh = if item.is_some() { ITEM_H } else { SEP_H };
            if y < row_y + rh { return item.is_some().then_some(i); }
            row_y += rh;
        }
        None
    }

    fn spot(&self, x: i32, y: i32) -> Option<Spot> {
        if let Some(i) = self.item_at(x, y) { return Some(Spot::Item(i)); }
        if y < MENU_H { return self.titles.iter().position(|&(tx, tw)| x >= tx && x < tx + tw).map(Spot::Menu); }
        if y < TOP {
            return self.buttons.iter().find(|&&(bx, _)| x >= bx && x < bx + BUTTON).map(|&(_, i)| Spot::Button(i));
        }
        let pw = self.panel_w(self.width);
        if pw > 0 && x >= self.width - pw && y >= self.styles_top && y < self.bottom {
            let row = ((y - self.styles_top) / ITEM_H) as usize;
            return (row < self.style_rows).then_some(Spot::Style(row));
        }
        None
    }

    /// Whether (x, y) is on the chrome (not the pages).
    pub fn covers(&self, x: i32, y: i32) -> bool {
        y < TOP || self.open.is_some() || (self.panel_w(self.width) > 0 && x >= self.width - self.panel_w(self.width) && y < self.bottom)
    }

    pub fn pointer(&mut self, p: Pointer) -> Hit {
        let (x, y) = (p.x as i32, p.y as i32);
        let spot = self.spot(x, y);
        match p.kind {
            Kind::Move | Kind::Leave => {
                let spot = if matches!(p.kind, Kind::Leave) { None } else { spot };
                let mut changed = spot != self.hover;
                self.hover = spot;
                if let Some((menu, at)) = self.open {
                    match spot {
                        Some(Spot::Menu(m)) if m != menu => { self.open = Some((m, None)); changed = true; }
                        Some(Spot::Item(i)) if at != Some(i) => { self.open = Some((menu, Some(i))); changed = true; }
                        _ => {}
                    }
                    return Hit::Took(changed);
                }
                if self.covers(x, y) || changed { Hit::Took(changed) } else { Hit::Pass }
            }
            Kind::Down { button: 0 } => match spot {
                Some(Spot::Menu(m)) => {
                    self.open = if self.open.map(|o| o.0) == Some(m) { None } else { Some((m, None)) };
                    Hit::Took(true)
                }
                Some(Spot::Item(i)) => {
                    let (menu, _) = self.open.take().unwrap_or((0, None));
                    match MENUS[menu].1[i] { Some((_, _, act)) => Hit::Run(act), None => Hit::Took(true) }
                }
                Some(Spot::Button(i)) => match BUTTONS[i] { Some((_, _, act)) => { self.hover = None; Hit::Run(act) } None => Hit::Took(false) },
                Some(Spot::Style(row)) => Hit::Style(row),
                None if self.open.is_some() => { self.open = None; Hit::Took(true) }
                None if self.covers(x, y) => Hit::Took(false),
                None => Hit::Pass,
            },
            _ if self.open.is_some() => Hit::Took(false),
            _ if self.covers(x, y) && !matches!(p.kind, Kind::Wheel { .. }) => Hit::Took(false),
            _ => Hit::Pass,
        }
    }

    /// A key: F10 opens the menu bar (KDE); with a menu open, arrows move, Enter runs,
    /// Esc closes. `Pass` lets the window take it.
    pub fn key(&mut self, key: Key) -> Hit {
        if self.open.is_none() {
            if key.code == k::F10 && !key.control && !key.alt { self.open = Some((0, first_item(0))); return Hit::Took(true); }
            return Hit::Pass;
        }
        let (menu, at) = self.open.unwrap_or((0, None));
        match (key.code, sex_std::sex_app::nav(key)) {
            (k::ESC, _) | (k::F10, _) => { self.open = None; }
            (k::ENTER, _) => {
                self.open = None;
                if let Some(Some((_, _, act))) = at.map(|i| MENUS[menu].1[i]) { return Hit::Run(act); }
            }
            (_, Some(sex_std::sex_app::Nav::Left)) => { let m = (menu + MENUS.len() - 1) % MENUS.len(); self.open = Some((m, first_item(m))); }
            (_, Some(sex_std::sex_app::Nav::Right)) => { let m = (menu + 1) % MENUS.len(); self.open = Some((m, first_item(m))); }
            (_, Some(sex_std::sex_app::Nav::Down)) => self.open = Some((menu, step(menu, at, true))),
            (_, Some(sex_std::sex_app::Nav::Up)) => self.open = Some((menu, step(menu, at, false))),
            _ => {}
        }
        Hit::Took(true)
    }
}

fn first_item(menu: usize) -> Option<usize> { MENUS[menu].1.iter().position(Option::is_some) }

fn step(menu: usize, at: Option<usize>, down: bool) -> Option<usize> {
    let items = MENUS[menu].1;
    let n = items.len();
    let mut i = at.unwrap_or(if down { n - 1 } else { 0 });
    for _ in 0..n {
        i = if down { (i + 1) % n } else { (i + n - 1) % n };
        if items[i].is_some() { return Some(i); }
    }
    at
}

/// The key a command stands for.
pub fn key_for(act: Act) -> Option<Key> {
    match act {
        Act::Key(code, control, shift, alt) => Some(Key::new(code, shift, control).with_alt(alt)),
        _ => None,
    }
}

/// Draws an `ICON`-square straight-alpha icon at (x, y).
fn blend_icon(canvas: &mut Canvas, x: i32, y: i32, px: &[u32]) {
    if px.len() < ICON * ICON { return; }
    for dy in 0..ICON {
        for dx in 0..ICON {
            let p = px[dy * ICON + dx];
            let a = p >> 24;
            if a != 0 { canvas.tint(x + dx as i32, y + dy as i32, 1, 1, p & 0x00ff_ffff, a); }
        }
    }
}
