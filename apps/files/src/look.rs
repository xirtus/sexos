// SPDX-License-Identifier: GPL-3.0-only
//! Loom's look: one frame of the Files window, painted from a [`Scene`].
//!
//! A Finder/Dolphin-style window in the Noir look Tatami uses: a Places sidebar with
//! the lips mark, a toolbar (back, forward, up, a clickable path bar, Icons / Details /
//! Columns, the preview panel switch and a search field), the folder in the chosen
//! view, a preview panel for the selected item, and a status bar with job progress.
//! Menus, sheets (rename, new folder, passwords...), alerts and banners for another
//! program's question are drawn over it.
//!
//! Painting knows nothing of files or keys: [`Painter::paint`] fills the pixels and
//! returns where every clickable thing landed ([`Layout`]), which `gui` hit-tests.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_font::cache::{GlyphCache, Key as GlyphKey};
use sex_font::gamma::{blend_with, contrast_for};
use sex_font::raster::{scratch_len, FX};
use sex_font::{Font, Render, Synthetic};

/// Surfaces of the Noir look (Tatami's): sidebar, canvas, raised cards, hairlines.
pub const SIDEBAR: u32 = 0x0B0D12;
pub const CANVAS: u32 = 0x11141D;
pub const TOOLBAR: u32 = 0x141824;
pub const CARD: u32 = 0x181C28;
pub const CONTROL: u32 = 0x222839;
pub const CONTROL_HOVER: u32 = 0x2B3348;
pub const WELL: u32 = 0x0D1017;
pub const HAIRLINE: u32 = 0x1E2434;
pub const TEXT: u32 = 0xF1F5F9;
pub const DIM: u32 = 0x94A3B8;
pub const FAINT: u32 = 0x64748B;
pub const DANGER: u32 = 0xE5484D;
/// SexOS Rose, when Settings names no accent of its own.
pub const ROSE: u32 = 0xF43F5E;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self { Rect { x, y, w, h } }
    pub fn contains(&self, x: i32, y: i32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View { Icons, Details, Columns }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort { Name, Size, Kind, Modified }

/// Everything a click can mean.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Place(usize),
    Back,
    Forward,
    Up,
    /// A path bar segment: how many segments deep (0 is the root).
    Crumb(usize),
    PathBar,
    View(View),
    Preview,
    Sidebar,
    Search,
    /// The toolbar's "more" button: the folder's menu.
    More,
    Item(usize),
    /// A row of an ancestor column in Columns view: (column, row).
    Column(usize, usize),
    Header(Sort),
    /// The folder's empty space.
    Content,
    MenuItem(usize),
    Button(Cmd),
    Field,
    /// Outside an open menu or sheet.
    Scrim,
    /// A folder tab, its close button, and the strip's new-tab button.
    Tab(usize),
    TabClose(usize),
    NewTab,
    /// The split view's other pane: a click there makes it the active one.
    OtherPane,
    /// A choice in a sheet's list (the archive format in Compress).
    Choice(usize),
}

/// What a menu row or button does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Open, OpenWith, Cut, Copy, Paste, Rename, Trash, DeleteForever, NewFolder, Properties,
    Compress, Extract, Tags, Rate(u8), Restore, EmptyTrash, Eject, ShowHidden, SelectAll,
    Disks, Network, BatchRename, Duplicates, Usage, Compare, Reload, Undo, LockHome, Find,
    ViewAs(View), Allow, Deny, PickHere, PickCancel, Ok, Cancel, Confirm, Keep, Stop,
    NewTab, CloseTab, ReopenTab, Split, CompressAs, OpenInTab,
}

pub struct Row<'a> {
    pub name: &'a str,
    pub dir: bool,
    pub size: u64,
    pub selected: bool,
    pub cursor: bool,
    /// Drop target under a drag.
    pub target: bool,
    /// After the name: where a trashed item came from, rating, tags.
    pub note: &'a str,
    pub kind: &'static str,
    pub modified: Option<u64>,
    /// A picture's thumbnail: (width, height, pixels).
    pub thumb: Option<(usize, usize, &'a [u32])>,
}

pub struct Column<'a> { pub rows: Vec<(&'a str, bool)>, pub chosen: Option<usize> }

pub struct Place<'a> { pub label: &'a str, pub icon: &'static str, pub active: bool, pub section: &'static str, pub eject: bool }

pub struct Button<'a> { pub label: &'a str, pub cmd: Cmd, pub style: Style }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Style { Plain, Primary, Danger }

/// A text field being typed into: text, caret byte, selected bytes, shown as dots.
pub struct Field<'a> { pub text: &'a str, pub caret: usize, pub select: Option<(usize, usize)>, pub secret: bool, pub hint: &'a str }

pub struct Sheet<'a> {
    pub title: &'a str, pub message: &'a str, pub field: Option<Field<'a>>, pub buttons: Vec<Button<'a>>, pub icon: &'static str,
    /// Radio choices under the field: (label, detail), and which one is on.
    pub choices: Vec<(&'a str, &'a str)>, pub chosen: usize,
}

/// A folder tab in the strip.
pub struct TabLabel<'a> { pub label: &'a str, pub active: bool }

/// The split view's other pane: its folder and listing, drawn quieter than the active one.
pub struct OtherPane<'a> { pub title: &'a str, pub rows: Vec<Row<'a>>, pub right: bool, pub scroll: i32 }

pub struct Banner<'a> { pub text: &'a str, pub buttons: Vec<Button<'a>> }

pub struct MenuRow<'a> { pub label: &'a str, pub keys: &'a str, pub enabled: bool, pub danger: bool }
pub struct Menu<'a> { pub x: i32, pub y: i32, pub rows: Vec<MenuRow<'a>> }

pub struct Preview<'a> {
    pub name: &'a str,
    pub kind: &'static str,
    pub kind_label: &'a str,
    pub dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
    pub thumb: Option<(usize, usize, &'a [u32])>,
    pub note: &'a str,
}

pub struct Scene<'a> {
    pub crumbs: Vec<&'a str>,
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    pub view: View,
    pub sidebar: bool,
    pub preview_on: bool,
    pub places: Vec<Place<'a>>,
    pub rows: Vec<Row<'a>>,
    /// Columns view: the ancestors' listings, oldest first; `rows` is the last column.
    pub columns: Vec<Column<'a>>,
    /// Row to keep in sight (the cursor), when keys moved it.
    pub follow: Option<usize>,
    pub scroll: i32,
    pub sort: (Sort, bool),
    /// Typing into the toolbar: the search field, or the path bar as a location.
    pub search: Option<Field<'a>>,
    pub location: Option<Field<'a>>,
    pub search_label: &'a str,
    pub status: &'a str,
    pub counts: &'a str,
    pub space: &'a str,
    pub progress: Option<(u64, &'a str)>,
    pub banner: Option<Banner<'a>>,
    pub sheet: Option<Sheet<'a>>,
    pub menu: Option<Menu<'a>>,
    /// A tool (batch rename, duplicates, actions) in place of the folder: title, lines.
    pub tool: Option<(&'a str, &'a str)>,
    pub preview: Option<Preview<'a>>,
    pub empty: &'a str,
    pub hover: Option<Hit>,
    pub accent: u32,
    pub scale: i32,
    /// Folder tabs, shown as a strip when there are two or more.
    pub tabs: Vec<TabLabel<'a>>,
    /// Split view (F3): the other pane.
    pub other: Option<OtherPane<'a>>,
}

/// Where things landed in the last frame.
#[derive(Default)]
pub struct Layout {
    pub hits: Vec<(Rect, Hit)>,
    /// Icons view: tiles per row; 1 otherwise.
    pub across: usize,
    /// Rows (or rows of tiles) that fit the content area.
    pub page: usize,
    pub scroll: i32,
    pub content: Rect,
}
impl Layout {
    /// The topmost thing at (x, y): later hits are drawn over earlier ones.
    pub fn at(&self, x: i32, y: i32) -> Option<Hit> { self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h) }
    pub fn rect(&self, hit: Hit) -> Option<Rect> { self.hits.iter().find(|(_, h)| *h == hit).map(|(r, _)| *r) }
}

const GLYPH_W: usize = 40;
const GLYPH_H: usize = 40;

/// Text, icons and the brand mark, drawn once and kept.
pub struct Painter {
    fonts: [Option<Font<'static>>; 2],
    cache: GlyphCache<1024, { 1024 * 260 }>,
    acc: Vec<i32>,
    cover: Vec<u8>,
    icons: BTreeMap<(u8, &'static str, usize, u32), Vec<u32>>,
}

/// One frame's target: pixels, width, height.
pub struct Canvas<'p> { pub px: &'p mut [u32], pub w: usize, pub h: usize }

impl Canvas<'_> {
    pub fn fill(&mut self, r: Rect, c: u32) {
        let (x0, y0) = (r.x.max(0) as usize, r.y.max(0) as usize);
        let (x1, y1) = (((r.x + r.w).max(0) as usize).min(self.w), ((r.y + r.h).max(0) as usize).min(self.h));
        if x0 >= x1 { return; }
        for y in y0..y1 { self.px[y * self.w + x0..y * self.w + x1].fill(c); }
    }
    pub fn round(&mut self, r: Rect, radius: i32, c: u32) {
        sex_theme::candy_ui::fill_rounded_rect(self.px, self.w, self.h, r.x, r.y, r.w, r.h, radius, c);
    }
    /// A rounded box with a 1 px rim.
    pub fn framed(&mut self, r: Rect, radius: i32, fill: u32, rim: u32) {
        self.round(r, radius, rim);
        self.round(Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), (radius - 1).max(0), fill);
    }
    /// A soft drop shadow under a floating box.
    pub fn shadow(&mut self, r: Rect, radius: i32) {
        for i in (1..=10).rev() {
            let a = (14 - i) as u8 * 3;
            let g = Rect::new(r.x - i, r.y - i + 4, r.w + 2 * i, r.h + 2 * i);
            let (x0, y0) = (g.x.max(0), g.y.max(0));
            let (x1, y1) = ((g.x + g.w).min(self.w as i32), (g.y + g.h).min(self.h as i32));
            let rr = radius + i;
            for y in y0..y1 {
                for x in x0..x1 {
                    // Only the ring this step adds, inside its rounded outline.
                    let dx = if x < g.x + rr { g.x + rr - x } else if x >= g.x + g.w - rr { x - (g.x + g.w - rr - 1) } else { 0 };
                    let dy = if y < g.y + rr { g.y + rr - y } else if y >= g.y + g.h - rr { y - (g.y + g.h - rr - 1) } else { 0 };
                    if dx * dx + dy * dy > rr * rr { continue; }
                    if r.contains(x, y) { continue; }
                    let i = y as usize * self.w + x as usize;
                    self.px[i] = mix(self.px[i], 0x000000, a / 2);
                }
            }
        }
    }
    fn blit_argb(&mut self, x: i32, y: i32, side: usize, src: &[u32]) {
        for sy in 0..side {
            let py = y + sy as i32;
            if py < 0 || py >= self.h as i32 { continue; }
            for sx in 0..side {
                let px = x + sx as i32;
                if px < 0 || px >= self.w as i32 { continue; }
                let s = src[sy * side + sx];
                let a = (s >> 24) as u8;
                if a == 0 { continue; }
                let i = py as usize * self.w + px as usize;
                self.px[i] = mix(self.px[i], s & 0xFF_FFFF, a);
            }
        }
    }
    fn blit(&mut self, x: i32, y: i32, w: usize, h: usize, src: &[u32]) {
        for sy in 0..h {
            let py = y + sy as i32;
            if py < 0 || py >= self.h as i32 { continue; }
            for sx in 0..w {
                let px = x + sx as i32;
                if px < 0 || px >= self.w as i32 { continue; }
                self.px[py as usize * self.w + px as usize] = src[sy * w + sx];
            }
        }
    }
}

/// `a` toward `b` by `t`/255.
pub const fn mix(a: u32, b: u32, t: u8) -> u32 { sex_theme::candy_ui::mix_rgb(a, b, t) }

/// Bytes as people read them.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    if bytes < 1000 { return alloc::format!("{} {}", bytes, if bytes == 1 { "byte" } else { "bytes" }); }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 { v /= 1000.0; u += 1; }
    if v < 10.0 { alloc::format!("{:.1} {}", v, UNITS[u]) } else { alloc::format!("{:.0} {}", v, UNITS[u]) }
}

/// A date and time from Unix seconds (UTC), "2026-11-29 05:32".
pub fn when(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    alloc::format!("{:04}-{:02}-{:02} {:02}:{:02}", y, m, d, rem / 3600, rem % 3600 / 60)
}

/// What a file is, in words.
pub fn kind_label(icon: &str, dir: bool) -> &'static str {
    if dir { return "Folder"; }
    match icon {
        "image" => "Picture", "raw" => "Camera RAW", "pdf" => "PDF document", "video" => "Video", "audio" => "Audio",
        "text" => "Text", "archive" => "Archive", _ => "Document",
    }
}

impl Painter {
    pub fn new() -> Self {
        Painter {
            fonts: [None, None],
            cache: GlyphCache::new(),
            acc: vec![0; scratch_len(GLYPH_W, GLYPH_H)],
            cover: vec![0; GLYPH_W * GLYPH_H],
            icons: BTreeMap::new(),
        }
    }
    fn font(&mut self, bold: bool) -> Option<&Font<'static>> {
        let i = bold as usize;
        if self.fonts[i].is_none() {
            self.fonts[i] = Font::new(if bold { sex_font::GEIST_SANS_SEMIBOLD } else { sex_font::GEIST_SANS });
        }
        self.fonts[i].as_ref().or(self.fonts[0].as_ref())
    }

    /// Width of `s` in pixels at `px` pixels.
    pub fn measure(&mut self, s: &str, px: i32, bold: bool) -> i32 {
        let Some(font) = self.font(bold) else { return s.len() as i32 * px / 2 };
        let size = px as u32 * 64;
        let (mut pen, mut prev) = (0i32, None);
        for ch in s.chars() {
            if ch == '\u{2605}' { pen += (px + 2) * FX; prev = None; continue; }
            let Some((gf, g, gn)) = sex_font::stack::pick(&font, ch, false) else { continue };
            if let Some(p) = prev { pen += (if gn == 0 { gf.kerning(p, g, size) } else { 0 }); }
            pen += gf.advance(g, size);
            prev = (gn == 0).then_some(g);
        }
        (pen + FX - 1) / FX
    }

    /// `s` cut with an ellipsis to fit `max` pixels.
    pub fn fit(&mut self, s: &str, px: i32, bold: bool, max: i32) -> String {
        if self.measure(s, px, bold) <= max { return String::from(s); }
        let mut out = String::from(s);
        while !out.is_empty() {
            out.pop();
            let mut t = out.clone();
            t.push('\u{2026}');
            if self.measure(&t, px, bold) <= max { return t; }
        }
        String::new()
    }

    /// Draws one line of text, its top at `y`; returns its width. Clipped to `clip`.
    pub fn text(&mut self, c: &mut Canvas, x: i32, y: i32, px: i32, bold: bool, color: u32, s: &str, clip: Rect) -> i32 {
        let px = px.clamp(8, 30);
        let size = px as u32 * 64;
        let render = Render::ui_for(color);
        let k = contrast_for(color);
        let key_font = (bold as u8) * 2 + render.darken as u8;
        let Some(font) = self.font(bold) else { return 0 };
        let asc = font.ascender(size);
        let line_h = (px as usize * 3 / 2).min(GLYPH_H);
        // Fonts are 'static; the borrow checker needs the cache apart from them.
        let font: &Font<'static> = unsafe { &*(font as *const Font<'static>) };
        let (mut pen, mut prev) = (x * FX, None);
        let right = (clip.x + clip.w).min(c.w as i32);
        for ch in s.chars() {
            if ch == '\u{2605}' {
                // A rating star: the icon set's, as Geist has none.
                let side = px as usize;
                if pen / FX + side as i32 <= right && y >= clip.y && y + px <= clip.y + clip.h { self.icon(c, 0, "star", side, color, pen / FX, y + px / 6); }
                pen += (px + 2) * FX;
                prev = None;
                continue;
            }
            let Some((gf, g, gn)) = sex_font::stack::pick(&font, ch, false) else { continue };
            if let Some(p) = prev { pen += (if gn == 0 { gf.kerning(p, g, size) } else { 0 }); }
            let adv = gf.advance(g, size);
            if pen / FX >= right { break; }
            if ch != ' ' {
                let pad = 2;
                let gx0 = pen / FX - pad;
                let gw = ((adv / FX).max(1) as usize + 2 * pad as usize + 3).min(GLYPH_W);
                let phase = ((pen.rem_euclid(FX)) * 4 / FX) as u8;
                let sub = phase as i32 * FX / 4 + pad * FX;
                let key = GlyphKey { font: key_font, scalar: ch as u32, size: px as u16, phase, w: gw as u8, h: line_h as u8 };
                let acc = &mut self.acc;
                let bitmap = self.cache.get(key, |out| {
                    out.fill(0);
                    gf.draw_rendered(g, size, sub, asc + FX * (px / 6).max(1), gw, line_h, acc, out, Synthetic::NONE, render)
                });
                if let Some(cov) = bitmap {
                    for row in 0..line_h {
                        let py = y + row as i32;
                        if py < clip.y || py >= clip.y + clip.h || py < 0 || py >= c.h as i32 { continue; }
                        for col in 0..gw {
                            let a = cov[row * gw + col];
                            if a == 0 { continue; }
                            let pxx = gx0 + col as i32;
                            if pxx < clip.x || pxx >= right || pxx < 0 { continue; }
                            let i = py as usize * c.w + pxx as usize;
                            c.px[i] = blend_with(color, c.px[i], a, k) & 0xFF_FFFF;
                        }
                    }
                }
            }
            pen += adv;
            prev = (gn == 0).then_some(g);
        }
        let _ = &mut self.cover;
        (pen - x * FX + FX - 1) / FX
    }

    /// An icon from the SexOS set (`sex_icons`): 0 line (in `ink`), 1 file, 2 app.
    pub fn icon(&mut self, c: &mut Canvas, kind: u8, name: &'static str, side: usize, ink: u32, x: i32, y: i32) {
        let key = (kind, name, side, if kind == 0 { ink } else { 0 });
        let px = self.icons.entry(key).or_insert_with(|| {
            let (a, m) = sex_icons::scratch(side);
            let (mut acc, mut mask, mut out) = (vec![0; a], vec![0; m], vec![0; side * side]);
            let k = match kind { 0 => sex_icons::Kind::Line, 1 => sex_icons::Kind::File, _ => sex_icons::Kind::App };
            sex_icons::draw(k, name, side, &sex_icons::Palette::with_ink(ink), &mut acc, &mut mask, &mut out);
            out
        });
        c.blit_argb(x, y, side, px);
    }

    /// The SexOS lips, `width` pixels wide, top left at (x, y), `fade` of 255 strong.
    pub fn lips(&mut self, c: &mut Canvas, x: i32, y: i32, width: u32, fade: u8) {
        let (w, h) = (c.w as i32, c.h as i32);
        let base = c.px.as_mut_ptr();
        let at = move |dx: u32, dy: u32| -> Option<usize> {
            let (px, py) = (x + dx as i32, y + dy as i32);
            (px >= 0 && py >= 0 && px < w && py < h).then(|| py as usize * w as usize + px as usize)
        };
        // SAFETY: `at` keeps every index inside the canvas, and the two closures run
        // one after the other for each pixel, never at once.
        sex_pdx::brand::draw(width, sex_pdx::brand::Tone::Bright,
            |dx, dy| at(dx, dy).map_or(0, |i| unsafe { *base.add(i) }),
            |dx, dy, col| if let Some(i) = at(dx, dy) { unsafe { let p = base.add(i); *p = if fade == 255 { col } else { mix(*p, col, fade) }; } });
    }

    /// Paints the whole window.
    pub fn paint(&mut self, c: &mut Canvas, s: &Scene) -> Layout {
        let k = s.scale.max(1);
        let mut l = Layout { across: 1, page: 1, scroll: s.scroll, ..Layout::default() };
        let (w, h) = (c.w as i32, c.h as i32);
        c.fill(Rect::new(0, 0, w, h), CANVAS);
        // A very short window (a tile squeezed under another) keeps only the files:
        // no toolbar, status bar or column header, so what is left is all rows.
        let compact = h < 160 * k;
        let tool_h = if compact { 0 } else { 52 * k };
        let status_h = if compact { 0 } else { 28 * k };
        // Like Finder, a narrow window gives its room to the files: the sidebar needs 480 px of content beside it.
        let side_w = if s.sidebar && w >= 688 * k { 208 * k } else { 0 };
        let banner_h = if s.banner.is_some() { 44 * k } else { 0 };
        let tabs_h = if s.tabs.len() > 1 && !compact { 34 * k } else { 0 };
        // Split view gives both panes the room the preview panel would take.
        let split = s.other.is_some() && s.tool.is_none() && w - side_w >= 480 * k;
        let prev_w = if s.preview_on && !split && w - side_w >= 640 * k && s.tool.is_none() { 248 * k } else { 0 };

        // Sidebar, full height, like Finder.
        if side_w > 0 { self.sidebar(c, s, &mut l, Rect::new(0, 0, side_w, h - status_h)); }
        let main = Rect::new(side_w, 0, w - side_w, h);
        if tool_h > 0 { self.toolbar(c, s, &mut l, Rect::new(main.x, 0, main.w, tool_h)); }
        if let Some(b) = &s.banner { self.banner(c, s, &mut l, b, Rect::new(main.x, tool_h, main.w, banner_h)); }
        if tabs_h > 0 { self.tab_strip(c, s, &mut l, Rect::new(main.x, tool_h + banner_h, main.w, tabs_h)); }
        let mut body = Rect::new(main.x, tool_h + banner_h + tabs_h, main.w - prev_w, h - tool_h - banner_h - tabs_h - status_h);
        if let (true, Some(o)) = (split, &s.other) {
            // Two halves with a hairline between; the active one is marked with the accent.
            let half = body.w / 2;
            let (mine, theirs) = if o.right { (Rect::new(body.x, body.y, half, body.h), Rect::new(body.x + half + 1, body.y, body.w - half - 1, body.h)) }
                                 else { (Rect::new(body.x + body.w - half, body.y, half, body.h), Rect::new(body.x, body.y, body.w - half - 1, body.h)) };
            c.fill(Rect::new(body.x + if o.right { half } else { body.w - half - 1 }, body.y, 1, body.h), HAIRLINE);
            self.other_pane(c, s, &mut l, o, theirs);
            c.fill(Rect::new(mine.x, mine.y, mine.w, 2 * k), s.accent);
            body = Rect::new(mine.x, mine.y + 2 * k, mine.w, mine.h - 2 * k);
        }
        l.content = body;
        if let Some((title, text)) = s.tool {
            self.tool(c, s, body, title, text);
        } else {
            match s.view {
                View::Details => self.details(c, s, &mut l, body),
                View::Icons => self.icons(c, s, &mut l, body),
                View::Columns => self.columns(c, s, &mut l, body),
            }
            if s.rows.is_empty() && s.view != View::Columns { self.empty(c, s, body); }
        }
        if prev_w > 0 { self.preview(c, s, Rect::new(body.x + body.w, body.y, prev_w, body.h)); }
        if status_h > 0 { self.status(c, s, &mut l, Rect::new(0, h - status_h, w, status_h)); }
        if let Some(sheet) = &s.sheet { self.sheet(c, s, &mut l, sheet); }
        if let Some(menu) = &s.menu { self.menu(c, s, &mut l, menu); }
        l
    }

    fn hover(s: &Scene, hit: Hit) -> bool { s.hover == Some(hit) }

    fn sidebar(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        c.fill(r, SIDEBAR);
        c.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), HAIRLINE);
        // The mark, where other systems put theirs.
        self.lips(c, r.x + 18 * k, r.y + 16 * k, (34 * k) as u32, 255);
        self.text(c, r.x + 60 * k, r.y + 17 * k, 15 * k, true, TEXT, "Loom", r);
        self.text(c, r.x + 104 * k, r.y + 19 * k, 12 * k, false, FAINT, "Files", r);
        let mut y = r.y + 54 * k;
        let mut section = "";
        let row_h = 28 * k;
        for (i, p) in s.places.iter().enumerate() {
            if p.section != section {
                section = p.section;
                y += 8 * k;
                self.text(c, r.x + 18 * k, y, 11 * k, true, FAINT, p.section, r);
                y += 20 * k;
            }
            if y + row_h > r.y + r.h { break; }
            let row = Rect::new(r.x + 8 * k, y, r.w - 16 * k, row_h);
            if p.active { c.round(row, 6 * k, mix(SIDEBAR, s.accent, 70)); }
            else if Self::hover(s, Hit::Place(i)) { c.round(row, 6 * k, CONTROL); }
            let ink = if p.active { mix(s.accent, 0xFFFFFF, 120) } else { DIM };
            self.icon(c, 0, p.icon, (16 * k) as usize, ink, row.x + 10 * k, row.y + 6 * k);
            let label = self.fit(p.label, 13 * k, false, row.w - 60 * k);
            self.text(c, row.x + 34 * k, row.y + 6 * k, 13 * k, false, if p.active { TEXT } else { mix(TEXT, DIM, 90) }, &label, row);
            if p.eject {
                let e = Rect::new(row.x + row.w - 24 * k, row.y + 5 * k, 18 * k, 18 * k);
                self.icon(c, 0, "upload", (14 * k) as usize, DIM, e.x + 2 * k, e.y + 2 * k);
                l.hits.push((row, Hit::Place(i)));
                l.hits.push((e, Hit::Button(Cmd::Eject)));
                y += row_h + 2 * k;
                continue;
            }
            l.hits.push((row, Hit::Place(i)));
            y += row_h + 2 * k;
        }
    }

    fn tool_button(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect, icon: &'static str, hit: Hit, enabled: bool, on: bool) {
        let k = s.scale;
        if on { c.round(r, 7 * k, mix(CONTROL, s.accent, 70)); }
        else if enabled && Self::hover(s, hit) { c.round(r, 7 * k, CONTROL_HOVER); }
        let ink = if !enabled { FAINT } else if on { TEXT } else { mix(TEXT, DIM, 60) };
        let side = 18 * k;
        self.icon(c, 0, icon, side as usize, ink, r.x + (r.w - side) / 2, r.y + (r.h - side) / 2);
        if enabled { l.hits.push((r, hit)); }
    }

    fn toolbar(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        c.fill(r, TOOLBAR);
        c.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), HAIRLINE);
        let by = r.y + (r.h - 30 * k) / 2;
        let mut x = r.x + 10 * k;
        self.tool_button(c, s, l, Rect::new(x, by, 32 * k, 30 * k), "menu", Hit::Sidebar, true, false);
        x += 40 * k;
        self.tool_button(c, s, l, Rect::new(x, by, 32 * k, 30 * k), "chevron-left", Hit::Back, s.can_back, false);
        x += 34 * k;
        self.tool_button(c, s, l, Rect::new(x, by, 32 * k, 30 * k), "chevron-right", Hit::Forward, s.can_forward, false);
        x += 34 * k;
        self.tool_button(c, s, l, Rect::new(x, by, 32 * k, 30 * k), "arrow-up", Hit::Up, s.can_up, false);
        x += 44 * k;
        // Right side, right to left: more, search, preview, views.
        let mut right = r.x + r.w - 10 * k;
        right -= 32 * k;
        self.tool_button(c, s, l, Rect::new(right, by, 32 * k, 30 * k), "more", Hit::More, true, false);
        // A narrow window keeps the path bar readable: search folds to a button (it widens
        // while typing) and the preview toggle goes, since there is no room for the panel.
        let narrow = r.w < 720 * k;
        let search_w = if r.w > 900 * k { 200 * k } else if !narrow || s.search.is_some() { 150 * k } else { 32 * k };
        right -= search_w + 8 * k;
        let sr = Rect::new(right, by, search_w, 30 * k);
        match &s.search {
            Some(f) => {
                c.framed(sr, 8 * k, WELL, s.accent);
                self.icon(c, 0, "search", (14 * k) as usize, DIM, sr.x + 10 * k, sr.y + 8 * k);
                self.field_text(c, s, Rect::new(sr.x + 30 * k, sr.y, sr.w - 36 * k, sr.h), f);
            }
            None => {
                c.framed(sr, 8 * k, if Self::hover(s, Hit::Search) { CONTROL_HOVER } else { CONTROL }, HAIRLINE);
                self.icon(c, 0, "search", (14 * k) as usize, DIM, sr.x + 10 * k, sr.y + 8 * k);
                if sr.w > 60 * k {
                    let label = self.fit(s.search_label, 13 * k, false, sr.w - 40 * k);
                    self.text(c, sr.x + 30 * k, sr.y + 7 * k, 13 * k, false, FAINT, &label, sr);
                }
            }
        }
        l.hits.push((sr, Hit::Search));
        if !narrow {
            right -= 40 * k;
            self.tool_button(c, s, l, Rect::new(right, by, 32 * k, 30 * k), "eye", Hit::Preview, true, s.preview_on);
        }
        // Icons | Details | Columns.
        let seg_w = 34 * k;
        right -= 3 * seg_w + 12 * k;
        let seg = Rect::new(right, by, 3 * seg_w, 30 * k);
        c.framed(seg, 8 * k, CONTROL, HAIRLINE);
        for (i, (v, icon)) in [(View::Icons, "grid"), (View::Details, "list"), (View::Columns, "split")].iter().enumerate() {
            let b = Rect::new(seg.x + i as i32 * seg_w, seg.y, seg_w, seg.h);
            let on = s.view == *v;
            if on { c.round(Rect::new(b.x + 2 * k, b.y + 2 * k, b.w - 4 * k, b.h - 4 * k), 6 * k, mix(CONTROL, s.accent, 110)); }
            else if Self::hover(s, Hit::View(*v)) { c.round(Rect::new(b.x + 2 * k, b.y + 2 * k, b.w - 4 * k, b.h - 4 * k), 6 * k, CONTROL_HOVER); }
            self.icon(c, 0, icon, (16 * k) as usize, if on { TEXT } else { DIM }, b.x + (b.w - 16 * k) / 2, b.y + 7 * k);
            l.hits.push((b, Hit::View(*v)));
        }
        // The path bar fills what is left.
        let pr = Rect::new(x, by, (right - 12 * k - x).max(60 * k), 30 * k);
        match &s.location {
            Some(f) => {
                c.framed(pr, 8 * k, WELL, s.accent);
                self.field_text(c, s, Rect::new(pr.x + 10 * k, pr.y, pr.w - 16 * k, pr.h), f);
                l.hits.push((pr, Hit::Field));
            }
            None => {
                c.framed(pr, 8 * k, WELL, HAIRLINE);
                l.hits.push((pr, Hit::PathBar));
                self.crumbs(c, s, l, pr);
            }
        }
    }

    /// Path bar segments; the deepest ones win when they don't all fit.
    fn crumbs(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, pr: Rect) {
        let k = s.scale;
        let n = s.crumbs.len();
        if n == 0 { return; }
        let sep = 18 * k;
        let widths: Vec<i32> = s.crumbs.iter().enumerate().map(|(i, t)| self.measure(t, 13 * k, i + 1 == n) + 16 * k + if i == 0 { 18 * k } else { 0 }).collect();
        let room = pr.w - 16 * k;
        let mut first = 0;
        let mut total: i32 = widths.iter().sum::<i32>() + sep * (n as i32 - 1);
        while first + 1 < n && total > room { total -= widths[first] + sep; first += 1; }
        let mut x = pr.x + 6 * k;
        if first > 0 { x += self.text(c, x, pr.y + 7 * k, 13 * k, false, FAINT, "\u{2026}", pr) + 4 * k; }
        for i in first..n {
            let last = i + 1 == n;
            let wseg = widths[i].min(pr.x + pr.w - 6 * k - x);
            if wseg < 20 * k { break; }
            let b = Rect::new(x, pr.y + 3 * k, wseg, pr.h - 6 * k);
            if Self::hover(s, Hit::Crumb(i)) && !last { c.round(b, 6 * k, CONTROL_HOVER); }
            if i == 0 { self.icon(c, 0, "home", (14 * k) as usize, if last { TEXT } else { DIM }, b.x + 6 * k, b.y + 5 * k); }
            let label = self.fit(s.crumbs[i], 13 * k, last, wseg - 14 * k - if i == 0 { 18 * k } else { 0 });
            self.text(c, b.x + 7 * k + if i == 0 { 18 * k } else { 0 }, b.y + 4 * k, 13 * k, last, if last { TEXT } else { DIM }, &label, b);
            l.hits.push((b, Hit::Crumb(i)));
            x += wseg;
            if !last {
                self.icon(c, 0, "chevron-right", (12 * k) as usize, FAINT, x + 3 * k, pr.y + 9 * k);
                x += sep;
            }
        }
    }

    fn field_text(&mut self, c: &mut Canvas, s: &Scene, r: Rect, f: &Field) {
        let k = s.scale;
        let shown: String = if f.secret { "\u{2022}".repeat(f.text.chars().count()) } else { String::from(f.text) };
        let to_shown = |b: usize| -> usize { if f.secret { f.text[..b.min(f.text.len())].chars().count() * 3 } else { b.min(f.text.len()) } };
        let ty = r.y + (r.h - 18 * k) / 2;
        // Keep the caret in view: scroll the text left when it runs past the field.
        let caret_x = self.measure(&shown[..to_shown(f.caret)], 13 * k, false);
        let shift = (caret_x - (r.w - 8 * k)).max(0);
        if let Some((a, b)) = f.select {
            let (a, b) = (a.min(b), a.max(b));
            let x0 = self.measure(&shown[..to_shown(a)], 13 * k, false);
            let x1 = self.measure(&shown[..to_shown(b)], 13 * k, false);
            let sel = Rect::new(r.x + x0 - shift, ty, (x1 - x0).max(1), 18 * k);
            c.fill(Rect::new(sel.x.max(r.x), sel.y, (sel.w).min(r.x + r.w - sel.x.max(r.x)), sel.h), mix(WELL, s.accent, 120));
        }
        if shown.is_empty() { self.text(c, r.x, ty, 13 * k, false, FAINT, f.hint, r); }
        self.text(c, r.x - shift, ty, 13 * k, false, TEXT, &shown, r);
        c.fill(Rect::new(r.x + caret_x - shift, ty, k.max(1) + (k > 1) as i32, 18 * k), s.accent);
    }

    fn banner(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, b: &Banner, r: Rect) {
        let k = s.scale;
        c.fill(r, mix(CANVAS, s.accent, 40));
        c.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), mix(HAIRLINE, s.accent, 90));
        self.icon(c, 0, "question", (18 * k) as usize, mix(s.accent, 0xFFFFFF, 100), r.x + 14 * k, r.y + 13 * k);
        let mut bx = r.x + r.w - 12 * k;
        let mut rects = Vec::new();
        for btn in b.buttons.iter().rev() {
            let bw = self.measure(btn.label, 13 * k, true) + 28 * k;
            bx -= bw;
            rects.push((Rect::new(bx, r.y + 8 * k, bw, 28 * k), btn));
            bx -= 8 * k;
        }
        let text = self.fit(b.text, 13 * k, false, bx - r.x - 48 * k);
        self.text(c, r.x + 42 * k, r.y + 13 * k, 13 * k, false, TEXT, &text, r);
        for (br, btn) in rects { self.button(c, s, l, br, btn); }
    }

    fn button(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect, b: &Button) {
        let k = s.scale;
        let hov = Self::hover(s, Hit::Button(b.cmd));
        let (fill, ink) = match b.style {
            Style::Primary => (if hov { mix(s.accent, 0xFFFFFF, 30) } else { s.accent }, 0xFFFFFF),
            Style::Danger => (if hov { mix(DANGER, 0xFFFFFF, 30) } else { DANGER }, 0xFFFFFF),
            Style::Plain => (if hov { CONTROL_HOVER } else { CONTROL }, TEXT),
        };
        c.framed(r, 7 * k, fill, if b.style == Style::Plain { HAIRLINE } else { fill });
        let tw = self.measure(b.label, 13 * k, true);
        self.text(c, r.x + (r.w - tw) / 2, r.y + (r.h - 18 * k) / 2, 13 * k, true, ink, b.label, r);
        l.hits.push((r, Hit::Button(b.cmd)));
    }

    fn row_fill(&self, c: &mut Canvas, s: &Scene, r: Rect, row: &Row, hit: Hit) {
        let k = s.scale;
        if row.target { c.framed(r, 6 * k, mix(CANVAS, s.accent, 70), s.accent); }
        else if row.selected { c.round(r, 6 * k, mix(CANVAS, s.accent, if row.cursor { 150 } else { 110 })); }
        else if s.hover == Some(hit) { c.round(r, 6 * k, mix(CANVAS, CONTROL, 200)); }
    }

    fn details(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        let head_h = if r.h < 132 * k { 0 } else { 28 * k };
        let row_h = 28 * k;
        // Columns: name grows, then Size, Kind, Modified when there is room.
        let show_mod = r.w >= 620 * k;
        let show_kind = r.w >= 460 * k;
        let (size_w, kind_w, mod_w) = (90 * k, if show_kind { 120 * k } else { 0 }, if show_mod { 140 * k } else { 0 });
        let name_w = r.w - size_w - kind_w - mod_w - 24 * k;
        let cols = [(Sort::Name, "Name", r.x + 12 * k, name_w), (Sort::Size, "Size", r.x + 12 * k + name_w, size_w),
                    (Sort::Kind, "Kind", r.x + 12 * k + name_w + size_w, kind_w), (Sort::Modified, "Modified", r.x + 12 * k + name_w + size_w + kind_w, mod_w)];
        if head_h > 0 {
            c.fill(Rect::new(r.x, r.y, r.w, head_h), CANVAS);
            c.fill(Rect::new(r.x + 8 * k, r.y + head_h - 1, r.w - 16 * k, 1), HAIRLINE);
        }
        for (sort, label, x, cw) in cols {
            if cw == 0 || head_h == 0 { continue; }
            let hr = Rect::new(x, r.y, cw, head_h);
            if Self::hover(s, Hit::Header(sort)) { c.round(Rect::new(hr.x, hr.y + 3 * k, hr.w - 4 * k, hr.h - 6 * k), 5 * k, CONTROL); }
            let on = s.sort.0 == sort;
            let tw = self.text(c, x + 8 * k, r.y + 6 * k, 12 * k, true, if on { TEXT } else { DIM }, label, hr);
            if on { self.icon(c, 0, if s.sort.1 { "chevron-up" } else { "chevron-down" }, (12 * k) as usize, DIM, x + 12 * k + tw, r.y + 8 * k); }
            if x > r.x + 12 * k { c.fill(Rect::new(x, r.y + 7 * k, 1, head_h - 14 * k), HAIRLINE); }
            l.hits.push((hr, Hit::Header(sort)));
        }
        let list = Rect::new(r.x, r.y + head_h, r.w, r.h - head_h);
        l.hits.push((list, Hit::Content));
        let page = (list.h / row_h).max(1) as usize;
        l.page = page;
        let total = s.rows.len() as i32 * row_h;
        let mut scroll = s.scroll;
        if let Some(f) = s.follow {
            let top = f as i32 * row_h;
            if top < scroll { scroll = top; }
            if top + row_h > scroll + list.h - 4 * k { scroll = top + row_h - list.h + 4 * k; }
        }
        scroll = scroll.clamp(0, (total - list.h + 8 * k).max(0));
        l.scroll = scroll;
        let first = (scroll / row_h) as usize;
        for (i, row) in s.rows.iter().enumerate().skip(first) {
            let y = list.y + 4 * k + i as i32 * row_h - scroll;
            if y >= list.y + list.h { break; }
            let rr = Rect::new(r.x + 6 * k, y, r.w - 12 * k, row_h - 2 * k);
            self.row_fill(c, s, rr, row, Hit::Item(i));
            let clip = Rect::new(rr.x, list.y, rr.w, list.h);
            if i % 2 == 1 && !row.selected && !row.target && s.hover != Some(Hit::Item(i)) {
                c.round(Rect::new(rr.x, rr.y.max(list.y), rr.w, (rr.h).min(list.y + list.h - rr.y.max(list.y))), 6 * k, mix(CANVAS, CARD, 90));
            }
            let ink = TEXT;
            match row.thumb {
                Some((tw, th, px)) if tw <= 112 => {
                    // A tiny copy of the thumbnail: nearest sample to 20 px.
                    let side = 20 * k;
                    let sc = (tw.max(th) as i32).max(1);
                    let (dw, dh) = (tw as i32 * side / sc, th as i32 * side / sc);
                    let mut small = vec![0u32; (dw * dh).max(0) as usize];
                    for yy in 0..dh { for xx in 0..dw { small[(yy * dw + xx) as usize] = px[((yy * sc / side) as usize).min(th - 1) * tw + ((xx * sc / side) as usize).min(tw - 1)]; } }
                    if y >= list.y && y + side < list.y + list.h { c.blit(rr.x + 8 * k + (side - dw) / 2, rr.y + 3 * k + (side - dh) / 2, dw as usize, dh as usize, &small); }
                }
                _ => if y >= list.y - 4 * k && y + 20 * k <= list.y + list.h { self.icon(c, 1, row.kind, (20 * k) as usize, 0, rr.x + 8 * k, rr.y + 3 * k); },
            }
            let mut name = String::from(row.name);
            if !row.note.is_empty() { name.push_str("   "); }
            let nw = name_w - 44 * k;
            let shown = self.fit(&name, 13 * k, false, nw);
            let used = self.text(c, rr.x + 36 * k, rr.y + 5 * k, 13 * k, false, ink, &shown, clip);
            if !row.note.is_empty() && used < nw {
                let note = self.fit(row.note, 12 * k, false, nw - used);
                self.text(c, rr.x + 36 * k + used, rr.y + 6 * k, 12 * k, false, DIM, &note, clip);
            }
            let size = if row.dir { String::from("\u{2014}") } else { human(row.size) };
            let sz = self.measure(&size, 12 * k, false);
            self.text(c, cols[1].2 + size_w - 12 * k - sz, rr.y + 6 * k, 12 * k, false, DIM, &size, clip);
            if show_kind { self.text(c, cols[2].2 + 8 * k, rr.y + 6 * k, 12 * k, false, DIM, kind_label(row.kind, row.dir), Rect::new(cols[2].2, clip.y, kind_w - 8 * k, clip.h)); }
            if show_mod { if let Some(m) = row.modified { self.text(c, cols[3].2 + 8 * k, rr.y + 6 * k, 12 * k, false, DIM, &when(m), Rect::new(cols[3].2, clip.y, mod_w, clip.h)); } }
            let hit_r = Rect::new(rr.x, rr.y.max(list.y), rr.w, (rr.y + rr.h).min(list.y + list.h) - rr.y.max(list.y));
            if hit_r.h > 0 { l.hits.push((hit_r, Hit::Item(i))); }
        }
        self.scrollbar(c, s, list, scroll, total);
    }

    fn icons(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        let (cell_w, cell_h) = (124 * k, 140 * k);
        let across = ((r.w - 16 * k) / cell_w).max(1);
        let gap = ((r.w - 16 * k) - across * cell_w) / across.max(1);
        l.across = across as usize;
        l.hits.push((r, Hit::Content));
        l.page = ((r.h / cell_h).max(1) as usize) * across as usize;
        let rows = (s.rows.len() as i32 + across - 1) / across;
        let total = rows * cell_h + 16 * k;
        let mut scroll = s.scroll;
        if let Some(f) = s.follow {
            let top = (f as i32 / across) * cell_h;
            if top + cell_h > scroll + r.h - 8 * k { scroll = top + cell_h - r.h + 8 * k; }
            // A tile taller than the view shows its picture, not just its label.
            if top < scroll { scroll = top; }
        }
        scroll = scroll.clamp(0, (total - r.h).max(0));
        l.scroll = scroll;
        for (i, row) in s.rows.iter().enumerate() {
            let (cx, cy) = (i as i32 % across, i as i32 / across);
            let x = r.x + 8 * k + cx * (cell_w + gap) + gap / 2;
            let y = r.y + 10 * k + cy * cell_h - scroll;
            if y + cell_h < r.y { continue; }
            if y >= r.y + r.h { break; }
            let clip = Rect::new(r.x, r.y, r.w, r.h);
            let tile = Rect::new(x + 4 * k, y, cell_w - 8 * k, cell_h - 8 * k);
            let pic = Rect::new(tile.x + (tile.w - 88 * k) / 2, tile.y + 6 * k, 88 * k, 88 * k);
            if row.target { c.framed(Rect::new(pic.x - 6 * k, pic.y - 4 * k, pic.w + 12 * k, pic.h + 8 * k), 10 * k, mix(CANVAS, s.accent, 70), s.accent); }
            else if row.selected { c.round(Rect::new(pic.x - 6 * k, pic.y - 4 * k, pic.w + 12 * k, pic.h + 8 * k), 10 * k, mix(CANVAS, CONTROL, 220)); }
            else if s.hover == Some(Hit::Item(i)) { c.round(Rect::new(pic.x - 6 * k, pic.y - 4 * k, pic.w + 12 * k, pic.h + 8 * k), 10 * k, mix(CANVAS, CONTROL, 140)); }
            if y >= r.y && y + 96 * k <= r.y + r.h {
                match row.thumb {
                    Some((tw, th, px)) => {
                        // Thumbnails are at most 112 px: shrink to the 88 px tile.
                        let side = pic.w;
                        let sc = (tw.max(th) as i32).max(1);
                        let (dw, dh) = ((tw as i32 * side / sc).max(1), (th as i32 * side / sc).max(1));
                        let mut small = vec![0u32; (dw * dh) as usize];
                        for yy in 0..dh { for xx in 0..dw { small[(yy * dw + xx) as usize] = px[((yy * sc / side) as usize).min(th - 1) * tw + ((xx * sc / side) as usize).min(tw - 1)]; } }
                        let (ox, oy) = (pic.x + (side - dw) / 2, pic.y + (side - dh) / 2);
                        c.round(Rect::new(ox - k, oy - k, dw + 2 * k, dh + 2 * k), 3 * k, HAIRLINE);
                        c.blit(ox, oy, dw as usize, dh as usize, &small);
                    }
                    None => self.icon(c, 1, row.kind, (76 * k) as usize, 0, pic.x + 6 * k, pic.y + 6 * k),
                }
            }
            // The name under it, on an accent pill when selected (two lines at most).
            let lines = self.wrap(row.name, 12 * k, tile.w - 8 * k, 2);
            let ly = pic.y + pic.h + 8 * k;
            for (n, line) in lines.iter().enumerate() {
                let tw = self.measure(line, 12 * k, false);
                let lx = tile.x + (tile.w - tw) / 2;
                let lr = Rect::new(lx - 5 * k, ly + n as i32 * 16 * k - k, tw + 10 * k, 17 * k);
                if row.selected && lr.y >= r.y && lr.y + lr.h <= r.y + r.h { c.round(lr, 5 * k, mix(CANVAS, s.accent, if row.cursor { 210 } else { 150 })); }
                self.text(c, lx, ly + n as i32 * 16 * k - 2 * k, 12 * k, false, if row.selected { 0xFFFFFF } else { TEXT }, line, clip);
            }
            if !row.note.is_empty() && lines.len() < 2 {
                let note = self.fit(row.note.trim(), 11 * k, false, tile.w - 8 * k);
                let tw = self.measure(&note, 11 * k, false);
                self.text(c, tile.x + (tile.w - tw) / 2, ly + 16 * k, 11 * k, false, DIM, &note, clip);
            }
            let hr = Rect::new(tile.x, tile.y.max(r.y), tile.w, (tile.y + tile.h).min(r.y + r.h) - tile.y.max(r.y));
            if hr.h > 0 { l.hits.push((hr, Hit::Item(i))); }
        }
        self.scrollbar(c, s, r, scroll, total);
    }

    /// Breaks `s` into at most `lines` lines that fit `max` pixels, the last cut short.
    fn wrap(&mut self, s: &str, px: i32, max: i32, lines: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = s;
        while !rest.is_empty() && out.len() < lines {
            if out.len() + 1 == lines || self.measure(rest, px, false) <= max { out.push(self.fit(rest, px, false, max)); break; }
            // The longest head that fits, broken after a space, dot, dash or underscore if one is near.
            let mut cut = 0;
            for (i, ch) in rest.char_indices() {
                let end = i + ch.len_utf8();
                if self.measure(&rest[..end], px, false) > max { break; }
                cut = end;
            }
            if cut == 0 { cut = rest.chars().next().map_or(1, |c| c.len_utf8()); }
            if let Some(b) = rest[..cut].rfind([' ', '.', '-', '_']).filter(|b| *b > cut / 2) { cut = b + 1; }
            out.push(String::from(&rest[..cut]));
            rest = &rest[cut..];
        }
        out
    }

    fn columns(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        let col_w = 220 * k;
        let row_h = 26 * k;
        // The last columns that fit, the current folder's always.
        let fit = ((r.w / col_w).max(1)) as usize;
        let n = s.columns.len() + 1;
        let first = n.saturating_sub(fit);
        l.hits.push((r, Hit::Content));
        let mut x = r.x;
        for ci in first..n {
            let last = ci + 1 == n;
            let cr = Rect::new(x, r.y, if last { (r.x + r.w - x).max(col_w) } else { col_w }, r.h);
            if !last { c.fill(Rect::new(cr.x + cr.w - 1, cr.y, 1, cr.h), HAIRLINE); }
            if last {
                l.page = (cr.h / row_h).max(1) as usize;
                let total = s.rows.len() as i32 * row_h + 8 * k;
                let mut scroll = s.scroll;
                if let Some(f) = s.follow {
                    let top = f as i32 * row_h;
                    if top < scroll { scroll = top; }
                    if top + row_h > scroll + cr.h - 8 * k { scroll = top + row_h - cr.h + 8 * k; }
                }
                scroll = scroll.clamp(0, (total - cr.h).max(0));
                l.scroll = scroll;
                for (i, row) in s.rows.iter().enumerate() {
                    let y = cr.y + 4 * k + i as i32 * row_h - scroll;
                    if y + row_h < cr.y { continue; }
                    if y >= cr.y + cr.h { break; }
                    let rr = Rect::new(cr.x + 6 * k, y, col_w - 12 * k, row_h - 2 * k);
                    self.row_fill(c, s, rr, row, Hit::Item(i));
                    if y >= cr.y { self.icon(c, 1, row.kind, (18 * k) as usize, 0, rr.x + 6 * k, rr.y + 3 * k); }
                    let name = self.fit(row.name, 13 * k, false, rr.w - 50 * k);
                    self.text(c, rr.x + 30 * k, rr.y + 4 * k, 13 * k, false, TEXT, &name, Rect::new(rr.x, cr.y, rr.w, cr.h));
                    if row.dir { self.icon(c, 0, "chevron-right", (12 * k) as usize, DIM, rr.x + rr.w - 18 * k, rr.y + 7 * k); }
                    let hr = Rect::new(rr.x, rr.y.max(cr.y), rr.w, (rr.y + rr.h).min(cr.y + cr.h) - rr.y.max(cr.y));
                    if hr.h > 0 { l.hits.push((hr, Hit::Item(i))); }
                }
                if s.rows.is_empty() { self.text(c, cr.x + 16 * k, cr.y + 14 * k, 13 * k, false, FAINT, s.empty, cr); }
                self.scrollbar(c, s, Rect::new(cr.x, cr.y, col_w, cr.h), scroll, total);
            } else {
                let col = &s.columns[ci];
                // Keep the chosen row in sight.
                let skip = col.chosen.map_or(0, |ch| (ch as i32 + 2 - cr.h / row_h).max(0)) as usize;
                for (i, (name, dir)) in col.rows.iter().enumerate().skip(skip) {
                    let y = cr.y + 4 * k + (i - skip) as i32 * row_h;
                    if y + row_h > cr.y + cr.h { break; }
                    let rr = Rect::new(cr.x + 6 * k, y, cr.w - 12 * k, row_h - 2 * k);
                    let chosen = col.chosen == Some(i);
                    if chosen { c.round(rr, 6 * k, mix(CANVAS, CONTROL, 230)); }
                    else if s.hover == Some(Hit::Column(ci, i)) { c.round(rr, 6 * k, mix(CANVAS, CONTROL, 140)); }
                    self.icon(c, 1, if *dir { "folder" } else { "file" }, (18 * k) as usize, 0, rr.x + 6 * k, rr.y + 3 * k);
                    let label = self.fit(name, 13 * k, false, rr.w - 50 * k);
                    self.text(c, rr.x + 30 * k, rr.y + 4 * k, 13 * k, false, if chosen { TEXT } else { mix(TEXT, DIM, 110) }, &label, rr);
                    if *dir { self.icon(c, 0, "chevron-right", (12 * k) as usize, DIM, rr.x + rr.w - 18 * k, rr.y + 7 * k); }
                    l.hits.push((rr, Hit::Column(ci, i)));
                }
            }
            x += col_w;
        }
    }

    fn scrollbar(&mut self, c: &mut Canvas, s: &Scene, r: Rect, scroll: i32, total: i32) {
        let k = s.scale;
        if total <= r.h || r.h < 40 * k { return; }
        let track = Rect::new(r.x + r.w - 9 * k, r.y + 4 * k, 5 * k, r.h - 8 * k);
        let th = (track.h * r.h / total).max(24 * k);
        let ty = track.y + (track.h - th) * scroll / (total - r.h).max(1);
        c.round(Rect::new(track.x, ty, track.w, th), 3 * k, mix(CANVAS, DIM, 110));
    }

    fn empty(&mut self, c: &mut Canvas, s: &Scene, r: Rect) {
        let k = s.scale;
        if r.h < 160 * k { return; }
        let lw = (96 * k) as u32;
        let lh = sex_pdx::brand::height_for(lw) as i32;
        let cx = r.x + r.w / 2;
        let cy = r.y + r.h / 2 - 30 * k;
        self.lips(c, cx - lw as i32 / 2, cy - lh, lw, 70);
        let tw = self.measure(s.empty, 15 * k, true);
        self.text(c, cx - tw / 2, cy + 18 * k, 15 * k, true, DIM, s.empty, r);
    }

    fn tool(&mut self, c: &mut Canvas, s: &Scene, r: Rect, title: &str, text: &str) {
        let k = s.scale;
        let card = Rect::new(r.x + 16 * k, r.y + 16 * k, r.w - 32 * k, r.h - 32 * k);
        c.framed(card, 12 * k, CARD, HAIRLINE);
        self.text(c, card.x + 20 * k, card.y + 16 * k, 17 * k, true, TEXT, title, card);
        c.fill(Rect::new(card.x + 16 * k, card.y + 48 * k, card.w - 32 * k, 1), HAIRLINE);
        let mut y = card.y + 58 * k;
        let inner = Rect::new(card.x + 20 * k, card.y, card.w - 40 * k, card.h - 8 * k);
        for line in text.lines() {
            if y + 18 * k > card.y + card.h - 8 * k { break; }
            let chosen = line.starts_with("> ");
            let body = if chosen { &line[2..] } else { line.strip_prefix("  ").unwrap_or(line) };
            if chosen { c.round(Rect::new(card.x + 12 * k, y - 3 * k, card.w - 24 * k, 24 * k), 6 * k, mix(CARD, s.accent, 110)); }
            let shown = self.fit(body, 13 * k, false, inner.w);
            self.text(c, inner.x, y, 13 * k, chosen, if chosen || !line.starts_with(' ') { TEXT } else { mix(TEXT, DIM, 80) }, &shown, inner);
            y += if line.is_empty() { 10 * k } else { 22 * k };
        }
    }

    fn preview(&mut self, c: &mut Canvas, s: &Scene, r: Rect) {
        let k = s.scale;
        c.fill(r, mix(CANVAS, SIDEBAR, 120));
        c.fill(Rect::new(r.x, r.y, 1, r.h), HAIRLINE);
        let Some(p) = &s.preview else {
            let t = "Select an item to see it here";
            let tw = self.measure(t, 12 * k, false).min(r.w - 24 * k);
            self.text(c, r.x + (r.w - tw) / 2, r.y + r.h / 2 - 8 * k, 12 * k, false, FAINT, t, Rect::new(r.x + 12 * k, r.y, r.w - 24 * k, r.h));
            return;
        };
        let pic = Rect::new(r.x + 24 * k, r.y + 24 * k, r.w - 48 * k, r.w - 48 * k);
        match p.thumb {
            Some((tw, th, px)) => {
                // Up to 2x the 112 px thumbnail, nearest sample.
                let side = pic.w.min(2 * 112 * k);
                let sc = (tw.max(th) as i32).max(1);
                let (dw, dh) = ((tw as i32 * side / sc).max(1), (th as i32 * side / sc).max(1));
                let mut big = vec![0u32; (dw * dh) as usize];
                for yy in 0..dh { for xx in 0..dw { big[(yy * dw + xx) as usize] = px[((yy * sc / side) as usize).min(th - 1) * tw + ((xx * sc / side) as usize).min(tw - 1)]; } }
                let (ox, oy) = (pic.x + (pic.w - dw) / 2, pic.y + (pic.h - dh) / 2);
                c.shadow(Rect::new(ox, oy, dw, dh), 4 * k);
                c.blit(ox, oy, dw as usize, dh as usize, &big);
            }
            None => {
                let side = (pic.w * 2 / 3).min(128 * k);
                self.icon(c, 1, p.kind, side as usize, 0, pic.x + (pic.w - side) / 2, pic.y + (pic.h - side) / 2);
            }
        }
        let mut y = pic.y + pic.h + 16 * k;
        let inner = Rect::new(r.x + 18 * k, r.y, r.w - 36 * k, r.h);
        for line in self.wrap(p.name, 15 * k, inner.w, 3) {
            let tw = self.measure(&line, 15 * k, true);
            self.text(c, inner.x + (inner.w - tw).max(0) / 2, y, 15 * k, true, TEXT, &line, inner);
            y += 20 * k;
        }
        let sub = alloc::format!("{}{}", p.kind_label, if p.dir { String::new() } else { alloc::format!(" \u{2022} {}", human(p.size)) });
        let tw = self.measure(&sub, 12 * k, false);
        self.text(c, inner.x + (inner.w - tw).max(0) / 2, y + 2 * k, 12 * k, false, DIM, &sub, inner);
        y += 30 * k;
        c.fill(Rect::new(inner.x, y, inner.w, 1), HAIRLINE);
        y += 12 * k;
        self.text(c, inner.x, y, 12 * k, true, DIM, "Information", inner);
        y += 22 * k;
        let size = if p.dir { String::from("\u{2014}") } else { human(p.size) };
        let modified = p.modified.map(when).unwrap_or_else(|| String::from("\u{2014}"));
        for (label, value) in [("Kind", String::from(p.kind_label)), ("Size", size), ("Modified", modified)] {
            self.text(c, inner.x, y, 12 * k, false, FAINT, label, inner);
            let v = self.fit(&value, 12 * k, false, inner.w - 76 * k);
            self.text(c, inner.x + 76 * k, y, 12 * k, false, TEXT, &v, inner);
            y += 20 * k;
        }
        if !p.note.trim().is_empty() {
            for line in self.wrap(p.note.trim(), 12 * k, inner.w, 3) {
                self.text(c, inner.x, y, 12 * k, false, DIM, &line, inner);
                y += 18 * k;
            }
        }
    }

    fn status(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        c.fill(r, TOOLBAR);
        c.fill(Rect::new(r.x, r.y, r.w, 1), HAIRLINE);
        let ty = r.y + 6 * k;
        let mut x = r.x + 14 * k;
        x += self.text(c, x, ty, 12 * k, false, DIM, s.counts, r) + 16 * k;
        let mut right = r.x + r.w - 14 * k;
        if !s.space.is_empty() {
            let sw = self.measure(s.space, 12 * k, false);
            right -= sw;
            self.text(c, right, ty, 12 * k, false, FAINT, s.space, r);
            right -= 18 * k;
        }
        if let Some((pct, label)) = s.progress {
            // Stop, a bar, and what is going on.
            let stop = Rect::new(right - 22 * k, r.y + 4 * k, 22 * k, 20 * k);
            if Self::hover(s, Hit::Button(Cmd::Stop)) { c.round(stop, 5 * k, CONTROL_HOVER); }
            self.icon(c, 0, "close", (12 * k) as usize, DIM, stop.x + 5 * k, stop.y + 4 * k);
            l.hits.push((stop, Hit::Button(Cmd::Stop)));
            let bar = Rect::new(stop.x - 8 * k - 120 * k, r.y + 11 * k, 120 * k, 6 * k);
            c.round(bar, 3 * k, WELL);
            c.round(Rect::new(bar.x, bar.y, (bar.w * pct.min(100) as i32 / 100).max(6 * k), bar.h), 3 * k, s.accent);
            right = bar.x - 10 * k;
            let t = self.fit(label, 12 * k, false, right - x);
            let tw = self.measure(&t, 12 * k, false);
            self.text(c, right - tw, ty, 12 * k, false, TEXT, &t, r);
            right -= tw + 16 * k;
        }
        if !s.status.is_empty() && right - x > 40 * k {
            let t = self.fit(s.status, 12 * k, false, right - x);
            self.text(c, x, ty, 12 * k, false, mix(TEXT, s.accent, 60), &t, r);
        }
    }

    /// Folder tabs, like Dolphin's: the active one joins the folder below it.
    fn tab_strip(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, r: Rect) {
        let k = s.scale;
        c.fill(r, TOOLBAR);
        c.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), HAIRLINE);
        let plus = 30 * k;
        let n = s.tabs.len() as i32;
        let tw = ((r.w - 16 * k - plus) / n.max(1)).clamp(60 * k, 220 * k);
        let mut x = r.x + 8 * k;
        for (i, t) in s.tabs.iter().enumerate() {
            if x + tw > r.x + r.w - plus { break; }
            let tr = Rect::new(x, r.y + 4 * k, tw - 4 * k, r.h - 4 * k);
            if t.active {
                c.round(tr, 7 * k, CANVAS);
                c.fill(Rect::new(tr.x, tr.y + tr.h - 7 * k, tr.w, 7 * k), CANVAS);
                c.fill(Rect::new(tr.x + 10 * k, tr.y, tr.w - 20 * k, 2 * k), s.accent);
            } else if Self::hover(s, Hit::Tab(i)) || Self::hover(s, Hit::TabClose(i)) { c.round(Rect::new(tr.x, tr.y, tr.w, tr.h - 4 * k), 7 * k, CONTROL); }
            self.icon(c, 0, "folder", (14 * k) as usize, if t.active { mix(s.accent, 0xFFFFFF, 120) } else { DIM }, tr.x + 10 * k, tr.y + 8 * k);
            let label = self.fit(t.label, 13 * k, false, tr.w - 60 * k);
            self.text(c, tr.x + 30 * k, tr.y + 7 * k, 13 * k, false, if t.active { TEXT } else { DIM }, &label, tr);
            l.hits.push((tr, Hit::Tab(i)));
            let cr = Rect::new(tr.x + tr.w - 24 * k, tr.y + 6 * k, 18 * k, 18 * k);
            if t.active || Self::hover(s, Hit::Tab(i)) || Self::hover(s, Hit::TabClose(i)) {
                if Self::hover(s, Hit::TabClose(i)) { c.round(cr, 5 * k, CONTROL_HOVER); }
                self.icon(c, 0, "close", (12 * k) as usize, DIM, cr.x + 3 * k, cr.y + 3 * k);
            }
            l.hits.push((cr, Hit::TabClose(i)));
            x += tw;
        }
        let pr = Rect::new(x + 2 * k, r.y + 5 * k, plus - 6 * k, r.h - 10 * k);
        self.tool_button(c, s, l, pr, "plus", Hit::NewTab, true, false);
    }

    /// The split view's other pane: a folder header and its names, quieter than the active pane.
    fn other_pane(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, o: &OtherPane, r: Rect) {
        let k = s.scale;
        let tint = mix(CANVAS, SIDEBAR, 90);
        c.fill(r, tint);
        let head = Rect::new(r.x, r.y, r.w, 30 * k);
        c.fill(head, mix(TOOLBAR, SIDEBAR, 60));
        c.fill(Rect::new(r.x, r.y + head.h - 1, r.w, 1), HAIRLINE);
        self.icon(c, 0, "folder", (14 * k) as usize, DIM, head.x + 12 * k, head.y + 8 * k);
        let title = self.fit(o.title, 13 * k, true, head.w - 44 * k);
        self.text(c, head.x + 32 * k, head.y + 7 * k, 13 * k, true, DIM, &title, head);
        let row_h = 28 * k;
        let list = Rect::new(r.x, r.y + head.h, r.w, r.h - head.h);
        let first = (o.scroll / row_h).max(0) as usize;
        for (i, row) in o.rows.iter().enumerate().skip(first) {
            let y = list.y + 4 * k + (i - first) as i32 * row_h;
            if y + row_h > list.y + list.h { break; }
            let rr = Rect::new(r.x + 6 * k, y, r.w - 12 * k, row_h - 2 * k);
            if row.selected { c.round(rr, 6 * k, mix(tint, s.accent, 45)); }
            self.icon(c, 1, row.kind, (20 * k) as usize, 0, rr.x + 8 * k, rr.y + 3 * k);
            let size_w = if row.dir || rr.w < 260 * k { 0 } else { 80 * k };
            let name = self.fit(row.name, 13 * k, false, rr.w - 46 * k - size_w);
            self.text(c, rr.x + 36 * k, rr.y + 6 * k, 13 * k, false, mix(TEXT, DIM, 110), &name, rr);
            if size_w > 0 {
                let sz = human(row.size);
                let sw = self.measure(&sz, 12 * k, false);
                self.text(c, rr.x + rr.w - 10 * k - sw, rr.y + 7 * k, 12 * k, false, FAINT, &sz, rr);
            }
        }
        if o.rows.is_empty() { self.text(c, list.x + 20 * k, list.y + 20 * k, 13 * k, false, FAINT, "This folder is empty.", list); }
        l.hits.push((r, Hit::OtherPane));
    }

    fn sheet(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, sh: &Sheet) {
        let k = s.scale;
        let (w, h) = (c.w as i32, c.h as i32);
        // Dim what is behind it.
        for p in c.px.iter_mut() { *p = mix(*p, 0x000000, 90); }
        l.hits.push((Rect::new(0, 0, w, h), Hit::Scrim));
        let sw = (440 * k).min(w - 24 * k);
        let mut lines = self.wrap(sh.message, 13 * k, sw - 104 * k, 4);
        if sh.message.is_empty() { lines.clear(); }
        let sh_h = 64 * k + lines.len() as i32 * 18 * k + if sh.field.is_some() { 46 * k } else { 0 } + sh.choices.len() as i32 * 34 * k + 56 * k;
        let r = Rect::new((w - sw) / 2, (h - sh_h) / 3, sw, sh_h);
        c.shadow(r, 14 * k);
        c.framed(r, 14 * k, CARD, mix(HAIRLINE, 0xFFFFFF, 20));
        l.hits.push((r, Hit::Field));
        self.lips(c, r.x + 22 * k, r.y + 24 * k, (44 * k) as u32, 255);
        let _ = sh.icon;
        let tx = r.x + 82 * k;
        self.text(c, tx, r.y + 20 * k, 15 * k, true, TEXT, sh.title, r);
        let mut y = r.y + 44 * k;
        for line in &lines {
            self.text(c, tx, y, 13 * k, false, DIM, line, r);
            y += 18 * k;
        }
        if let Some(f) = &sh.field {
            y += 6 * k;
            let fr = Rect::new(tx, y, r.x + r.w - 22 * k - tx, 32 * k);
            c.framed(fr, 7 * k, WELL, s.accent);
            self.field_text(c, s, Rect::new(fr.x + 10 * k, fr.y, fr.w - 20 * k, fr.h), f);
            y += 40 * k;
        }
        for (i, (label, detail)) in sh.choices.iter().enumerate() {
            let row = Rect::new(tx - 8 * k, y, r.x + r.w - 14 * k - tx, 30 * k);
            let on = i == sh.chosen;
            if on { c.round(row, 7 * k, mix(CARD, s.accent, 40)); } else if Self::hover(s, Hit::Choice(i)) { c.round(row, 7 * k, CONTROL); }
            // A radio dot, then the label and what it is for.
            let dot = Rect::new(row.x + 8 * k, row.y + 8 * k, 14 * k, 14 * k);
            c.framed(dot, 7 * k, WELL, if on { s.accent } else { mix(HAIRLINE, 0xFFFFFF, 40) });
            if on { c.round(Rect::new(dot.x + 4 * k, dot.y + 4 * k, 6 * k, 6 * k), 3 * k, s.accent); }
            let lw = self.text(c, row.x + 30 * k, row.y + 7 * k, 13 * k, on, TEXT, label, row);
            let d = self.fit(detail, 12 * k, false, row.w - 46 * k - lw);
            self.text(c, row.x + 40 * k + lw, row.y + 8 * k, 12 * k, false, FAINT, &d, row);
            l.hits.push((row, Hit::Choice(i)));
            y += 34 * k;
        }
        let mut bx = r.x + r.w - 20 * k;
        let by = r.y + r.h - 46 * k;
        for b in sh.buttons.iter().rev() {
            let bw = (self.measure(b.label, 13 * k, true) + 32 * k).max(84 * k);
            bx -= bw;
            self.button(c, s, l, Rect::new(bx, by, bw, 30 * k), b);
            bx -= 10 * k;
        }
        let _ = y;
    }

    fn menu(&mut self, c: &mut Canvas, s: &Scene, l: &mut Layout, m: &Menu) {
        let k = s.scale;
        let (w, h) = (c.w as i32, c.h as i32);
        l.hits.push((Rect::new(0, 0, w, h), Hit::Scrim));
        let row_h = 26 * k;
        let sep_h = 9 * k;
        let mut mw = 180 * k;
        for row in &m.rows {
            let lw = self.measure(row.label, 13 * k, false) + self.measure(row.keys, 12 * k, false) + 64 * k;
            mw = mw.max(lw);
        }
        let mh: i32 = m.rows.iter().map(|r| if r.label.is_empty() { sep_h } else { row_h }).sum::<i32>() + 10 * k;
        let x = m.x.min(w - mw - 4 * k).max(4 * k);
        let y = if m.y + mh > h - 4 * k { (m.y - mh).max(4 * k) } else { m.y };
        let r = Rect::new(x, y, mw, mh);
        c.shadow(r, 10 * k);
        c.framed(r, 10 * k, mix(CARD, 0x000000, 20), mix(HAIRLINE, 0xFFFFFF, 30));
        l.hits.push((r, Hit::Field));
        let mut ry = r.y + 5 * k;
        for (i, row) in m.rows.iter().enumerate() {
            if row.label.is_empty() {
                c.fill(Rect::new(r.x + 10 * k, ry + sep_h / 2, r.w - 20 * k, 1), HAIRLINE);
                ry += sep_h;
                continue;
            }
            let rr = Rect::new(r.x + 5 * k, ry, r.w - 10 * k, row_h);
            let hov = row.enabled && s.hover == Some(Hit::MenuItem(i));
            if hov { c.round(rr, 6 * k, if row.danger { DANGER } else { s.accent }); }
            let ink = if !row.enabled { FAINT } else if hov { 0xFFFFFF } else if row.danger { mix(DANGER, 0xFFFFFF, 60) } else { TEXT };
            self.text(c, rr.x + 12 * k, rr.y + 4 * k, 13 * k, false, ink, row.label, rr);
            if !row.keys.is_empty() {
                let kw = self.measure(row.keys, 12 * k, false);
                self.text(c, rr.x + rr.w - 12 * k - kw, rr.y + 5 * k, 12 * k, false, if hov { 0xFFFFFF } else { FAINT }, row.keys, rr);
            }
            if row.enabled { l.hits.push((rr, Hit::MenuItem(i))); }
            ry += row_h;
        }
    }
}
