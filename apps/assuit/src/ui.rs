// SPDX-License-Identifier: GPL-3.0-only
//! The page view: WordCraft draws the pages, this stacks them on a grey desk and
//! scrolls through them, with the caret or the selection's highlight over them and a
//! status line, and turns SexOS keys into WordCraft's shortcuts. Only pages on screen
//! are drawn, and only again after an edit. Above the pages sit the menu bar and
//! toolbar, beside them the styles panel ([`chrome`]).
use crate::book::{Book, Chord, Picture, TableStyleChoice};
use crate::chrome::{self, Act, Chrome, Hit};
use sex_office::form::{self, Done, Form};
use sex_office::{Canvas, Pen};
use sex_std::sex_app::{self, doc, Event, Nav};
use sex_std::sex_pdx::app_key::Key;
use sex_std::sex_pdx::app_pointer::{Kind, Pointer};
use sex_theme::Tokens;

#[derive(Clone, Copy)]
struct Palette {
    desk: u32, shadow: u32, caret: u32, bar_bg: u32,
    dim: u32, ink: u32, line: u32, selected: u32, on_selected: u32,
}

impl Palette {
    /// The chrome's colours: bars on the theme's surface, the accent for open menus.
    fn chrome(&self) -> chrome::Colors {
        chrome::Colors {
            bar: self.bar_bg, tool: self.bar_bg, ink: self.ink, dim: self.dim, line: self.line,
            accent: self.selected, on_accent: self.on_selected,
            hover: sex_office::mix(self.bar_bg, self.ink, 28), shadow: self.shadow,
        }
    }

    fn form(&self) -> form::Colors {
        form::Colors {
            card: self.bar_bg, field: sex_office::mix(self.bar_bg, 0x00ffffff, if self.ink > 0x00808080 { 20 } else { 200 }),
            ink: self.ink, dim: self.dim, line: self.line, accent: self.selected, on_accent: self.on_selected,
            error: 0x00d03a3a, shadow: self.shadow,
        }
    }

    fn from_tokens(t: Tokens) -> Self {
        let rgb = |c: u32| c & 0x00FF_FFFF;
        Self {
            desk: rgb(t.window), shadow: rgb(t.border),
            // Document pages are rendered on white paper in every UI theme.
            caret: 0x00000000,
            bar_bg: rgb(t.surface), dim: rgb(t.text_dim), ink: rgb(t.text), line: rgb(t.border),
            selected: rgb(t.accent), on_selected: rgb(t.on_accent),
        }
    }
}
const STATUS_H: i32 = 26;
const MARGIN: i32 = 16;

pub struct Ui {
    palette: Palette,
    /// Menu bar, toolbar and styles panel.
    chrome: Chrome,
    /// The styles the panel showed in the last draw (its rows, for a click).
    panel_styles: Vec<(String, String)>,
    /// A command a menu or button chose, run like its key once the pointer is handled.
    injected: Option<Act>,
    /// A new document that has no file yet: its first Ctrl+S asks where (Loom).
    untitled: bool,
    /// The open dialog, and the command it fills in.
    form: Option<(Form, fn(String) -> Ask)>,
    /// Dialog titles.
    bold: Pen,
    theme_generation: u64,
    book: Book,
    name: String,
    /// 1.0 fits the page to the window's width.
    zoom: f32,
    /// How far down the stack of pages the view is, in pixels.
    scroll: i32,
    /// Drawn pages by number: (scale, picture). Dropped after any edit.
    shown: Vec<Option<(f32, Picture)>>,
    message: String,
    pen: Pen,
    /// Where each page sat in the last draw: (top in the stack, left, width, height, scale).
    places: Vec<(i32, i32, i32, i32, f32)>,
    surface_size: (i32, i32),
    /// The Ctrl+F or Ctrl+H prompt, while it is open.
    find: Option<Prompt>,
    /// The Ctrl+Shift+Y style list, while it is open: (id, name) and the highlighted row.
    picker: Option<(Vec<(String, String)>, usize)>,
    /// Native samples for the named table styles in this DOCX document.
    table_gallery: Option<(Vec<TableStyleChoice>, usize)>,
    /// The Save As or Go To prompt, while it is open.
    ask: Option<Ask>,
    /// F7's selected issue and its suggestion list.
    proof: Option<Proof>,
    /// The app-owned custom word list and optional word being added.
    dictionary: Option<Dictionary>,
    /// An in-app shortcut reference, opened with Ctrl+Shift+/.
    help: bool,
    /// The document came back with last time's unsaved changes: Esc throws them away until
    /// the next edit.
    recovered: bool,
    /// Next time an unkept edit should be copied aside (ticks).
    unkept: Option<u64>,
    /// A close failed to keep the document; leave the window alive until retry succeeds.
    closing_after_keep_failure: bool,
    /// Retry the Shell decline if it was temporarily unavailable.
    close_decline_pending: bool,
    /// The page Go To asked for, to scroll to on the next draw.
    scroll_to: Option<usize>,
    /// A file dialog to show once the key is handled (it needs the window).
    want: Option<Want>,
    /// The unsaved-changes question, and what follows it.
    unsaved: Option<Then>,
    /// Where the question's buttons were drawn.
    dialog: Option<sex_office::dialog::Drawn>,
    /// Shell's close was declined once for the question: the next Close is final.
    close_declined: bool,
    /// Quit after this key or click (the question answered for a close).
    quit: bool,
    /// One read-only page fitted to the window before printing.
    preview_page: Option<usize>,
}

/// A Loom dialog the window will show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want { SaveAs, Open, SaveThenClose, SaveThenOpen, SaveThenNew, Picture }

/// What the unsaved-changes question decides.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Then { Close, Open, New }

/// A document command waiting for its words; [`crate::dialogs`] asks for them in a dialog.
pub(crate) enum Ask {
    /// Ctrl+O's old status-line prompt (Open is Loom's dialog now; kept for programs driving it).
    #[allow(dead_code)]
    Open(String),
    /// Ctrl+Shift+E: a name in its own folder (export); its extension picks the format.
    SaveAs(String),
    /// Ctrl+G: a page number.
    GoTo(String),
    /// Ctrl+T: dimensions such as 2x3.
    Table(String),
    /// Ctrl+Shift+T: edit the table cell containing the caret.
    TableEdit(String),
    /// Ctrl+Alt+L: choose a list kind, remove it or restart numbering.
    List(String),
    /// Ctrl+Shift+I: image path in the program's granted folder.
    Picture(String),
    /// Ctrl+Shift+R: alternative text for the selected image.
    PictureAlt(String),
    /// Ctrl+Shift+O: selected picture width in inches.
    PictureWidth(String),
    /// Ctrl+Shift+C: four crop percentages for the selected picture.
    PictureCrop(String),
    /// Ctrl+Shift+W: picture text flow in both DOCX and ODT.
    PictureWrap(String),
    /// Ctrl+Shift+P: a page range or current/selection/odd/even PDF pages.
    PrintRange(String),
    /// Ctrl+Shift+L: paper size and orientation, for example `A4 landscape`.
    Paper(String),
    /// Ctrl+Shift+M: a margin preset or four inch values.
    Margins(String),
    /// Ctrl+Alt+N: page number location and alignment.
    PageNumbers(String),
    /// Ctrl+Alt+Shift+H: a distinct running header or footer for this section.
    SectionRunning(String),
    /// Ctrl+Alt+S: line multiple, space before and after in points.
    Spacing(String),
    /// Ctrl+Alt+I: left, right and first-line indents in inches.
    Indents(String),
    /// Ctrl+Shift+N: text for a linked footnote at the body caret.
    Footnote(String),
    /// Ctrl+Alt+E: text for a linked endnote at the body caret.
    Endnote(String),
    /// Ctrl+Alt+Shift+N: convert linked notes throughout the document.
    NoteConvert(String),
    /// Ctrl+Alt+Shift+F: document note placement and numbering.
    NoteOptions(String),
    /// Ctrl+K: address and optional display text for a hyperlink.
    Link(String),
    /// Ctrl+Alt+T: insert, update or remove a heading-based contents table.
    Contents(String),
    /// Ctrl+Shift+K: document proofing language.
    Language(String),
}

/// Unsaved changes are copied aside after this long without a key (milliseconds).
const KEEP_AFTER_MS: u64 = 15_000;

/// Ctrl+F asks what to find; Ctrl+H also asks what to put in its place.
struct Prompt {
    what: String,
    with: Option<String>,
    /// Typing goes into `with` (Tab or Enter moves there from `what`).
    on_with: bool,
}

struct Proof { word: String, suggestions: Vec<String>, at: usize }
struct Dictionary { words: Vec<String>, at: usize, adding: Option<String> }

impl Prompt {
    /// The text being typed into.
    fn field(&mut self) -> &mut String {
        match &mut self.with { Some(with) if self.on_with => with, _ => &mut self.what }
    }
}

const GAP: i32 = 12;
const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+N", "New document"), ("Ctrl+O", "Open (Loom)"),
    ("Ctrl+S", "Save"), ("Ctrl+Shift+S", "Save as (Loom)"),
    ("Ctrl+Shift+E", "Export a copy; the name picks the format"),
    ("F10", "Open the menu bar"),
    ("Ctrl+Shift+Q", "Discard after a failed close-time recovery write"),
    ("Ctrl+P", "Export PDF"), ("Ctrl+Shift+P", "Choose PDF pages"),
    ("Ctrl+Alt+P", "Preview pages before printing"),
    ("Ctrl+Shift+L", "Paper size and orientation"),
    ("Ctrl+Shift+M", "Page margins"),
    ("Ctrl+Alt+N", "Add page numbers to header or footer"),
    ("Ctrl+Alt+H / F", "Edit shown header / footer; Esc returns to body"),
    ("Ctrl+Alt+Shift+H", "Start a distinct header / footer in this section"),
    ("Ctrl+Alt+S", "Paragraph line multiple or exact/minimum height"),
    ("Ctrl+Alt+I", "Paragraph indents; negative first line hangs"),
    ("Ctrl+Shift+N", "Insert a footnote; Esc returns to body"),
    ("Ctrl+Alt+E", "Insert an endnote; Esc returns to body"),
    ("Ctrl+Alt+Shift+E", "Edit a note at its body reference; Esc returns"),
    ("Ctrl+Alt+Shift+N", "Convert notes to endnotes, footnotes, or swap"),
    ("Ctrl+Alt+Shift+F", "Set note placement or numbering"),
    ("Ctrl+K", "Link selected text or insert a labeled link"),
    ("Ctrl+Alt+K", "Remove the link at the caret or in a selection"),
    ("Ctrl+Alt+T", "Insert, refresh or remove a table of contents"),
    ("Ctrl+T", "Insert table"),
    ("Ctrl+Shift+T", "Edit table; enter style to browse DOCX table styles"),
    ("Ctrl+Alt+L", "Lists: formats, level 1–9, off or restart"),
    ("Ctrl+Alt+Right / Left", "Move one list level deeper / shallower"),
    ("Ctrl+Shift+I", "Insert picture"), ("Ctrl+Shift+R", "Picture alt text"),
    ("Ctrl+Shift+O", "Picture width"),
    ("Ctrl+Shift+C", "Crop selected picture"),
    ("Ctrl+Shift+W", "Picture text flow"),
    ("Ctrl+B / I / U", "Bold / italic / underline"),
    ("Ctrl+Z / Y", "Undo / redo"), ("Ctrl+A", "Select all"),
    ("Ctrl+C / X / V", "Shared clipboard copy / cut / paste"),
    ("Ctrl+F / H", "Find / replace"),
    ("Ctrl+G", "Go to page"), ("F7", "Spelling suggestions"), ("Ctrl+Shift+Y", "Paragraph styles"),
    ("Ctrl+Shift+K", "Proofing language"),
    ("Ctrl+Shift+U", "Show or hide spelling marks"),
    ("Ctrl+Shift+D", "Manage custom dictionary"),
    ("Ctrl+= / - / 0", "Zoom in / out / reset"),
    ("Ctrl+Shift+/", "Show or hide this reference"),
];

/// Set-1 scan codes Shell passes.
mod code {
    pub const ESC: u8 = 0x01;
    pub const BACKSPACE: u8 = 0x0E;
    pub const TAB: u8 = 0x0F;
    pub const ENTER: u8 = 0x1C;
    pub const S: u8 = 0x1F;
    pub const F: u8 = 0x21;
    pub const H: u8 = 0x23;
    pub const E: u8 = 0x12;
    pub const G: u8 = 0x22;
    pub const P: u8 = 0x19;
    pub const T: u8 = 0x14;
    pub const I: u8 = 0x17;
    pub const R: u8 = 0x13;
    pub const O: u8 = 0x18;
    pub const C: u8 = 0x2E;
    pub const W: u8 = 0x11;
    pub const X: u8 = 0x2D;
    pub const V: u8 = 0x2F;
    pub const Y: u8 = 0x15;
    pub const U: u8 = 0x16;
    pub const L: u8 = 0x26;
    pub const M: u8 = 0x32;
    pub const N: u8 = 0x31;
    pub const K: u8 = 0x25;
    pub const D: u8 = 0x20;
    pub const A: u8 = 0x1E;
    pub const Q: u8 = 0x10;
    pub const SLASH: u8 = 0x35;
    pub const F7: u8 = 0x41;
    pub fn page_up(c: u8) -> bool { matches!(c, 0x49 | 0x68) }
    pub fn page_down(c: u8) -> bool { matches!(c, 0x51 | 0x6D) }
}

/// The name WordCraft's shortcuts give `key`, with its character when it types one.
fn key_name(key: Key) -> Option<String> {
    if let Some(nav) = sex_app::nav(key) {
        return Some(match nav { Nav::Left => "Left", Nav::Right => "Right", Nav::Up => "Up", Nav::Down => "Down", Nav::Home => "Home", Nav::End => "End", Nav::Delete => "Delete" }.into());
    }
    Some(match key.code {
        code::ESC => "Escape".into(),
        code::BACKSPACE => "Backspace".into(),
        code::TAB => "Tab".into(),
        code::ENTER => "Enter".into(),
        c if code::page_up(c) => "PageUp".into(),
        c if code::page_down(c) => "PageDown".into(),
        // Ctrl+letter: the letter as a US keyboard has it.
        _ => {
            let plain = sex_std::sex_pdx::app_key::us_char(Key { control: false, shift: false, ..key })?;
            (plain as char).to_ascii_uppercase().to_string()
        }
    })
}

impl Ui {
    pub fn new(book: Book, name: String) -> Ui {
        let theme = sex_app::settings::theme();
        let palette = Palette::from_tokens(theme);
        let theme_generation = sex_app::settings::generation().unwrap_or(0);
        sex_std::record(&format!("[assuit.theme] mode={:?} accent={:06x}", theme.mode, palette.selected));
        Ui { palette, chrome: Chrome::new(chrome::MENUS, chrome::BUTTONS, Some("Paragraph Styles")), panel_styles: Vec::new(), injected: None, untitled: false, form: None, bold: Pen::new(sex_font::GEIST_SANS_SEMIBOLD, 15), theme_generation, book, name, zoom: 1.0, scroll: 0, shown: Vec::new(), message: String::new(), pen: Pen::sans(13), places: Vec::new(), surface_size: (0, 0), find: None, picker: None, table_gallery: None, ask: None, dictionary: None, proof: None, help: false, recovered: false, unkept: None, closing_after_keep_failure: false, close_decline_pending: false, scroll_to: None, preview_page: None, want: None, unsaved: None, dialog: None, close_declined: false, quit: false }
    }

    fn scale(&mut self, page: usize, width: i32) -> f32 {
        let (pw, _) = self.book.page_size(page);
        ((width - 2 * MARGIN).max(64) as f32 / pw.max(1.0) * self.zoom).clamp(0.1, 6.0)
    }

    /// The pages change after an edit: draw them again.
    fn invalidate(&mut self) { self.shown.clear(); }

    fn gallery_bounds(w: i32, view_h: i32, count: usize, at: usize) -> (i32, i32, i32, usize, usize, i32) {
        let row = 44;
        let shown = count.min(((view_h - 2 * MARGIN - 63) / row).max(1) as usize);
        let first = (at + 1).saturating_sub(shown);
        let bw = (w - 2 * MARGIN).min(450).max(1);
        let bh = 63 + shown as i32 * row;
        ((w - bw) / 2, ((view_h - bh) / 2).max(0), bw, shown, first, row)
    }

    /// Lays the pages out one under another for a window `w` wide.
    fn place(&mut self, w: i32) {
        let pages = self.book.pages();
        let mut places = Vec::with_capacity(pages);
        let mut top = MARGIN;
        for page in 0..pages {
            let scale = self.scale(page, w);
            let (pw, ph) = self.book.page_size(page);
            let (width, height) = ((pw * scale).ceil() as i32, (ph * scale).ceil() as i32);
            places.push((top, ((w - width) / 2).max(0), width, height, scale));
            top += height + GAP;
        }
        self.places = places;
    }

    fn picture(&mut self, page: usize, scale: f32) -> Option<&Picture> {
        if self.shown.len() <= page { self.shown.resize_with(page + 1, || None); }
        if !matches!(&self.shown[page], Some((s, _)) if *s == scale) {
            let started = std::time::Instant::now();
            let picture = self.book.draw(page, scale)?;
            let ink = picture.pixels.iter().filter(|p| **p != 0x00ffffff).count();
            sex_std::record(&format!("[assuit.page] page={} pages={} width={} height={} ink={ink} ms={}",
                page + 1, self.book.pages(), picture.width, picture.height, started.elapsed().as_millis()));
            self.shown[page] = Some((scale, picture));
        }
        self.shown[page].as_ref().map(|(_, p)| p)
    }

    pub fn draw(&mut self, window: &mut sex_app::Window) {
        if let Some(page) = self.preview_page { return self.draw_preview(window, page); }
        let palette = self.palette;
        let (width, height) = window.size();
        let (w, h) = (width as i32, height as i32);
        self.surface_size = (w, h);
        // The pages sit between the chrome (menu bar, toolbar) and the status line,
        // left of the styles panel.
        let top_y = chrome::TOP;
        let view_b = h - STATUS_H;
        let view_h = (view_b - top_y).max(1);
        let page_w = w - self.chrome.panel_w(w);
        self.place(page_w);
        // Go To: the page's top at the top of the view.
        if let Some(&(top, ..)) = self.scroll_to.take().and_then(|p| self.places.get(p)) { self.scroll = top - MARGIN; }
        let caret = self.book.caret();
        // Keep the caret on screen.
        if let Some(c) = caret {
            if let Some(&(top, _, _, _, scale)) = self.places.get(c.page) {
                let (y0, y1) = (top + (c.top * scale) as i32, top + ((c.top + c.height) * scale) as i32);
                if y0 < self.scroll + MARGIN { self.scroll = y0 - MARGIN; }
                if y1 > self.scroll + view_h - MARGIN { self.scroll = y1 - view_h + MARGIN; }
            }
        }
        let total = self.places.last().map_or(0, |p| p.0 + p.3 + MARGIN);
        self.scroll = self.scroll.clamp(0, (total - view_h).max(0));
        let selection = self.book.selection_rects();
        let mut drawn = Vec::new();
        for page in 0..self.places.len() {
            let (top, left, pw, ph, scale) = self.places[page];
            let y = top - self.scroll + top_y;
            if y >= view_b || y + ph <= top_y { continue; }
            if self.picture(page, scale).is_some() { drawn.push((page, left, y, pw, ph, scale)); }
        }
        let mut canvas = Canvas::new(window.pixels(), width, height);
        canvas.fill(0, 0, w, h, palette.desk);
        let clip = (0, top_y, page_w, view_h);
        for (page, left, y, pw, ph, scale) in drawn {
            canvas.fill(left + 2, y + 2, pw, ph, palette.shadow);
            if let Some((_, picture)) = &self.shown[page] { canvas.blit(left, y, &picture.pixels, picture.width, clip); }
            for &(_, rx, ry, rw, rh) in selection.iter().filter(|r| r.0 == page) {
                let (x0, y0) = (left + (rx * scale) as i32, y + (ry * scale) as i32);
                let y0 = y0.max(top_y);
                let (x1, y1) = (left + ((rx + rw) * scale).ceil() as i32, (y + ((ry + rh) * scale).ceil() as i32).min(view_b));
                if y1 > y0 { canvas.tint(x0, y0, x1 - x0, y1 - y0, palette.selected, 70); }
            }
            if let Some(c) = caret.filter(|c| c.page == page && selection.is_empty()) {
                let cx = left + (c.x * scale) as i32;
                let cy = y + (c.top * scale) as i32;
                let ch = ((c.height * scale) as i32).max(8);
                let (top, bottom) = (cy.max(top_y), (cy + ch).min(view_b));
                if bottom > top { canvas.fill(cx, top, 2, bottom - top, palette.caret); }
            }
        }
        let styles = if self.chrome.panel_w(w) > 0 { self.book.styles() } else { Vec::new() };
        let current = self.book.paragraph_style();
        self.chrome.draw(&mut canvas, &mut self.pen, palette.chrome(), w, view_b, &styles, &current);
        self.panel_styles = styles;
        if let Some((styles, at)) = &self.picker {
            let row = self.pen.line_height() + 8;
            // As many rows as fit, scrolled so the highlighted one shows.
            let fit = ((view_b - 2 * MARGIN - 34) / row).max(1) as usize;
            let shown = styles.len().min(fit);
            let first = (at + 1).saturating_sub(shown);
            let (bw, bh) = (240, row * shown as i32 + 34);
            let (bx, by) = (MARGIN, (view_b - bh - MARGIN).max(MARGIN.min(view_b - bh)));
            canvas.fill(bx + 3, by + 3, bw, bh, palette.shadow);
            canvas.fill(bx, by, bw, bh, palette.bar_bg);
            canvas.frame(bx, by, bw, bh, palette.line);
            self.pen.text(&mut canvas, bx + 10, by + 8, "Apply a style (Enter, Esc)", palette.dim, Some((bx, bw - 10)));
            for (i, (_, name)) in styles.iter().enumerate().skip(first).take(shown) {
                let y = by + 30 + (i - first) as i32 * row;
                if i == *at { canvas.fill(bx + 4, y - 2, bw - 8, row, palette.selected); }
                self.pen.text(&mut canvas, bx + 12, y + 2, name, if i == *at { palette.on_selected } else { palette.ink }, Some((bx, bw - 12)));
            }
        }
        if let Some((styles, at)) = &self.table_gallery {
            let (bx, by, bw, shown, first, row) = Self::gallery_bounds(w, view_b, styles.len(), *at);
            let bh = 63 + shown as i32 * row;
            canvas.fill(bx + 3, by + 3, bw, bh, palette.shadow);
            canvas.fill(bx, by, bw, bh, palette.bar_bg);
            canvas.frame(bx, by, bw, bh, palette.line);
            self.pen.text(&mut canvas, bx + 12, by + 8, "Assuit table styles", palette.ink, Some((bx, bw - 24)));
            for (slot, style) in styles.iter().skip(first).take(shown).enumerate() {
                let y = by + 33 + slot as i32 * row;
                if first + slot == *at { canvas.fill(bx + 5, y - 3, bw - 10, row - 2, palette.selected); }
                for r in 0..3 {
                    for c in 0..3 {
                        let x = bx + 14 + c * 22;
                        let cy = y + r * 11;
                        let color = if r == 0 { style.header } else if r == 1 { style.band } else { style.body };
                        canvas.fill(x, cy, 21, 10, color);
                        if style.borders { canvas.frame(x, cy, 21, 10, palette.line); }
                    }
                }
                self.pen.text(&mut canvas, bx + 92, y + 8, &style.name,
                    if first + slot == *at { palette.on_selected } else { palette.ink }, Some((bx + 92, bw - 105)));
            }
            self.pen.text(&mut canvas, bx + 12, by + bh - 25,
                "Up/Down choose  ·  Enter or click apply  ·  Esc close", palette.dim, Some((bx, bw - 24)));
        }
        if self.help {
            let row = self.pen.line_height() + 6;
            let bw = (w - 2 * MARGIN).min(520).max(0);
            let bh = (row * (SHORTCUTS.len() as i32 + 2)).min(view_b - 2 * MARGIN);
            if bw > 0 && bh > 0 {
                let bx = (w - bw) / 2;
                let by = ((view_b - bh) / 2).max(0);
                canvas.fill(bx + 3, by + 3, bw, bh, palette.shadow);
                canvas.fill(bx, by, bw, bh, palette.bar_bg);
                canvas.frame(bx, by, bw, bh, palette.line);
                self.pen.text(&mut canvas, bx + 12, by + 8, "Assuit keyboard shortcuts (Esc closes)", palette.ink, Some((bx, bw - 16)));
                for (i, (shortcut, action)) in SHORTCUTS.iter().enumerate() {
                    let y = by + row * (i as i32 + 1) + 8;
                    if y + row > by + bh { break; }
                    self.pen.text(&mut canvas, bx + 12, y, shortcut, palette.selected, Some((bx, 170)));
                    self.pen.text(&mut canvas, bx + 180, y, action, palette.ink, Some((bx + 180, (bw - 192).max(0))));
                }
            }
        }
        if let Some(dict) = &self.dictionary {
            let row = self.pen.line_height() + 8;
            let shown = dict.words.len().min(8);
            let (bw, bh) = ((w - 2 * MARGIN).min(420).max(1), 67 + row * shown as i32);
            let (bx, by) = ((w - bw) / 2, ((view_b - bh) / 2).max(0));
            canvas.fill(bx + 3, by + 3, bw, bh, palette.shadow);
            canvas.fill(bx, by, bw, bh, palette.bar_bg);
            canvas.frame(bx, by, bw, bh, palette.line);
            self.pen.text(&mut canvas, bx + 10, by + 8, "Assuit custom dictionary", palette.ink, Some((bx, bw - 20)));
            let first = dict.at.saturating_sub(shown.saturating_sub(1));
            for (slot, word) in dict.words.iter().skip(first).take(shown).enumerate() {
                let y = by + 31 + slot as i32 * row;
                if first + slot == dict.at { canvas.fill(bx + 4, y - 2, bw - 8, row, palette.selected); }
                self.pen.text(&mut canvas, bx + 10, y, word, if first + slot == dict.at { palette.on_selected } else { palette.ink }, Some((bx, bw - 20)));
            }
            let footer = match &dict.adding { Some(word) => format!("Add: {word}_   Enter saves, Esc cancels"), None => String::from("A add  ·  Delete remove  ·  Esc close") };
            self.pen.text(&mut canvas, bx + 10, by + bh - 26, &footer, palette.dim, Some((bx, bw - 20)));
        }
        self.draw_find_bar(&mut canvas, palette, page_w, view_b);
        self.draw_spelling(&mut canvas, palette, page_w);
        canvas.fill(0, view_b, w, STATUS_H, palette.bar_bg);
        canvas.fill(0, view_b, w, 1, palette.line);
        let pages = self.places.len();
        let page = caret.map_or(0, |c| c.page);
        let status = if let Some(ask) = &self.ask {
            let said = |hint: &str| if self.message.is_empty() { hint.to_string() } else { self.message.clone() };
            match ask {
                Ask::Open(name) => format!("Open: {name}_   {}", said("docx, doc, odt, rtf, html, md or txt; Enter opens, Esc closes")),
                Ask::SaveAs(name) => format!("Save as: {name}_   {}", said("docx, odt, rtf, html, md, txt or pdf; Enter saves, Esc closes")),
                Ask::GoTo(page) => format!("Go to page: {page}_   {}", said(&format!("1 to {pages}; Enter goes, Esc closes"))),
                Ask::Table(size) => format!("Insert table: {size}_   {}", said("rows x columns, for example 2x3; Enter inserts, Esc closes")),
                Ask::TableEdit(action) => format!("Table: {action}_   {}", said("row/column edits, merge/split, header on/off, shade, border, style")),
                Ask::List(kind) => format!("List: {kind}_   {}", said("bullet, numbered, formats, level 1–9, off, restart")),
                Ask::Picture(path) => format!("Insert picture: {path}_   {}", said("PNG, JPEG, GIF, WebP or BMP in this program's folder; Enter inserts")),
                Ask::PictureAlt(alt) => format!("Picture description: {alt}_   {}", said("Describe the selected picture for readers who cannot see it")),
                Ask::PictureWidth(width) => format!("Picture width: {width}_   {}", said("Inches, 0.1 to 20; proportions stay the same")),
                Ask::PictureCrop(crop) => format!("Picture crop: {crop}_   {}", said("Left top right bottom, whole percentages; 0 0 0 0 resets")),
                Ask::PictureWrap(wrap) => format!("Picture text flow: {wrap}_   {}", said("inline, square, or top-and-bottom")),
                Ask::PrintRange(pages) => format!("Print pages: {pages}_   {}", said("1-3,5 or current / selection / odd / even; Enter exports PDF")),
                Ask::Paper(paper) => format!("Paper: {paper}_   {}", said("Letter, Legal or A4 then portrait or landscape; Enter applies")),
                Ask::Margins(margins) => format!("Margins: {margins}_   {}", said("normal/narrow/moderate/wide/mirrored or top bottom left right in inches")),
                Ask::PageNumbers(place) => format!("Page numbers: {place}_   {}", said("place, remove, start N, continue, format TYPE, first/even on/off")),
                Ask::SectionRunning(value) => format!("This section: {value}_   {}", said("header TEXT or footer TEXT; Ctrl+Alt+H/F edits later")),
                Ask::Spacing(spacing) => format!("Paragraph spacing: {spacing}_   {}", said("multiple 1.5 0 8, exact 18 0 8, or minimum 18 0 8")),
                Ask::Indents(indents) => format!("Paragraph indents: {indents}_   {}", said("left right first-line inches; 0.5 0 -0.25 hangs")),
                Ask::Footnote(note) => format!("Footnote: {note}_   {}", said("Enter inserts at body caret; continue editing, then Esc returns")),
                Ask::Endnote(note) => format!("Endnote: {note}_   {}", said("Enter inserts at body caret; continue editing, then Esc returns")),
                Ask::NoteConvert(to) => format!("Convert notes: {to}_   {}", said("endnote, footnote, or swap; applies to the whole document")),
                Ask::NoteOptions(options) => format!("Note options: {options}_   {}", said("footnote/endnote start N, restart TYPE, format TYPE, position TYPE")),
                Ask::Link(link) => format!("Link: {link}_   {}", said("Edit address here, Ctrl+A clears it; optional display text follows a space")),
                Ask::Contents(action) => format!("Contents: {action}_   {}", said("insert 1–9 heading levels, update, or remove")),
                Ask::Language(lang) => format!("Default proofing language: {lang}_   {}", said("English, installed ll-RR dictionary, or none (DOCX); applies to selection")),
            }
        } else if let Some((styles, at)) = &self.table_gallery {
            format!("Table styles: {} of {}  ·  {}", at + 1, styles.len(), styles[*at].name)
        } else if let Some(dict) = &self.dictionary {
            format!("Custom dictionary: {} words   {}", dict.words.len(), self.message)
        } else if self.message.is_empty() {
            if let Some(kind) = self.book.editing_inserted_note() {
                format!("Editing {kind} on page {}  ·  Esc returns to body  ·  Ctrl+S saves", page + 1)
            } else if self.book.editing_header_footer() {
                format!("Editing header/footer on page {}  ·  Esc returns to body  ·  Ctrl+S saves", page + 1)
            } else {
            format!("{}{}     Page {} of {}     {}     {} words",
                self.name, if self.book.dirty() { " (changed)" } else { "" }, page + 1, pages, self.book.paragraph_style(), self.book.words())
            }
        } else {
            self.message.clone()
        };
        self.pen.text(&mut canvas, 10, view_b + (STATUS_H - self.pen.line_height()) / 2, &status, palette.dim, Some((0, w - 10)));
        let panel_on = self.chrome.panel_w(w) > 0;
        self.chrome.draw_menu(&mut canvas, &mut self.pen, palette.chrome(), panel_on);
        if let Some((f, _)) = &mut self.form { f.draw(&mut canvas, &mut self.pen, &mut self.bold, palette.form(), w, h); }
        self.dialog = self.unsaved.map(|_| {
            let labels: Vec<&str> = doc::UNSAVED_BUTTONS.iter().map(|b| b.0).collect();
            sex_office::dialog::draw(&mut canvas, doc::UNSAVED_TITLE, &doc::unsaved_message(&self.name), &labels, labels.len() - 1)
        });
        window.show_pixels(width, height);
        let short: String = self.name.chars().take(15).collect();
        window.title(format!("{short}{}", if self.book.dirty() { "*" } else { "" }).as_bytes());
        if !selection.is_empty() {
            sex_std::record(&format!("[assuit.selection] rects={} pages={}", selection.len(), {
                let mut p: Vec<usize> = selection.iter().map(|r| r.0 + 1).collect(); p.dedup(); p.len() }));
        }
    }

    fn draw_preview(&mut self, window: &mut sex_app::Window, requested: usize) {
        let (width, height) = window.size();
        let (w, h) = (width as i32, height as i32);
        let view_h = (h - STATUS_H).max(1);
        let pages = self.book.pages().max(1);
        let page = requested.min(pages - 1);
        self.preview_page = Some(page);
        let (pw, ph) = self.book.page_size(page);
        let scale = (((w - 2 * MARGIN).max(1) as f32 / pw.max(1.0))
            .min((view_h - 2 * MARGIN).max(1) as f32 / ph.max(1.0))).clamp(0.1, 6.0);
        let (paper_w, paper_h) = ((pw * scale).ceil() as i32, (ph * scale).ceil() as i32);
        let (left, top) = ((w - paper_w) / 2, (view_h - paper_h) / 2);
        let ready = self.picture(page, scale).is_some();
        let mut canvas = Canvas::new(window.pixels(), width, height);
        canvas.fill(0, 0, w, h, self.palette.desk);
        canvas.fill(left + 2, top + 2, paper_w, paper_h, self.palette.shadow);
        if ready {
            if let Some((_, picture)) = &self.shown[page] {
                canvas.blit(left, top, &picture.pixels, picture.width, (0, 0, w, view_h));
            }
        }
        canvas.fill(0, view_h, w, STATUS_H, self.palette.bar_bg);
        canvas.fill(0, view_h, w, 1, self.palette.line);
        let status = if let Some(Ask::PrintRange(typed)) = &self.ask {
            format!("Print pages: {typed}_   1-3,5 or current / selection / odd / even; Enter exports, Esc cancels")
        } else if !self.message.is_empty() {
            self.message.clone()
        } else {
            format!("Print preview  ·  Page {} of {}  ·  Left/Right pages  ·  Ctrl+P PDF  ·  Ctrl+Shift+P range  ·  Esc edit", page + 1, pages)
        };
        self.pen.text(&mut canvas, 10, view_h + (STATUS_H - self.pen.line_height()) / 2, &status, self.palette.dim, Some((0, w - 10)));
        window.show_pixels(width, height);
        window.title(format!("{} — Print preview", self.name).as_bytes());
        sex_std::record(&format!("[assuit.preview] page={} pages={} width={} height={}", page + 1, pages, paper_w, paper_h));
    }

    fn save(&mut self) {
        match self.book.save() {
            Ok(bytes) => {
                self.recovered = false;
                self.unkept = None;
                self.name = self.book.path.rsplit('/').next().unwrap_or(&self.book.path).to_string();
                sex_std::record(&format!("[assuit.saved] name={} bytes={bytes}", self.book.path));
                self.message = format!("Saved {} ({bytes} bytes)", self.name);
            }
            Err(e) => {
                sex_std::record(&format!("[assuit.save-failed] {e}"));
                self.message = e;
            }
        }
    }

    /// Keeps unsaved changes aside (on close, and after a quiet moment), so a crash or a
    /// closed window loses nothing: the next start opens them.
    fn keep(&mut self) -> bool {
        if !self.book.dirty() { self.unkept = None; return true; }
        let now = sex_std::sex_pdx::get_ticks();
        match crate::book::try_recovery(&mut self.unkept, now, || self.book.write_recovery()) {
            Ok(()) => { sex_std::record(&format!("[assuit.kept] name={}", crate::book::recovery_path(&self.book.path))); true },
            Err(e) => { sex_std::record(&format!("[assuit.keep-failed] {e}")); false },
        }
    }

    fn decline_failed_close(&mut self) {
        if !self.close_decline_pending { return; }
        let (target, task) = sex_std::identity();
        match sex_std::sex_pdx::pdx_call_checked(
            sex_std::sex_pdx::SLOT_SHELL,
            sex_std::sex_pdx::app_lifecycle::OP_APP_CLOSE_DECLINED,
            target as u64,
            task as u64,
            sex_std::sex_pdx::app_lifecycle::DECLINE_UNSAVED,
        ) {
            Ok(_) => {
                self.close_decline_pending = false;
                sex_std::record("[assuit.close.declined] reason=recovery-failed");
            }
            Err(sex_std::sex_pdx::ERR_SERVICE_NOT_READY) => {}
            Err(e) => sex_std::record(&format!("[assuit.close.decline-failed] status={e}")),
        }
    }

    /// Opens with last time's unsaved changes: says so, and Esc throws them away.
    pub fn recovered(mut self) -> Ui {
        self.recovered = true;
        self.message = "Brought back the changes not saved last time: Ctrl+S keeps them, Esc throws them away".into();
        self
    }

    /// Esc on a document that came back with unsaved changes: goes back to the saved file.
    fn discard_recovered(&mut self) {
        self.recovered = false;
        self.book.forget_recovery();
        let path = self.book.path.clone();
        let opened = if std::fs::metadata(&path).is_ok() { Book::open(&path) } else { Ok(Book::blank(&path)) };
        match opened {
            Ok(book) => {
                self.book = book;
                self.scroll = 0;
                self.invalidate();
                sex_std::record(&format!("[assuit.discarded] name={path}"));
                self.message = format!("Threw the kept changes away: {} is as last saved", self.name);
            }
            Err(e) => self.message = e,
        }
    }

    /// A key while the Open, Save As or Go To prompt is open.
    fn ask_key(&mut self, key: Key) {
        let Some(ask) = &mut self.ask else { return };
        let link_prompt = matches!(ask, Ask::Link(_));
        let text = match ask { Ask::Open(t) | Ask::SaveAs(t) | Ask::GoTo(t) | Ask::Table(t) | Ask::TableEdit(t) | Ask::List(t) | Ask::Picture(t) | Ask::PictureAlt(t) | Ask::PictureWidth(t) | Ask::PictureCrop(t) | Ask::PictureWrap(t) | Ask::PrintRange(t) | Ask::Paper(t) | Ask::Margins(t) | Ask::PageNumbers(t) | Ask::SectionRunning(t) | Ask::Spacing(t) | Ask::Indents(t) | Ask::Footnote(t) | Ask::Endnote(t) | Ask::NoteConvert(t) | Ask::NoteOptions(t) | Ask::Link(t) | Ask::Contents(t) | Ask::Language(t) => t };
        match key.code {
            code::ESC => { self.ask = None; self.message.clear(); return; }
            code::BACKSPACE => { text.pop(); self.message.clear(); return; }
            code::A if key.control && link_prompt => { text.clear(); self.message.clear(); return; }
            code::ENTER => {}
            _ => {
                if let Some(ch) = sex_app::text(key).filter(|c| !c.is_control()) { text.push(ch); self.message.clear(); }
                return;
            }
        }
        let typed = text.trim().to_string();
        if typed.is_empty() { return; }
        if matches!(ask, Ask::Open(_)) {
            self.keep();
            // Changes kept for this document (by `keep()` or a crash) come back first, as at start.
            let recovered = Book::open_recovered(&typed);
            let was_recovered = recovered.is_some();
            let opened = match recovered {
                Some(book) => Ok(book),
                None if std::fs::metadata(&typed).is_ok() => Book::open(&typed),
                None => Ok(Book::blank(&typed)),
            };
            match opened {
                Ok(book) => {
                    self.ask = None;
                    self.book = book;
                    self.name = typed.rsplit('/').next().unwrap_or(&typed).to_string();
                    self.scroll = 0;
                    self.recovered = was_recovered;
                    self.unkept = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.open] name={typed} pages={} recovered={}", self.book.pages(), was_recovered as u8));
                    self.message = if was_recovered {
                        "Brought back the changes not saved last time: Ctrl+S keeps them, Esc throws them away".into()
                    } else {
                        format!("Opened {}", self.name)
                    };
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::GoTo(_)) {
            let Ok(n) = typed.parse::<usize>() else { self.message = format!("{typed} is not a page number"); return };
            self.ask = None;
            let page = self.book.go_to_page(n);
            self.scroll_to = Some(page);
            sex_std::record(&format!("[assuit.goto] page={}", page + 1));
            self.message = format!("Page {} of {}", page + 1, self.book.pages());
            return;
        }
        if matches!(ask, Ask::Table(_)) {
            let Some((rows, cols)) = typed.split_once(|c| matches!(c, 'x' | 'X' | '×')) else {
                self.message = "Enter rows x columns, for example 2x3".into();
                return;
            };
            let dimensions = (rows.trim().parse::<usize>(), cols.trim().parse::<usize>());
            let (Ok(rows), Ok(cols)) = dimensions else {
                self.message = "Enter rows x columns, for example 2x3".into();
                return;
            };
            match self.book.insert_table(rows, cols) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.table] rows={rows} cols={cols}"));
                    self.message = format!("Inserted {rows} × {cols} table");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::TableEdit(_)) {
            if typed.eq_ignore_ascii_case("style") {
                match self.book.table_styles() {
                    Ok(styles) if !styles.is_empty() => {
                        sex_std::record(&format!("[assuit.table-gallery.open] styles={}", styles.len()));
                        self.ask = None;
                        self.table_gallery = Some((styles, 0));
                        self.message.clear();
                    }
                    Ok(_) => self.message = "This document has no table styles".into(),
                    Err(e) => self.message = e,
                }
                return;
            }
            match self.book.edit_table(&typed) {
                Ok(description) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.table-edit] action={typed}"));
                    self.message = description.into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::List(_)) {
            match self.book.edit_list(&typed) {
                Ok(description) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.list] action={typed}"));
                    self.message = description.into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Picture(_)) {
            match self.book.insert_picture(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.picture] path={typed}"));
                    self.message = format!("Inserted picture from {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PictureAlt(_)) {
            match self.book.picture_alt_text(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.picture-alt] chars={}", typed.chars().count()));
                    self.message = "Updated picture description".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PictureWidth(_)) {
            match self.book.picture_width(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.picture-width] inches={typed}"));
                    self.message = format!("Picture width set to {typed} inches");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PictureCrop(_)) {
            match self.book.picture_crop(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.picture-crop] values={typed}"));
                    self.message = "Cropped picture".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PictureWrap(_)) {
            match self.book.picture_wrap(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.picture-wrap] mode={typed}"));
                    self.message = format!("Picture text flow set to {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PrintRange(_)) {
            match self.book.export_pdf_range(&typed) {
                Ok((path, bytes)) => {
                    self.ask = None;
                    sex_std::record(&format!("[assuit.pdf-range] pages={typed} name={path} bytes={bytes}"));
                    self.message = format!("Printed {typed} to {} ({bytes} bytes)", path.rsplit('/').next().unwrap_or(&path));
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Paper(_)) {
            match self.book.set_paper(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.paper] {typed}"));
                    self.message = format!("Paper set to {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Margins(_)) {
            match self.book.set_margins(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.margins] {typed}"));
                    self.message = format!("Margins set to {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::PageNumbers(_)) {
            match self.book.insert_page_numbers(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.page-numbers] {typed}"));
                    self.message = format!("Page numbers: {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::SectionRunning(_)) {
            match self.book.set_section_running_text(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record("[assuit.section.running-text]");
                    self.message = "Started this section's own running text".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Spacing(_)) {
            match self.book.set_paragraph_spacing(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.paragraph-spacing] {typed}"));
                    self.message = format!("Paragraph spacing set to {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Indents(_)) {
            match self.book.set_paragraph_indents(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.paragraph-indents] {typed}"));
                    self.message = format!("Paragraph indents set to {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Footnote(_)) {
            match self.book.insert_footnote(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.footnote.insert] chars={}", typed.chars().count()));
                    self.message = "Editing footnote · Esc returns to body".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Endnote(_)) {
            match self.book.insert_endnote(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.endnote.insert] chars={}", typed.chars().count()));
                    self.message = "Editing endnote · Esc returns to body".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::NoteConvert(_)) {
            match self.book.convert_notes(&typed) {
                Ok(count) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.note.convert] to={typed} count={count}"));
                    self.message = format!("Converted {count} note{}", if count == 1 { "" } else { "s" });
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::NoteOptions(_)) {
            match self.book.set_note_options(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.note.options] value={typed}"));
                    self.message = "Updated note placement or numbering".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Link(_)) {
            match self.book.insert_hyperlink(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record("[assuit.link.insert]");
                    self.message = "Inserted link".into();
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Contents(_)) {
            match self.book.table_of_contents(&typed) {
                Ok(()) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.contents] {typed}"));
                    self.message = format!("Table of contents: {typed}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if matches!(ask, Ask::Language(_)) {
            match self.book.proofing_language(&typed) {
                Ok(tag) => {
                    self.ask = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.proofing-language] {tag}"));
                    self.message = format!("Default proofing language: {tag}");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        match self.book.save_as(&typed) {
            Ok((path, bytes)) => {
                self.ask = None;
                sex_std::record(&format!("[assuit.saved-as] name={path} bytes={bytes}"));
                let short = path.rsplit('/').next().unwrap_or(&path).to_string();
                if path == self.book.path { self.name = short.clone(); self.recovered = false; self.unkept = None; self.untitled = false; }
                self.message = format!("Saved {short} ({bytes} bytes)");
            }
            Err(e) => self.message = e,
        }
    }

    /// The person answered the unsaved-changes question.
    fn answer(&mut self, a: doc::Answer) {
        let Some(then) = self.unsaved.take() else { return };
        sex_std::record(&format!("[assuit.unsaved.answer] {a:?}"));
        match (a, then) {
            (doc::Answer::Cancel, _) => { self.close_declined = false; self.message = "Kept open.".into(); }
            (doc::Answer::Discard, Then::Close) => { self.book.forget_recovery(); self.quit = true; }
            (doc::Answer::Discard, Then::Open) => self.want = Some(Want::Open),
            (doc::Answer::Save, Then::Close) => self.want = Some(Want::SaveThenClose),
            (doc::Answer::Save, Then::Open) => self.want = Some(Want::SaveThenOpen),
            (doc::Answer::Discard, Then::New) => self.new_document(),
            (doc::Answer::Save, Then::New) => self.want = Some(Want::SaveThenNew),
        }
    }

    /// Whether Ctrl+S can write the document where it is, without asking where.
    fn has_home(&self) -> bool { !self.untitled && (self.book.save_path() == self.book.path || !self.book.path.starts_with('@')) }

    /// Shows the Loom dialog a key asked for, and does what it answers.
    fn files(&mut self, window: &mut sex_app::Window) {
        let Some(want) = self.want.take() else { return };
        if matches!(want, Want::SaveThenClose | Want::SaveThenOpen | Want::SaveThenNew) {
            let saved = if self.has_home() { self.save(); !self.book.dirty() } else { self.save_as(window) };
            if !saved { return; }
            if want == Want::SaveThenClose { self.quit = true; return; }
        }
        match want {
            Want::SaveAs => { self.save_as(window); }
            Want::Open | Want::SaveThenOpen => self.open(window),
            Want::SaveThenNew => self.new_document(),
            Want::Picture => self.insert_picture(window),
            Want::SaveThenClose => {}
        }
        self.draw(window);
    }

    /// Ctrl+Shift+S: Loom's Save As dialog, then the document goes on in the new file.
    fn save_as(&mut self, window: &mut sex_app::Window) -> bool {
        let suggestion = self.book.save_path().rsplit('/').next().unwrap_or("Untitled.docx").to_string();
        sex_std::record(&format!("[assuit.save-as.ask] suggestion={suggestion}"));
        self.message = "Choose where to save in Loom (Esc cancels)".into();
        self.draw(window);
        let picked = match doc::save_as_target(window, suggestion.as_bytes()) {
            Ok(p) => String::from_utf8_lossy(&p).into_owned(),
            Err(e) => { sex_std::record(&format!("[assuit.pick.refused] status={e}")); self.message = format!("Save As cancelled ({})", sex_app::files::last_pick()); return false; }
        };
        sex_std::record(&format!("[assuit.picked] path={picked}"));
        match self.book.save_as(&picked) {
            Ok((path, bytes)) => {
                sex_std::record(&format!("[assuit.saved-as] name={path} bytes={bytes}"));
                let short = path.rsplit('/').next().unwrap_or(&path).to_string();
                if path == self.book.path { self.name = short.clone(); self.recovered = false; self.unkept = None; }
                self.message = format!("Saved {short} ({bytes} bytes)");
                true
            }
            Err(e) => { sex_std::record(&format!("[assuit.save-failed] {e}")); self.message = e; false }
        }
    }

    /// Ctrl+O: Loom's Open dialog, then the chosen document replaces this one.
    fn open(&mut self, window: &mut sex_app::Window) {
        self.message = "Choose a document in Loom (Esc cancels)".into();
        self.draw(window);
        let picked = match doc::open_target(window) {
            Ok(p) => String::from_utf8_lossy(&p).into_owned(),
            Err(e) => { sex_std::record(&format!("[assuit.pick.refused] status={e}")); self.message = format!("Open cancelled ({})", sex_app::files::last_pick()); return; }
        };
        match Book::open(&picked) {
            Ok(book) => {
                self.book.forget_recovery();
                self.book = book;
                self.name = picked.rsplit('/').next().unwrap_or(&picked).to_string();
                self.scroll = 0;
                self.recovered = false;
                self.unkept = None;
                self.close_declined = false;
                self.untitled = false;
                self.invalidate();
                sex_std::record(&format!("[assuit.opened] name={picked} pages={}", self.book.pages()));
                self.message = format!("Opened {}", self.name);
            }
            Err(e) => { sex_std::record(&format!("[assuit.open-failed] {e}")); self.message = format!("Could not open {picked}: {e}"); }
        }
    }

    /// Writes every page as a PDF beside the document.
    fn export_pdf(&mut self) {
        match self.book.export_pdf() {
            Ok((path, bytes)) => {
                sex_std::record(&format!("[assuit.pdf] name={path} bytes={bytes}"));
                self.message = format!("Wrote {} ({bytes} bytes)", path.rsplit('/').next().unwrap_or(&path));
            }
            Err(e) => {
                sex_std::record(&format!("[assuit.pdf-failed] {e}"));
                self.message = e;
            }
        }
    }

    /// One key: Assuit's own (save, zoom), then WordCraft's shortcut, then typed text.
    fn key(&mut self, key: Key) {
        if self.unsaved.is_some() { if let Some(a) = doc::unsaved_key(key) { self.answer(a); } return; }
        if let Some((f, _)) = &mut self.form {
            match f.key(key) { Done::Open => {} Done::Cancel => self.form = None, Done::Ok(words) => self.submit_form(words) }
            return;
        }
        if self.ask.is_none() && self.find.is_none() && self.picker.is_none() {
            match self.chrome.key(key) {
                Hit::Pass => {}
                Hit::Run(act) => { self.injected = Some(act); return; }
                _ => return,
            }
        } else { self.chrome.close_menu(); }
        if doc::command(key) == Some(doc::Command::New) { self.injected = Some(Act::App(chrome::NEW)); return; }
        if key.control && key.alt && key.code == code::P {
            let closing = self.preview_page.is_some();
            self.preview_page = if self.preview_page.is_some() { None } else { Some(self.book.caret().map_or(0, |c| c.page)) };
            self.message.clear();
            if closing { sex_std::record("[assuit.preview.closed]"); }
            return;
        }
        if let Some(page) = self.preview_page {
            if self.ask.is_some() { return self.ask_key(key); }
            let last = self.book.pages().saturating_sub(1);
            match (key.code, sex_app::nav(key)) {
                (code::ESC, _) => { self.preview_page = None; sex_std::record("[assuit.preview.closed]"); },
                (_, Some(Nav::Left)) | (_, Some(Nav::Up)) => self.preview_page = Some(page.saturating_sub(1)),
                (_, Some(Nav::Right)) | (_, Some(Nav::Down)) => self.preview_page = Some((page + 1).min(last)),
                (c, _) if code::page_up(c) => self.preview_page = Some(page.saturating_sub(1)),
                (c, _) if code::page_down(c) => self.preview_page = Some((page + 1).min(last)),
                (code::P, _) if key.control && !key.shift => self.export_pdf(),
                (code::P, _) if key.control && key.shift => self.ask = Some(Ask::PrintRange(String::new())),
                _ => {}
            }
            return;
        }
        if key.control && key.shift && key.code == code::SLASH {
            self.help = !self.help;
            sex_std::record(&format!("[assuit.shortcuts] shown={}", self.help as u8));
            return;
        }
        if self.help {
            if key.code == code::ESC { self.help = false; }
            return;
        }
        if key.control && key.shift && key.code == code::D && self.ask.is_none() && self.find.is_none() && self.picker.is_none() && self.proof.is_none() {
            if self.dictionary.is_some() { self.dictionary = None; }
            else {
                let words = self.book.dictionary_words();
                sex_std::record(&format!("[assuit.dictionary.open] words={}", words.len()));
                self.dictionary = Some(Dictionary { words, at: 0, adding: None });
            }
            self.message.clear();
            return;
        }
        if self.dictionary.is_some() { return self.dictionary_key(key); }
        if self.ask.is_some() { return self.ask_key(key); }
        if self.find.is_some() { return self.find_key(key); }
        if self.picker.is_some() { return self.picker_key(key); }
        if self.table_gallery.is_some() { return self.table_gallery_key(key); }
        if self.proof.is_some() { return self.proof_key(key); }
        self.message.clear();
        if key.code == code::ESC && !key.control && self.book.editing_header_footer() {
            match self.book.close_header_footer() {
                Ok(()) => { self.invalidate(); self.message = "Returned to document body".into(); sex_std::record("[assuit.header-footer.close]"); }
                Err(e) => self.message = e,
            }
            return;
        }
        if key.code == code::ESC && !key.control && self.book.editing_inserted_note().is_some() {
            let kind = self.book.editing_inserted_note().unwrap();
            self.book.close_inserted_note();
            self.invalidate();
            self.message = "Returned to document body".into();
            sex_std::record(&format!("[assuit.{kind}.close]"));
            return;
        }
        if self.recovered && key.code == code::ESC && !key.control { return self.discard_recovered(); }
        if key.control && key.alt && !key.shift && matches!(key.code, code::H | code::F) {
            let header = key.code == code::H;
            match self.book.edit_header_footer(header) {
                Ok(()) => {
                    self.invalidate();
                    self.message = format!("Editing {} · Esc returns to body", if header { "header" } else { "footer" });
                    sex_std::record(if header { "[assuit.header.edit]" } else { "[assuit.footer.edit]" });
                }
                Err(e) => self.message = e,
            }
            return;
        }
        if key.code == code::U && key.control && key.shift {
            let enabled = !self.book.proofing_marks();
            match self.book.set_proofing_preference(Book::PROOFING_PREFERENCE, enabled) {
                Ok(()) => {
                    self.invalidate();
                    self.message = format!("Spelling marks {}", if enabled { "shown" } else { "hidden" });
                    sex_std::record(&format!("[assuit.proofing.marks] enabled={}", enabled as u8));
                }
                Err(e) => self.message = format!("Could not change spelling marks: {e}"),
            }
            return;
        }
        if key.code == code::F7 && !key.control { return self.check_spelling(); }
        if key.control && key.alt && !key.shift {
            let deeper = match sex_app::nav(key) {
                Some(Nav::Right) => Some(true),
                Some(Nav::Left) => Some(false),
                _ => None,
            };
            if let Some(deeper) = deeper {
                match self.book.step_list_level(deeper) {
                    Ok(level) => {
                        self.invalidate();
                        self.message = format!("List level {level}");
                        sex_std::record(&format!("[assuit.list-level] level={level}"));
                    }
                    Err(e) => self.message = e,
                }
                return;
            }
        }
        if key.control {
            match (key.code, sex_app::typed(Key { control: false, ..key })) {
                (code::E, _) if key.alt && key.shift => {
                    match self.book.edit_note_at_caret() {
                        Ok(kind) => {
                            self.invalidate();
                            self.message = format!("Editing {kind} · Esc returns to body");
                            sex_std::record(&format!("[assuit.note.open] kind={kind}"));
                        }
                        Err(e) => self.message = e,
                    }
                    return;
                }
                (code::F, _) if key.alt && key.shift => { self.ask = Some(Ask::NoteOptions(String::new())); return; }
                (code::H, _) if key.alt && key.shift => { self.ask = Some(Ask::SectionRunning(String::new())); return; }
                (code::E, _) if key.shift => { self.ask = Some(Ask::SaveAs(self.name.clone())); return; }
                (code::G, _) if !key.shift => { self.ask = Some(Ask::GoTo(String::new())); return; }
                (code::P, _) if !key.shift => return self.export_pdf(),
                (code::P, _) if key.shift => { self.ask = Some(Ask::PrintRange(String::new())); return; }
                (code::L, _) if key.shift => { self.ask = Some(Ask::Paper(String::new())); return; }
                (code::L, _) if key.alt => { self.ask = Some(Ask::List(String::new())); return; }
                (code::M, _) if key.shift => { self.ask = Some(Ask::Margins(String::new())); return; }
                (code::N, _) if key.alt && key.shift => { self.ask = Some(Ask::NoteConvert(String::new())); return; }
                (code::N, _) if key.alt => { self.ask = Some(Ask::PageNumbers(String::new())); return; }
                (code::N, _) if key.shift => { self.ask = Some(Ask::Footnote(String::new())); return; }
                (code::E, _) if key.alt && !key.shift => { self.ask = Some(Ask::Endnote(String::new())); return; }
                (code::S, _) if key.alt => { self.ask = Some(Ask::Spacing(String::new())); return; }
                (code::I, _) if key.alt && !key.shift => { self.ask = Some(Ask::Indents(String::new())); return; }
                (code::K, _) if key.shift => { self.ask = Some(Ask::Language(String::new())); return; }
                (code::K, _) if key.alt => {
                    match self.book.remove_hyperlink() {
                        Ok(()) => {
                            self.invalidate();
                            sex_std::record("[assuit.link.remove]");
                            self.message = "Removed link while keeping the text".into();
                        }
                        Err(e) => self.message = e,
                    }
                    return;
                }
                (code::K, _) if !key.alt => {
                    let current = if self.book.selection_collapsed() {
                        self.book.select_hyperlink_at_caret()
                    } else {
                        self.book.selected_hyperlink_target()
                    };
                    if current.is_some() { sex_std::record("[assuit.link.edit]"); self.invalidate(); }
                    self.ask = Some(Ask::Link(current.unwrap_or_default()));
                    return;
                }
                (code::T, _) if key.alt && !key.shift => { self.ask = Some(Ask::Contents(String::new())); return; }
                (code::T, _) if !key.shift => { self.ask = Some(Ask::Table(String::new())); return; }
                (code::T, _) if key.shift => { self.ask = Some(Ask::TableEdit(String::new())); return; }
                (code::I, _) if key.shift => { self.ask = Some(Ask::Picture(String::new())); return; }
                (code::R, _) if key.shift => { self.ask = Some(Ask::PictureAlt(String::new())); return; }
                (code::O, _) if key.shift => { self.ask = Some(Ask::PictureWidth(String::new())); return; }
                (code::C, _) if key.shift => { self.ask = Some(Ask::PictureCrop(String::new())); return; }
                (code::W, _) if key.shift => { self.ask = Some(Ask::PictureWrap(String::new())); return; }
                (code::Y, _) if key.shift => {
                    let styles = self.book.styles();
                    let current = self.book.paragraph_style();
                    let at = styles.iter().position(|s| s.1 == current).unwrap_or(0);
                    sex_std::record(&format!("[assuit.styles] count={} current={current}", styles.len()));
                    if !styles.is_empty() { self.picker = Some((styles, at)); }
                    return;
                }
                _ if doc::command(key) == Some(doc::Command::SaveAs) => { self.want = Some(Want::SaveAs); return; }
                _ if doc::command(key) == Some(doc::Command::Open) => {
                    if self.book.dirty() { self.unsaved = Some(Then::Open); } else { self.want = Some(Want::Open); }
                    return;
                }
                (code::S, _) => { if self.has_home() { return self.save(); } self.want = Some(Want::SaveAs); return; }
                (code::F, _) if !key.shift => { self.find = Some(Prompt { what: String::new(), with: None, on_with: false }); return; }
                (code::H, _) if !key.shift => { self.find = Some(Prompt { what: String::new(), with: Some(String::new()), on_with: false }); return; }
                (_, Some(b'=' | b'+')) => { self.zoom = (self.zoom * 1.25).min(4.0); self.invalidate(); return; }
                (_, Some(b'-')) => { self.zoom = (self.zoom / 1.25).max(0.25); self.invalidate(); return; }
                (_, Some(b'0')) => { self.zoom = 1.0; self.invalidate(); return; }
                _ => {}
            }
        }
        if let Some(name) = key_name(key) {
            let typed = !key.control && name.chars().count() == 1;
            if !typed {
                if let Some(id) = self.book.key(&Chord { name: &name, ctrl: key.control, shift: key.shift }) {
                    if !id.starts_with("caret.") {
                        sex_std::record(&format!("[assuit.command] {id}"));
                        self.invalidate();
                    }
                    return;
                }
            }
        }
        if let Some(ch) = sex_app::text(key).filter(|c| !c.is_control() && !key.control) {
            let mut s = [0u8; 4];
            if self.book.type_text(ch.encode_utf8(&mut s)).is_ok() { self.invalidate(); }
        }
    }

    /// A key-originated transfer through Shell's focused-window clipboard.
    /// Prompts keep their own text editing and never publish document text.
    fn clipboard_key(&mut self, key: Key, window: &mut sex_app::Window) -> bool {
        if !key.control || key.shift || key.alt
            || self.preview_page.is_some() || self.help || self.dictionary.is_some()
            || self.ask.is_some() || self.find.is_some() || self.picker.is_some()
            || self.table_gallery.is_some() || self.proof.is_some() { return false; }
        match key.code {
            code::C | code::X => {
                let cut = key.code == code::X;
                let text = match self.book.copy_text() {
                    Ok(text) if !text.is_empty() => text,
                    Ok(_) => { self.message = "Select text before copying".into(); return true; }
                    Err(e) => { self.message = format!("Could not copy: {e}"); return true; }
                };
                let result = sex_app::clipboard::copy(window, &text);
                sex_std::record(&format!("[assuit.clipboard.copy] bytes={} cut={} ok={}", text.len(), cut as u8, result.is_ok() as u8));
                match result {
                    Ok(()) => {
                        sex_std::record("[assuit.command] edit.copy");
                        if cut {
                            match self.book.run("edit.cut", serde_json::json!({})) {
                                Ok(_) => { self.invalidate(); sex_std::record("[assuit.command] edit.cut"); },
                                Err(e) => { self.message = format!("Copied, but could not cut: {e}"); return true; },
                            }
                        }
                        self.message = if cut { "Cut to shared clipboard" } else { "Copied to shared clipboard" }.into();
                    }
                    Err(e) => self.message = format!("Shared clipboard unavailable: {e:?}"),
                }
                true
            }
            code::V => {
                let text = match sex_app::clipboard::paste(window) {
                    Ok(text) => text.to_string(),
                    Err(sex_app::clipboard::Error::Empty) => {
                        self.message = "Shared clipboard is empty".into(); return true;
                    }
                    Err(e) => { self.message = format!("Shared clipboard unavailable: {e:?}"); return true; }
                };
                match self.book.paste_text(&text) {
                    Ok(()) => {
                        self.invalidate();
                        sex_std::record(&format!("[assuit.clipboard.paste] bytes={} ok=1", text.len()));
                        sex_std::record("[assuit.command] edit.paste");
                        self.message = "Pasted from shared clipboard".into();
                    }
                    Err(e) => self.message = format!("Could not paste: {e}"),
                }
                true
            }
            _ => false,
        }
    }

    fn check_spelling(&mut self) {
        match self.book.next_spelling_issue() {
            Ok(Some((word, suggestions))) => {
                sex_std::record(&format!("[assuit.spelling] word={word} suggestions={}", suggestions.len()));
                self.proof = Some(Proof { word, suggestions, at: 0 });
            }
            Ok(None) => self.message = "Spelling and grammar check complete".into(),
            Err(e) => self.message = e,
        }
    }

    fn dictionary_key(&mut self, key: Key) {
        let Some(mut dict) = self.dictionary.take() else { return };
        if let Some(typed) = &mut dict.adding {
            match key.code {
                code::ESC => { dict.adding = None; self.message.clear(); }
                code::BACKSPACE => { typed.pop(); self.message.clear(); }
                code::ENTER => {
                    let word = typed.trim().to_string();
                    if !word.is_empty() {
                        match self.book.add_spelling_word(&word) {
                            Ok(()) => {
                                dict.words = self.book.dictionary_words();
                                dict.at = dict.words.iter().position(|w| w.eq_ignore_ascii_case(&word)).unwrap_or(0);
                                dict.adding = None;
                                self.invalidate();
                                sex_std::record(&format!("[assuit.dictionary.manager.added] word={word}"));
                                self.message = format!("Added {word}");
                            }
                            Err(e) => self.message = e,
                        }
                    }
                }
                _ => if !key.control && typed.chars().count() < 64 {
                    if let Some(ch) = sex_app::text(key).filter(|c| !c.is_control()) { typed.push(ch); self.message.clear(); }
                },
            }
        } else {
            match (key.code, sex_app::nav(key)) {
                (code::ESC, _) => { self.message.clear(); return; }
                (code::A, _) if !key.control => { dict.adding = Some(String::new()); self.message.clear(); }
                (_, Some(Nav::Up)) => dict.at = dict.at.saturating_sub(1),
                (_, Some(Nav::Down)) => dict.at = (dict.at + 1).min(dict.words.len().saturating_sub(1)),
                (_, Some(Nav::Delete)) => if let Some(word) = dict.words.get(dict.at).cloned() {
                    match self.book.remove_spelling_word(&word) {
                        Ok(()) => {
                            dict.words = self.book.dictionary_words();
                            dict.at = dict.at.min(dict.words.len().saturating_sub(1));
                            self.invalidate();
                            sex_std::record(&format!("[assuit.dictionary.manager.removed] word={word}"));
                            self.message = format!("Removed {word}");
                        }
                        Err(e) => self.message = e,
                    }
                },
                _ => {}
            }
        }
        self.dictionary = Some(dict);
    }

    fn proof_key(&mut self, key: Key) {
        if key.code == code::ESC { self.proof = None; return; }
        if key.code == code::F7 && !key.control { self.proof = None; return self.check_spelling(); }
        let Some(proof) = &mut self.proof else { return };
        if key.code == code::A && !key.control {
            let word = proof.word.clone();
            match self.book.add_spelling_word(&word) {
                Ok(()) => {
                    self.proof = None;
                    self.invalidate();
                    sex_std::record(&format!("[assuit.dictionary.added] word={word}"));
                    self.message = format!("Added {word} to Assuit's dictionary");
                }
                Err(e) => self.message = e,
            }
            return;
        }
        match sex_app::nav(key) {
            Some(Nav::Up) => proof.at = proof.at.saturating_sub(1),
            Some(Nav::Down) => proof.at = (proof.at + 1).min(proof.suggestions.len().saturating_sub(1)),
            _ if key.code == code::ENTER => {
                let Some(suggestion) = proof.suggestions.get(proof.at).cloned() else { return };
                match self.book.apply_spelling(&suggestion) {
                    Ok(()) => {
                        sex_std::record(&format!("[assuit.spelling.change] to={suggestion}"));
                        self.proof = None;
                        self.invalidate();
                        self.message = format!("Changed spelling to {suggestion}");
                    }
                    Err(e) => self.message = e,
                }
            }
            _ => {}
        }
    }

    /// A key while the find (or find and replace) prompt is open: Enter selects the next
    /// match, or with a replacement replaces them all.
    fn find_key(&mut self, key: Key) {
        let Some(p) = &mut self.find else { return };
        match key.code {
            code::ESC => self.find = None,
            code::BACKSPACE => { p.field().pop(); self.message.clear(); }
            code::TAB if p.with.is_some() => p.on_with = !p.on_with,
            code::ENTER if p.with.is_some() && !p.on_with => p.on_with = true,
            code::ENTER if !p.what.is_empty() => {
                let what = p.what.clone();
                if let Some(with) = p.with.clone() {
                    match self.book.replace_all(&what, &with) {
                        Ok(n) => {
                            sex_std::record(&format!("[assuit.replace] what={what} with={with} count={n}"));
                            self.message = format!("Replaced {n}");
                            if n > 0 { self.invalidate(); }
                        }
                        Err(e) => self.message = e,
                    }
                    return;
                }
                match self.book.find_next(&what) {
                    Ok((at, count)) => {
                        sex_std::record(&format!("[assuit.find] what={what} match={at} of={count}"));
                        self.message = format!("\"{what}\": match {at} of {count}");
                    }
                    Err(e) => {
                        sex_std::record(&format!("[assuit.find] what={what} none"));
                        self.message = e;
                    }
                }
                // The prompt stays open: Enter again goes on to the next match.
            }
            _ => if let Some(ch) = sex_app::text(key).filter(|c| !c.is_control()) { p.field().push(ch); self.message.clear(); },
        }
    }

    /// A key while the style list is open: arrows choose, Enter applies, Esc closes.
    fn picker_key(&mut self, key: Key) {
        let Some((styles, at)) = &mut self.picker else { return };
        match (key.code, sex_app::nav(key)) {
            (code::ESC, _) => self.picker = None,
            (_, Some(Nav::Up)) => *at = at.saturating_sub(1),
            (_, Some(Nav::Down)) => *at = (*at + 1).min(styles.len() - 1),
            (code::ENTER, _) => {
                let (id, name) = styles[*at].clone();
                self.picker = None;
                match self.book.set_style(&id) {
                    Ok(()) => {
                        sex_std::record(&format!("[assuit.style] style={name}"));
                        self.message = format!("Paragraph style: {name}");
                        self.invalidate();
                    }
                    Err(e) => self.message = e,
                }
            }
            _ => {}
        }
    }

    fn apply_table_gallery(&mut self, at: usize) {
        let Some((styles, _)) = self.table_gallery.take() else { return };
        let Some(style) = styles.get(at) else { return };
        match self.book.edit_table(&format!("style {}", style.name)) {
            Ok(_) => {
                sex_std::record(&format!("[assuit.table-gallery.applied] name={}", style.name));
                self.message = format!("Table style: {}", style.name);
                self.invalidate();
            }
            Err(e) => { self.message = e; self.table_gallery = Some((styles, at)); }
        }
    }

    fn table_gallery_key(&mut self, key: Key) {
        let Some((styles, at)) = &mut self.table_gallery else { return };
        match (key.code, sex_app::nav(key)) {
            (code::ESC, _) => { self.table_gallery = None; sex_std::record("[assuit.table-gallery.closed]"); },
            (_, Some(Nav::Up)) => *at = at.saturating_sub(1),
            (_, Some(Nav::Down)) => *at = (*at + 1).min(styles.len() - 1),
            (c, _) if code::page_up(c) => *at = at.saturating_sub(6),
            (c, _) if code::page_down(c) => *at = (*at + 6).min(styles.len() - 1),
            (code::ENTER, _) => { let at = *at; self.apply_table_gallery(at); },
            _ => {}
        }
    }

    /// A click puts the caret where it lands; dragging with the button held selects;
    /// the wheel scrolls.
    fn pointer(&mut self, p: Pointer) -> bool {
        if self.unsaved.is_some() {
            if let (Kind::Down { button: 0 }, Some(d)) = (p.kind, &self.dialog) {
                if let Some(i) = d.hit(p.x as i32, p.y as i32) { self.answer(doc::UNSAVED_BUTTONS[i].1); return true; }
            }
            return false;
        }
        if let Some(page) = self.preview_page {
            if let Kind::Wheel { steps } = p.kind {
                self.preview_page = Some(if steps > 0 { page.saturating_sub(1) } else { (page + 1).min(self.book.pages().saturating_sub(1)) });
                return true;
            }
            return false;
        }
        if let Some((f, _)) = &mut self.form {
            match f.pointer(p) {
                Some(Done::Cancel) => self.form = None,
                Some(Done::Ok(words)) => self.submit_form(words),
                _ => {}
            }
            return true;
        }
        // The menu bar, toolbar and styles panel; a modal list or prompt keeps the
        // pointer to itself.
        if self.table_gallery.is_none() && self.picker.is_none() && self.dictionary.is_none() {
            match self.chrome.pointer(p) {
                Hit::Pass => {}
                Hit::Took(redraw) => return redraw,
                Hit::Run(act) => { self.injected = Some(act); return true; }
                Hit::Style(row) => {
                    if let Some((id, name)) = self.panel_styles.get(row).cloned() {
                        match self.book.set_style(&id) {
                            Ok(()) => {
                                sex_std::record(&format!("[assuit.style] style={name} from=panel"));
                                self.message = format!("Paragraph style: {name}");
                                self.invalidate();
                                self.note_edit();
                            }
                            Err(e) => self.message = e,
                        }
                    }
                    return true;
                }
            }
        }
        if let Some((styles, at)) = &self.table_gallery {
            let Kind::Down { button: 0 } = p.kind else { return false };
            let (width, height) = self.surface_size;
            let (bx, by, bw, shown, first, row) = Self::gallery_bounds(width, height - STATUS_H, styles.len(), *at);
            let (x, y) = (p.x as i32, p.y as i32);
            if x < bx || x >= bx + bw || y < by + 33 || y >= by + 33 + shown as i32 * row { return false; }
            let index = first + ((y - by - 33) / row) as usize;
            self.apply_table_gallery(index);
            return true;
        }
        // The style list is modal: the pages under it do not take clicks.
        if self.picker.is_some() || self.dictionary.is_some() { return false; }
        let extend = match p.kind {
            Kind::Wheel { steps } => { self.scroll -= steps as i32 * 60; return true; }
            Kind::Down { button: 0 } => false,
            Kind::Move if p.buttons & 1 != 0 => true,
            _ => return false,
        };
        let (x, y) = (p.x as i32, p.y as i32 - chrome::TOP + self.scroll);
        let Some(page) = self.places.iter().position(|&(top, _, _, ph, _)| y >= top && y < top + ph + GAP) else { return false };
        let (top, left, _, _, scale) = self.places[page];
        self.book.click(page, (x - left) as f32 / scale, (y - top) as f32 / scale, extend)
    }

    /// One key from Shell, or the key a menu item or button stands for. `true`: quit.
    fn on_key(&mut self, key: Key, window: &mut sex_app::Window) -> bool {
        if self.closing_after_keep_failure && key.control && key.shift && key.code == code::Q {
            sex_std::record("[assuit.close.discarded] reason=explicit-shortcut");
            return true;
        }
        let dirty = self.book.dirty();
        let edits = self.book.edits;
        if !self.clipboard_key(key, window) { self.key(key); }
        self.promote_ask();
        self.files(window);
        if self.quit { return true; }
        // An edit (typing, formatting, a style, undo): keep it soon, and the
        // brought-back changes become the user's own.
        if self.book.edits != edits && self.book.dirty() {
            self.closing_after_keep_failure = false;
            self.unkept.get_or_insert(sex_std::sex_pdx::get_ticks().saturating_add(KEEP_AFTER_MS));
            if key.code != code::ESC { self.recovered = false; }
        }
        self.draw(window);
        if self.book.dirty() != dirty || self.book.dirty() {
            let text = self.book.text();
            let first: String = text.lines().next().unwrap_or("").chars().take(60).collect();
            sex_std::record(&format!("[assuit.text] chars={} first={first}", text.chars().count()));
        }
        if let Some(act) = self.injected.take() { return self.run_act(act, window); }
        false
    }

    /// A command from a menu, button or Ctrl+N. `true`: quit.
    fn run_act(&mut self, act: Act, window: &mut sex_app::Window) -> bool {
        sex_std::record(&format!("[assuit.menu] {act:?}"));
        match act {
            Act::Panel => { self.chrome.panel = !self.chrome.panel; self.invalidate(); self.draw(window); false }
            Act::App(chrome::NEW) => {
                if self.book.dirty() { self.unsaved = Some(Then::New); self.draw(window); false }
                else { self.new_document(); self.draw(window); false }
            }
            Act::Key(..) => match chrome::key_for(act) { Some(key) => self.on_key(key, window), None => false },
            Act::App(_) => false,
        }
    }

    /// Ctrl+F / Ctrl+H: a find bar along the bottom of the pages, as KDE's editors have.
    fn draw_find_bar(&mut self, canvas: &mut Canvas, palette: Palette, w: i32, bottom: i32) {
        let Some(p) = &self.find else { return };
        let fc = palette.form();
        let bar_h = 44;
        let y = bottom - bar_h;
        canvas.fill(0, y, w, bar_h, palette.bar_bg);
        canvas.fill(0, y, w, 1, palette.line);
        let boxes: Vec<(&str, &str, bool)> = match &p.with {
            None => vec![("Find", p.what.as_str(), true)],
            Some(with) => vec![("Find", p.what.as_str(), !p.on_with), ("Replace with", with.as_str(), p.on_with)],
        };
        let mut x = 12;
        let box_w = 240;
        for (label, text, focused) in boxes {
            let lw = self.pen.measure(label);
            self.pen.text(canvas, x, y + (bar_h - self.pen.line_height()) / 2, label, palette.dim, Some((x, lw + 4)));
            x += lw + 10;
            let by = y + 8;
            canvas.fill(x, by, box_w, 28, fc.field);
            canvas.frame(x, by, box_w, 28, if focused { palette.selected } else { palette.line });
            if focused { canvas.frame(x - 1, by - 1, box_w + 2, 30, palette.selected); }
            let tw = self.pen.text(canvas, x + 8, by + (28 - self.pen.line_height()) / 2, text, palette.ink, Some((x + 4, box_w - 12)));
            let _ = tw;
            if focused { let cw = self.pen.measure(text).min(box_w - 16); canvas.fill(x + 9 + cw, by + 6, 1, 16, palette.ink); }
            x += box_w + 16;
        }
        let hint = if !self.message.is_empty() { self.message.clone() }
            else if p.with.is_some() { "Tab switches · Enter replaces all · Esc closes".into() }
            else { "Enter finds the next · Esc closes".into() };
        self.pen.text(canvas, x, y + (bar_h - self.pen.line_height()) / 2, &hint, palette.dim, Some((x, (w - x - 10).max(0))));
    }

    /// F7: the spelling card in the top right of the pages.
    fn draw_spelling(&mut self, canvas: &mut Canvas, palette: Palette, w: i32) {
        let Some(proof) = &self.proof else { return };
        let fc = palette.form();
        let row = self.pen.line_height() + 8;
        let shown = proof.suggestions.len().min(6);
        let (cw, ch) = (320, 96 + row * shown.max(1) as i32 + 40);
        let (cx, cy) = ((w - cw - 16).max(0), chrome::TOP + 12);
        canvas.fill(cx + 3, cy + 5, cw, ch, palette.shadow);
        canvas.fill(cx, cy, cw, ch, palette.bar_bg);
        canvas.frame(cx, cy, cw, ch, palette.line);
        self.bold.text(canvas, cx + 16, cy + 12, "Spelling", palette.ink, Some((cx, cw - 32)));
        self.pen.text(canvas, cx + 16, cy + 42, "Not in dictionary:", palette.dim, Some((cx, 140)));
        self.pen.text(canvas, cx + 150, cy + 42, &proof.word, 0x00d03a3a, Some((cx + 150, cw - 166)));
        let ly = cy + 70;
        canvas.fill(cx + 16, ly, cw - 32, row * shown.max(1) as i32 + 8, fc.field);
        canvas.frame(cx + 16, ly, cw - 32, row * shown.max(1) as i32 + 8, palette.line);
        if proof.suggestions.is_empty() {
            self.pen.text(canvas, cx + 26, ly + 8, "No suggestions", palette.dim, Some((cx + 16, cw - 52)));
        }
        let first = proof.at.saturating_sub(shown.saturating_sub(1));
        for (i, s) in proof.suggestions.iter().enumerate().skip(first).take(shown) {
            let y = ly + 4 + (i - first) as i32 * row;
            let on = i == proof.at;
            if on { canvas.fill(cx + 20, y, cw - 40, row, palette.selected); }
            self.pen.text(canvas, cx + 28, y + 4, s, if on { palette.on_selected } else { palette.ink }, Some((cx + 20, cw - 56)));
        }
        let hint = "Enter Change · A Add to Dictionary · F7 Next · Esc";
        self.pen.text(canvas, cx + 16, cy + ch - 28, hint, palette.dim, Some((cx + 16, cw - 32)));
    }

    /// A command that wants words opens its dialog (a picture opens Loom).
    fn promote_ask(&mut self) {
        if self.form.is_some() { return; }
        let Some(ask) = &self.ask else { return };
        if matches!(ask, Ask::Picture(_)) { self.ask = None; self.want = Some(Want::Picture); return; }
        if let Some((form, wrap)) = crate::dialogs::for_ask(ask, self.book.pages()) {
            sex_std::record(&format!("[assuit.dialog] {}", form.title));
            self.ask = None;
            self.message.clear();
            self.form = Some((form, wrap));
        }
    }

    /// OK in a dialog: the command runs on its words; a refusal stays in the dialog.
    fn submit_form(&mut self, words: String) {
        let Some((mut form, wrap)) = self.form.take() else { return };
        sex_std::record(&format!("[assuit.dialog.ok] {} words={words}", form.title));
        self.message.clear();
        self.ask = Some(wrap(words));
        self.ask_key(Key::new(code::ENTER, false, false));
        if self.ask.is_some() {
            self.ask = None;
            form.error = if self.message.is_empty() { "Fill in every field.".into() } else { std::mem::take(&mut self.message) };
            self.form = Some((form, wrap));
        }
    }

    /// Insert > Picture: Loom's Open dialog, then the picture goes in at the caret.
    fn insert_picture(&mut self, window: &mut sex_app::Window) {
        let picked = match doc::open_target(window) {
            Ok(p) => String::from_utf8_lossy(&p).into_owned(),
            Err(e) => { sex_std::record(&format!("[assuit.pick.refused] status={e}")); self.message = "Insert picture cancelled".into(); return; }
        };
        match self.book.insert_picture(&picked) {
            Ok(()) => {
                self.invalidate();
                self.note_edit();
                sex_std::record(&format!("[assuit.picture] path={picked}"));
                self.message = format!("Inserted {}", picked.rsplit('/').next().unwrap_or(&picked));
            }
            Err(e) => self.message = e,
        }
    }

    /// Ctrl+N: an empty document in Assuit's folder; its first save asks where.
    fn new_document(&mut self) {
        let path = Book::next_untitled_name(std::path::Path::new("."));
        self.book.forget_recovery();
        self.book = Book::blank(&path);
        self.name = path.rsplit('/').next().unwrap_or(&path).to_string();
        self.untitled = true;
        self.scroll = 0;
        self.recovered = false;
        self.unkept = None;
        self.close_declined = false;
        self.invalidate();
        self.message = "New document".into();
        sex_std::record(&format!("[assuit.new] name={}", self.name));
    }

    /// A change made outside the key path (a panel click): keep it soon.
    fn note_edit(&mut self) {
        if self.book.dirty() {
            self.unkept.get_or_insert(sex_std::sex_pdx::get_ticks().saturating_add(KEEP_AFTER_MS));
            self.recovered = false;
        }
    }

    pub fn run(mut self, window: &mut sex_app::Window) {
        self.draw(window);
        let _ = window.want_keys(sex_std::sex_pdx::app_key::DESKTOP_KEYS);
        let mut theme_next = sex_std::sex_pdx::get_ticks().saturating_add(1000);
        loop {
            self.decline_failed_close();
            let now = sex_std::sex_pdx::get_ticks();
            if now >= theme_next {
                theme_next = now.saturating_add(1000);
                if let Ok(generation) = sex_app::settings::generation() {
                    if generation != self.theme_generation {
                        self.theme_generation = generation;
                        let theme = sex_app::settings::theme();
                        self.palette = Palette::from_tokens(theme);
                        sex_std::record(&format!("[assuit.theme] mode={:?} accent={:06x}", theme.mode, self.palette.selected));
                        self.draw(window);
                    }
                }
            }
            let Some(event) = window.next_within(1000) else {
                // A quiet moment after a change: keep the unsaved work safe.
                if crate::book::recovery_due(self.unkept, sex_std::sex_pdx::get_ticks()) && self.keep() && self.closing_after_keep_failure { break; }
                continue;
            };
            match event {
                Event::Close => {
                    // Unsaved changes: ask first (Shell's next Close is final).
                    if self.book.dirty() && !self.close_declined && !self.closing_after_keep_failure {
                        doc::decline_close(window);
                        self.close_declined = true;
                        self.unsaved = Some(Then::Close);
                        sex_std::record("[assuit.unsaved.asked] then=close");
                        self.draw(window);
                        continue;
                    }
                    // Shell may retransmit a close while waiting for the decline.
                    // Do not turn those repeats into unbounded Files writes.
                    if self.closing_after_keep_failure && !crate::book::recovery_due(self.unkept, sex_std::sex_pdx::get_ticks()) {
                        self.close_decline_pending = true;
                        self.decline_failed_close();
                        continue;
                    }
                    if self.keep() { break; }
                    self.closing_after_keep_failure = true;
                    self.close_decline_pending = true;
                    self.message = "Could not keep unsaved changes. Retrying in 5 seconds; Ctrl+Shift+Q discards.".into();
                    self.decline_failed_close();
                    self.draw(window);
                }
                Event::Resize { .. } => self.draw(window),
                Event::Key(key) => { if self.on_key(key, window) { break; } }
                Event::Pointer(p) => {
                    let changed = self.pointer(p);
                    self.promote_ask();
                    self.files(window);
                    if self.quit { break; }
                    if let Some(act) = self.injected.take() {
                        if self.run_act(act, window) { break; }
                    } else if changed { self.draw(window); }
                }
                // Drag and drop: nothing to take yet.
                _ => {}
            }
        }
        sex_std::record("[assuit.closed]");
    }
}
