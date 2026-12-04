// SPDX-License-Identifier: GPL-3.0-only
//! SharedFontPool-backed pixel [`Canvas`] and cached anti-aliased text [`Pen`]
//! for Splicy, avoiding any statically embedded TrueType font blobs.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use sex_font::{Font, FontPoolClient, Weight};

/// A rectangle of pixels, rows `stride` apart.
pub struct Canvas<'a> {
    pub px: &'a mut [u32],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], width: usize, height: usize) -> Self {
        let height = height.min(px.len() / width.max(1));
        Canvas {
            px,
            stride: width,
            width,
            height,
        }
    }

    /// Fills the part of (`x`, `y`, `w`, `h`) inside the canvas.
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
        let x1 = (x.saturating_add(w).max(0) as usize).min(self.width);
        let y1 = (y.saturating_add(h).max(0) as usize).min(self.height);
        if x0 >= x1 {
            return;
        }
        for row in y0..y1 {
            self.px[row * self.stride + x0..row * self.stride + x1].fill(color);
        }
    }

    /// A one-pixel outline.
    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        self.fill(x, y, w, 1, color);
        self.fill(x, y + h - 1, w, 1, color);
        self.fill(x, y, 1, h, color);
        self.fill(x + w - 1, y, 1, h, color);
    }

    /// Mixes `color` over the part of (`x`, `y`, `w`, `h`) inside the canvas by `alpha` (0–255).
    pub fn tint(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, alpha: u32) {
        let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
        let x1 = (x.saturating_add(w).max(0) as usize).min(self.width);
        let y1 = (y.saturating_add(h).max(0) as usize).min(self.height);
        for row in y0..y1 {
            for p in &mut self.px[row * self.stride + x0.min(x1)..row * self.stride + x1] {
                *p = mix(*p, color, alpha);
            }
        }
    }

    /// Mixes `color` over the pixel at (`x`, `y`) by `alpha` (0–255).
    fn blend(&mut self, x: i32, y: i32, color: u32, alpha: u32) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let d = &mut self.px[y as usize * self.stride + x as usize];
        *d = mix(*d, color, alpha);
    }
}

/// `over` on `under` by `alpha` out of 255, per channel.
pub fn mix(under: u32, over: u32, alpha: u32) -> u32 {
    let alpha = alpha.min(255);
    let ch = |s: u32| {
        let (u, o) = ((under >> s) & 0xff, (over >> s) & 0xff);
        ((o * alpha + u * (255 - alpha) + 127) / 255) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// One glyph's coverage, drawn once at a whole-pixel origin.
struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    advance: i32,
    cover: Vec<u8>,
}

/// Where text goes: which font (resolved zero-copy from `SharedFontPool`),
/// at which pixel size, with drawn glyphs kept.
pub struct Pen {
    font: Option<Font<'static>>,
    /// Pixel size of the em.
    pub size: u32,
    ascent: i32,
    glyphs: BTreeMap<char, Glyph>,
    acc: Vec<i32>,
}

impl Pen {
    /// Geist Sans at `size` pixels per em (unmapped pool until bound).
    pub fn sans(size: u32) -> Self {
        Self::sans_with_pool(size, &FontPoolClient::unmapped())
    }

    /// Geist Mono at `size` pixels per em (unmapped pool until bound).
    pub fn mono(size: u32) -> Self {
        Self::mono_with_pool(size, &FontPoolClient::unmapped())
    }

    /// Geist Sans resolved zero-copy from `pool` at `size` pixels per em.
    pub fn sans_with_pool(size: u32, pool: &FontPoolClient<'static>) -> Self {
        let font = pool
            .resolve_best_pool_only("Geist Sans", Weight::Regular, false)
            .and_then(|f| f.as_font());
        Self::from_font(font, size)
    }

    /// Geist Mono resolved zero-copy from `pool` at `size` pixels per em.
    pub fn mono_with_pool(size: u32, pool: &FontPoolClient<'static>) -> Self {
        let font = pool
            .resolve_best_pool_only("Geist Mono", Weight::Regular, false)
            .and_then(|f| f.as_font());
        Self::from_font(font, size)
    }

    /// Constructs a `Pen` from an optional parsed [`Font`].
    pub fn from_font(font: Option<Font<'static>>, size: u32) -> Self {
        let ascent = match &font {
            Some(f) => (f.ascender(size * 64) + 255) / 256,
            None => (size as i32 * 4 + 4) / 5,
        };
        Pen {
            font,
            size,
            ascent,
            glyphs: BTreeMap::new(),
            acc: Vec::new(),
        }
    }

    /// The height of a line of text, in pixels.
    pub fn line_height(&self) -> i32 {
        (self.size as i32 * 5 + 3) / 4 + 1
    }

    fn glyph(&mut self, c: char) -> &Glyph {
        if !self.glyphs.contains_key(&c) {
            let g = if let Some(ref font) = self.font {
                let size = self.size * 64;
                let id = font.glyph(c as u32).or_else(|| font.glyph('?' as u32));
                let advance = id.map_or(0, |gid| font.advance(gid, size));
                let s = self.size as usize;
                let (w, h) = (s * 2 + 4, s * 2);
                let (left, top) = (-2, -(self.ascent + 2));
                let mut cover = vec![0u8; w * h];
                if let Some(gid) = id.filter(|_| !c.is_whitespace()) {
                    self.acc.resize(sex_font::raster::scratch_len(w, h), 0);
                    font.draw(gid, size, -left * 256, -top * 256, w, h, &mut self.acc, &mut cover);
                }
                Glyph {
                    left,
                    top,
                    w,
                    h,
                    advance,
                    cover,
                }
            } else {
                // Deterministic metric fallback when SharedFontPool is unmapped (e.g. host tests).
                let advance = ((self.size as i32 * 6 + 5) / 10).max(1) * 256;
                Glyph {
                    left: 0,
                    top: 0,
                    w: 0,
                    h: 0,
                    advance,
                    cover: Vec::new(),
                }
            };
            self.glyphs.insert(c, g);
        }
        &self.glyphs[&c]
    }

    /// How wide `text` is, in pixels.
    pub fn measure(&mut self, text: &str) -> i32 {
        let w = text
            .chars()
            .map(|c| i64::from(self.glyph(c).advance))
            .sum::<i64>()
            / 256;
        w.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }

    /// Draws `text` with its top-left at (`x`, `y`), clipped to `clip` (x, width) when
    /// given. Returns the pen's end x.
    pub fn text(
        &mut self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        text: &str,
        color: u32,
        clip: Option<(i32, i32)>,
    ) -> i32 {
        let (cx0, cx1) = clip.map_or((i32::MIN, i32::MAX), |(cx, cw)| (cx, cx.saturating_add(cw)));
        let baseline = y.saturating_add(self.ascent);
        let mut pen = i64::from(x) * 256;
        let px_of = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        for c in text.chars() {
            let at = px_of(pen / 256);
            let g = self.glyph(c);
            let advance = g.advance;
            if at >= cx1 {
                break;
            }
            for gy in 0..g.h {
                for gx in 0..g.w {
                    let a = g.cover[gy * g.w + gx] as u32;
                    let px = at.saturating_add(g.left).saturating_add(gx as i32);
                    if a != 0 && px >= cx0 && px < cx1 {
                        canvas.blend(px, baseline.saturating_add(g.top).saturating_add(gy as i32), color, a);
                    }
                }
            }
            pen = pen.saturating_add(i64::from(advance));
        }
        px_of(pen / 256)
    }
}
