// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! How a Wink code is drawn in the Leeloo Multipass look, so it looks the same in setup,
//! Tatami, the lock screen and on the Passport website ([`svg`]).
//!
//! The code itself stays classic: square modules, dark ink on a light panel, the standard
//! 4-module quiet zone. Legibility comes first (Andreas, 2026-11-29); the Leeloo look is
//! the frame around it, in the Passport's colours ([`INK`], [`PAPER`], [`GOLD`], [`NAVY`]).
//! Square modules also echo square Kufic, which the frame's border pattern ([`kufic_band`])
//! picks up. A logo hole is optional and off unless asked for ([`hole`]).

use alloc::string::String;
use core::fmt::Write;

use crate::qr::{Ecc, QrCode};

/// The light margin around the code, in modules (the standard asks for 4).
pub const QUIET: usize = 4;
/// Module ink and the panel under it: near-black blue on ivory (contrast about 17:1).
pub const INK: u32 = 0x0F1726;
pub const PAPER: u32 = 0xFBF7EA;
/// The frame: Passport gold on Passport navy.
pub const GOLD: u32 = 0xC9A86A;
pub const NAVY: u32 = 0x111C2E;

/// The logo hole, when one is wanted: modules `start..end` on both axes, or None when the
/// code is too small or its error correction too weak. At most about 7% of the modules, so
/// even at Quartile (which rebuilds 25% of the codewords) most of the margin is kept.
pub fn hole(code: &QrCode) -> Option<(usize, usize)> {
    if code.ecc < Ecc::Quartile || code.version < 2 { return None }
    let mut side = code.size * 26 / 100;
    if side % 2 == 0 { side -= 1 }
    while side * side * 100 > code.size * code.size * 7 { side -= 2 }
    let start = (code.size - side) / 2;
    Some((start, start + side))
}

fn in_hole(hole: Option<(usize, usize)>, x: usize, y: usize) -> bool {
    hole.is_some_and(|(a, b)| x >= a && x < b && y >= a && y < b)
}

/// One pixel of the panel (quiet zone included): how much ink (0..=255), and whether it is
/// in the logo hole (the caller draws the logo there).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pixel { pub ink: u8, pub hole: bool }

/// The panel drawn `px` pixels square: `put(x, y, pixel)` row by row. Module edges are
/// exact (coverage from overlap), so any size stays crisp; `logo` clears the hole.
pub fn paint(code: &QrCode, px: usize, logo: bool, mut put: impl FnMut(usize, usize, Pixel)) {
    let hole = if logo { hole(code) } else { None };
    let total = code.size + 2 * QUIET;
    // Pixel p spans [p, p+1) * total/px modules; work in units of 1/px module.
    for y in 0..px {
        for x in 0..px {
            let (x0, x1, y0, y1) = (x * total, (x + 1) * total, y * total, (y + 1) * total);
            let mut covered = 0usize;
            let mut hole_hit = false;
            for my in y0 / px..=(y1 - 1) / px {
                for mx in x0 / px..=(x1 - 1) / px {
                    let (cx, cy) = (mx.wrapping_sub(QUIET), my.wrapping_sub(QUIET));
                    if in_hole(hole, cx, cy) { hole_hit = true; continue }
                    if !code.get(cx, cy) { continue }
                    let w = (x1.min((mx + 1) * px)).saturating_sub(x0.max(mx * px));
                    let h = (y1.min((my + 1) * px)).saturating_sub(y0.max(my * px));
                    covered += w * h;
                }
            }
            put(x, y, Pixel { ink: (covered * 255 / (total * total)) as u8, hole: hole_hit });
        }
    }
}

/// The panel as SVG: `viewBox` in modules, quiet zone included, ivory under dark square
/// modules (one path, rows merged into runs). `logo` is markup for the hole, in a `0 0 1 1`
/// box scaled to it; empty means no hole.
pub fn svg(code: &QrCode, logo: &str) -> String {
    let n = code.size + 2 * QUIET;
    let hole = if logo.is_empty() { None } else { hole(code) };
    let mut s = String::new();
    let _ = write!(s, "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {n} {n}' shape-rendering='crispEdges' role='img' aria-label='Sign-in code'><rect width='{n}' height='{n}' fill='#{PAPER:06x}'/><path fill='#{INK:06x}' d='");
    for y in 0..code.size {
        let mut x = 0;
        while x < code.size {
            if !code.get(x, y) || in_hole(hole, x, y) { x += 1; continue }
            let start = x;
            while x < code.size && code.get(x, y) && !in_hole(hole, x, y) { x += 1 }
            let _ = write!(s, "M{} {}h{}v1h-{}z", start + QUIET, y + QUIET, x - start, x - start);
        }
    }
    s.push_str("'/>");
    if let Some((a, b)) = hole {
        let side = (b - a) as f32 - 1.0;
        let at = a as f32 + QUIET as f32 + 0.5;
        let _ = write!(s, "<g transform='translate({at} {at}) scale({side})'>{logo}</g>");
    }
    s.push_str("</svg>");
    s
}

/// The frame's border ornament: a square-Kufic-style meander, `cells` cells long, as
/// (column, row) cells to fill in a band 3 cells high. Its repeat is 4 cells: a stepped
/// hook that reads as an interlace when tiled, like the bands round square Kufic panels.
pub fn kufic_band(cells: usize) -> impl Iterator<Item = (usize, usize)> {
    // One 4x3 tile: top rail, a riser, a bottom hook.
    const TILE: [(usize, usize); 7] = [(0, 0), (1, 0), (2, 0), (2, 1), (2, 2), (3, 2), (0, 2)];
    (0..cells.div_ceil(4)).flat_map(move |t| TILE.iter().map(move |&(x, y)| (t * 4 + x, y))).filter(move |&(x, _)| x < cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qr;

    fn code() -> QrCode {
        let offer = crate::hybrid::QrOffer::new(&[7; 32], [9; 16], 1_795_900_000, crate::hybrid::Request::GetAssertion).unwrap();
        qr::fido_code(&offer.url()).unwrap()
    }

    #[test]
    fn the_hole_stays_well_inside_what_error_correction_rebuilds() {
        let c = code();
        let (a, b) = hole(&c).unwrap();
        let side = b - a;
        assert!(side % 2 == 1 && side >= 9, "side {side} of {}", c.size);
        assert!(side * side * 100 <= c.size * c.size * 7);
        assert_eq!(a + b, c.size, "centred");
        assert_eq!(hole(&QrCode::encode_text("hello", Ecc::Low).unwrap()), None);
    }

    #[test]
    fn painted_modules_match_the_code_exactly() {
        let c = code();
        let px = (c.size + 2 * QUIET) * 6;
        let mut img = alloc::vec![Pixel::default(); px * px];
        paint(&c, px, false, |x, y, p| img[y * px + x] = p);
        for y in 0..c.size {
            for x in 0..c.size {
                let p = img[((y + QUIET) * 6 + 3) * px + (x + QUIET) * 6 + 3];
                assert_eq!(p.ink, if c.get(x, y) { 255 } else { 0 }, "module {x},{y}");
                assert!(!p.hole);
            }
        }
        assert_eq!(img[0], Pixel::default());
        // With a logo, the middle is the hole and carries no ink.
        paint(&c, px, true, |x, y, p| img[y * px + x] = p);
        let mid = img[(px / 2) * px + px / 2];
        assert!(mid.hole && mid.ink == 0);
    }

    #[test]
    fn odd_sizes_still_cover_exactly() {
        let c = code();
        let px = 301; // not a multiple of the module count
        let mut sum = 0u64;
        paint(&c, px, false, |_, _, p| sum += p.ink as u64);
        let dark = (0..c.size).flat_map(|y| (0..c.size).map(move |x| (x, y))).filter(|&(x, y)| c.get(x, y)).count() as f64;
        let total = (c.size + 2 * QUIET) as f64;
        let expected = dark / (total * total) * (px * px) as f64 * 255.0;
        assert!((sum as f64 - expected).abs() / expected < 0.01, "{sum} vs {expected}");
    }

    #[test]
    fn svg_draws_every_dark_module_once() {
        let c = code();
        let s = svg(&c, "");
        let mut ran = 0usize;
        for part in s.split('M').skip(1) {
            let h = part.split('h').nth(1).unwrap().split('v').next().unwrap();
            ran += h.parse::<usize>().unwrap();
        }
        let dark = (0..c.size).flat_map(|y| (0..c.size).map(move |x| (x, y))).filter(|&(x, y)| c.get(x, y)).count();
        assert_eq!(ran, dark);
        assert!(svg(&c, "<circle/>").contains("scale("));
    }

    #[test]
    fn kufic_band_tiles_inside_its_length() {
        let cells: alloc::vec::Vec<_> = kufic_band(10).collect();
        assert!(cells.iter().all(|&(x, y)| x < 10 && y < 3));
        assert_eq!(cells.iter().filter(|c| c.0 < 4).count(), 7);
    }
}
