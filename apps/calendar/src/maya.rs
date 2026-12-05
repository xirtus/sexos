// SPDX-License-Identifier: GPL-3.0-only
//! Dreamroot's Maya side: each day's Dreamspell kin and Long Count from
//! `dreamroot-core` (github.com/xirtus/dreamroot, shared with the Silkbar
//! clock), and the drawing pieces every view uses: the classic Maya day signs
//! (`sex_icons::maya`, traced from CJLL Wright's drawings, CC BY 2.5), Maya
//! numerals in dots, bars and the shell for zero, and one kin as a tone over
//! its sign.
use crate::draw::{blend, Canvas};
use alloc::vec;
use alloc::vec::Vec;
pub use dreamroot_core::dreamspell::{self, Colour, Kin};
pub use dreamroot_core::maya::{Cycle, MayaDate, PLACE_NAMES};
pub use dreamroot_core::{layout, CivilDate};
use sex_calendar::Date;

/// Dreamroot's own colour (sage), as in the icon set's tint for Date.
pub const SAGE: u32 = 0x5C8A68;
/// The drawing's ink over a seal's cartouche.
pub const INK: u32 = 0x1C1A1B;

pub fn civil(d: Date) -> CivilDate { CivilDate { year: d.year as i64, month: d.month, day: d.day } }
pub fn date(c: CivilDate) -> Date { Date { year: c.year as i32, month: c.month, day: c.day } }
/// The day's Dreamspell kin.
pub fn kin(d: Date) -> Kin { Kin::from_date(civil(d)) }
/// The day's Long Count and Calendar Round.
pub fn maya(d: Date) -> Option<MayaDate> { MayaDate::from_date(civil(d)) }
/// The civil day nearest `near` with kin `k`.
pub fn date_of(k: Kin, near: Date) -> Date { dreamspell::date_near(k, civil(near)).map_or(near, date) }
/// The 260 days of the round `d` is in, by kin (index = kin - 1).
pub fn round(d: Date) -> Vec<Date> {
    match dreamspell::round(civil(d)) { Some(r) => r.iter().map(|c| date(*c)).collect(), None => vec![d; 260] }
}

/// The four seal colours, as the 13 Moon charts paint them.
pub fn colour(c: Colour) -> u32 {
    match c { Colour::Red => 0xD8453E, Colour::White => 0xF2EFE9, Colour::Blue => 0x3F6FD1, Colour::Yellow => 0xF2C230 }
}
/// One colour per wave spell: the colour of the seal that opens it.
pub fn wave_colour(k: Kin) -> u32 { colour(k.wave_spell().colour()) }
/// `c` mixed toward `under` by `a` (0 = all `under`, 255 = all `c`).
pub fn mix(under: u32, c: u32, a: u32) -> u32 { blend(under, c, a.min(255)) }

/// The day signs, rasterized once per seal and size and kept as coverage.
pub struct Glyphs { kept: Vec<(u8, usize, Vec<u8>, Vec<u8>)>, acc: Vec<i32> }

impl Glyphs {
    pub fn new() -> Glyphs { Glyphs { kept: Vec::new(), acc: Vec::new() } }
    fn coverage(&mut self, seal: u8, side: usize) -> Option<usize> {
        if let Some(i) = self.kept.iter().position(|k| k.0 == seal && k.1 == side) { return Some(i); }
        let (back, ink) = sex_icons::maya::sign(seal)?;
        let need = sex_font::raster::scratch_len(side, side);
        if self.acc.len() < need { self.acc.resize(need, 0); }
        let place = sex_icons::Place::square(side);
        let (mut b, mut i) = (vec![0u8; side * side], vec![0u8; side * side]);
        if !sex_icons::maya::coverage(back, place, side, side, &mut self.acc, &mut b) { return None; }
        if !sex_icons::maya::coverage(ink, place, side, side, &mut self.acc, &mut i) { return None; }
        // A long session at many window sizes: keep the newest few hundred.
        if self.kept.len() >= 320 { self.kept.remove(0); }
        self.kept.push((seal, side, b, i));
        Some(self.kept.len() - 1)
    }
    /// Seal 1..=20 at (`x`, `y`), `side` pixels square: the cartouche in
    /// `fill`, the drawing in `ink`, both at `alpha` (255 = solid).
    pub fn sign(&mut self, c: &mut Canvas, seal: u8, x: i32, y: i32, side: i32, fill: u32, ink: u32, alpha: u32) {
        if side < 4 { return; }
        let s = side as usize;
        let Some(i) = self.coverage(seal, s) else { return };
        let (_, _, back, lines) = &self.kept[i];
        for yy in 0..s {
            let py = y + yy as i32;
            if py < 0 || py >= c.h as i32 { continue; }
            for xx in 0..s {
                let px = x + xx as i32;
                if px < 0 || px >= c.w as i32 { continue; }
                let p = &mut c.px[py as usize * c.w + px as usize];
                let (b, l) = (back[yy * s + xx] as u32, lines[yy * s + xx] as u32);
                if b > 0 { *p = blend(*p, fill, b * alpha / 255); }
                if l > 0 { *p = blend(*p, ink, l * alpha / 255); }
            }
        }
    }
    /// A Dreamspell kin's sign in its seal colour.
    pub fn kin(&mut self, c: &mut Canvas, k: Kin, x: i32, y: i32, side: i32, alpha: u32) {
        self.sign(c, k.seal(), x, y, side, colour(k.colour()), INK, alpha);
    }
}

/// Height of a Maya numeral.
pub fn numeral_h(value: u8, d: i32) -> i32 {
    let (bars, dots) = ((value / 5) as i32, (value % 5 > 0) as i32);
    if value == 0 { 2 * d } else { dots * d + bars * d + (bars + dots - 1).max(0) * (d / 2).max(1) }
}

/// A Maya numeral 0..=19 centred on `cx`, its bottom at `bottom`: dots over
/// bars, the shell for zero.
pub fn numeral(c: &mut Canvas, value: u8, cx: i32, bottom: i32, d: i32, ink: u32) {
    let d = d.max(2);
    let gap = (d / 2).max(1);
    if value == 0 {
        // The shell: an oval with two lines across it.
        let (w, h) = (3 * d, 2 * d);
        let (x, y) = (cx - w / 2, bottom - h);
        for yy in 0..h {
            for xx in 0..w {
                let (fx, fy) = ((2 * xx + 1 - w) as f32 / w as f32, (2 * yy + 1 - h) as f32 / h as f32);
                let r = fx * fx + fy * fy;
                if r <= 1.0 && (r >= 0.45 || yy == h / 3 || yy == 2 * h / 3) { c.fill(x + xx, y + yy, 1, 1, ink); }
            }
        }
        return;
    }
    let mut y = bottom;
    let bar_w = 4 * d;
    for _ in 0..value / 5 {
        y -= d;
        c.fill(cx - bar_w / 2, y + d / 4, bar_w, d - d / 2, ink);
        y -= gap;
    }
    let dots = (value % 5) as i32;
    if dots > 0 {
        y -= d;
        let span = dots * d + (dots - 1) * gap;
        let left = cx - span / 2;
        for i in 0..dots { dot(c, left + i * (d + gap), y, d, ink); }
    }
}

/// A round dot `d` pixels across.
fn dot(c: &mut Canvas, x: i32, y: i32, d: i32, ink: u32) {
    let r = d as f32 / 2.0;
    for yy in 0..d {
        for xx in 0..d {
            let (fx, fy) = (xx as f32 + 0.5 - r, yy as f32 + 0.5 - r);
            let cover = (r + 0.5 - libm::sqrtf(fx * fx + fy * fy)).clamp(0.0, 1.0);
            if cover > 0.0 {
                let (px, py) = (x + xx, y + yy);
                if px < 0 || py < 0 || px >= c.w as i32 || py >= c.h as i32 { continue; }
                let p = &mut c.px[py as usize * c.w + px as usize];
                *p = blend(*p, ink, (cover * 255.0) as u32);
            }
        }
    }
}

/// One kin in a `side` x `side` box at (`x`, `y`): with `tone`, its tone in
/// Maya numerals above the sign (the box then holds both).
pub fn kin_cell(c: &mut Canvas, g: &mut Glyphs, k: Kin, x: i32, y: i32, side: i32, tone: bool, ink: u32, alpha: u32) {
    if !tone { g.kin(c, k, x, y, side, alpha); return; }
    let d = (side / 14).max(2);
    // Room for the tallest tone (13: two bars and three dots), so every sign is one size.
    let strip = numeral_h(13, d) + d / 2 + 1;
    let s = (side - strip).max(4);
    let gx = x + (side - s) / 2;
    numeral(c, k.tone(), x + side / 2, y + strip - d / 2, d, ink);
    g.kin(c, k, gx, y + strip, s, alpha);
}

/// "White Electric Wizard".
pub fn kin_name(k: Kin) -> alloc::string::String {
    let (colour, animal) = k.seal_parts();
    alloc::format!("{colour} {} {animal}", k.tone_name())
}

/// The traditional Tzolk'in day sign (0 = Imix) as a glyph seal (1 = Imix).
pub fn tzolkin_seal(name: u8) -> u8 { name % 20 + 1 }
