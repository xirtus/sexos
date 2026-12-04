// SPDX-License-Identifier: GPL-3.0-only
//! Cover art drawn by Sexport itself, so the library looks like a shelf of boxes
//! without fetching anyone's artwork: a portrait capsule for the grid and a wide
//! banner for the game's page, each in the game's own colours, with its title, its
//! system and a soft glow. A person can put their own picture on a game instead
//! (Game ▸ Choose Cover Picture…), kept in Sexport's covers folder.
use alloc::vec;
use alloc::vec::Vec;

use weft::paint::Painter;
use weft::text::{Face, Fonts};
use weft::{Color, Rect};

/// The grid capsule (2:3), in pixels.
pub const CAPSULE: (usize, usize) = (240, 360);
/// The page banner, in pixels.
pub const BANNER: (usize, usize) = (1200, 340);

#[derive(Clone, Copy, Debug)]
pub struct Art<'a> { pub title: &'a str, pub system: &'a str, pub colours: (u32, u32, u32), pub seed: u32 }

fn mix(a: u32, b: u32, t: f32) -> u32 { Color::hex(a).mix(Color::hex(b), t.clamp(0.0, 1.0)).0 & 0xFF_FFFF }

/// A number from the title, so two games with the same colours still differ.
pub fn seed_of(text: &str) -> u32 { text.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) }

fn paint(fonts: &mut Fonts, w: usize, h: usize, art: &Art, wide: bool) -> Vec<u32> {
    let (top, bottom, glow) = art.colours;
    let mut px = vec![0u32; w * h];
    // The ground: top to bottom, a little lighter toward the glow's side.
    for y in 0..h {
        let t = y as f32 / h as f32;
        for x in 0..w {
            let s = x as f32 / w as f32;
            let base = mix(top, bottom, t * 0.85 + s * 0.15);
            px[y * w + x] = 0xFF00_0000 | base;
        }
    }
    let mut p = Painter::new(&mut px, w, h, 1.0);
    let (fw, fh) = (w as f32, h as f32);
    // A soft glow and two rings, placed by the seed.
    let gx = fw * (0.55 + (art.seed % 30) as f32 / 100.0);
    let gy = fh * (if wide { 0.35 } else { 0.28 }) + (art.seed >> 8 & 31) as f32;
    for (i, r) in [0.95f32, 0.7, 0.5, 0.32].iter().enumerate() {
        p.fill_circle(gx, gy, fh.min(fw) * r * 0.55, Color::hex(glow).with_alpha(14 + i as u8 * 10));
    }
    p.stroke_round(Rect::new(gx - fh * 0.42, gy - fh * 0.42, fh * 0.84, fh * 0.84), fh * 0.42, 2.0, Color::hex(glow).with_alpha(60));
    p.stroke_round(Rect::new(gx - fh * 0.3, gy - fh * 0.3, fh * 0.6, fh * 0.6), fh * 0.3, 1.5, Color::hex(glow).with_alpha(90));
    // Light streaks across.
    for k in 0..3 {
        let o = (art.seed >> (k * 5) & 63) as f32 * fw / 64.0;
        p.line(o - fh * 0.3, fh, o + fh * 0.5, 0.0, 10.0 + k as f32 * 6.0, Color::hex(0xFFFFFF).with_alpha(9));
    }
    // A shade at the bottom so the title reads.
    for y in (h * 11 / 20)..h {
        let a = ((y - h * 11 / 20) as f32 / (h * 9 / 20) as f32 * 170.0) as u8;
        p.fill_rect(Rect::new(0.0, y as f32, fw, 1.0), Color::hex(0x000000).with_alpha(a));
    }
    // The title, wrapped, bold, bottom-left.
    let size = if wide { 44.0 } else { 26.0 };
    let margin = if wide { 40.0 } else { 18.0 };
    let face = Face::Sans.bold();
    let lines = fonts.wrap(face, size, art.title, fw - margin * 2.0);
    let lh = size * 1.12;
    let n = lines.len().min(4);
    let mut base = fh - margin - (if wide { 34.0 } else { 30.0 }) - lh * (n as f32 - 1.0);
    for (s, e) in lines.iter().take(4) {
        let line = art.title[*s..*e].trim();
        p.text(fonts, face, size, margin + 1.5, base + 1.5, line, Color::hex(0x000000).with_alpha(140));
        p.text(fonts, face, size, margin, base, line, Color::hex(0xFFFFFF));
        base += lh;
    }
    // The system, small, in the glow colour, in a pill.
    let sys_size = if wide { 16.0 } else { 12.0 };
    let tw = fonts.measure(Face::Sans.bold(), sys_size, art.system);
    let pill = Rect::new(margin, fh - margin - sys_size - 6.0, tw + 16.0, sys_size + 10.0);
    p.fill_round(pill, pill.h / 2.0, Color::hex(glow).with_alpha(52));
    p.text(fonts, Face::Sans.bold(), sys_size, margin + 8.0, fh - margin - 3.0, art.system, Color::hex(mix(glow, 0xFFFFFF, 0.55)));
    drop(p);
    px
}

pub fn capsule(fonts: &mut Fonts, art: &Art) -> Vec<u32> { paint(fonts, CAPSULE.0, CAPSULE.1, art, false) }
pub fn banner(fonts: &mut Fonts, art: &Art) -> Vec<u32> { paint(fonts, BANNER.0, BANNER.1, art, true) }

/// A person's own picture, cropped to fill `w` by `h` (centre kept) and scaled.
pub fn fill(img_w: usize, img_h: usize, img: &[u32], w: usize, h: usize) -> Vec<u32> {
    let mut out = vec![0xFF00_0000u32; w * h];
    if img_w == 0 || img_h == 0 || img.len() < img_w * img_h { return out; }
    let scale = (w as f32 / img_w as f32).max(h as f32 / img_h as f32);
    let (cw, ch) = (w as f32 / scale, h as f32 / scale);
    let (ox, oy) = ((img_w as f32 - cw) / 2.0, (img_h as f32 - ch) / 2.0);
    for y in 0..h {
        let sy = ((oy + (y as f32 + 0.5) / scale) as usize).min(img_h - 1);
        for x in 0..w {
            let sx = ((ox + (x as f32 + 0.5) / scale) as usize).min(img_w - 1);
            out[y * w + x] = 0xFF00_0000 | (img[sy * img_w + sx] & 0xFF_FFFF);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draws_capsules_and_banners_in_the_games_colours() {
        let mut fonts = Fonts::new();
        let art = Art { title: "Zelda 64: Recompiled", system: "Nintendo 64", colours: (0x2B1145, 0x0E0716, 0xF2B035), seed: seed_of("zelda") };
        let c = capsule(&mut fonts, &art);
        assert_eq!(c.len(), CAPSULE.0 * CAPSULE.1);
        // The top-left corner is the game's top colour; white title text is somewhere below.
        assert_eq!(c[0] & 0xFF_FFFF, 0x2B1145);
        assert!(c[CAPSULE.0 * CAPSULE.1 * 2 / 3..].iter().any(|p| p & 0xFF_FFFF == 0xFF_FFFF));
        assert_eq!(banner(&mut fonts, &art).len(), BANNER.0 * BANNER.1);
    }
    #[test]
    fn crops_a_picture_to_fill() {
        let img = [1u32, 2, 3, 4];
        let out = fill(4, 1, &img, 2, 2);
        assert_eq!(out.iter().map(|p| p & 0xFF).collect::<Vec<_>>(), [2, 3, 2, 3]);
    }
}
