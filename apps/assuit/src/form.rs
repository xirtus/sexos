// SPDX-License-Identifier: GPL-3.0-only
//! Assuit's dialogs: a centred card with labelled text boxes and segmented choices,
//! Cancel and OK, drawn like the system's other sheets. Each dialog fills in one of the
//! document commands (`Ask`) and hands the window the words that command reads, so the
//! dialog and the command's checks stay one path. Up/Down or a click moves between
//! fields, Left/Right picks a choice, Enter is OK and Esc is Cancel.
use sex_office::{Canvas, Pen};
use sex_std::sex_app::{self, Nav};
use sex_std::sex_pdx::app_key::Key;
use sex_std::sex_pdx::app_pointer::{Kind, Pointer};

const W: i32 = 500;
const PAD: i32 = 20;
const LABEL_W: i32 = 124;
const ROW_H: i32 = 34;
const BOX_H: i32 = 28;
const SEG_H: i32 = 26;
const BUTTON_W: i32 = 96;
const BUTTON_H: i32 = 30;

#[derive(Clone, Copy)]
pub struct Colors { pub card: u32, pub field: u32, pub ink: u32, pub dim: u32, pub line: u32, pub accent: u32, pub on_accent: u32, pub error: u32, pub shadow: u32 }

pub enum Field {
    /// A one-line text box.
    Text { label: &'static str, value: String, hint: &'static str },
    /// One of several options: (shown label, the word the command reads).
    Choice { label: &'static str, options: Vec<(&'static str, &'static str)>, at: usize },
}

impl Field {
    pub fn text(label: &'static str, value: impl Into<String>, hint: &'static str) -> Field { Field::Text { label, value: value.into(), hint } }
    pub fn choice(label: &'static str, options: &[(&'static str, &'static str)]) -> Field { Field::Choice { label, options: options.to_vec(), at: 0 } }
}

/// A field shows only while field `.0`'s choice is one of `.1`.
pub type When = Option<(usize, &'static [usize])>;

pub struct Form {
    pub title: &'static str,
    pub ok: &'static str,
    pub fields: Vec<(Field, When)>,
    focus: usize,
    pub error: String,
    /// Turns the fields into the command's words.
    compose: fn(&Form) -> String,
    /// Last draw: card rectangle, each shown field's row top, segment boxes, buttons.
    card: (i32, i32, i32, i32),
    rows: Vec<(usize, i32)>,
    segments: Vec<(usize, usize, i32, i32, i32)>,
    buttons: [(i32, i32); 2],
}

/// What a key or click did.
pub enum Done { Open, Cancel, Ok(String) }

impl Form {
    pub fn new(title: &'static str, ok: &'static str, fields: Vec<(Field, When)>, compose: fn(&Form) -> String) -> Form {
        let mut f = Form { title, ok, fields, focus: 0, error: String::new(), compose, card: (0, 0, 0, 0), rows: Vec::new(), segments: Vec::new(), buttons: [(0, 0); 2] };
        f.focus = f.visible().first().copied().unwrap_or(0);
        f
    }

    /// The text of field `i` (empty for a choice).
    pub fn text(&self, i: usize) -> &str { match &self.fields[i].0 { Field::Text { value, .. } => value.trim(), _ => "" } }
    /// The word of field `i`'s chosen option.
    pub fn word(&self, i: usize) -> &'static str { match &self.fields[i].0 { Field::Choice { options, at, .. } => options[*at].1, _ => "" } }
    /// Which option field `i` has.
    pub fn at(&self, i: usize) -> usize { match &self.fields[i].0 { Field::Choice { at, .. } => *at, _ => 0 } }
    pub fn set_at(&mut self, i: usize, to: usize) { if let Field::Choice { at, options, .. } = &mut self.fields[i].0 { *at = to.min(options.len() - 1); } }

    fn shown(&self, i: usize) -> bool {
        match self.fields[i].1 { None => true, Some((f, opts)) => opts.contains(&self.at(f)) }
    }
    fn visible(&self) -> Vec<usize> { (0..self.fields.len()).filter(|&i| self.shown(i)).collect() }

    fn submit(&self) -> Done { Done::Ok((self.compose)(self)) }

    pub fn key(&mut self, key: Key) -> Done {
        const ESC: u8 = 0x01; const ENTER: u8 = 0x1C; const BACKSPACE: u8 = 0x0E; const TAB: u8 = 0x0F;
        let visible = self.visible();
        let pos = visible.iter().position(|&i| i == self.focus).unwrap_or(0);
        match (key.code, sex_app::nav(key)) {
            (ESC, _) => return Done::Cancel,
            (ENTER, _) => return self.submit(),
            (TAB, _) if key.shift => self.focus = visible[(pos + visible.len() - 1) % visible.len()],
            (TAB, _) | (_, Some(Nav::Down)) => self.focus = visible[(pos + 1) % visible.len()],
            (_, Some(Nav::Up)) => self.focus = visible[(pos + visible.len() - 1) % visible.len()],
            (_, Some(Nav::Left | Nav::Right)) => {
                let right = sex_app::nav(key) == Some(Nav::Right);
                if let Field::Choice { options, at, .. } = &mut self.fields[self.focus].0 {
                    *at = if right { (*at + 1) % options.len() } else { (*at + options.len() - 1) % options.len() };
                }
            }
            (BACKSPACE, _) => if let Field::Text { value, .. } = &mut self.fields[self.focus].0 { value.pop(); },
            _ if key.control && key.code == 0x1E => if let Field::Text { value, .. } = &mut self.fields[self.focus].0 { value.clear(); },
            _ => if let (Field::Text { value, .. }, Some(ch)) = (&mut self.fields[self.focus].0, sex_app::text(key)) {
                if !ch.is_control() && value.chars().count() < 400 { value.push(ch); }
            },
        }
        self.error.clear();
        Done::Open
    }

    /// A click: focus a box, pick a segment, or press a button. `None`: not taken.
    pub fn pointer(&mut self, p: Pointer) -> Option<Done> {
        let Kind::Down { button: 0 } = p.kind else { return Some(Done::Open) };
        let (x, y) = (p.x as i32, p.y as i32);
        let (cx, cy, cw, ch) = self.card;
        if x < cx || x >= cx + cw || y < cy || y >= cy + ch { return Some(Done::Open); }
        for (i, &(bx, by)) in self.buttons.iter().enumerate() {
            if x >= bx && x < bx + BUTTON_W && y >= by && y < by + BUTTON_H { return Some(if i == 0 { Done::Cancel } else { self.submit() }); }
        }
        if let Some(&(f, o, ..)) = self.segments.iter().find(|&&(_, _, sx, sy, sw)| x >= sx && x < sx + sw && y >= sy && y < sy + SEG_H) {
            self.focus = f; self.set_at(f, o); self.error.clear();
            return Some(Done::Open);
        }
        if let Some(&(f, _)) = self.rows.iter().rev().find(|&&(_, top)| y >= top) { self.focus = f; }
        Some(Done::Open)
    }

    pub fn draw(&mut self, canvas: &mut Canvas, pen: &mut Pen, bold: &mut Pen, c: Colors, w: i32, h: i32) {
        // Lay out first: choices wrap their segments onto as many lines as they need.
        let control_w = W - 2 * PAD - LABEL_W;
        let visible = self.visible();
        let mut heights = Vec::new();
        for &i in &visible {
            let lines = match &self.fields[i].0 {
                Field::Text { .. } => 1,
                Field::Choice { options, .. } => {
                    let (mut lines, mut x) = (1, 0);
                    for (label, _) in options {
                        let sw = pen.measure(label) + 22;
                        if x > 0 && x + sw > control_w { lines += 1; x = 0; }
                        x += sw + 4;
                    }
                    lines
                }
            };
            heights.push(if lines == 1 { ROW_H } else { lines * (SEG_H + 4) + 6 });
        }
        let body: i32 = heights.iter().sum();
        let ch = 54 + body + if self.error.is_empty() { 0 } else { 26 } + BUTTON_H + 2 * PAD;
        let (cx, cy) = ((w - W) / 2, ((h - ch) / 3).max(8));
        self.card = (cx, cy, W, ch);
        canvas.tint(0, 0, w, h, 0x000000, 60);
        canvas.fill(cx + 4, cy + 6, W, ch, c.shadow);
        canvas.fill(cx, cy, W, ch, c.card);
        canvas.frame(cx, cy, W, ch, c.line);
        bold.text(canvas, cx + PAD, cy + PAD - 2, self.title, c.ink, Some((cx, W - 2 * PAD)));
        let mut y = cy + 54;
        self.rows.clear();
        self.segments.clear();
        for (n, &i) in visible.iter().enumerate() {
            self.rows.push((i, y));
            let focused = i == self.focus;
            let (lx, fx) = (cx + PAD, cx + PAD + LABEL_W);
            match &self.fields[i].0 {
                Field::Text { label, value, hint } => {
                    pen.text(canvas, lx, y + (BOX_H - pen.line_height()) / 2, label, c.dim, Some((lx, LABEL_W - 8)));
                    canvas.fill(fx, y, control_w, BOX_H, c.field);
                    canvas.frame(fx, y, control_w, BOX_H, if focused { c.accent } else { c.line });
                    if focused { canvas.frame(fx - 1, y - 1, control_w + 2, BOX_H + 2, c.accent); }
                    let ty = y + (BOX_H - pen.line_height()) / 2;
                    if value.is_empty() {
                        pen.text(canvas, fx + 8, ty, hint, c.dim, Some((fx + 4, control_w - 12)));
                        if focused { canvas.fill(fx + 7, y + 6, 1, BOX_H - 12, c.ink); }
                    } else {
                        // Long text shows its end, where typing goes.
                        let mut shown: &str = value;
                        while pen.measure(shown) > control_w - 20 { shown = &shown[shown.char_indices().nth(1).map_or(shown.len(), |(k, _)| k)..]; }
                        pen.text(canvas, fx + 8, ty, shown, c.ink, Some((fx + 4, control_w - 12)));
                        if focused { let tw = pen.measure(shown); canvas.fill(fx + 9 + tw, y + 6, 1, BOX_H - 12, c.ink); }
                    }
                }
                Field::Choice { label, options, at } => {
                    pen.text(canvas, lx, y + (SEG_H - pen.line_height()) / 2, label, c.dim, Some((lx, LABEL_W - 8)));
                    let (mut sx, mut sy) = (fx, y);
                    for (o, (text, _)) in options.iter().enumerate() {
                        let sw = pen.measure(text) + 22;
                        if sx > fx && sx + sw > fx + control_w { sx = fx; sy += SEG_H + 4; }
                        let on = o == *at;
                        canvas.fill(sx, sy, sw, SEG_H, if on { c.accent } else { c.field });
                        canvas.frame(sx, sy, sw, SEG_H, if on { c.accent } else if focused { c.dim } else { c.line });
                        pen.text(canvas, sx + 11, sy + (SEG_H - pen.line_height()) / 2, text, if on { c.on_accent } else { c.ink }, Some((sx, sw)));
                        self.segments.push((i, o, sx, sy, sw));
                        sx += sw + 4;
                    }
                }
            }
            y += heights[n];
        }
        if !self.error.is_empty() {
            pen.text(canvas, cx + PAD, y + 2, &self.error, c.error, Some((cx + PAD, W - 2 * PAD)));
            y += 26;
        }
        let by = y + PAD / 2;
        let ok_x = cx + W - PAD - BUTTON_W;
        let cancel_x = ok_x - BUTTON_W - 10;
        self.buttons = [(cancel_x, by), (ok_x, by)];
        canvas.fill(cancel_x, by, BUTTON_W, BUTTON_H, c.field);
        canvas.frame(cancel_x, by, BUTTON_W, BUTTON_H, c.line);
        let tw = pen.measure("Cancel");
        pen.text(canvas, cancel_x + (BUTTON_W - tw) / 2, by + (BUTTON_H - pen.line_height()) / 2, "Cancel", c.ink, Some((cancel_x, BUTTON_W)));
        canvas.fill(ok_x, by, BUTTON_W, BUTTON_H, c.accent);
        let tw = pen.measure(self.ok);
        pen.text(canvas, ok_x + (BUTTON_W - tw) / 2, by + (BUTTON_H - pen.line_height()) / 2, self.ok, c.on_accent, Some((ok_x, BUTTON_W)));
    }
}
