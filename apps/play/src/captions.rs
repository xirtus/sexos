// SPDX-License-Identifier: GPL-3.0-only
//! Subtitles drawn over the picture: white Geist Sans with a dark outline, centred
//! near the bottom, as large as the picture allows. The text comes from a SubRip or
//! SubStation file beside the video (`film.srt` beside `film.mp4`), parsed by
//! `sex_media::subtitles`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_app::{files, Window};
use sex_font::raster::{scratch_len, FX};
use sex_font::Font;
use sex_media::subtitles::Track;

/// The largest subtitle file read.
const MAX_BYTES: u64 = 4 << 20;

/// The subtitle file beside `video`, trying .srt, .ass and .ssa in place of its
/// extension; or `given` when the person named one.
pub fn load(window: &mut Window, video: &[u8], given: Option<&[u8]>) -> Option<(Vec<u8>, Track)> {
    let stem = match video.iter().rposition(|b| *b == b'.') { Some(i) => &video[..i], None => video };
    let mut tries: Vec<Vec<u8>> = Vec::new();
    if let Some(g) = given { tries.push(g.to_vec()); }
    for ext in [&b".srt"[..], b".ass", b".ssa"] { let mut p = stem.to_vec(); p.extend_from_slice(ext); tries.push(p); }
    for path in tries {
        let len = match files::size(window, &path) {
            Ok(len) => len,
            Err(e) => {
                sex_pdx::serial_record!("[play.subtitles.try] file={} err={:?}", core::str::from_utf8(&path).unwrap_or("?"), e);
                continue;
            }
        };
        sex_pdx::serial_record!("[play.subtitles.try] file={} bytes={}", core::str::from_utf8(&path).unwrap_or("?"), len);
        if len == 0 || len > MAX_BYTES { continue; }
        let mut bytes = vec![0u8; len as usize];
        let mut at = 0usize;
        while at < bytes.len() {
            match files::read_at(window, &path, at as u64, &mut bytes[at..]) { Ok(n) if n > 0 => at += n, _ => break }
        }
        bytes.truncate(at);
        let track = Track::parse(&bytes);
        if !track.cues.is_empty() { return Some((path, track)); }
    }
    None
}

#[path = "transport.rs"]
mod transport;
pub use transport::Control;
use transport::{Layout, Rect};

pub struct TrackMenu<'a> {
    pub title: &'a str,
    pub labels: &'a [String],
    pub selected: Option<usize>,
    pub focus: usize,
}
pub struct Transport<'a> {
    pub time: &'a str,
    pub progress: u32,
    pub paused: bool,
    pub seekable: bool,
    pub volume: u32,
    pub muted: bool,
    pub captions_available: bool,
    pub captions_on: bool,
    pub audio_tracks: usize,
    pub fullscreen: bool,
    pub hover: Option<Control>,
    pub menu: Option<&'a TrackMenu<'a>>,
}

struct Label {
    text: String,
    size: usize,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

pub struct Painter {
    font: Font<'static>,
    acc: Vec<i32>,
    glyph: Vec<u8>,
    line: Vec<u8>,
    line_w: usize,
    labels: Vec<Label>,
    /// The text drawn last, to skip work when it did not change (and for logs).
    pub shown: String,
}

impl Painter {
    pub fn new() -> Option<Painter> {
        Some(Painter {
            font: Font::new(sex_font::GEIST_SANS)?,
            acc: Vec::new(),
            glyph: Vec::new(),
            line: Vec::new(),
            line_w: 0,
            labels: Vec::new(),
            shown: String::new(),
        })
    }

    /// Draws `text` (lines split by '\n') over `px`, a `w` x `h` picture, with its
    /// last line ending `reserve` pixels above the bottom (room for the controls band).
    pub fn draw(&mut self, px: &mut [u32], w: usize, h: usize, text: &str, reserve: usize) {
        if text.is_empty() || w < 32 || h < 32 { return; }
        // Text height about 1/16 of the picture, at least 12 px.
        let px_size = (h / 16).max(12);
        let line_h = self.line_height(px_size);
        let lines: Vec<&str> = text.split('\n').collect();
        let bottom = (h - h / 20).min(h.saturating_sub(reserve + 2)).max(line_h);
        let top = bottom.saturating_sub(lines.len() * line_h);
        for (k, l) in lines.iter().enumerate() {
            self.render(l, px_size);
            let lw = self.line_w;
            composite(px, w, h, &self.line, lw, line_h, (w.saturating_sub(lw)) / 2, top + k * line_h, true);
        }
    }

    /// A full-width transport over the picture. Its layout also defines pointer targets.
    pub fn controls(&mut self, px: &mut [u32], w: usize, h: usize, state: &Transport<'_>) {
        if w < 32 || h < 32 || px.len() < w.saturating_mul(h) {
            return;
        }
        let l = Layout::new(w, h);
        let mut c = Canvas {
            px,
            w: w as i32,
            h: h as i32,
        };
        let band = (h as i32 - l.top).max(1);
        for y in l.top..h as i32 {
            let t = (y - l.top) as u32 * 255 / band as u32;
            let opacity = 246 * t * (510 - t) / (255 * 255);
            for p in &mut c.px[y as usize * w..(y as usize + 1) * w] {
                *p = blend(*p, 0x0009_0b10, opacity);
            }
        }
        let hovered = |control| state.hover == Some(control);
        let seeking = matches!(state.hover, Some(Control::Seek(_)));
        c.slider(l.seek, state.progress, 1000, state.seekable, seeking, true);
        c.button(l.play, hovered(Control::Toggle), true);
        let ink = 0x00f1_f5f9;
        let dim = 0x0082_93a8;
        let accent = 0x0038_bdf8;
        let (x, y) = (l.play.cx(), l.play.cy());
        if state.paused {
            for dy in -7i32..=7 {
                c.rect(Rect::new(x - 4, y + dy, 12 - dy.abs() * 3 / 2, 1), ink, 255);
            }
        } else {
            c.round(Rect::new(x - 5, y - 6, 4, 13), 1, ink, 255);
            c.round(Rect::new(x + 2, y - 6, 4, 13), 1, ink, 255);
        }
        c.button(l.mute, hovered(Control::Mute), false);
        let (x, y) = (l.mute.cx(), l.mute.cy());
        c.round(Rect::new(x - 8, y - 3, 5, 7), 1, ink, 255);
        for dx in 0..5 {
            c.rect(Rect::new(x - 5 + dx, y - 3 - dx, 1, 7 + 2 * dx), ink, 255);
        }
        if state.muted || state.volume == 0 {
            c.stroke(x + 3, y - 3, x + 9, y + 3, ink);
            c.stroke(x + 3, y + 3, x + 9, y - 3, ink);
        } else {
            c.stroke(x + 2, y - 3, x + 4, y, ink);
            c.stroke(x + 4, y, x + 2, y + 3, ink);
            if state.volume > 45 {
                c.stroke(x + 5, y - 6, x + 8, y - 2, ink);
                c.stroke(x + 8, y - 2, x + 8, y + 2, ink);
                c.stroke(x + 8, y + 2, x + 5, y + 6, ink);
            }
        }
        if l.volume.w > 0 {
            c.slider(
                l.volume,
                if state.muted { 0 } else { state.volume },
                100,
                true,
                matches!(state.hover, Some(Control::Volume(_))),
                false,
            );
        }
        let type_size = if w < 420 { 12 } else { 14 };
        // Keep the elapsed clock intact before dropping the duration on very narrow surfaces.
        let fits_time = |s: &str| {
            self.layout_width(s, (type_size * 64) as u32) / i64::from(FX) + 6 <= i64::from(l.time.w)
        };
        let elapsed = state.time.split(" / ").next().unwrap_or(state.time);
        let clock = if fits_time(state.time) {
            state.time
        } else if fits_time(elapsed) {
            elapsed
        } else {
            ""
        };
        if !clock.is_empty() {
            self.label(&mut c, l.time, clock, type_size, ink, false);
        }
        c.button(
            l.cc,
            hovered(Control::Captions) && state.captions_available,
            false,
        );
        let cc = Rect::new(l.cc.cx() - 12, l.cc.cy() - 8, 24, 16);
        let cc_ink = if state.captions_on {
            accent
        } else if state.captions_available {
            ink
        } else {
            dim
        };
        c.round(cc, 4, cc_ink, 250);
        c.round(Rect::new(cc.x + 1, cc.y + 1, 22, 14), 3, 0x0014_1b29, 255);
        self.label(&mut c, cc, "CC", 10, cc_ink, true);
        if state.captions_on {
            c.round(
                Rect::new(cc.cx() - 5, cc.y + cc.h + 3, 10, 2),
                1,
                accent,
                255,
            );
        }
        c.button(
            l.audio,
            hovered(Control::Audio) && state.audio_tracks > 0,
            false,
        );
        for (i, height) in [7, 13, 18, 10, 5].into_iter().enumerate() {
            c.round(
                Rect::new(
                    l.audio.cx() - 9 + i as i32 * 4,
                    l.audio.cy() - height / 2,
                    2,
                    height,
                ),
                1,
                if state.audio_tracks > 0 { ink } else { dim },
                255,
            );
        }
        c.button(l.fullscreen, hovered(Control::Fullscreen), false);
        let (x, y) = (l.fullscreen.cx(), l.fullscreen.cy());
        for (dx, dy) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let radius = if state.fullscreen { 4 } else { 9 };
            let arm = if state.fullscreen { 5 } else { -5 };
            let (cx, cy) = (x + dx * radius, y + dy * radius);
            c.stroke(cx, cy, cx + dx * arm, cy, ink);
            c.stroke(cx, cy, cx, cy + dy * arm, ink);
        }
        if let Some(menu) = state.menu {
            let (panel, first, n) = l.menu_rows(menu.labels.len(), menu.focus);
            c.round(panel, 9, 0x0033_455a, 254);
            c.round(
                Rect::new(panel.x + 1, panel.y + 1, panel.w - 2, panel.h - 2),
                8,
                0x0014_1b29,
                255,
            );
            self.label(
                &mut c,
                Rect::new(panel.x + 10, panel.y + 4, panel.w - 20, l.menu_row),
                menu.title,
                12,
                0x00a5_b5c8,
                false,
            );
            for (row, label) in menu.labels.iter().skip(first).take(n).enumerate() {
                let index = first + row;
                let r = Rect::new(
                    panel.x + 4,
                    panel.y + 4 + (row as i32 + 1) * l.menu_row,
                    panel.w - 8,
                    l.menu_row,
                );
                if index == menu.focus {
                    c.round(r, 5, 0x0021_3448, 255);
                }
                if menu.selected == Some(index) {
                    c.stroke(r.x + 7, r.cy(), r.x + 10, r.cy() + 3, accent);
                    c.stroke(r.x + 10, r.cy() + 3, r.x + 16, r.cy() - 4, accent);
                }
                self.label(
                    &mut c,
                    Rect::new(r.x + 22, r.y, r.w - 28, r.h),
                    label,
                    13,
                    ink,
                    false,
                );
            }
        } else if let Some((r, label)) = match state.hover {
            Some(Control::Toggle) => Some((l.play, if state.paused { "Play" } else { "Pause" })),
            Some(Control::Fullscreen) => Some((l.fullscreen, if state.fullscreen { "Exit fullscreen" } else { "Fullscreen" })),
            Some(Control::Mute) => Some((l.mute, if state.muted { "Unmute" } else { "Mute" })),
            Some(Control::Captions) => Some((
                l.cc,
                if state.captions_available {
                    "Subtitles"
                } else {
                    "No subtitles"
                },
            )),
            Some(Control::Audio) => Some((
                l.audio,
                if state.audio_tracks > 0 {
                    "Audio tracks"
                } else {
                    "No audio tracks"
                },
            )),
            _ => None,
        } {
            let width = (label.len() as i32 * 7 + 16).min(w as i32);
            let bubble = Rect::new(
                (r.cx() - width / 2).clamp(0, w as i32 - width),
                l.seek.y - 24,
                width,
                22,
            );
            c.round(bubble, 5, 0x0014_1b29, 248);
            self.label(&mut c, bubble, label, 11, ink, true);
        }
    }

    fn label(
        &mut self,
        c: &mut Canvas<'_>,
        rect: Rect,
        text: &str,
        size: usize,
        color: u32,
        center: bool,
    ) {
        if rect.w <= 0 || rect.h <= 0 {
            return;
        }
        let index = if let Some(i) = self
            .labels
            .iter()
            .position(|l| l.text == text && l.size == size)
        {
            i
        } else {
            if self.labels.len() >= 40 {
                self.labels.remove(0);
            }
            self.render(text, size);
            self.labels.push(Label {
                text: String::from(text),
                size,
                width: self.line_w,
                height: self.line_height(size),
                pixels: self.line.clone(),
            });
            self.labels.len() - 1
        };
        let l = &self.labels[index];
        let dx = if center {
            ((rect.w - l.width as i32) / 2).max(0)
        } else {
            0
        };
        let dy = (rect.h - l.height as i32) / 2;
        for y in 0..l.height {
            for x in 0..l.width.min((rect.w - dx) as usize) {
                let coverage = l.pixels[y * l.width + x];
                if coverage != 0 {
                    c.pixel(
                        rect.x + dx + x as i32,
                        rect.y + dy + y as i32,
                        color,
                        u32::from(coverage),
                    );
                }
            }
        }
    }

    /// A card in the lower right of the picture, above the controls band: `text`
    /// (lines split by '\n') on Weft's surface colour with rounded corners and an
    /// accent bar down its left side.
    pub fn card(&mut self, px: &mut [u32], w: usize, h: usize, text: &str) {
        if text.is_empty() || w < 64 || h < 48 { return; }
        let px_size = (h / 26).max(11);
        let line_h = self.line_height(px_size);
        let lines: Vec<&str> = text.split('\n').collect();
        let mut rendered: Vec<(Vec<u8>, usize)> = Vec::new();
        for l in &lines { self.render(l, px_size); rendered.push((core::mem::take(&mut self.line), self.line_w)); }
        let pad = (px_size / 2).max(6);
        let bar = 3usize;
        let box_w = (rendered.iter().map(|r| r.1).max().unwrap_or(0) + 2 * pad + bar).min(w);
        let box_h = (lines.len() * line_h + 2 * pad).min(h);
        let x0 = w.saturating_sub(box_w + w / 30);
        let bottom = h.saturating_sub(h / 7);
        let y0 = bottom.saturating_sub(box_h);
        let radius = style::RADIUS.min(box_h / 2) as i64;
        for y in y0..(y0 + box_h).min(h) {
            for x in x0..(x0 + box_w).min(w) {
                // Outside the rounded corners: leave the picture.
                let (lx, ly) = ((x - x0) as i64, (y - y0) as i64);
                let cx = if lx < radius { radius - lx } else if lx >= box_w as i64 - radius { lx - (box_w as i64 - radius - 1) } else { 0 };
                let cy = if ly < radius { radius - ly } else if ly >= box_h as i64 - radius { ly - (box_h as i64 - radius - 1) } else { 0 };
                if cx > 0 && cy > 0 && cx * cx + cy * cy > radius * radius { continue; }
                let p = &mut px[y * w + x];
                *p = if (x - x0) < bar { style::ACCENT } else { blend(*p, style::SURFACE, 235) };
            }
        }
        for (k, (line, lw)) in rendered.iter().enumerate() {
            composite(px, w, h, line, *lw, line_h, x0 + bar + pad, y0 + pad + k * line_h, false);
        }
    }

    pub fn control_hit(&self, w: usize, h: usize, x: i16, y: i16) -> Option<Control> {
        Layout::new(w, h).hit(x, y)
    }
    pub fn drag_value(&self, w: usize, h: usize, x: i16, control: Control) -> Control {
        Layout::new(w, h).drag(x, control)
    }
    pub fn menu_hit(
        &self,
        w: usize,
        h: usize,
        x: i16,
        y: i16,
        menu: &TrackMenu<'_>,
    ) -> Option<usize> {
        Layout::new(w, h).menu_hit(x, y, menu.labels.len(), menu.focus)
    }
    pub fn controls_band(&self, h: usize) -> usize {
        transport::band(h)
    }

    fn line_height(&self, px_size: usize) -> usize {
        let size = (px_size * 64) as u32;
        ((self.font.ascender(size) - self.font.descender(size)) / FX + 2) as usize
    }

    /// One line of coverage into `self.line` (`self.line_w` wide).
    fn render(&mut self, l: &str, px_size: usize) {
        let size = (px_size * 64) as u32;
        let asc = self.font.ascender(size);
        let line_h = self.line_height(px_size);
        let pad = 2usize;
        let width = self.layout_width(l, size);
        let lw = (width / FX as i64) as usize + 2 * pad + 2;
        self.line_w = lw;
        self.line.clear();
        self.line.resize(lw * line_h, 0);
        let mut pen = (pad as i32) * FX;
        let mut prev = None;
        for ch in l.chars() {
            let Some(g) = self.font.glyph(ch as u32) else { continue };
            if let Some(p) = prev { pen += self.font.kerning(p, g, size); }
            let adv = self.font.advance(g, size);
            let gx = (pen / FX) as i64 - pad as i64;
            let gw = (adv / FX) as usize + 2 * pad + 2;
            self.acc.resize(scratch_len(gw, line_h), 0);
            self.glyph.resize(gw * line_h, 0);
            let sub = pen - (pen / FX) * FX + pad as i32 * FX;
            self.font.draw(g, size, sub, asc + FX, gw, line_h, &mut self.acc, &mut self.glyph);
            for y in 0..line_h {
                for x in 0..gw {
                    let lx = gx + x as i64;
                    if lx < 0 || lx as usize >= lw { continue; }
                    let d = &mut self.line[y * lw + lx as usize];
                    *d = (*d).max(self.glyph[y * gw + x]);
                }
            }
            pen += adv;
            prev = Some(g);
        }
    }

    fn layout_width(&self, l: &str, size: u32) -> i64 {
        let mut prev = None;
        let mut width = 0i64;
        for ch in l.chars() {
            let Some(g) = self.font.glyph(ch as u32) else { continue };
            if let Some(p) = prev { width += self.font.kerning(p, g, size) as i64; }
            width += self.font.advance(g, size) as i64;
            prev = Some(g);
        }
        width
    }
}

struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
}
impl Canvas<'_> {
    fn pixel(&mut self, x: i32, y: i32, color: u32, alpha: u32) {
        if x >= 0 && x < self.w && y >= 0 && y < self.h {
            let i = (y * self.w + x) as usize;
            self.px[i] = blend(self.px[i], color, alpha);
        }
    }
    fn rect(&mut self, r: Rect, color: u32, alpha: u32) {
        self.round(r, 0, color, alpha);
    }
    fn round(&mut self, r: Rect, radius: i32, color: u32, alpha: u32) {
        if r.w == 0 || r.h == 0 {
            return;
        }
        let radius = radius.min(r.w / 2).min(r.h / 2);
        for y in r.y.max(0)..(r.y + r.h).min(self.h) {
            for x in r.x.max(0)..(r.x + r.w).min(self.w) {
                let dx = (r.x + radius - x).max(x - (r.x + r.w - radius - 1)).max(0);
                let dy = (r.y + radius - y).max(y - (r.y + r.h - radius - 1)).max(0);
                let distance = dx * dx + dy * dy;
                if distance <= radius * radius {
                    self.pixel(x, y, color, alpha);
                }
            }
        }
    }
    fn stroke(&mut self, x: i32, y: i32, ex: i32, ey: i32, color: u32) {
        let n = (ex - x).abs().max((ey - y).abs()).max(1);
        for i in 0..=n {
            self.rect(
                Rect::new(x + (ex - x) * i / n, y + (ey - y) * i / n, 2, 2),
                color,
                255,
            );
        }
    }
    fn button(&mut self, r: Rect, hover: bool, primary: bool) {
        let d = (r.h - 4).min(r.w - 2).clamp(0, 34);
        if hover || primary {
            let color = if hover { 0x0027_4255 } else { 0x0015_2835 };
            self.round(
                Rect::new(r.cx() - d / 2, r.cy() - d / 2, d, d),
                d / 2,
                color,
                245,
            );
        }
    }
    fn slider(&mut self, r: Rect, value: u32, max: u32, enabled: bool, hover: bool, seek: bool) {
        if r.w <= 0 {
            return;
        }
        let y = r.cy();
        let thickness = if hover {
            5
        } else if seek {
            4
        } else {
            3
        };
        let x = r.x + ((r.w - 1) as u32 * value.min(max) / max) as i32;
        self.round(
            Rect::new(r.x, y - thickness / 2, r.w, thickness),
            2,
            0x0068_798d,
            220,
        );
        if enabled {
            self.round(
                Rect::new(r.x, y - thickness / 2, x - r.x + 1, thickness),
                2,
                if seek { 0x0038_bdf8 } else { 0x00e0_eaf4 },
                255,
            );
            let d = if hover {
                12
            } else if seek {
                8
            } else {
                7
            };
            self.round(
                Rect::new(x - d / 2, y - d / 2, d, d),
                d / 2,
                0x00f1_f5f9,
                255,
            );
        }
    }
}

/// Weft's dark theme (crates/weft/src/theme.rs): the default accent as dark grounds
/// show it, the surface and the track colour, and the corner radius.
pub mod style {
    pub const ACCENT: u32 = 0x00DB_4A7E;
    pub const SURFACE: u32 = 0x0026_232B;
    pub const RADIUS: usize = 6;
}

/// `p` mixed toward `to` by `a` (0..255), keeping `p`'s top byte.
fn blend(p: u32, to: u32, a: u32) -> u32 {
    let ch = |v: u32, s: u32| (v >> s) & 0xFF;
    let mix = |s: u32| (ch(p, s) * (255 - a) + ch(to, s) * a) / 255;
    (p & 0xFF00_0000) | mix(16) << 16 | mix(8) << 8 | mix(0)
}

/// White text, over a dark outline (the largest coverage within 2 px) when `outline`.
fn composite(px: &mut [u32], w: usize, h: usize, cov: &[u8], lw: usize, lh: usize, x0: usize, y0: usize, outline: bool) {
    for y in 0..lh {
        let py = y0 + y;
        if py >= h { break; }
        for x in 0..lw {
            let pxx = x0 + x;
            if pxx >= w { break; }
            let c = cov[y * lw + x] as u32;
            let mut o = if outline { 0u32 } else { c };
            if outline { for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let (sx, sy) = (x as i32 + dx, y as i32 + dy);
                    if sx < 0 || sy < 0 || sx as usize >= lw || sy as usize >= lh { continue; }
                    o = o.max(cov[sy as usize * lw + sx as usize] as u32);
                }
            } }
            if o == 0 { continue; }
            let p = &mut px[py * w + pxx];
            let blend = |v: u32, to: u32, a: u32| (v * (255 - a) + to * a) / 255;
            let ch = |p: u32, s: u32| (p >> s) & 0xFF;
            // Outline 85% black, then the glyph in white over it.
            let oa = if outline { o * 217 / 255 } else { 0 };
            let mut rgb = [ch(*p, 16), ch(*p, 8), ch(*p, 0)];
            for v in rgb.iter_mut() { *v = blend(blend(*v, 0, oa), 255, c); }
            *p = (*p & 0xFF00_0000) | rgb[0] << 16 | rgb[1] << 8 | rgb[2];
        }
    }
}
