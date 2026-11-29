// SPDX-License-Identifier: GPL-3.0-only
//! A modal question card over a dimmed window, drawn the same way in every office app:
//! the unsaved-changes question before closing or opening another file. Rounded-feel
//! card, bold title, wrapped message, buttons right-aligned with the default one filled
//! with the accent (KDE Breeze / macOS sheet look). The program keeps the state and the
//! keys (`sex_app::doc::unsaved_key`); this only paints and hit-tests.
use crate::{Canvas, Pen};
use alloc::vec::Vec;

const SCRIM: u32 = 0x00000000;
const CARD: u32 = 0x00fcfcfc;
const EDGE: u32 = 0x00c9ccd1;
const SHADOW: u32 = 0x00000000;
const INK: u32 = 0x00232629;
const DIM: u32 = 0x005e6369;
const ACCENT: u32 = 0x00d0306a;
const ON_ACCENT: u32 = 0x00ffffff;
const BUTTON: u32 = 0x00eff0f1;

/// Where the last drawn card put each button: (x, y, width, height), in `buttons` order.
pub struct Drawn { pub buttons: Vec<(i32, i32, i32, i32)> }

impl Drawn {
    /// The button index under (`x`, `y`), if any.
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.buttons.iter().position(|&(bx, by, bw, bh)| x >= bx && x < bx + bw && y >= by && y < by + bh)
    }
}

/// Paints the question over the whole canvas. `default` is the button Enter presses.
pub fn draw(canvas: &mut Canvas, title: &str, message: &str, buttons: &[&str], default: usize) -> Drawn {
    let (w, h) = (canvas.width as i32, canvas.height as i32);
    canvas.tint(0, 0, w, h, SCRIM, 90);
    let mut bold = Pen::styled(false, sex_font::Style { bold: true, italic: false }, 15);
    let mut pen = Pen::sans(13);
    let card_w = 440.min(w - 32).max(200);
    let pad = 20;
    let lines = wrap(&mut pen, message, card_w - 2 * pad);
    let lh = pen.line_height();
    let button_h = 30;
    let card_h = pad + bold.line_height() + 10 + lh * lines.len() as i32 + 20 + button_h + pad;
    let (x, y) = ((w - card_w) / 2, ((h - card_h) / 2).max(8));
    canvas.tint(x + 2, y + 6, card_w, card_h, SHADOW, 40);
    canvas.fill(x, y, card_w, card_h, CARD);
    canvas.frame(x, y, card_w, card_h, EDGE);
    let mut ty = y + pad;
    bold.text(canvas, x + pad, ty, title, INK, Some((x + pad, card_w - 2 * pad)));
    ty += bold.line_height() + 10;
    for line in &lines {
        pen.text(canvas, x + pad, ty, line, DIM, Some((x + pad, card_w - 2 * pad)));
        ty += lh;
    }
    // Buttons from the right edge leftwards, last button rightmost.
    let by = y + card_h - pad - button_h;
    let mut right = x + card_w - pad;
    let mut placed = Vec::with_capacity(buttons.len());
    for (i, label) in buttons.iter().enumerate().rev() {
        let bw = (pen.measure(label) + 32).max(84);
        let bx = right - bw;
        let primary = i == default;
        canvas.fill(bx, by, bw, button_h, if primary { ACCENT } else { BUTTON });
        if !primary { canvas.frame(bx, by, bw, button_h, EDGE); }
        let tx = bx + (bw - pen.measure(label)) / 2;
        pen.text(canvas, tx, by + (button_h - lh) / 2 + 1, label, if primary { ON_ACCENT } else { INK }, None);
        placed.push((bx, by, bw, button_h));
        right = bx - 8;
    }
    placed.reverse();
    Drawn { buttons: placed }
}

/// `text` broken into lines no wider than `width`, at spaces and at its own newlines.
fn wrap(pen: &mut Pen, text: &str, width: i32) -> Vec<alloc::string::String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = alloc::string::String::new();
        for word in para.split(' ') {
            let candidate = if line.is_empty() { alloc::string::String::from(word) } else { alloc::format!("{line} {word}") };
            if !line.is_empty() && pen.measure(&candidate) > width { out.push(core::mem::take(&mut line)); line.push_str(word); } else { line = candidate; }
        }
        out.push(line);
    }
    out
}
