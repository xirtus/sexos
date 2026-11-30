// SPDX-License-Identifier: GPL-3.0-only
//! The page view: WordCraft draws the pages, this stacks them on a grey desk and
//! scrolls through them, with the caret or the selection's highlight over them and a
//! status line, and turns SexOS keys into WordCraft's shortcuts. Only pages on screen
//! are drawn, and only again after an edit.
use crate::book::{Book, Chord, Picture};
use sex_office::{Canvas, Pen};
use sex_std::sex_app::{self, Event, Nav};
use sex_std::sex_pdx::app_key::Key;
use sex_std::sex_pdx::app_pointer::{Kind, Pointer};

const DESK: u32 = 0x00e8eaed;
const SHADOW: u32 = 0x00c4c7cc;
const CARET: u32 = 0x00000000;
const BAR_BG: u32 = 0x00f8f9fa;
const DIM: u32 = 0x005f6368;
const LINE: u32 = 0x00dadce0;
const ACCENT: u32 = 0x002f5eaa;
const MENU_H: i32 = 28;
const TOOL_H: i32 = 42;
const CHROME_H: i32 = MENU_H + TOOL_H;
const PANEL_W: i32 = 220;
const STATUS_H: i32 = 26;
const MARGIN: i32 = 16;

pub struct Ui {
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
    /// The Ctrl+F or Ctrl+H prompt, while it is open.
    find: Option<Prompt>,
    /// The Ctrl+Shift+S style list, while it is open: (id, name) and the highlighted row.
    picker: Option<(Vec<(String, String)>, usize)>,
    /// The Save As or Go To prompt, while it is open.
    ask: Option<Ask>,
    /// The document came back with last time's unsaved changes: Esc throws them away until
    /// the next edit.
    recovered: bool,
    /// When the document last changed without its changes being kept (ticks).
    unkept: Option<u64>,
    /// The page Go To asked for, to scroll to on the next draw.
    scroll_to: Option<usize>,
    menu: Option<usize>,
    styles_panel: bool,
    window_width: i32,
}

/// A one-line prompt in the status line.
enum Ask {
    Open(String),
    /// Ctrl+Shift+E: a file name; its extension picks the format.
    SaveAs(String),
    /// Ctrl+G: a page number.
    GoTo(String),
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

impl Prompt {
    /// The text being typed into.
    fn field(&mut self) -> &mut String {
        match &mut self.with { Some(with) if self.on_with => with, _ => &mut self.what }
    }
}

const GAP: i32 = 12;
const SELECTED: u32 = 0x001a73e8;

const MENUS: [&str; 4] = ["File", "Edit", "Format", "View"];
const FILE_ITEMS: [(&str, &str); 5] = [("New", "new"), ("Open…", "open"), ("Save", "save"), ("Save As…", "save-as"), ("Export PDF", "pdf")];
const EDIT_ITEMS: [(&str, &str); 5] = [("Undo", "undo"), ("Redo", "redo"), ("Cut", "cut"), ("Copy", "copy"), ("Paste", "paste")];
const FORMAT_ITEMS: [(&str, &str); 4] = [("Bold", "bold"), ("Italic", "italic"), ("Underline", "underline"), ("Styles", "styles")];
const VIEW_ITEMS: [(&str, &str); 3] = [("Zoom In", "zoom-in"), ("Zoom Out", "zoom-out"), ("Styles Panel", "panel")];
const TOOLS: [(&str, &str, i32); 9] = [("Open", "open", 62), ("Save", "save", 60), ("Undo", "undo", 60), ("Redo", "redo", 60), ("B", "bold", 36), ("I", "italic", 36), ("U", "underline", 36), ("Styles", "panel", 64), ("+", "zoom-in", 36)];

fn menu_items(menu: usize) -> &'static [(&'static str, &'static str)] {
    match menu { 0 => &FILE_ITEMS, 1 => &EDIT_ITEMS, 2 => &FORMAT_ITEMS, _ => &VIEW_ITEMS }
}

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
        Ui { book, name, zoom: 1.0, scroll: 0, shown: Vec::new(), message: String::new(), pen: Pen::sans(13), places: Vec::new(), find: None, picker: None, ask: None, recovered: false, unkept: None, scroll_to: None, menu: None, styles_panel: true, window_width: 0 }
    }

    fn scale(&mut self, page: usize, width: i32) -> f32 {
        let (pw, _) = self.book.page_size(page);
        ((width - 2 * MARGIN).max(64) as f32 / pw.max(1.0) * self.zoom).clamp(0.1, 6.0)
    }

    /// The pages change after an edit: draw them again.
    fn invalidate(&mut self) { self.shown.clear(); }

    fn page_width(&self, width: i32) -> i32 { width - if self.styles_panel && width >= 700 { PANEL_W } else { 0 } }

    fn chrome(&mut self, canvas: &mut Canvas, w: i32, bottom: i32, page_w: i32) {
        canvas.fill(0, 0, w, MENU_H, BAR_BG);
        canvas.fill(0, MENU_H, w, TOOL_H, 0x00ffffff);
        canvas.fill(0, CHROME_H - 1, w, 1, LINE);
        self.pen.text(canvas, 12, 5, "Assuit", ACCENT, Some((0, 86)));
        for (i, name) in MENUS.iter().enumerate() {
            let x = 96 + i as i32 * 72;
            if self.menu == Some(i) { canvas.fill(x - 6, 2, 68, MENU_H - 4, 0x00e5ecf7); }
            self.pen.text(canvas, x, 5, name, CARET, Some((x, 60)));
        }
        let mut x = 12;
        for (label, _, width) in TOOLS {
            canvas.fill(x, MENU_H + 5, width - 4, TOOL_H - 10, 0x00f2f5fa);
            canvas.frame(x, MENU_H + 5, width - 4, TOOL_H - 10, LINE);
            self.pen.text(canvas, x + 8, MENU_H + 12, label, CARET, Some((x, width - 10)));
            x += width;
        }
        if page_w < w {
            canvas.fill(page_w, CHROME_H, w - page_w, bottom - CHROME_H, BAR_BG);
            canvas.fill(page_w, CHROME_H, 1, bottom - CHROME_H, LINE);
            self.pen.text(canvas, page_w + 14, CHROME_H + 12, "Styles", ACCENT, Some((page_w, PANEL_W - 20)));
            let current = self.book.paragraph_style();
            let styles = self.book.styles();
            for (i, (_, name)) in styles.iter().take(((bottom - CHROME_H - 52) / 30).max(0) as usize).enumerate() {
                let y = CHROME_H + 42 + i as i32 * 30;
                if *name == current { canvas.fill(page_w + 8, y - 3, PANEL_W - 16, 27, 0x00e5ecf7); }
                self.pen.text(canvas, page_w + 16, y + 2, name, CARET, Some((page_w + 8, PANEL_W - 20)));
            }
        }
        if let Some(menu) = self.menu {
            let x = 90 + menu as i32 * 72;
            let items = menu_items(menu);
            let height = items.len() as i32 * 27 + 8;
            canvas.fill(x + 3, MENU_H + 3, 172, height, SHADOW);
            canvas.fill(x, MENU_H, 172, height, BAR_BG);
            canvas.frame(x, MENU_H, 172, height, LINE);
            for (i, (label, _)) in items.iter().enumerate() {
                self.pen.text(canvas, x + 12, MENU_H + 7 + i as i32 * 27, label, CARET, Some((x, 160)));
            }
        }
    }

    fn command(&mut self, name: &str, shift: bool) {
        if let Some(id) = self.book.key(&Chord { name, ctrl: true, shift }) {
            sex_std::record(&format!("[assuit.command] {id}"));
            self.invalidate();
        }
    }

    fn action(&mut self, action: &str) {
        self.menu = None;
        match action {
            "new" => {
                if self.book.dirty() { self.message = "Save your changes before starting a new document".into(); return; }
                let path = Book::next_untitled_name(std::path::Path::new("."));
                self.name = path.rsplit('/').next().unwrap_or(&path).into();
                self.book = Book::blank(&path); self.scroll = 0; self.invalidate();
            },
            "open" => {
                if self.book.dirty() { self.message = "Save your changes before opening another document".into(); return; }
                self.ask = Some(Ask::Open(String::new()));
            },
            "save" => self.save(),
            "save-as" => self.ask = Some(Ask::SaveAs(self.name.clone())),
            "pdf" => self.export_pdf(),
            "undo" => self.command("Z", false), "redo" => self.command("Y", false),
            "cut" => self.command("X", false), "copy" => self.command("C", false), "paste" => self.command("V", false),
            "bold" => self.command("B", false), "italic" => self.command("I", false), "underline" => self.command("U", false),
            "styles" | "panel" => self.styles_panel = !self.styles_panel,
            "zoom-in" => { self.zoom = (self.zoom * 1.25).min(4.0); self.invalidate(); },
            "zoom-out" => { self.zoom = (self.zoom / 1.25).max(0.25); self.invalidate(); },
            _ => {},
        }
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
        let (width, height) = window.size();
        let (w, h) = (width as i32, height as i32);
        self.window_width = w;
        let view_h = h - STATUS_H - CHROME_H;
        let page_w = self.page_width(w);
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
            let y = top - self.scroll + CHROME_H;
            if y >= view_h + CHROME_H || y + ph <= CHROME_H { continue; }
            if self.picture(page, scale).is_some() { drawn.push((page, left, y, pw, ph, scale)); }
        }
        let mut canvas = Canvas::new(window.pixels(), width, height);
        canvas.fill(0, 0, w, h, DESK);
        let clip = (0, CHROME_H, page_w, view_h);
        for (page, left, y, pw, ph, scale) in drawn {
            canvas.fill(left + 2, y + 2, pw, ph, SHADOW);
            if let Some((_, picture)) = &self.shown[page] { canvas.blit(left, y, &picture.pixels, picture.width, clip); }
            for &(_, rx, ry, rw, rh) in selection.iter().filter(|r| r.0 == page) {
                let (x0, y0) = (left + (rx * scale) as i32, y + (ry * scale) as i32);
                let (x1, y1) = (left + ((rx + rw) * scale).ceil() as i32, (y + ((ry + rh) * scale).ceil() as i32).min(view_h + CHROME_H));
                canvas.tint(x0, y0, x1 - x0, y1 - y0, SELECTED, 70);
            }
            if let Some(c) = caret.filter(|c| c.page == page && selection.is_empty()) {
                let cx = left + (c.x * scale) as i32;
                let cy = y + (c.top * scale) as i32;
                let ch = ((c.height * scale) as i32).max(8);
                let (top, bottom) = (cy.max(CHROME_H), (cy + ch).min(view_h + CHROME_H));
                if bottom > top { canvas.fill(cx, top, 2, bottom - top, CARET); }
            }
        }
        if let Some((styles, at)) = &self.picker {
            let row = self.pen.line_height() + 8;
            // As many rows as fit, scrolled so the highlighted one shows.
            let fit = ((view_h - 2 * MARGIN - 34) / row).max(1) as usize;
            let shown = styles.len().min(fit);
            let first = (at + 1).saturating_sub(shown);
            let (bw, bh) = (240, row * shown as i32 + 34);
            let (bx, by) = (MARGIN, (view_h + CHROME_H - bh - MARGIN).max(CHROME_H));
            canvas.fill(bx + 3, by + 3, bw, bh, SHADOW);
            canvas.fill(bx, by, bw, bh, BAR_BG);
            canvas.frame(bx, by, bw, bh, LINE);
            self.pen.text(&mut canvas, bx + 10, by + 8, "Apply a style (Enter, Esc)", DIM, Some((bx, bw - 10)));
            for (i, (_, name)) in styles.iter().enumerate().skip(first).take(shown) {
                let y = by + 30 + (i - first) as i32 * row;
                if i == *at { canvas.fill(bx + 4, y - 2, bw - 8, row, SELECTED); }
                self.pen.text(&mut canvas, bx + 12, y + 2, name, if i == *at { 0x00ffffff } else { CARET }, Some((bx, bw - 12)));
            }
        }
        self.chrome(&mut canvas, w, h - STATUS_H, page_w);
        let status_y = h - STATUS_H;
        canvas.fill(0, status_y, w, STATUS_H, BAR_BG);
        canvas.fill(0, status_y, w, 1, LINE);
        let pages = self.places.len();
        let page = caret.map_or(0, |c| c.page);
        let status = if let Some(ask) = &self.ask {
            let said = |hint: &str| if self.message.is_empty() { hint.to_string() } else { self.message.clone() };
            match ask {
                Ask::Open(name) => format!("Open: {name}_   {}", said("Type a document name; Enter opens, Esc closes")),
                Ask::SaveAs(name) => format!("Save as: {name}_   {}", said("docx, odt, rtf, html, md, txt or pdf; Enter saves, Esc closes")),
                Ask::GoTo(page) => format!("Go to page: {page}_   {}", said(&format!("1 to {pages}; Enter goes, Esc closes"))),
            }
        } else if let Some(p) = &self.find {
            match &p.with {
                None => {
                    let said = if self.message.is_empty() { "Enter finds the next, Esc closes" } else { &self.message };
                    format!("Find: {}_   {said}", p.what)
                }
                Some(with) => {
                    let said = if self.message.is_empty() { "Tab switches, Enter replaces all, Esc closes" } else { &self.message };
                    let (a, b) = if p.on_with { ("", "_") } else { ("_", "") };
                    format!("Find: {}{a}   Replace with: {with}{b}   {said}", p.what)
                }
            }
        } else if self.message.is_empty() {
            format!("{}{}   Page {} of {}   {}   {} words   Ctrl+O open  Ctrl+S save  Ctrl+Shift+E save as  Ctrl+P PDF  Ctrl+F find  Ctrl+H replace  Ctrl+G go to",
                self.name, if self.book.dirty() { " (changed)" } else { "" }, page + 1, pages, self.book.paragraph_style(), self.book.words())
        } else {
            self.message.clone()
        };
        self.pen.text(&mut canvas, 10, status_y + (STATUS_H - self.pen.line_height()) / 2, &status, DIM, Some((0, w - 10)));
        window.show_pixels(width, height);
        let short: String = self.name.chars().take(15).collect();
        window.title(format!("{short}{}", if self.book.dirty() { "*" } else { "" }).as_bytes());
        if !selection.is_empty() {
            sex_std::record(&format!("[assuit.selection] rects={} pages={}", selection.len(), {
                let mut p: Vec<usize> = selection.iter().map(|r| r.0 + 1).collect(); p.dedup(); p.len() }));
        }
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
    fn keep(&mut self) {
        self.unkept = None;
        if !self.book.dirty() { return; }
        match self.book.write_recovery() {
            Ok(()) => sex_std::record(&format!("[assuit.kept] name={}", crate::book::recovery_path(&self.book.path))),
            Err(e) => sex_std::record(&format!("[assuit.keep-failed] {e}")),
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

    /// A key while the Save As or Go To prompt is open.
    fn ask_key(&mut self, key: Key) {
        let Some(ask) = &mut self.ask else { return };
        let text = match ask { Ask::Open(t) | Ask::SaveAs(t) | Ask::GoTo(t) => t };
        match key.code {
            code::ESC => { self.ask = None; self.message.clear(); return; }
            code::BACKSPACE => { text.pop(); self.message.clear(); return; }
            code::ENTER => {}
            _ => {
                if let Some(ch) = sex_app::text(key).filter(|c| !c.is_control()) { text.push(ch); self.message.clear(); }
                return;
            }
        }
        let typed = text.trim().to_string();
        if typed.is_empty() { return; }
        if matches!(ask, Ask::GoTo(_)) {
            let Ok(n) = typed.parse::<usize>() else { self.message = format!("{typed} is not a page number"); return };
            self.ask = None;
            let page = self.book.go_to_page(n);
            self.scroll_to = Some(page);
            sex_std::record(&format!("[assuit.goto] page={}", page + 1));
            self.message = format!("Page {} of {}", page + 1, self.book.pages());
            return;
        }
        if matches!(ask, Ask::Open(_)) {
            match Book::open(&typed) {
                Ok(book) => {
                    self.ask = None;
                    self.book = book;
                    self.name = typed.rsplit('/').next().unwrap_or(&typed).to_string();
                    self.scroll = 0;
                    self.invalidate();
                    self.message = format!("Opened {}", self.name);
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
                if path == self.book.path { self.name = short.clone(); self.recovered = false; self.unkept = None; }
                self.message = format!("Saved {short} ({bytes} bytes)");
            }
            Err(e) => self.message = e,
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
        if self.ask.is_some() { return self.ask_key(key); }
        if self.find.is_some() { return self.find_key(key); }
        if self.picker.is_some() { return self.picker_key(key); }
        if self.recovered && key.code == code::ESC && !key.control { return self.discard_recovered(); }
        self.message.clear();
        if key.control {
            match (key.code, sex_app::typed(Key { control: false, ..key })) {
                (_, Some(b'o' | b'O')) if !key.shift => { self.action("open"); return; }
                (code::E, _) if key.shift => { self.ask = Some(Ask::SaveAs(self.name.clone())); return; }
                (code::G, _) if !key.shift => { self.ask = Some(Ask::GoTo(String::new())); return; }
                (code::P, _) if !key.shift => return self.export_pdf(),
                (code::S, _) if key.shift => {
                    let styles = self.book.styles();
                    let current = self.book.paragraph_style();
                    let at = styles.iter().position(|s| s.1 == current).unwrap_or(0);
                    sex_std::record(&format!("[assuit.styles] count={} current={current}", styles.len()));
                    if !styles.is_empty() { self.picker = Some((styles, at)); }
                    return;
                }
                (code::S, _) => return self.save(),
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

    /// A click puts the caret where it lands; dragging with the button held selects;
    /// the wheel scrolls.
    fn pointer(&mut self, p: Pointer) -> bool {
        let (x, y) = (p.x as i32, p.y as i32);
        if matches!(p.kind, Kind::Down { button: 0 }) {
            if y < MENU_H {
                if (90..384).contains(&x) {
                    let menu = ((x - 90) / 72).min(3) as usize;
                    self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
                } else { self.menu = None; }
                return true;
            }
            if let Some(menu) = self.menu {
                let left = 90 + menu as i32 * 72;
                let index = (y - MENU_H - 4) / 27;
                if x >= left && x < left + 172 && y >= MENU_H + 4 {
                    if let Some((_, action)) = menu_items(menu).get(index as usize) { self.action(action); return true; }
                }
                self.menu = None;
                return true;
            }
            if y < CHROME_H {
                let mut left = 12;
                for (_, action, width) in TOOLS {
                    if x >= left && x < left + width - 4 { self.action(action); return true; }
                    left += width;
                }
                return true;
            }
            let page_w = self.page_width(self.window_width);
            if x >= page_w {
                let index = (y - CHROME_H - 42) / 30;
                if y >= CHROME_H + 42 && index >= 0 {
                    if let Some((id, name)) = self.book.styles().get(index as usize).cloned() {
                        match self.book.set_style(&id) {
                            Ok(()) => { self.message = format!("Paragraph style: {name}"); self.invalidate(); }
                            Err(e) => self.message = e,
                        }
                    }
                }
                return true;
            }
        }
        // The style list is modal: the pages under it do not take clicks.
        if self.picker.is_some() { return false; }
        let extend = match p.kind {
            Kind::Wheel { steps } => { self.scroll -= steps as i32 * 60; return true; }
            Kind::Down { button: 0 } => false,
            Kind::Move if p.buttons & 1 != 0 => true,
            _ => return false,
        };
        let y = y - CHROME_H + self.scroll;
        if y < 0 { return false; }
        let Some(page) = self.places.iter().position(|&(top, _, _, ph, _)| y >= top && y < top + ph + GAP) else { return false };
        let (top, left, _, _, scale) = self.places[page];
        self.book.click(page, (x - left) as f32 / scale, (y - top) as f32 / scale, extend)
    }

    pub fn run(mut self, window: &mut sex_app::Window) {
        self.draw(window);
        loop {
            let Some(event) = window.next_within(1000) else {
                // A quiet moment after a change: keep the unsaved work safe.
                if self.unkept.is_some_and(|t| sex_std::sex_pdx::get_ticks().saturating_sub(t) >= KEEP_AFTER_MS) { self.keep(); }
                continue;
            };
            match event {
                Event::Close => { self.keep(); break; }
                Event::Resize { .. } => self.draw(window),
                Event::Key(key) => {
                    let dirty = self.book.dirty();
                    let edits = self.book.edits;
                    self.key(key);
                    // An edit (typing, formatting, a style, undo): keep it soon, and the
                    // brought-back changes become the user's own.
                    if self.book.edits != edits && self.book.dirty() {
                        self.unkept.get_or_insert(sex_std::sex_pdx::get_ticks());
                        if key.code != code::ESC { self.recovered = false; }
                    }
                    self.draw(window);
                    if self.book.dirty() != dirty || self.book.dirty() {
                        let text = self.book.text();
                        let first: String = text.lines().next().unwrap_or("").chars().take(60).collect();
                        sex_std::record(&format!("[assuit.text] chars={} first={first}", text.chars().count()));
                    }
                }
                Event::Pointer(p) => {
                    let edits = self.book.edits;
                    if self.pointer(p) {
                        if self.book.edits != edits && self.book.dirty() {
                            self.unkept.get_or_insert(sex_std::sex_pdx::get_ticks());
                            self.recovered = false;
                        }
                        self.draw(window);
                    }
                }
                // Drag and drop: nothing to take yet.
                _ => {}
            }
        }
        sex_std::record("[assuit.closed]");
    }
}
