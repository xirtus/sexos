// SPDX-License-Identifier: GPL-3.0-only
//! Qupid: plays video and sound. `run qupid @clip.mp4`; `run qupid --library @/Music`
//! opens the library view (library.rs); `qupid --thumb @IN @OUT SIZE` draws a thumbnail
//! with no window (thumb.rs); `--addons`, `--add-repo URL` and `--install ID` manage Kodi
//! add-ons (kodi.rs). Decoding is sex-media's
//! (FFmpeg inside this program's own confinement): this program reads the file
//! through Files, shows each picture in its window and handles keys. A hostile file
//! can only crash this window.
//!
//! Keys: Space or K pauses and plays; Left/J and Right/L go back and forward 5 s;
//! Home goes to the start. Subtitles come from a SubRip or SubStation file given after
//! the video (`run qupid @film.mp4 @film.srt`), or one beside it when Qupid may read it.
//! S shows or hides subtitles, A plays the next sound track,
//! [ and ] play slower and faster (= back to normal). C lists the chapters, PgUp/PgDn
//! jump between them, Enter takes the "Skip intro" card, 1-9 jump to 10%-90%, M mutes, E opens the sound
//! menu (boost to 300%, equalizer presets, dialogue lift), B toggles a 200% boost.
//! F, a double click on the picture, or the transport's corner button toggles fullscreen;
//! Escape leaves fullscreen. F11 closes. The keyboard's media keys work too, wherever
//! the focus is, while Qupid is the program playing (Shell routes them): play/pause
//! toggles and stop pauses at the start.
#![no_std]
#![no_main]

extern crate alloc;
mod brootlite;
mod captions;
mod encode_proof;
mod kodi;
mod library;
mod thumb;
mod viewport;

use alloc::boxed::Box;
use alloc::vec::Vec;
use sex_app::{files, Event, Window};
use sex_episodes::segments::{from_chapters, skip_at, Chapter, Segment, UpNext, UpNextCard};
use sex_media::audio_dsp::{AudioDspConfig, EqPreset};
use sex_media::{Decoder, Player, Source, Step};
use sex_pdx::pixel_region::{MAX_H, MAX_W};

/// The file, read through Files a piece at a time, so its size is not limited by
/// memory.
struct FileSource {
    window: *mut Window,
    path: Vec<u8>,
    len: u64,
    cache: Vec<u8>,
    cache_at: u64,
}

const CACHE: usize = 256 * 1024;

impl Source for FileSource {
    fn len(&self) -> Option<u64> { Some(self.len) }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> Option<usize> {
        if at >= self.len {
            return Some(0);
        }
        let in_cache = at >= self.cache_at && at < self.cache_at + self.cache.len() as u64;
        if !in_cache {
            let want = (CACHE as u64).min(self.len - at) as usize;
            self.cache.resize(want, 0);
            // The window outlives the player: both live until the program ends.
            let window = unsafe { &mut *self.window };
            match files::read_at(window, &self.path, at, &mut self.cache) {
                Ok(got) if got > 0 => { self.cache.truncate(got); self.cache_at = at; }
                _ => return None,
            }
        }
        let off = (at - self.cache_at) as usize;
        let n = out.len().min(self.cache.len() - off);
        out[..n].copy_from_slice(&self.cache[off..off + n]);
        Some(n)
    }
}

/// An HTTP/HTTPS media stream read with byte-range requests (used for `swingers stream`
/// at `http://127.0.0.1:8990/stream` and direct HTTP video links from BrootLite).
struct HttpSource {
    window: *mut Window,
    url: alloc::string::String,
    len: Option<u64>,
    cache: Vec<u8>,
    cache_at: u64,
}

impl HttpSource {
    fn open(window: &mut Window, url: &str) -> Result<Self, &'static str> {
        let local = url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:");
        let attempts = if local { 60 } else { 4 };
        let mut current = alloc::string::String::from(url);
        let mut use_range_get = false;
        let mut redirects = 0usize;
        let mut attempt = 0usize;
        while attempt < attempts {
            if let Some(Event::Close) = window.poll() {
                sex_pdx::task_finish(0);
            }
            let range_hdr = [("Range", "bytes=0-0")];
            let req = sex_fetch::Request {
                method: if use_range_get { "GET" } else { "HEAD" },
                url: &current,
                headers: if use_range_get { &range_hdr } else { &[] },
                body: &[],
                trusted_origin: false,
                referrer: None,
            };
            let max_bytes = if use_range_get { 16 * 1024 } else { 4096 };
            match sex_app::net::request(window, &req, None, max_bytes) {
                Ok(resp) if resp.head.is_redirect() && redirects < 6 => {
                    if let Some(loc) = resp.head.get("location") {
                        if let Some(next) = sex_fetch::join(&current, loc) {
                            current = next;
                            redirects += 1;
                            continue;
                        }
                    }
                }
                Ok(resp) if !use_range_get && matches!(resp.head.status, 400 | 403 | 405) => {
                    use_range_get = true;
                    continue;
                }
                Ok(resp) if (200..300).contains(&resp.head.status) => {
                    let len = resp
                        .head
                        .get("content-range")
                        .and_then(|cr| cr.rsplit_once('/').and_then(|(_, tot)| tot.trim().parse::<u64>().ok()))
                        .or_else(|| {
                            if resp.head.status == 200 {
                                resp.head.get("content-length").and_then(|v| v.trim().parse::<u64>().ok())
                            } else {
                                None
                            }
                        });
                    return Ok(Self {
                        window,
                        url: current,
                        len,
                        cache: Vec::new(),
                        cache_at: 0,
                    });
                }
                _ => {}
            }
            attempt += 1;
            if attempt < attempts {
                let _ = sex_pdx::sys_wait_self_ticks(50);
            }
        }
        Err("Could not connect to the HTTP video stream.")
    }
}

impl Source for HttpSource {
    fn len(&self) -> Option<u64> { self.len }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> Option<usize> {
        if let Some(total) = self.len {
            if at >= total {
                return Some(0);
            }
        }
        let in_cache = !self.cache.is_empty() && at >= self.cache_at && at < self.cache_at + self.cache.len() as u64;
        if !in_cache {
            let want = match self.len {
                Some(total) => (CACHE as u64).min(total - at),
                None => CACHE as u64,
            };
            if want == 0 {
                return Some(0);
            }
            let end = at + want - 1;
            let range_val = alloc::format!("bytes={at}-{end}");
            let headers = [("Range", range_val.as_str())];
            let local = self.url.starts_with("http://127.0.0.1:") || self.url.starts_with("http://localhost:");
            let max_attempts = if local { 60 } else { 4 };
            let window = unsafe { &mut *self.window };
            let mut filled = false;
            for attempt in 0..max_attempts {
                if let Some(Event::Close) = window.poll() {
                    sex_pdx::task_finish(0);
                }
                let mut redirects = 0usize;
                let mut permanent_err = false;
                loop {
                    let req = sex_fetch::Request {
                        method: "GET",
                        url: &self.url,
                        headers: &headers,
                        body: &[],
                        trusted_origin: false,
                        referrer: None,
                    };
                    match sex_app::net::request(window, &req, None, CACHE + 64 * 1024) {
                        Ok(resp) if resp.head.is_redirect() && redirects < 6 => {
                            if let Some(loc) = resp.head.get("location") {
                                if let Some(next) = sex_fetch::join(&self.url, loc) {
                                    self.url = next;
                                    redirects += 1;
                                    continue;
                                }
                            }
                            permanent_err = true;
                            break;
                        }
                        Ok(resp) if resp.head.status == 206 || resp.head.status == 200 => {
                            if self.len.is_none() {
                                if let Some(cr) = resp.head.get("content-range") {
                                    if let Some((_, tot)) = cr.rsplit_once('/') {
                                        if let Ok(n) = tot.trim().parse::<u64>() {
                                            self.len = Some(n);
                                        }
                                    }
                                } else if resp.head.status == 200 {
                                    if let Some(cl) = resp.head.get("content-length").and_then(|v| v.trim().parse::<u64>().ok()) {
                                        self.len = Some(cl);
                                    }
                                }
                            }
                            if resp.body.is_empty() {
                                return Some(0);
                            }
                            if resp.head.status == 200 && at > 0 {
                                self.cache = resp.body;
                                self.cache_at = 0;
                            } else {
                                self.cache = resp.body;
                                self.cache_at = at;
                            }
                            filled = true;
                            break;
                        }
                        Ok(resp) if resp.head.status == 416 => {
                            return Some(0);
                        }
                        Ok(resp) if (400..500).contains(&resp.head.status) && resp.head.status != 408 && resp.head.status != 429 => {
                            permanent_err = true;
                            break;
                        }
                        _ => break,
                    }
                }
                if filled {
                    break;
                }
                if permanent_err {
                    return None;
                }
                if attempt + 1 < max_attempts {
                    let _ = sex_pdx::sys_wait_self_ticks(100);
                }
            }
            if !filled {
                return None;
            }
        }
        let off = (at - self.cache_at) as usize;
        if off >= self.cache.len() {
            return Some(0);
        }
        let n = out.len().min(self.cache.len() - off);
        out[..n].copy_from_slice(&self.cache[off..off + n]);
        Some(n)
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    sex_pdx::serial_record!("[play.fatal] {}", info);
    sex_pdx::task_finish(1);
}

fn draw_noir_text(
    font: &sex_font::Font<'static>,
    buf: &mut [u32],
    bw: usize,
    bh: usize,
    x: i32,
    y: i32,
    max_w: i32,
    px_h: i32,
    text: &str,
    color: u32,
) {
    use sex_font::raster::{scratch_len, FX};
    let px_size = px_h.max(10) as usize;
    let size = (px_size * 64) as u32;
    let asc = font.ascender(size);
    let line_h =
        ((font.ascender(size) - font.descender(size)) / FX + 2).max(px_size as i32) as usize;
    let limit = (x + max_w).min(bw as i32);
    let cr = ((color >> 16) & 0xFF) as u32;
    let cg = ((color >> 8) & 0xFF) as u32;
    let cb = (color & 0xFF) as u32;
    let pad = 2usize;
    let mut pen = x * FX;
    let mut prev = None;
    let mut acc = alloc::vec::Vec::new();
    let mut glyph = alloc::vec::Vec::new();
    for ch in text.chars() {
        if pen / FX >= limit - 6 {
            break;
        }
        let Some((gf, id, gn)) = sex_font::stack::pick(&font, ch, false) else {
            pen += (px_h / 2) * FX;
            prev = None;
            continue;
        };
        if let Some(p) = prev {
            pen += (if gn == 0 { gf.kerning(p, id, size) } else { 0 });
        }
        let adv = gf.advance(id, size);
        let gx0 = (pen / FX) - pad as i32;
        let gw = ((adv / FX).max(0) as usize + 2 * pad + 2).min(64);
        if gw > 0 && line_h > 0 && line_h <= 64 {
            let slen = scratch_len(gw, line_h);
            if acc.len() < slen {
                acc.resize(slen, 0);
            }
            if glyph.len() < gw * line_h {
                glyph.resize(gw * line_h, 0);
            }
            for b in &mut glyph[..gw * line_h] {
                *b = 0;
            }
            let sub = pen - (pen / FX) * FX + pad as i32 * FX;
            gf.draw(id, size, sub, asc + FX, gw, line_h, &mut acc[..slen], &mut glyph[..gw * line_h]);
            for row in 0..line_h {
                let py = y + row as i32;
                if py < 0 || py >= bh as i32 {
                    continue;
                }
                let row_off = py as usize * bw;
                for col in 0..gw {
                    let px = gx0 + col as i32;
                    if px < 0 || px >= limit {
                        continue;
                    }
                    let a = glyph[row * gw + col] as u32;
                    if a == 0 {
                        continue;
                    }
                    let dst = buf[row_off + px as usize];
                    let dr = (dst >> 16) & 0xFF;
                    let dg = (dst >> 8) & 0xFF;
                    let db = dst & 0xFF;
                    let inv = 255 - a;
                    buf[row_off + px as usize] = (((cr * a + dr * inv) / 255) << 16)
                        | (((cg * a + dg * inv) / 255) << 8)
                        | ((cb * a + db * inv) / 255);
                }
            }
        }
        pen += adv;
        prev = (gn == 0).then_some(id);
    }
}

fn say(window: &mut Window, why: &[u8]) {
    use sex_theme::candy_ui::{
        draw_candy_button, fill_rounded_rect, ButtonState, ButtonStyle, CandyPalette,
    };
    let (raw_w, raw_h) = window.size();
    let w = if raw_w < 160 { 960 } else { raw_w };
    let h = if raw_h < 120 { 540 } else { raw_h };
    let msg = core::str::from_utf8(why).unwrap_or("Qupid");
    let buf = window.frame(w, h);
    let pal = CandyPalette::dark();
    // Deep macOS Noir / Obsidian canvas
    for px in buf.iter_mut() {
        *px = 0x0008_0A10;
    }
    // Top translucent Noir header bar
    fill_rounded_rect(buf, w, h, 0, 0, w as i32, 42, 0, 0x000E_111A);
    fill_rounded_rect(buf, w, h, 14, 9, 76, 24, 7, 0x001E_2336);

    // Centered Noir media stage card
    let card_w = (w as i32 - 64).clamp(240, 560);
    let card_h = 168i32;
    let card_x = (w as i32 - card_w) / 2;
    let card_y = ((h as i32 - 84 - card_h) / 2).max(52);
    fill_rounded_rect(buf, w, h, card_x, card_y, card_w, card_h, 14, 0x0012_1520);
    // Lavender emblem pill
    let emb_x = card_x + (card_w - 48) / 2;
    fill_rounded_rect(buf, w, h, emb_x, card_y + 20, 48, 48, 24, 0x0024_1E38);
    // Progress / buffering track
    let bar_w = card_w - 64;
    let bar_x = card_x + 32;
    let bar_y = card_y + 114;
    fill_rounded_rect(buf, w, h, bar_x, bar_y, bar_w, 6, 3, 0x001D_2233);
    let phase = ((sex_pdx::get_ticks() / 30) as i32) % (bar_w.max(80));
    let seg_w = (bar_w / 3).max(40);
    let seg_x = bar_x + phase.min((bar_w - seg_w).max(0));
    fill_rounded_rect(buf, w, h, seg_x, bar_y, seg_w, 6, 3, 0x00C6_A0F6);

    // Bottom floating macOS Noir VLC-style transport dock
    let dock_w = (w as i32 - 48).clamp(260, 680);
    let dock_h = 62i32;
    let dock_x = (w as i32 - dock_w) / 2;
    let dock_y = (h as i32 - dock_h - 16).max(card_y + card_h + 12);
    fill_rounded_rect(buf, w, h, dock_x, dock_y, dock_w, dock_h, 14, 0x0011_141E);
    // Scrub track
    fill_rounded_rect(buf, w, h, dock_x + 18, dock_y + 12, dock_w - 36, 4, 2, 0x0023_283D);
    // Transport buttons: Rewind, Play/Pause (Primary Lavender), Forward
    let mid_x = dock_x + dock_w / 2;
    draw_candy_button(buf, w, h, mid_x - 76, dock_y + 24, 42, 28, 8, ButtonStyle::Subtle, ButtonState::Rest, &pal);
    draw_candy_button(buf, w, h, mid_x - 26, dock_y + 22, 52, 32, 10, ButtonStyle::Primary, ButtonState::Rest, &pal);
    draw_candy_button(buf, w, h, mid_x + 34, dock_y + 24, 42, 28, 8, ButtonStyle::Subtle, ButtonState::Rest, &pal);
    // Volume bar on right of dock
    fill_rounded_rect(buf, w, h, dock_x + dock_w - 92, dock_y + 36, 70, 4, 2, 0x0023_283D);
    fill_rounded_rect(buf, w, h, dock_x + dock_w - 92, dock_y + 36, 48, 4, 2, 0x0094_A3B8);

    if let Some(font) = sex_font::Font::new(sex_font::GEIST_SANS) {
        draw_noir_text(&font, buf, w, h, 24, 13, 64, 13, "QUPID", 0x00C6_A0F6);
        draw_noir_text(&font, buf, w, h, 100, 14, w as i32 - 120, 12, "Noir Media Player", 0x0094_A3B8);
        draw_noir_text(&font, buf, w, h, emb_x + 18, card_y + 33, 24, 18, ">", 0x00C6_A0F6);
        draw_noir_text(&font, buf, w, h, card_x + 28, card_y + 82, card_w - 56, 15, msg, 0x00F1_F5F9);
        draw_noir_text(
            &font,
            buf,
            w,
            h,
            card_x + 28,
            card_y + 134,
            card_w - 56,
            11,
            "Space Play/Pause  ·  J/L Seek  ·  A Audio  ·  S Subs  ·  [ ] Speed  ·  F11 Close",
            0x0064_748B,
        );
        draw_noir_text(&font, buf, w, h, mid_x - 63, dock_y + 30, 30, 12, "<<", 0x0094_A3B8);
        draw_noir_text(&font, buf, w, h, mid_x - 8, dock_y + 30, 24, 13, "||", 0x00F1_F5F9);
        draw_noir_text(&font, buf, w, h, mid_x + 47, dock_y + 30, 30, 12, ">>", 0x0094_A3B8);
        draw_noir_text(&font, buf, w, h, dock_x + 18, dock_y + 30, 72, 11, "00:00", 0x0064_748B);
    }
    window.show_frame(w, h);
}

fn fail(window: &mut Window, why: &[u8]) {
    sex_pdx::serial_record!("[play.failed] {}", core::str::from_utf8(why).unwrap_or("?"));
    say(window, why);
}

const SEEK_MS: i64 = 5000;

/// Subtitles, while shown.
struct Subs { track: sex_media::subtitles::Track, painter: captions::Painter, on: bool, text: alloc::string::String }

/// How one item of the playlist ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome { Ended, Next, Previous, Closed }

/// What is drawn over the picture besides the picture: subtitles, and the controls
/// (state, time, place in the playlist, speed) for a moment after each key and while
/// paused.
struct Ui {
    viewport: viewport::Viewport,
    last_click: Option<(u64, i16, i16)>,
    subs: Option<Subs>,
    controls: Option<captions::Painter>,
    controls_until: u64,
    /// This item and how many there are.
    item: (usize, usize),
    /// The time shown last, so a paused picture is drawn again only when it changes.
    drawn_ms: i64,
    /// This item's chapters, and the parts of it worth skipping (from chapter names).
    chapters: Vec<Chapter>,
    segments: Vec<Segment>,
    /// The card over the corner of the picture: "Skip intro", or the chapter list.
    card: Option<captions::Painter>,
    /// The chapter list shows until this tick (C shows it).
    chapter_list_until: u64,
    muted: bool,
    /// What plays after this item ("S01E02" or its name), and its "Up next" card.
    next_label: Option<alloc::string::String>,
    up_next: Option<UpNextCard>,
    /// While the card counts down: milliseconds left.
    up_next_left: Option<u64>,
    /// The sound menu (E), while open: the chosen row.
    sound_menu: Option<usize>,
    /// Boost, equalizer and dialogue lift, kept from item to item.
    effects: AudioDspConfig,
}

const SOUND_ROWS: usize = 3;

/// The sound menu's lines.
fn sound_menu_text(fx: &AudioDspConfig, row: usize) -> alloc::string::String {
    let rows = [
        alloc::format!("Boost  {}%", fx.boost_percent),
        alloc::format!("Sound  {}", fx.preset.label()),
        alloc::format!("Dialogue lift  {}", if fx.dialogue_drc { "on" } else { "off" }),
    ];
    let mut text = alloc::string::String::from("Sound  (Up/Down, Left/Right, E closes)");
    for (k, r) in rows.iter().enumerate() {
        text.push('\n');
        text.push_str(if k == row { "> " } else { "   " });
        text.push_str(r);
    }
    text
}

/// Left (-1) or Right (+1) on a row of the sound menu.
fn sound_menu_change(fx: &mut AudioDspConfig, row: usize, dir: i16) {
    match row {
        0 => { fx.step_boost(25 * dir); }
        1 => {
            let order = EqPreset::CYCLE_ORDER;
            let at = order.iter().position(|p| *p == fx.preset).unwrap_or(0) as i16;
            let n = order.len() as i16;
            fx.apply_preset(order[((at + dir).rem_euclid(n)) as usize]);
        }
        _ => fx.dialogue_drc = !fx.dialogue_drc,
    }
}

/// Seconds the chapter list stays up after C.
const CHAPTER_LIST_MS: u64 = 5000;

/// The chapter playing at `ms`: the last that starts at or before it.
fn chapter_at(chapters: &[Chapter], ms: u64) -> Option<usize> {
    chapters.iter().rposition(|c| c.start_ms <= ms)
}

/// What the corner card says at `ms`, if anything.
fn card_text(ui: &Ui, ms: u64) -> Option<alloc::string::String> {
    use core::fmt::Write;
    if let Some(row) = ui.sound_menu { return Some(sound_menu_text(&ui.effects, row)); }
    if sex_pdx::get_ticks() < ui.chapter_list_until && !ui.chapters.is_empty() {
        let now = chapter_at(&ui.chapters, ms);
        let mut text = alloc::string::String::from("Chapters  (PgUp / PgDn)");
        // At most 8 lines around the one playing.
        let first = now.unwrap_or(0).saturating_sub(3).min(ui.chapters.len().saturating_sub(8));
        for (k, c) in ui.chapters.iter().enumerate().skip(first).take(8) {
            text.push('\n');
            text.push_str(if Some(k) == now { "> " } else { "   " });
            clock(&mut text, c.start_ms);
            let title = if c.title.is_empty() { alloc::format!("Chapter {}", k + 1) } else { c.title.clone() };
            let _ = write!(text, "  {}", title);
        }
        return Some(text);
    }
    if let (Some(left), Some(label)) = (ui.up_next_left, ui.next_label.as_ref()) {
        return Some(alloc::format!("Up next  {}  in {} s\nEnter plays now, Esc watches the credits", label, left.div_ceil(1000)));
    }
    skip_at(&ui.segments, ms).map(|s| alloc::format!("{}  (Enter)", s.kind.prompt()))
}

const CONTROLS_MS: u64 = 2500;

fn clock(out: &mut alloc::string::String, ms: u64) {
    use core::fmt::Write;
    let s = ms / 1000;
    if s >= 3600 { let _ = write!(out, "{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60); }
    else { let _ = write!(out, "{}:{:02}", s / 60, s % 60); }
}

/// The current picture with subtitles and controls over it.
fn present(window: &mut Window, player: &mut Player, ui: &mut Ui, at_ms: i64) {
    let (w, h) = window.size();
    if !ui.viewport.draw(window.frame(w, h), (w, h), player.picture(), player.size()) { return; }
    let showing = controls_visible(player, ui);
    // Captions sit above the controls band while it shows, never under it.
    let reserve = match (ui.controls.as_ref(), showing) { (Some(c), true) => c.controls_band(h), _ => 0 };
    if let Some(s) = ui.subs.as_mut().filter(|s| s.on) {
        let mut text = core::mem::take(&mut s.text);
        s.track.at(at_ms.max(0) as u64, &mut text);
        if text != s.painter.shown {
            sex_pdx::serial_record!("[play.caption] at_ms={} text={}", at_ms, text.replace('\n', " / "));
            s.painter.shown.clone_from(&text);
        }
        s.painter.draw(&mut window.pixels()[..w * h], w, h, &text, reserve);
        s.text = text;
    }
    if let (Some(c), true) = (ui.controls.as_mut(), showing) {
        use core::fmt::Write;
        let mut text = alloc::string::String::new();
        text.push_str(if player.paused() { "Paused  " } else { "Playing  " });
        clock(&mut text, at_ms.max(0) as u64);
        let total = player.duration_ms();
        if total > 0 { text.push_str(" / "); clock(&mut text, total); }
        if ui.item.1 > 1 { let _ = write!(text, "   {} of {}", ui.item.0 + 1, ui.item.1); }
        if player.speed() != 100 { let _ = write!(text, "   {}%", player.speed()); }
        let progress = if total > 0 { (at_ms.max(0) as u64).min(total) * 1000 / total } else { 0 };
        c.controls(&mut window.pixels()[..w * h], w, h, &text, progress as u32);
        if let Some((x, y)) = fullscreen_glyph_center(w, h) {
            let pixels = window.pixels();
            for &dx in &[-7isize, 7] {
                for &dy in &[-7isize, 7] {
                    let corner_x = x.wrapping_add_signed(dx);
                    let corner_y = y.wrapping_add_signed(dy);
                    for edge in 0..7isize {
                        let stroke_x = corner_x.wrapping_add_signed(-dx.signum() * edge);
                        let stroke_y = corner_y.wrapping_add_signed(-dy.signum() * edge);
                        pixels[corner_y * w + stroke_x] = 0x00ff_ffff;
                        pixels[stroke_y * w + corner_x] = 0x00ff_ffff;
                    }
                }
            }
        }
        if text != c.shown {
            sex_pdx::serial_record!("[play.controls] text={}", text);
            c.shown = text;
        }
    }
    let card = card_text(ui, at_ms.max(0) as u64);
    if let Some(c) = ui.card.as_mut() {
        let text = card.unwrap_or_default();
        if text != c.shown {
            sex_pdx::serial_record!("[qupid.card] at_ms={} text={}", at_ms, text.replace('\n', " / "));
            c.shown.clone_from(&text);
        }
        if !text.is_empty() { c.card(&mut window.pixels()[..w * h], w, h, &text); }
    }
    ui.drawn_ms = at_ms;
    window.show_frame(w, h);
}

fn controls_visible(player: &Player, ui: &Ui) -> bool {
    player.paused() || sex_pdx::get_ticks() < ui.controls_until
}

fn fullscreen_glyph_center(w: usize, h: usize) -> Option<(usize, usize)> {
    (w >= 32 && h >= 32).then(|| (w - 24, h - 18))
}

fn set_fullscreen(window: &Window, enabled: bool) {
    let delivered = window.request_fullscreen(enabled);
    sex_pdx::serial_record!("[play.fullscreen.request] enabled={} delivered={}", enabled as u8, delivered as u8);
}

/// Handles keys and close; an outcome when this item is done.
fn keys(window: &mut Window, player: &mut Player, ui: &mut Ui) -> Option<Outcome> {
    let mut any = false;
    while let Some(e) = window.poll() {
        match e {
            Event::Resize { .. } => {
                ui.last_click = None;
                any = true;
            }
            Event::Pointer(p) if p.kind == (sex_pdx::app_pointer::Kind::Down { button: 0 }) => {
                let size = window.size();
                let point = (p.x as usize, p.y as usize);
                let glyph = controls_visible(player, ui) && ui.controls.is_some()
                    && fullscreen_glyph_center(size.0, size.1).is_some_and(|(x, y)| {
                        point.0.abs_diff(x) <= 13 && point.1.abs_diff(y) <= 13
                    });
                let now = sex_pdx::get_ticks();
                let in_video = viewport::contains(size, player.size(), point);
                let double = in_video && ui.last_click.is_some_and(|(at, x, y)| {
                    now.saturating_sub(at) <= 350 && x.abs_diff(p.x) <= 8 && y.abs_diff(p.y) <= 8
                });
                ui.last_click = (in_video && !glyph && !double).then_some((now, p.x, p.y));
                if glyph || double {
                    set_fullscreen(window, !window.fullscreen());
                }
                any = true;
            }
            Event::Close => return Some(Outcome::Closed),
            Event::Key(k) => {
                any = true;
                if k.code == 0x21 || (k.code == 0x01 && window.fullscreen()) {
                    ui.last_click = None;
                    set_fullscreen(window, k.code != 0x01 && !window.fullscreen());
                    continue;
                }
                // The sound menu takes the arrows while it is open.
                if let Some(row) = ui.sound_menu {
                    let mut changed = false;
                    match k.code {
                        0x48 | 0x67 => { ui.sound_menu = Some(row.saturating_sub(1)); continue; }
                        0x50 | 0x6C => { ui.sound_menu = Some((row + 1).min(SOUND_ROWS - 1)); continue; }
                        0x4B | 0x69 => { sound_menu_change(&mut ui.effects, row, -1); changed = true; }
                        0x4D | 0x6a | 0x1C => { sound_menu_change(&mut ui.effects, row, 1); changed = true; }
                        0x12 | 0x01 => { ui.sound_menu = None; sex_pdx::serial_record!("[qupid.sound.menu] open=0"); continue; }
                        _ => {}
                    }
                    if changed {
                        player.set_sound_effects(ui.effects);
                        let fx = ui.effects;
                        sex_pdx::serial_record!("[qupid.sound] boost={} preset={} bass={} voice={} treble={} drc={}",
                            fx.boost_percent, fx.preset.id(), fx.bass_db, fx.voice_db, fx.treble_db, fx.dialogue_drc as u8);
                        continue;
                    }
                }
                match k.code {
                // E: the sound menu (boost, equalizer, dialogue lift).
                0x12 => {
                    ui.sound_menu = Some(0);
                    sex_pdx::serial_record!("[qupid.sound.menu] open=1");
                }
                // B: the projector boost, 100% <-> 200%.
                0x30 => {
                    ui.effects.toggle_boost_200();
                    player.set_sound_effects(ui.effects);
                    sex_pdx::serial_record!("[qupid.sound] boost={} preset={} bass={} voice={} treble={} drc={}",
                        ui.effects.boost_percent, ui.effects.preset.id(), ui.effects.bass_db, ui.effects.voice_db, ui.effects.treble_db, ui.effects.dialogue_drc as u8);
                }
                57 | 37 | sex_pdx::app_key::KEY_PLAY_PAUSE => {
                    if player.paused() || player.ended() { player.play() } else { player.pause() }
                    sex_pdx::serial_record!("[play.paused] {}", player.paused() as u8);
                }
                0x69 | 0x6a | 36 | 38 => {
                    let by = if k.code == 0x6a || k.code == 38 { SEEK_MS } else { -SEEK_MS };
                    let to = (player.time_ms() + by).max(0) as u64;
                    sex_pdx::serial_record!("[play.seek] to_ms={}", to);
                    player.seek(to);
                }
                0x66 => player.seek(0),
                // Enter: skip the intro (recap, credits, preview) the card offers.
                0x1C if ui.up_next_left.is_some() => {
                    sex_pdx::serial_record!("[qupid.upnext] now label={}", ui.next_label.as_deref().unwrap_or(""));
                    return Some(Outcome::Next);
                }
                0x01 if ui.up_next_left.is_some() => {
                    if let Some(c) = ui.up_next.as_mut() { c.dismiss(); }
                    ui.up_next_left = None;
                    sex_pdx::serial_record!("[qupid.upnext] dismissed");
                }
                0x1C => if let Some(seg) = skip_at(&ui.segments, player.time_ms().max(0) as u64).cloned() {
                    sex_pdx::serial_record!("[qupid.skip] kind={} to_ms={}", match seg.kind {
                        sex_episodes::segments::Kind::Recap => "recap", sex_episodes::segments::Kind::Intro => "intro",
                        sex_episodes::segments::Kind::Credits => "credits", sex_episodes::segments::Kind::Preview => "preview" }, seg.end_ms);
                    player.seek(seg.end_ms);
                },
                // C: the chapter list for a few seconds.
                0x2E => {
                    ui.chapter_list_until = if sex_pdx::get_ticks() < ui.chapter_list_until { 0 } else { sex_pdx::get_ticks() + CHAPTER_LIST_MS };
                    sex_pdx::serial_record!("[qupid.chapters.list] shown={} count={}", (ui.chapter_list_until != 0) as u8, ui.chapters.len());
                }
                // PgDn: the next chapter; PgUp: this chapter's start, or the one
                // before when near its start.
                0x49 | 0x68 | 0x51 | 0x6D if !ui.chapters.is_empty() => {
                    let now = player.time_ms().max(0) as u64;
                    let cur = chapter_at(&ui.chapters, now);
                    let to = if matches!(k.code, 0x51 | 0x6D) {
                        cur.map_or(0, |c| c + 1)
                    } else {
                        match cur { Some(c) if now >= ui.chapters[c].start_ms + 3000 => c, Some(c) => c.saturating_sub(1), None => 0 }
                    };
                    if let Some(ch) = ui.chapters.get(to) {
                        sex_pdx::serial_record!("[qupid.chapter] n={} to_ms={} title={}", to, ch.start_ms, ch.title);
                        player.seek(ch.start_ms);
                        if sex_pdx::get_ticks() < ui.chapter_list_until { ui.chapter_list_until = sex_pdx::get_ticks() + CHAPTER_LIST_MS; }
                    }
                }
                // 1-9: jump to 10%..90%; 0 to the start.
                0x02..=0x0B => {
                    let tenths = if k.code == 0x0B { 0 } else { (k.code - 1) as u64 };
                    let to = player.duration_ms() * tenths / 10;
                    sex_pdx::serial_record!("[play.seek] to_ms={}", to);
                    player.seek(to);
                }
                // M: mute or unmute this program.
                0x32 => {
                    ui.muted = !ui.muted;
                    player.set_muted(ui.muted);
                    sex_pdx::serial_record!("[qupid.muted] {}", ui.muted as u8);
                }
                // N and the next key: the next item; P and the previous key: back to
                // this item's start, or the item before when near its start.
                0x31 | sex_pdx::app_key::KEY_NEXT => return Some(Outcome::Next),
                0x19 | sex_pdx::app_key::KEY_PREVIOUS => {
                    if player.time_ms() < 3000 && ui.item.0 > 0 { return Some(Outcome::Previous); }
                    player.seek(0);
                }
                // S: subtitles on or off.
                0x1F => if let Some(s) = ui.subs.as_mut() {
                    s.on = !s.on;
                    sex_pdx::serial_record!("[play.subtitles] on={}", s.on as u8);
                },
                // A: the next sound track.
                0x1E => {
                    let (n, now) = player.audio_tracks();
                    if n > 1 {
                        let next = now.map_or(0, |c| (c + 1) % n);
                        let ok = player.set_audio_track(next).is_ok();
                        sex_pdx::serial_record!("[play.audio.track] track={} of={} ok={}", next, n, ok as u8);
                    } else {
                        sex_pdx::serial_record!("[play.audio.track] track={} of={} ok=0", now.map_or(-1, |c| c as i64), n);
                    }
                }
                // [ slower, ] faster, = normal: quarter steps from 50% to 200%.
                0x1A | 0x1B | 0x0D => {
                    let now = player.speed();
                    let to = match k.code { 0x1A => now.saturating_sub(25).max(50), 0x1B => (now + 25).min(200), _ => 100 };
                    player.set_speed(to);
                    sex_pdx::serial_record!("[play.speed] percent={}", player.speed());
                }
                sex_pdx::app_key::KEY_STOP => {
                    player.pause();
                    player.seek(0);
                    sex_pdx::serial_record!("[play.stopped] paused={}", player.paused() as u8);
                }
                _ => {}
                }
            }
            _ => {}
        }
    }
    if any {
        ui.controls_until = sex_pdx::get_ticks() + CONTROLS_MS;
        let at = player.time_ms();
        present(window, player, ui, at);
    }
    None
}

/// Pictures per second as shown, and how many were dropped, logged every few seconds
/// while playing (`[qupid.fps]`) and once at the end (`[qupid.fps.total]`). `late` were
/// skipped to catch up with the clock, `busy` while Display still read the last one.
struct Rate { since: u64, drawn_at: u64, shown: u32, late: u32, busy: u32, work_ms: u64, work_max: u64, total: (u32, u32, u32), reported: bool }

const RATE_EVERY_MS: u64 = 5000;
const SKIP_AT_MOST_MS: u64 = 100;

impl Rate {
    fn new() -> Rate { Rate { since: sex_pdx::get_ticks(), drawn_at: 0, shown: 0, late: 0, busy: 0, work_ms: 0, work_max: 0, total: (0, 0, 0), reported: false } }
    fn work(&mut self, ms: u64) { self.work_ms += ms; self.work_max = self.work_max.max(ms); }
    /// Starts a new period (after a report or a pause), keeping the totals.
    fn restart(&mut self) {
        let total = (self.total.0 + self.shown, self.total.1 + self.late, self.total.2 + self.busy);
        *self = Rate { total, drawn_at: self.drawn_at, ..Rate::new() };
    }
    fn tick(&mut self, player: &mut Player, num: u32, den: u32) {
        if sex_pdx::get_ticks() - self.since >= RATE_EVERY_MS && !player.paused() {
            self.report(player, num, den, false);
            self.restart();
        }
    }
    fn report(&mut self, player: &mut Player, num: u32, den: u32, last: bool) {
        // Already reported at the end (the last picture stays up after it).
        if last && self.reported { return; }
        let ms = (sex_pdx::get_ticks() - self.since).max(1);
        if self.shown + self.late + self.busy > 0 {
            let (late_ms, at_ms) = (player.late_ms, player.time_ms());
            // In hundredths, so 59.94 reads 5994.
            sex_pdx::serial_record!(
                "[qupid.fps] fps_x100={} want_x100={} shown={} dropped_late={} dropped_busy={} ms={} step_ms={} step_max_ms={} late_ms={} at_ms={}",
                self.shown as u64 * 100_000 / ms, num as u64 * 100 / den.max(1) as u64, self.shown, self.late, self.busy, ms,
                self.work_ms, self.work_max, late_ms, at_ms
            );
        }
        if last {
            sex_pdx::serial_record!("[qupid.fps.total] shown={} dropped_late={} dropped_busy={}",
                self.total.0 + self.shown, self.total.1 + self.late, self.total.2 + self.busy);
        }
    }
}

struct Played { pictures: u32, sound_frames: u64, outcome: Outcome, at_ms: i64, duration_ms: u64 }

/// Plays the stream from `start_ms`; returns what was shown and heard and how it
/// ended, or FFmpeg's error. `progress` is called now and then with the time, to save it.
fn play(window: &mut Window, src: Box<dyn Source>, ui: &mut Ui, start_ms: u64, progress: &mut dyn FnMut(&mut Window, u64, u64)) -> Result<Played, sex_media::Error> {
    let dec = Decoder::open(src)?;
    let info = dec.info.clone();
    let (w, h) = sex_media::fit(info.width as usize, info.height as usize, MAX_W, MAX_H);
    let (num, den) = match info.fps { (0, _) | (_, 0) => (25, 1), f => f };
    sex_pdx::serial_record!(
        "[play.opened] format={} codec={} w={} h={} fps={}/{} ms={} shown={}x{} audio={} rate={} channels={}",
        info.format, info.video_codec, info.width, info.height, num, den, info.duration_ms, w, h,
        info.audio_codec, info.sample_rate, info.channels
    );
    let begun = sex_pdx::get_ticks();
    ui.chapters = dec.chapters().into_iter().map(|(title, start_ms)| Chapter { title, start_ms }).collect();
    ui.segments = from_chapters(&ui.chapters, info.duration_ms);
    ui.chapter_list_until = 0;
    if !ui.chapters.is_empty() {
        sex_pdx::serial_record!("[qupid.chapters] count={} segments={}", ui.chapters.len(), ui.segments.len());
        for s in &ui.segments { sex_pdx::serial_record!("[qupid.segment] kind={} from_ms={} to_ms={}", s.kind.prompt(), s.start_ms, s.end_ms); }
    }
    ui.up_next = ui.next_label.as_ref().map(|_| UpNextCard::new(&ui.segments, info.duration_ms));
    ui.up_next_left = None;
    if let Some(c) = ui.up_next.as_ref() {
        sex_pdx::serial_record!("[qupid.upnext.armed] from_ms={} label={}", c.from_ms.map_or(-1, |m| m as i64), ui.next_label.as_deref().unwrap_or(""));
    }
    let mut player = Player::new(dec, w, h, true, false);
    if ui.muted { player.set_muted(true); }
    player.set_sound_effects(ui.effects);
    if info.sample_rate > 0 && !player.has_sound() {
        sex_pdx::serial_record!("[play.sound.none] reason=no_ring");
    }
    if start_ms > 0 {
        sex_pdx::serial_record!("[play.resume] ms={}", start_ms);
        player.seek(start_ms);
    }
    ui.controls_until = sex_pdx::get_ticks() + CONTROLS_MS;
    let (w, h) = player.size();
    if w == 0 {
        let mut text = Vec::new();
        text.extend_from_slice(b"Playing sound: ");
        text.extend_from_slice(info.audio_codec.as_str().as_bytes());
        text.extend_from_slice(b" in ");
        text.extend_from_slice(info.format.as_str().as_bytes());
        say(window, &text);
    }
    let mut stalled = false;
    let mut flash = false;
    // Where it was left is saved only while nothing plays (paused, closed, ended):
    // a save is several Files commits, and on the x17 it held the loop for ~4 s
    // every 5 s, freezing the picture.
    let mut was_paused = player.paused();
    let mut rate = Rate::new();
    let outcome = 'playing: loop {
        let turn = sex_pdx::get_ticks();
        if let Some(o) = keys(window, &mut player, ui) { break o; }
        let paused = player.paused();
        if paused && !was_paused {
            let at = player.time_ms().max(0) as u64;
            progress(window, at, player.duration_ms());
        }
        if paused != was_paused { rate.restart(); }
        was_paused = paused;
        if let Some(card) = ui.up_next.as_mut() {
            match card.at(player.time_ms().max(0) as u64) {
                UpNext::Go => {
                    sex_pdx::serial_record!("[qupid.upnext] go label={}", ui.next_label.as_deref().unwrap_or(""));
                    break Outcome::Next;
                }
                UpNext::Counting(left) => {
                    if ui.up_next_left.is_none() { sex_pdx::serial_record!("[qupid.upnext] shown left_ms={}", left); }
                    ui.up_next_left = Some(left);
                }
                UpNext::Hidden => ui.up_next_left = None,
            }
        }
        if let (Some(sex_media::Silence::Stalled { played, pending }), false) = (player.silence(), stalled) {
            stalled = true;
            sex_pdx::serial_record!("[play.sound.stalled] played={} pending={}", played, pending);
        }
        let before_step = sex_pdx::get_ticks();
        let step = player.step();
        rate.work(sex_pdx::get_ticks() - before_step);
        match step {
            Step::Picture { n, at_ms } => {
                // A newer picture is already due: this one is late, so skip drawing it
                // and catch up rather than show a burst of stale pictures (a player
                // that never catches up still draws one in every SKIP_AT_MOST_MS).
                // Display still reads the other page: drop this picture rather than
                // hold up decoding and sound until it is done.
                let now = sex_pdx::get_ticks();
                if player.behind() && now - rate.drawn_at < SKIP_AT_MOST_MS { rate.late += 1; }
                else if window.ready() {
                    present(window, &mut player, ui, at_ms);
                    rate.shown += 1;
                    rate.drawn_at = now;
                } else { rate.busy += 1; }
                // A picture that turns bright in the middle is logged with the tick it
                // was shown at: the A/V sync gate lines these up with its beeps.
                let mid = player.picture().get((h / 2) * w + w / 2).copied().unwrap_or(0);
                let bright = (mid >> 16 & 0xFF) + (mid >> 8 & 0xFF) + (mid & 0xFF) > 600;
                if bright && !flash { sex_pdx::serial_record!("[play.flash] at_ms={} tick={} played={}", at_ms, sex_pdx::get_ticks(), player.played()); }
                flash = bright;
                if n < 3 || n % 10 == 0 {
                    let px = player.picture();
                    let hash = px.iter().fold(0xcbf2_9ce4_8422_2325u64, |a, &p| (a ^ p as u64).wrapping_mul(0x100_0000_01b3));
                    sex_pdx::serial_record!("[play.frame] n={} at_ms={} hash={:016x} probe={:06x}", n, at_ms, hash, px[(h / 2) * w + 3 * w / 4] & 0xFF_FFFF);
                }
            }
            Step::Wait { ms } => { let _ = sex_pdx::sys_wait_self_ticks(ms.clamp(1, 16)); }
            Step::Paused => {
                // Controls fade a moment after the last key even while paused.
                let _ = sex_pdx::sys_wait_self_ticks(30);
            }
            Step::Ended if ui.next_label.is_none() && !player.picture().is_empty() => {
                // The final decoded picture remains the window's content after EOF.
                // Keep the live Player and Ui so resize/fullscreen input can repaint it;
                // do no decode or scaling work while there is no event.
                let ms = sex_pdx::get_ticks() - begun;
                sex_pdx::serial_record!("[play.done] frames={} ms={} w={} h={} sound_frames={} played={} late_ms={}",
                    player.shown, ms, w, h, player.heard, player.played(), player.late_ms);
                rate.report(&mut player, num, den, true);
                rate = Rate::new();
                rate.reported = true;
                let at = player.time_ms();
                present(window, &mut player, ui, at);
                loop {
                    if let Some(o) = keys(window, &mut player, ui) { break 'playing o; }
                    // Seeking or replaying from the retained controls resumes the
                    // ordinary playback loop without losing the final picture.
                    if !player.ended() { continue 'playing; }
                    if ui.controls_until != 0 && !controls_visible(&player, ui) {
                        ui.controls_until = 0;
                        present(window, &mut player, ui, at);
                    }
                    let _ = sex_pdx::sys_wait_self_ticks(30);
                }
            }
            Step::Ended => break Outcome::Ended,
        }
        // A turn of the loop (keys, a decode step, drawing) that held the pictures up
        // for longer than a few frames is named, with how long.
        let took = sex_pdx::get_ticks() - turn;
        if took > 100 && !player.paused() {
            sex_pdx::serial_record!("[qupid.stall] ms={} at_ms={}", took, player.time_ms());
        }
        rate.tick(&mut player, num, den);
    };
    rate.report(&mut player, num, den, true);
    let at_ms = player.time_ms();
    if outcome == Outcome::Closed {
        sex_pdx::serial_record!("[play.closed] target={} task={} frames={}", window.target, window.task, player.shown);
    }
    if let Some(e) = player.error() {
        return Err(e);
    }
    let ms = sex_pdx::get_ticks() - begun;
    if outcome == Outcome::Ended {
        sex_pdx::serial_record!("[play.done] frames={} ms={} w={} h={} sound_frames={} played={} late_ms={}",
            player.shown, ms, w, h, player.heard, player.played(), player.late_ms);
    }
    Ok(Played { pictures: player.shown, sound_frames: player.heard, outcome, at_ms, duration_ms: player.duration_ms() })
}

/// Where each video was left, in Play's own folder: "ms<TAB>path" lines, newest first.
const RESUME_FILE: &[u8] = b"qupid-resume.txt";
const RESUME_MAX: usize = 64;
/// Positions this close to either end are not kept: start again from the beginning.
const RESUME_EDGE_MS: u64 = 3000;

struct Resume { entries: Vec<(u64, Vec<u8>)> }
impl Resume {
    fn load(window: &mut Window) -> Resume {
        let mut buf = alloc::vec![0u8; 16 * 1024];
        let n = files::read(window, RESUME_FILE, &mut buf).unwrap_or(0);
        let entries = buf[..n].split(|b| *b == b'\n').filter_map(|l| {
            let tab = l.iter().position(|b| *b == b'\t')?;
            let ms = core::str::from_utf8(&l[..tab]).ok()?.parse().ok()?;
            Some((ms, l[tab + 1..].to_vec()))
        }).take(RESUME_MAX).collect();
        Resume { entries }
    }
    fn get(&self, path: &[u8]) -> u64 { self.entries.iter().find(|e| e.1 == path).map_or(0, |e| e.0) }
    /// Remembers `ms` for `path`, or forgets it near either end. Writes when it changed.
    fn set(&mut self, window: &mut Window, path: &[u8], ms: u64, duration: u64) {
        let keep = ms >= RESUME_EDGE_MS && (duration == 0 || ms + RESUME_EDGE_MS < duration);
        let before = self.get(path);
        if (keep && before == ms) || (!keep && before == 0) { return; }
        self.entries.retain(|e| e.1 != path);
        if keep { self.entries.insert(0, (ms, path.to_vec())); self.entries.truncate(RESUME_MAX); }
        let mut out = Vec::new();
        for (ms, p) in &self.entries {
            out.extend_from_slice(alloc::format!("{}\t", ms).as_bytes());
            out.extend_from_slice(p);
            out.push(b'\n');
        }
        let began = sex_pdx::get_ticks();
        let ok = files::write(window, RESUME_FILE, &out).is_ok();
        sex_pdx::serial_record!("[play.resume.saved] ms={} kept={} ok={} took_ms={}", ms, keep as u8, ok as u8, sex_pdx::get_ticks() - began);
    }
}

fn is_subtitles(w: &[u8]) -> bool {
    [&b".srt"[..], b".ass", b".ssa"].iter().any(|e| w.len() > e.len() && w[w.len() - e.len()..].eq_ignore_ascii_case(e))
}

/// Plays the playlist: each video, with the subtitle file named right after it.
fn playlist(window: &mut Window, words: &[&[u8]]) {
    let mut items: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    for w in words.iter().copied().filter(|w| !w.starts_with(b"--")) {
        match items.last_mut() {
            Some(last) if is_subtitles(w) && last.1.is_none() => last.1 = Some(w.to_vec()),
            _ => items.push((w.to_vec(), None)),
        }
    }
    if items.is_empty() { return fail(window, b"Usage: run qupid @VIDEO.mp4 [@SUBTITLES.srt] [@MORE.mp4 ...], or run qupid --library @FOLDER"); }
    let mut resume = Resume::load(window);
    let mut ui = Ui { viewport: Default::default(), last_click: None, subs: None, controls: captions::Painter::new(), controls_until: 0, item: (0, items.len()), drawn_ms: 0,
        chapters: Vec::new(), segments: Vec::new(), card: captions::Painter::new(), chapter_list_until: 0, muted: false,
        next_label: None, up_next: None, up_next_left: None, sound_menu: None, effects: AudioDspConfig::default() };
    let mut i = 0usize;
    while i < items.len() {
        // At the playlist's end, the show's next episode from the same folder, when
        // Qupid may read that folder.
        if i + 1 == items.len() {
            if let Some(next) = folder_next(window, &items[i].0) { items.push((next, None)); }
        }
        ui.next_label = items.get(i + 1).map(|n| item_label(&n.0));
        let (path, given) = (items[i].0.clone(), items[i].1.clone());
        let (path, given) = (path.as_slice(), given.as_deref());
        ui.item = (i, items.len());
        sex_pdx::serial_record!("[play.item] n={} of={} file={}", i, items.len(), core::str::from_utf8(path).unwrap_or("?"));
        let is_http = path.starts_with(b"http://") || path.starts_with(b"https://");
        let (src, start): (Box<dyn Source>, u64) = if is_http {
            say(window, b"Buffering stream...");
            let url = core::str::from_utf8(path).unwrap_or("");
            match HttpSource::open(window, url) {
                Ok(hs) => {
                    ui.subs = None;
                    (Box::new(hs), 0)
                }
                Err(why) => {
                    fail(window, why.as_bytes());
                    i += 1;
                    continue;
                }
            }
        } else {
            let len = match files::size(window, path) {
                Ok(len) => len,
                Err(e) => {
                    fail(window, files::message(e));
                    i += 1;
                    continue;
                }
            };
            say(window, b"Opening...");
            ui.subs = captions::load(window, path, given).and_then(|(file, track)| {
                sex_pdx::serial_record!("[play.subtitles.loaded] file={} cues={}", core::str::from_utf8(&file).unwrap_or("?"), track.cues.len());
                Some(Subs { track, painter: captions::Painter::new()?, on: true, text: alloc::string::String::new() })
            });
            let start = resume.get(path);
            let wp: *mut Window = window;
            (Box::new(FileSource { window: wp, path: path.to_vec(), len, cache: Vec::new(), cache_at: 0 }), start)
        };
        let wp: *mut Window = window;
        let rp: *mut Resume = &mut resume;
        let mut save = |w: &mut Window, at: u64, total: u64| {
            if !is_http {
                unsafe { (*rp).set(w, path, at, total) }
            }
        };
        match play(unsafe { &mut *wp }, src, &mut ui, start, &mut save) {
            Ok(p) => {
                // Where it was left; an item played to its end starts afresh next time.
                let at = if p.outcome == Outcome::Ended { 0 } else { p.at_ms.max(0) as u64 };
                resume.set(window, path, at, p.duration_ms);
                match p.outcome {
                    Outcome::Closed => sex_pdx::task_finish(0),
                    Outcome::Previous => { i = i.saturating_sub(1); continue; }
                    Outcome::Next | Outcome::Ended => {}
                }
                if p.pictures == 0 && p.sound_frames == 0 { fail(window, b"That file has nothing to play."); }
                else if p.pictures == 0 && i + 1 == items.len() { say(window, b"Finished playing."); }
            }
            Err(e) => {
                let mut text = [0u8; 96];
                let mut why = Vec::new();
                why.extend_from_slice(b"Cannot play that file: ");
                why.extend_from_slice(e.text(&mut text).as_bytes());
                fail(window, &why);
            }
        }
        i += 1;
    }
    sex_pdx::serial_record!("[play.playlist.done] items={}", items.len());
}

/// How the "Up next" card names an item: its episode ("S01E04"), else its file name.
fn item_label(path: &[u8]) -> alloc::string::String {
    let text = alloc::string::String::from_utf8_lossy(path);
    match sex_episodes::episodes::parse(&text) {
        Some(ep) => sex_episodes::episodes::label(&ep),
        None => alloc::string::String::from(sex_episodes::episodes::base(&text)),
    }
}

/// The next episode of the show `path` belongs to, from its folder's listing.
fn folder_next(window: &mut Window, path: &[u8]) -> Option<Vec<u8>> {
    let text = core::str::from_utf8(path).ok()?;
    sex_episodes::episodes::parse(text)?;
    let (dir, prefix) = match path.iter().rposition(|b| *b == b'/') { Some(k) => (&path[..k.max(1)], &path[..k + 1]), None => (&b"."[..], &b""[..]) };
    let entries = files::list(window, dir).ok()?;
    let names: Vec<alloc::string::String> = entries.iter().filter(|e| !e.dir)
        .map(|e| { let mut p = prefix.to_vec(); p.extend_from_slice(&e.name); alloc::string::String::from_utf8_lossy(&p).into_owned() }).collect();
    let refs: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
    let k = sex_episodes::episodes::next_episode(text, &refs)?;
    sex_pdx::serial_record!("[qupid.upnext.folder] next={}", names[k]);
    Some(names[k].as_bytes().to_vec())
}

/// cos and sin of `x` (|x| up to about 4), by their series, since programs have no libm here.
fn cos_sin(x: f64) -> (f64, f64) {
    let (mut c, mut s, mut term_c, mut term_s) = (0.0, 0.0, 1.0, x);
    for k in 0..20 {
        c += term_c; s += term_s;
        let n = (2 * k + 1) as f64;
        term_c *= -x * x / (n * (n + 1.0));
        term_s *= -x * x / ((n + 1.0) * (n + 2.0));
    }
    (c, s)
}

/// `play --tone HZ RATE [live]`: two seconds of a sine at HZ, written at RATE frames a
/// second, for checking that Bell converts every program rate to its own. With `live`
/// the program keeps only a quarter second queued, as a live instrument does, so Bell
/// runs dry between writes and relies on the ring's doorbell to hear of new sound.
fn tone(window: &mut Window, hz: u32, rate: u32, live: bool) {
    let Some(mut sound) = sex_app::sound::Sound::open() else { return fail(window, b"No sound for this program.") };
    sound.set_rate(rate);
    let (cw, sw) = cos_sin(2.0 * core::f64::consts::PI * hz as f64 / rate as f64);
    let (mut c, mut s) = (1.0f64, 0.0f64);
    let total = 2 * rate as u64;
    let mut made = 0u64;
    let mut buf = [[0i16; 2]; 1024];
    let (mut at, mut len) = (0usize, 0usize);
    while made < total || at < len {
        if at == len {
            let n = (total - made).min(buf.len() as u64) as usize;
            for f in buf.iter_mut().take(n) {
                let v = (s * 12000.0) as i16;
                *f = [v, v];
                (c, s) = (c * cw - s * sw, s * cw + c * sw);
            }
            // Keep the oscillator on the unit circle.
            let fix = 1.5 - 0.5 * (c * c + s * s);
            (c, s) = (c * fix, s * fix);
            made += n as u64;
            (at, len) = (0, n);
        }
        if live && sound.pending() >= rate as u64 / 4 { let _ = sex_pdx::sys_wait_self_ticks(5); continue; }
        let took = sound.write(&buf[at..len]);
        at += took;
        if took == 0 { let _ = sex_pdx::sys_wait_self_ticks(5); }
    }
    sound.close();
    while sound.pending() > 0 { let _ = sex_pdx::sys_wait_self_ticks(10); }
    sex_pdx::serial_record!("[play.tone] hz={} rate={} frames={} played={} live={}", hz, rate, total, sound.played(), live as u8);
    say(window, b"Tone played.");
}

/// `play --listen SECONDS`: asks for the microphone, waits for the person's leave, then
/// counts what it hears for SECONDS and reports frames, loudest sample and losses.
fn listen(window: &mut Window, seconds: u32) {
    use sex_pdx::sound_ring as ring;
    let Some(mut sound) = sex_app::sound::Sound::open() else { return fail(window, b"No sound for this program.") };
    let row = ring::index_of(window.target).map_or(-1, |r| r as i64);
    sound.listen(true);
    sex_pdx::serial_record!("[play.listen.asked] row={}", row);
    say(window, b"Asking for the microphone. Allow it with: volume ROW mic on");
    let mut last = u64::MAX;
    let begun = sex_pdx::get_ticks();
    loop {
        let mic = sound.mic();
        if mic != last { sex_pdx::serial_record!("[play.listen.state] row={} mic={}", row, mic); last = mic; }
        if mic == ring::MIC_ON { break; }
        if mic == ring::MIC_NONE { return fail(window, b"There is no microphone."); }
        if sex_pdx::get_ticks() - begun > 120_000 { return fail(window, b"The microphone was not allowed."); }
        if let Some(Event::Close) = window.poll() { sound.listen(false); return; }
        let _ = sex_pdx::sys_wait_self_ticks(20);
    }
    say(window, b"Listening.");
    let (mut frames, mut peak, mut buf) = (0u64, 0i32, [[0i16; 2]; 1024]);
    let start = sex_pdx::get_ticks();
    // Frames before the first period arrive are not counted: time runs from it.
    let mut first = None;
    while first.map_or(true, |t| sex_pdx::get_ticks() - t < seconds as u64 * 1000) {
        let n = sound.hear(&mut buf);
        if n > 0 && first.is_none() { first = Some(sex_pdx::get_ticks()); }
        frames += n as u64;
        peak = buf[..n].iter().fold(peak, |p, f| p.max((f[0] as i32).abs()).max((f[1] as i32).abs()));
        if sound.mic() != ring::MIC_ON { break; }
        if first.is_none() && sex_pdx::get_ticks() - start > 10_000 { break; }
        if n == 0 { let _ = sex_pdx::sys_wait_self_ticks(10); }
    }
    let ms = first.map_or(0, |t| sex_pdx::get_ticks() - t);
    sex_pdx::serial_record!("[play.listen] row={} frames={} ms={} peak={} lost={} mic={}", row, frames, ms, peak, sound.lost(), sound.mic());
    // Stay, still asking, until the person takes the leave back or closes the window.
    say(window, b"Heard the microphone.");
    while sound.mic() == ring::MIC_ON {
        if let Some(Event::Close) = window.poll() { break; }
        let mut buf = [[0i16; 2]; 1024];
        sound.hear(&mut buf);
        let _ = sex_pdx::sys_wait_self_ticks(20);
    }
    sex_pdx::serial_record!("[play.listen.end] row={} mic={}", row, sound.mic());
    sound.listen(false);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // `--thumb` runs hidden for Files and Loom: no window, one picture, then the run ends.
    {
        let mut buf = [0u8; sex_pdx::fs::ARGS_MAX];
        let n = sex_app::files::direct::args(&mut buf);
        let words: Vec<&[u8]> = buf[..n].split(|b| *b == b' ').filter(|w| !w.is_empty()).collect();
        if let Some(status) = thumb::run(&words) { sex_app::launch::exit(status); }
    }
    let mut window = Window::open();
    window.title(b"Qupid");
    let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
    let given = files::args(&mut window, &mut args);
    let words: Vec<&[u8]> = given.split(|b| *b == b' ').filter(|w| !w.is_empty()).collect();
    let number = |w: Option<&&[u8]>| w.and_then(|w| core::str::from_utf8(w).ok()).and_then(|t| t.parse::<u32>().ok());
    if words.is_empty() { library::run(&mut window, &[]); }
    if words.first() == Some(&&b"--library"[..]) { library::run(&mut window, &words[1..]); }
    if matches!(words.first().copied(), Some(b"--addons" | b"--add-repo" | b"--graft" | b"--install")) { kodi::run(&mut window, &words); }
    let file = if words.first() == Some(&&b"--encode-proof"[..]) {
        match encode_proof::run(&mut window, words.get(1).copied().unwrap_or(b"")) {
            Ok(()) => say(&mut window, b"Synthetic encoder proof saved. This is not a desktop recording."),
            Err(why) => fail(&mut window, why),
        }
        None
    } else if words.first() == Some(&&b"--listen"[..]) {
        listen(&mut window, number(words.get(1)).unwrap_or(2));
        None
    } else if words.first() == Some(&&b"--url-file"[..]) {
        let path = words.get(1).copied().unwrap_or(b"");
        let mut buf = alloc::vec![0u8; 4096];
        let read_res = files::read(&mut window, path, &mut buf).or_else(|e| {
            if let Some(stripped) = path.strip_prefix(b"@") {
                files::read(&mut window, stripped, &mut buf)
            } else {
                Err(e)
            }
        });
        match read_res {
            Ok(n) if n > 0 => {
                let raw = core::str::from_utf8(&buf[..n]).unwrap_or("").trim();
                if !raw.is_empty() {
                    let url_bytes = raw.as_bytes();
                    playlist(&mut window, &[url_bytes]);
                } else {
                    fail(&mut window, b"URL file is empty.");
                }
            }
            Ok(_) => fail(&mut window, b"URL file is empty."),
            Err(e) => fail(&mut window, files::message(e)),
        }
        None
    } else if words.first() == Some(&&b"--tone"[..]) {
        tone(&mut window, number(words.get(1)).unwrap_or(440), number(words.get(2)).unwrap_or(sex_app::sound::RATE),
            words.get(3) == Some(&&b"live"[..]));
        None
    } else { words.first().map(|f| f.to_vec()) };
    if file.is_some() { playlist(&mut window, &words); }
    else if !words.first().is_some_and(|w| w.starts_with(b"--")) { fail(&mut window, b"Usage: run qupid @VIDEO.mp4 [@SUBTITLES.srt] [@MORE.mp4 ...], or run qupid --library @FOLDER"); }
    sex_pdx::serial_record!("[play.ready] target={} task={}", window.target, window.task);
    loop {
        if let Event::Close = window.next() {
            sex_pdx::serial_record!("[play.closed] target={} task={}", window.target, window.task);
            window.close()
        }
    }
}
