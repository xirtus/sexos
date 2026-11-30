// SPDX-License-Identifier: GPL-3.0-only
//! Use `run qupid --fullscreen @clip.mp4` to open a movie edge to edge, or press F during playback.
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
//! menu (boost to 300%, equalizer presets, dialogue lift), B toggles a 200% boost. F11 closes. The keyboard's media keys work too, wherever
//! the focus is, while Qupid is the program playing (Shell routes them): play/pause
//! toggles and stop pauses at the start.
#![no_std]
#![no_main]

extern crate alloc;
mod brootlite;
mod viewport;
mod captions;
mod encode_proof;
mod kodi;
mod library;
mod thumb;
mod torrent_file;

use alloc::boxed::Box;
use alloc::string::String;
use captions::Control;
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

const SWINGERS_STORAGE_ERROR: &str = "Swingers could not write the video. Check available disk space and file access.";

/// An HTTP/HTTPS media stream read with byte-range requests (used for `swingers stream`
/// at `http://127.0.0.1:8990/stream` and direct HTTP video links from BrootLite).
struct HttpSource {
    torrent: Option<torrent_file::TorrentFile>,
    local_reads: u32,
    last_report: Option<(u32,u32,u32)>,
    ahead: alloc::collections::VecDeque<HttpPiece>,
    pending: Option<RangeRead>,
    previous: Option<HttpPiece>,
    retry_prefetch_at: u64,
    foreground_ranges: u32,
    prefetched_ranges: u32,
    storage_failed: alloc::rc::Rc<core::cell::Cell<bool>>,
    request_headers: sex_fetch::media_headers::MediaHeaders,
    window: *mut Window,
    url: alloc::string::String,
    len: Option<u64>,
    cache: Vec<u8>,
    cache_at: u64,
}

const HTTP_AHEAD_PIECES: usize = 3;
const HTTP_AHEAD_BYTES: usize = 512 * 1024;

struct HttpPiece {
    at: u64,
    bytes: Vec<u8>,
}

impl HttpPiece {
    fn read(&self, at: u64, out: &mut [u8]) -> Option<usize> {
        let offset = usize::try_from(at.checked_sub(self.at)?).ok()?;
        let data = self.bytes.get(offset..).filter(|data| !data.is_empty())?;
        let n = data.len().min(out.len());
        out[..n].copy_from_slice(&data[..n]);
        Some(n)
    }
}

struct RangeRead {
    ex: sex_app::net::Exchange,
    piece: HttpPiece,
    end: u64,
    /// A validated, identity-encoded response can be read before it finishes.
    streaming: bool,
}

impl HttpSource {
    fn open(window: &mut Window, url: &str, request_headers: sex_fetch::media_headers::MediaHeaders, torrent: Option<torrent_file::TorrentFile>) -> Result<Self, alloc::string::String> {
        let mut source = Self {
            torrent, local_reads: 0, last_report: None,
            ahead: Default::default(),
            pending: None,
            previous: None,
            retry_prefetch_at: 0,
            foreground_ranges: 0,
            prefetched_ranges: 0,
            storage_failed: Default::default(),
            request_headers,
            window,
            url: alloc::string::String::from(url),
            len: None,
            cache: Vec::new(),
            cache_at: 0,
        };
        // A signed media URL can permit GET only. The first piece is both the
        // probe and the decoder's initial data, including after a redirect.
        if source.torrent.is_some() { sex_pdx::serial_record!("[play.torrent.probe]"); }
        source.fetch_piece(0)?;
        // Build a small lead before starting the playback clock. An origin that
        // cannot prefetch must not delay opening beyond this startup allowance.
        let began = sex_pdx::get_ticks();
        while source.torrent.is_none() && source.len.is_some_and(|len| len > source.cache.len() as u64)
            && source.ahead.is_empty() && sex_pdx::get_ticks().saturating_sub(began) < 2000 {
            source.pump_ahead();
            if source.pending.is_none() { break; }
            let window = unsafe { &mut *source.window };
            if window.take_close() { sex_pdx::task_finish(0); }
            let _ = sex_pdx::sys_wait_self_ticks(1);
        }
        Ok(source)
    }

    fn cancel_ahead(&mut self) {
        if let Some(mut pending) = self.pending.take() {
            pending.ex.cancel(unsafe { &mut *self.window });
        }
        self.ahead.clear();
    }

    fn pump_ahead(&mut self) {
        let Some(total) = self.len else { return };
        if self.torrent.is_some() || self.storage_failed.get() || self.ahead.len() >= HTTP_AHEAD_PIECES { return; }
        let now = sex_pdx::get_ticks();
        let window = unsafe { &mut *self.window };
        if self.pending.is_none() {
            if now < self.retry_prefetch_at { return; }
            let at = self.ahead.back().map_or(self.cache_at + self.cache.len() as u64, |p| p.at + p.bytes.len() as u64);
            if at >= total { return; }
            let end = at.saturating_add(HTTP_AHEAD_BYTES as u64 - 1).min(total - 1);
            let range = alloc::format!("bytes={at}-{end}");
            let result = self.request_headers.range_request(&self.url, &range, |req, cookie| {
                sex_app::net::Exchange::start(window, req, cookie, HTTP_AHEAD_BYTES)
            });
            let Ok(ex) = result else { self.retry_prefetch_at = now + 500; return };
            self.pending = Some(RangeRead { ex, piece: HttpPiece { at, bytes: Vec::new() }, end, streaming: false });
        }
        let mut next = self.pending.take().unwrap();
        // One player turn may already have several packets ready. A short time
        // budget keeps drawing and the audio ring fed even on fast loopback.
        for _ in 0..8 {
            let done = match next.ex.poll(window) {
                Ok(done) => done,
                Err(_) => { self.retry_prefetch_at = now + 500; return }
            };
            if !next.streaming {
                if let Some(head) = next.ex.head() {
                    let range = head.get("content-range").and_then(sex_fetch::pieces::content_range);
                    let valid = head.status == 206 && range.is_some_and(|(first, last, len)| {
                        first == next.piece.at && last == next.end && len.is_none_or(|n| n == total)
                    });
                    if !valid {
                        next.ex.cancel(window);
                        self.retry_prefetch_at = now + 500;
                        return;
                    }
                    next.streaming = head.get("content-encoding").is_none_or(|e| e.eq_ignore_ascii_case("identity"))
                        && head.get("content-length").and_then(|s| s.parse::<u64>().ok()) == Some(next.end - next.piece.at + 1);
                }
            }
            if next.streaming && (done || next.ex.idle() == 0) { next.ex.stream(&mut next.piece.bytes); }
            if done {
                if !next.streaming {
                    let Ok(resp) = next.ex.finish() else { self.retry_prefetch_at = now + 500; return };
                    next.piece.bytes = resp.body;
                }
                if next.piece.bytes.len() as u64 == next.end - next.piece.at + 1 {
                    self.prefetched_ranges += 1;
                    self.ahead.push_back(next.piece);
                } else { self.retry_prefetch_at = now + 500; }
                return;
            }
            if next.ex.idle() != 0 || sex_pdx::get_ticks().saturating_sub(now) >= 2 { break; }
        }
        self.pending = Some(next);
    }

    fn fetch_piece(&mut self, at: u64) -> Result<(), alloc::string::String> {

        if self.storage_failed.get() { return Err(SWINGERS_STORAGE_ERROR.into()); }
        let local = self.url.starts_with("http://127.0.0.1:") || self.url.starts_with("http://localhost:");
        let swingers = local && sex_fetch::Url::parse(&self.url).is_ok_and(|u| u.path() == "/stream");
        let deadline = sex_pdx::get_ticks().saturating_add(90_000);
        let attempts = if local { 60 } else { 4 };
        let mut swarm_wait = "";
        let mut last_error = alloc::string::String::new();
        let mut redirects = 0;
        let end = at.saturating_add(CACHE as u64 - 1).min(self.len.unwrap_or(u64::MAX).saturating_sub(1));
        let range = alloc::format!("bytes={at}-{end}");
        let window = unsafe { &mut *self.window };
        let mut attempt = 0;
        while if swingers { sex_pdx::get_ticks() < deadline } else { attempt < attempts } {
            if window.take_close() { sex_pdx::task_finish(0); }
            if let Some(torrent) = &self.torrent {
                let available = torrent.available(at);
                if available > 0 {
                    self.cache.resize(available.min(CACHE as u64) as usize, 0);
                    match files::read_at(window, &torrent.path, at, &mut self.cache) {
                        Ok(n) if n == self.cache.len() => {
                            if self.local_reads == 0 {
                                sex_pdx::serial_record!("[play.torrent.local] first_read={} at={}", n, at);
                            }
                            self.cache_at = at;
                            self.local_reads += 1;
                            return Ok(());
                        }
                        Ok(n) => sex_pdx::serial_record!("[play.torrent.fallback] reason=short_read at={} want={} got={}", at, self.cache.len(), n),
                        Err(code) => sex_pdx::serial_record!("[play.torrent.fallback] reason=file_read code={} at={}", code, at),
                    }
                    self.cache.clear();
                    self.torrent = None;
                }
            }
            let receipt = self.torrent.is_some();
            let url = self.torrent.as_ref().map_or(self.url.as_str(), |t| t.ready_url.as_str());
            if !receipt { self.foreground_ranges += 1; }
            let reply = self.request_headers.range_request(url, &range, |req, cookie| {
                if !swingers { return sex_app::net::request(window, req, cookie, CACHE + 64 * 1024); }
                let mut headers = req.headers.to_vec();
                headers.push(("X-Swingers-Report-Wait", "1"));
                let req = sex_fetch::Request { headers: &headers, ..*req };
                let mut exchange = sex_app::net::Exchange::start(window, &req, cookie, if receipt { sex_pdx::fs::PATH_BYTES + 64 } else { CACHE + 64 * 1024 })?;
                loop {
                    if window.take_close() {
                        exchange.cancel(window);
                        sex_pdx::task_finish(0);
                    }
                    if sex_pdx::get_ticks() >= deadline {
                        exchange.cancel(window);
                        return Err(sex_app::net::Error::TooSlow);
                    }
                    if exchange.poll(window)? { return exchange.finish(); }
                    if exchange.idle() > 0 { let _ = sex_pdx::sys_wait_self_ticks(1); }
                    else { sex_pdx::sys_yield(); }
                }
            });
            match reply {
                Ok(resp) if receipt && resp.head.status == 200 => {
                    let total = self.torrent.as_mut().and_then(|t| t.accept(&resp.body, at, self.len, sex_pdx::fs::PATH_BYTES));
                    if let Some(total) = total { self.len = Some(total); } else {
                        sex_pdx::serial_record!("[play.torrent.fallback] reason=invalid_receipt at={} bytes={}", at, resp.body.len());
                        self.torrent = None;
                    }
                    continue;
                }
                Ok(ref resp) if receipt && !matches!(resp.head.status, 503 | 507) => {
                    sex_pdx::serial_record!("[play.torrent.fallback] reason=http status={}", resp.head.status);
                    self.torrent = None;
                    continue;
                }
                Err(sex_app::net::Error::TooLarge) if receipt => {
                    sex_pdx::serial_record!("[play.torrent.fallback] reason=oversize_receipt");
                    self.torrent = None;
                    continue;
                }
                Ok(resp) if resp.head.is_redirect() => {
                    if redirects >= 6 { return Err("Too many stream redirects.".into()); }
                    let next = resp.head.get("location").and_then(|loc| sex_fetch::join(&self.url, loc))
                        .ok_or("Invalid stream redirect.")?;
                    if !self.request_headers.is_empty() && !sex_fetch::same_http_origin(&self.url, &next) {
                        self.request_headers = Default::default();
                    }
                    self.url = next;
                    redirects += 1;
                    continue;
                }
                Ok(resp) if matches!(resp.head.status, 200 | 206) => {
                    if at == 0 && resp.body.starts_with(b"#EXTM3U") {
                        return Err("This source provides an HLS playlist. Choose a direct video stream.".into());
                    }
                    if resp.head.status == 206 {
                        let (first, last, total) = resp.head.get("content-range")
                            .and_then(sex_fetch::pieces::content_range).ok_or("Missing or invalid stream byte range.")?;
                        if first != at || last > end || last - first + 1 != resp.body.len() as u64 {
                            return Err("Server returned the wrong stream byte range.".into());
                        }
                        if total.is_some() { self.len = total; }
                        self.cache_at = first;
                    } else {
                        self.len = Some(resp.body.len() as u64);
                        self.cache_at = 0;
                    }
                    self.cache = resp.body;
                    return Ok(());
                }
                Ok(resp) if resp.head.status == 416 && at > 0 => {
                    let total = resp.head.get("content-range").and_then(|s| s.strip_prefix("bytes */"))
                        .and_then(|s| s.parse::<u64>().ok()).filter(|n| at >= *n)
                        .ok_or("Server refused the stream byte range.")?;
                    self.len = Some(total);
                    self.cache.clear();
                    return Ok(());
                }
                Ok(resp) if swingers && resp.head.status == 507 => {
                    self.storage_failed.set(true);
                    return Err(SWINGERS_STORAGE_ERROR.into());
                }
                Ok(resp) if swingers && resp.head.status == 503 => {
                    let stage = match resp.head.get("x-swingers-wait") {
                        Some("pieces") => "pieces",
                        _ => "metadata",
                    };
                    if stage != swarm_wait && at == 0 && self.cache.is_empty() {
                        say(window, if stage == "metadata" { b"Waiting for peers to send torrent metadata..." }
                            else { b"Peers found. Waiting for the video data..." });
                    }
                    swarm_wait = stage;
                }
                Ok(resp) => {
                    last_error = alloc::format!("Stream server returned HTTP {}.", resp.head.status);
                    if !local && !matches!(resp.head.status, 408 | 429 | 500..=599) { return Err(last_error); }
                }
                Err(e) => {
                    use sex_app::net::Error;
                    if e == Error::TooLarge { return Err("Stream server returned more than the requested byte range.".into()); }
                    last_error = core::str::from_utf8(sex_app::net::message(e)).unwrap_or("Stream request failed.").into();
                    if matches!(e, Error::Certificate | Error::NotAllowed | Error::Address) { return Err(last_error); }
                }
            }
            attempt += 1;
            if swingers || attempt < attempts { let _ = sex_pdx::sys_wait_self_ticks(100); }
        }
        if swingers {
            return Err(match swarm_wait {
                "metadata" => "No peer supplied torrent metadata within 90 seconds. Try another source.",
                "pieces" => "Peers did not supply the requested video data within 90 seconds. Try another source.",
                _ => "Swingers did not deliver the stream within 90 seconds. Check that the helper is running or try another source.",
            }.into());
        }
        Err(last_error)
    }
}

impl Drop for HttpSource {
    fn drop(&mut self) {
        self.playback_finished();
    }
}

impl Source for HttpSource {
    fn playback_finished(&mut self) {
        self.cancel_ahead();
        let counts = (self.foreground_ranges, self.prefetched_ranges, self.local_reads);
        if self.last_report != Some(counts) {
            sex_pdx::serial_record!("[play.http.ranges] foreground={} prefetched={} local_reads={}", counts.0, counts.1, counts.2);
            self.last_report = Some(counts);
        }
    }
    fn poll(&mut self) -> bool {
        self.pump_ahead();
        self.pending.is_some()
    }

    fn len(&self) -> Option<u64> { self.len }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> Option<usize> {
        if self.len.is_some_and(|total| at >= total) { return Some(0); }
        if at < self.cache_at || at - self.cache_at >= self.cache.len() as u64 {
            if let Some(n) = self.previous.as_ref().and_then(|p| p.read(at, out)) { return Some(n); }
            loop {
                if let Some(i) = self.ahead.iter().position(|p| at >= p.at && at - p.at < p.bytes.len() as u64) {
                    let p = self.ahead.drain(..=i).last()?;
                    self.previous = Some(HttpPiece { at: self.cache_at, bytes: core::mem::replace(&mut self.cache, p.bytes) });
                    self.cache_at = p.at;
                    break;
                }
                let Some(pending) = self.pending.as_ref() else { break };
                if let Some(n) = pending.piece.read(at, out) { return Some(n); }
                if at < pending.piece.at || at > pending.end { break; }
                // Keep the request already in flight. Even at the buffer edge,
                // the decoder can consume the first returned packet immediately.
                self.pump_ahead();
                let window = unsafe { &mut *self.window };
                if window.take_close() { sex_pdx::task_finish(0); }
                if self.pending.as_ref().is_some_and(|p| p.ex.idle() > 0) { let _ = sex_pdx::sys_wait_self_ticks(1); }
            }
            if at < self.cache_at || at - self.cache_at >= self.cache.len() as u64 {
                self.cancel_ahead();
                self.previous = Some(HttpPiece { at: self.cache_at, bytes: core::mem::take(&mut self.cache) });
                self.fetch_piece(at).ok()?;
                if self.len.is_some_and(|total| at >= total) { return Some(0); }
                self.pump_ahead();
            }
        }
        let bytes = self.cache.get((at - self.cache_at) as usize..)?;
        let n = out.len().min(bytes.len());
        out[..n].copy_from_slice(&bytes[..n]);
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
        let Some(id) = font.glyph(ch as u32) else {
            pen += (px_h / 2) * FX;
            prev = None;
            continue;
        };
        if let Some(p) = prev {
            pen += font.kerning(p, id, size);
        }
        let adv = font.advance(id, size);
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
            font.draw(id, size, sub, asc + FX, gw, line_h, &mut acc[..slen], &mut glyph[..gw * line_h]);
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
        prev = Some(id);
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
struct Subs { label: String, track: sex_media::subtitles::Track, painter: captions::Painter, on: bool, text: alloc::string::String }

/// How one item of the playlist ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome { Ended, Next, Previous, Closed }

/// What is drawn over the picture besides the picture: subtitles, and the controls
/// (state, time, place in the playlist, speed) for a moment after each key and while
/// paused.
struct Ui {
    viewport: viewport::Viewport,
    subs: Option<Subs>,
    controls: Option<captions::Painter>,
    controls_until: u64,
    controls_hovered: bool,
    hover: Option<Control>,
    drag: Option<Control>,
    menu: Option<Control>,
    focus: usize,
    audio_labels: Vec<String>,
    subtitle_labels: Vec<String>,
    embedded_painter: Option<captions::Painter>,
    embedded_text: String,
    volume: u8,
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

impl Ui {
    fn menu_view(&self, player: &Player) -> Option<captions::TrackMenu<'_>> {
        let (title, labels, selected) = match self.menu? {
            Control::Audio => ("Audio tracks", &self.audio_labels, player.audio_tracks().1),
            Control::Captions => {
                let sidecar = self.subs.is_some() as usize;
                let selected = if self.subs.as_ref().is_some_and(|s| s.on) { 1 }
                    else { player.subtitle_track().map_or(0, |n| 1 + sidecar + n) };
                ("Subtitles", &self.subtitle_labels, Some(selected))
            }
            _ => return None,
        };
        Some(captions::TrackMenu { title, labels, selected, focus: self.focus })
    }

    fn choose_track(&mut self, player: &mut Player, row: usize) {
        match self.menu {
            Some(Control::Audio) if row < self.audio_labels.len() => {
                let ok = player.audio_tracks().1 == Some(row) || player.set_audio_track(row).is_ok();
                sex_pdx::serial_record!("[play.audio.track] track={} of={} ok={}", row, self.audio_labels.len(), ok as u8);
            }
            Some(Control::Captions) if row < self.subtitle_labels.len() => {
                let sidecar = self.subs.is_some() as usize;
                let embedded = row.checked_sub(1 + sidecar);
                if player.set_subtitle_track(embedded).is_ok() {
                    if let Some(subs) = self.subs.as_mut() { subs.on = row == 1; }
                    sex_pdx::serial_record!("[play.subtitles] on={} track={}", (row != 0) as u8, row);
                }
            }
            _ => {}
        }
        self.menu = None;
    }

    fn volume(&mut self, player: &mut Player, percent: u32) {
        self.volume = percent.min(100) as u8;
        self.muted = false;
        player.set_volume(self.volume);
        player.set_muted(false);
        sex_pdx::serial_record!("[play.volume] percent={}", self.volume);
    }

    fn mute(&mut self, player: &mut Player) {
        self.muted = !self.muted;
        player.set_muted(self.muted);
        sex_pdx::serial_record!("[qupid.muted] {}", self.muted as u8);
    }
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

fn display_aspect(player: &Player) -> (u64, u64) {
    let info = player.info();
    (u64::from(info.width) * u64::from(info.sample_aspect.0), u64::from(info.height) * u64::from(info.sample_aspect.1))
}

struct Still {
    pixels: Vec<u32>,
    size: (usize, usize),
    aspect: (u64, u64),
}

impl Still {
    fn show(&self, window: &mut Window) {
        let (w, h) = window.size();
        if viewport::Viewport::default().draw(window.frame(w,h), (w,h), &self.pixels, self.size, self.aspect) {
            window.show_frame(w,h);
        }
    }
}

/// The current picture with subtitles and controls over it.
fn present(window: &mut Window, player: &mut Player, ui: &mut Ui, at_ms: i64) {
    let (w, h) = window.size();
    let fullscreen = window.fullscreen();
    let pixels = window.frame(w, h);
    if !ui.viewport.draw(pixels, (w, h), player.picture(), player.size(), display_aspect(player)) {
        return;
    }
    let showing = (player.paused() && !player.ended()) || ui.controls_hovered || ui.drag.is_some() || ui.menu.is_some() || sex_pdx::get_ticks() < ui.controls_until;
    // Captions sit above the controls band while it shows, never under it.
    let reserve = match (ui.controls.as_ref(), showing) { (Some(c), true) => c.controls_band(h), _ => 0 };
    if let Some(s) = ui.subs.as_mut().filter(|s| s.on) {
        let mut text = core::mem::take(&mut s.text);
        s.track.at(at_ms.max(0) as u64, &mut text);
        if text != s.painter.shown {
            sex_pdx::serial_record!("[play.caption] at_ms={} text={}", at_ms, text.replace('\n', " / "));
            s.painter.shown.clone_from(&text);
        }
        s.painter.draw(pixels, w, h, &text, reserve);
        s.text = text;
    }
    if player.subtitle_track().is_some() {
        player.embedded_subtitle_at(at_ms.max(0) as u64, &mut ui.embedded_text);
        if let Some(painter) = ui.embedded_painter.as_mut() {
            if painter.shown != ui.embedded_text {
                sex_pdx::serial_record!("[play.caption] at_ms={} text={}", at_ms, ui.embedded_text.replace('\n', " / "));
                painter.shown.clone_from(&ui.embedded_text);
            }
            painter.draw(pixels, w, h, &ui.embedded_text, reserve);
        }
    }
    if showing && ui.controls.is_some() {
        use core::fmt::Write;
        let mut text = alloc::string::String::new();
        text.push_str(if player.paused() { "Paused  " } else { "Playing  " });
        let total = player.duration_ms();
        let at = match ui.drag { Some(Control::Seek(n)) => total.saturating_mul(u64::from(n)) / 1000,
            _ if player.ended() => total, _ => at_ms.max(0) as u64 };
        let time_start = text.len();
        clock(&mut text, at);
        if total > 0 { text.push_str(" / "); clock(&mut text, total); }
        if ui.item.1 > 1 { let _ = write!(text, "   {} of {}", ui.item.0 + 1, ui.item.1); }
        if player.speed() != 100 { let _ = write!(text, "   {}%", player.speed()); }
        let progress = at.min(total).saturating_mul(1000).checked_div(total).unwrap_or(0);
        let mut painter = ui.controls.take().unwrap();
        let menu = ui.menu_view(player);
        painter.controls(pixels, w, h, &captions::Transport { time: &text[time_start..], progress: progress as u32,
            paused: player.paused() || player.ended(), seekable: total > 0, volume: u32::from(ui.volume),
            muted: ui.muted, captions_available: ui.subtitle_labels.len() > 1,
            captions_on: ui.subs.as_ref().is_some_and(|s| s.on) || player.subtitle_track().is_some(),
            audio_tracks: ui.audio_labels.len(), fullscreen, hover: ui.hover, menu: menu.as_ref() });
        ui.controls = Some(painter);
        let c = ui.controls.as_mut().unwrap();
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
        if !text.is_empty() { c.card(pixels, w, h, &text); }
    }
    ui.drawn_ms = at_ms;
    window.show_frame(w, h);
}

fn set_fullscreen(window: &Window, enabled: bool) {
    let delivered = window.request_fullscreen(enabled);
    sex_pdx::serial_record!("[play.fullscreen.request] enabled={} delivered={}", enabled as u8, delivered as u8);
}

fn toggle_pause(player: &mut Player) {
    if player.paused() || player.ended() { player.play() } else { player.pause() }
    sex_pdx::serial_record!("[play.paused] {}", player.paused() as u8);
}

/// Handles keys and close; an outcome when this item is done.
fn keys(window: &mut Window, player: &mut Player, ui: &mut Ui) -> Option<Outcome> {
    let mut any = false;
    let mut resized = false;
    while let Some(e) = window.poll() {
        match e {
            Event::Resize { .. } => resized = true,
            Event::Pointer(p) => {
                use sex_pdx::app_pointer::Kind;
                let (w, h) = window.size();
                if p.kind == Kind::Leave {
                    ui.controls_hovered = false;
                    any |= ui.hover.take().is_some();
                    continue;
                }
                let Some(c) = ui.controls.as_ref() else { continue };
                let hit = c.control_hit(w, h, p.x, p.y);
                let choice = ui.menu_view(player).and_then(|menu| c.menu_hit(w, h, p.x, p.y, &menu));
                ui.controls_hovered = p.y >= 0 && (p.y as usize) >= h.saturating_sub(c.controls_band(h)) && (p.y as usize) < h;
                any |= ui.hover != hit || sex_pdx::get_ticks() >= ui.controls_until;
                ui.hover = hit;
                ui.controls_until = sex_pdx::get_ticks() + CONTROLS_MS;
                if let Some(control) = ui.drag {
                    let value = c.drag_value(w, h, p.x, control);
                    let released = p.kind == (Kind::Up { button: 0 }) || (p.kind == Kind::Move && p.buttons & 1 == 0);
                    ui.drag = if released { None } else { Some(value) };
                    any |= value != control || released;
                    match value {
                        Control::Volume(n) if n != u32::from(ui.volume) || ui.muted => ui.volume(player, n),
                        Control::Seek(n) if released => {
                            let to = player.duration_ms().saturating_mul(u64::from(n)) / 1000;
                            sex_pdx::serial_record!("[play.seek] to_ms={}", to);
                            let replay = player.ended();
                            player.seek(to);
                            if replay { player.play(); }
                        }
                        _ => {}
                    }
                    continue;
                }
                if p.kind == Kind::Move {
                    if let Some(row) = choice { any |= ui.focus != row; ui.focus = row; }
                }
                if p.kind != (Kind::Down { button: 0 }) { continue; }
                any = true;
                if let Some(row) = choice { ui.choose_track(player, row); continue; }
                if ui.menu.is_some() && ui.menu != hit { ui.menu = None; }
                match hit {
                    Some(Control::Toggle) => toggle_pause(player),
                    Some(Control::Fullscreen) => set_fullscreen(window, !window.fullscreen()),
                    Some(control @ Control::Seek(_)) if player.duration_ms() > 0 => { ui.drag = Some(control); }
                    Some(control @ Control::Volume(n)) => { ui.drag = Some(control); ui.volume(player,n); }
                    Some(Control::Mute) => ui.mute(player),
                    Some(control @ (Control::Captions | Control::Audio)) => {
                        let enabled = if control == Control::Audio { !ui.audio_labels.is_empty() } else { ui.subtitle_labels.len() > 1 };
                        if enabled {
                            ui.menu = if ui.menu == Some(control) { None } else { Some(control) };
                            ui.focus = ui.menu_view(player).and_then(|m| m.selected).unwrap_or(0);
                            sex_pdx::serial_record!("[play.track.menu] control={:?} open={}", control, ui.menu.is_some() as u8);
                        }
                    }
                    _ => {}
                }
            }
            Event::Close => return Some(Outcome::Closed),
            Event::Key(k) => {
                any = true;
                if k.code == 0x21 || (k.code == 0x01 && window.fullscreen()) {
                    set_fullscreen(window, k.code != 0x01 && !window.fullscreen());
                    continue;
                }
                if let Some(menu) = ui.menu_view(player) {
                    let n = menu.labels.len();
                    match k.code {
                        0x48 | 0x67 => { ui.focus = ui.focus.saturating_sub(1); continue; }
                        0x50 | 0x6C => { ui.focus = (ui.focus + 1).min(n.saturating_sub(1)); continue; }
                        0x1C => { ui.choose_track(player, ui.focus); continue; }
                        0x01 => { ui.menu = None; continue; }
                        _ => {}
                    }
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
                    toggle_pause(player);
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
                    ui.mute(player);
                }
                // N and the next key: the next item; P and the previous key: back to
                // this item's start, or the item before when near its start.
                0x31 | sex_pdx::app_key::KEY_NEXT => return Some(Outcome::Next),
                0x19 | sex_pdx::app_key::KEY_PREVIOUS => {
                    if player.time_ms() < 3000 && ui.item.0 > 0 { return Some(Outcome::Previous); }
                    player.seek(0);
                }
                // S: subtitles on or off.
                0x1F if ui.subtitle_labels.len() > 1 => {
                    ui.menu = Some(Control::Captions);
                    let current = ui.menu_view(player).and_then(|m| m.selected).unwrap_or(0);
                    ui.choose_track(player, if current == 0 { 1 } else { 0 });
                }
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
    }
    if any || resized {
        let at = player.time_ms();
        present(window, player, ui, at);
    }
    None
}

struct Played { still: Option<Still>, pictures: u32, sound_frames: u64, outcome: Outcome, at_ms: i64, duration_ms: u64 }

/// Plays the stream from `start_ms`; returns what was shown and heard and how it
/// ended, or FFmpeg's error. `progress` is called now and then with the time, to save it.
fn play(window: &mut Window, src: Box<dyn Source>, ui: &mut Ui, start_ms: u64, final_item: bool, progress: &mut dyn FnMut(&mut Window, u64, u64)) -> Result<Played, sex_media::Error> {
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
    ui.drag = None;
    ui.menu = None;
    ui.hover = None;
    ui.controls_hovered = false;
    ui.audio_labels = player.audio_track_labels();
    ui.subtitle_labels = alloc::vec![String::from("Off")];
    if let Some(sidecar) = &ui.subs { ui.subtitle_labels.push(sidecar.label.clone()); }
    let embedded = player.subtitle_track_labels();
    ui.embedded_painter = if embedded.is_empty() { None } else { captions::Painter::new() };
    ui.subtitle_labels.extend(embedded);
    player.set_volume(ui.volume);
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
    let mut saved_at = sex_pdx::get_ticks();
    let mut flash = false;
    let outcome = 'playing: loop {
        if let Some(o) = keys(window, &mut player, ui) { break o; }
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
        if sex_pdx::get_ticks() - saved_at > 5000 {
            saved_at = sex_pdx::get_ticks();
            let at = player.time_ms().max(0) as u64;
            progress(window, at, player.duration_ms());
        }
        match player.step() {
            Step::Picture { n, at_ms } => {
                if n == 0 { ui.controls_until = sex_pdx::get_ticks() + CONTROLS_MS; }
                // Display still reads the other page: drop this picture rather than
                // hold up decoding and sound until it is done.
                if player.paused() || window.ready() { present(window, &mut player, ui, at_ms); }
                // A picture that turns bright in the middle is logged with the tick it
                // was shown at: the A/V sync gate lines these up with its beeps.
                let mid = player.picture().get((h / 2) * w + w / 2).copied().unwrap_or(0);
                let bright = (mid >> 16 & 0xFF) + (mid >> 8 & 0xFF) + (mid & 0xFF) > 600;
                if bright && !flash { sex_pdx::serial_record!("[play.flash] at_ms={} tick={} played={}", at_ms, sex_pdx::get_ticks(), player.played()); }
                flash = bright;
                if n < 3 || n % 10 == 0 || player.paused() {
                    let px = player.picture();
                    let hash = px.iter().fold(0xcbf2_9ce4_8422_2325u64, |a, &p| (a ^ p as u64).wrapping_mul(0x100_0000_01b3));
                    sex_pdx::serial_record!("[play.frame] n={} at_ms={} hash={:016x} probe={:06x}", n, at_ms, hash, px[(h / 2) * w + 3 * w / 4] & 0xFF_FFFF);
                }
            }
            Step::Wait { ms } => {
                let until = sex_pdx::get_ticks().saturating_add(ms.clamp(1, 16));
                while sex_pdx::get_ticks() < until {
                    let pending = player.poll_sources();
                    let left = until.saturating_sub(sex_pdx::get_ticks());
                    if left > 0 { let _ = sex_pdx::sys_wait_self_ticks(if pending { 1 } else { left }); }
                }
            }
            Step::Paused => {
                // Controls fade a moment after the last key even while paused.
                let _ = sex_pdx::sys_wait_self_ticks(30);
            }
            Step::Ended if final_item && !player.picture().is_empty() && player.error().is_none() => {
                sex_pdx::serial_record!("[play.done] frames={} ms={} w={} h={} sound_frames={} played={} late_ms={}",
                    player.shown, sex_pdx::get_ticks() - begun, w, h, player.heard, player.played(), player.late_ms);
                progress(window, 0, player.duration_ms());
                sex_pdx::serial_record!("[play.playlist.done] items={}", ui.item.1);
                sex_pdx::serial_record!("[play.ready] target={} task={}", window.target, window.task);
                ui.controls_until = 0;
                let end = player.duration_ms() as i64;
                present(window, &mut player, ui, end);
                while player.ended() {
                    if let Some(outcome) = keys(window, &mut player, ui) { break 'playing outcome; }
                    if ui.controls_until != 0 && sex_pdx::get_ticks() >= ui.controls_until && !ui.controls_hovered {
                        ui.controls_until = 0;
                        present(window, &mut player, ui, end);
                    }
                    if player.ended() { let _ = sex_pdx::sys_wait_self_ticks(30); }
                }
                sex_pdx::serial_record!("[play.replay] at_ms={}", player.time_ms());
            }
            Step::Ended => break Outcome::Ended,
        }
    };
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
    let still = (final_item && outcome == Outcome::Ended && !player.picture().is_empty()).then(|| Still {
        pixels: player.picture().to_vec(), size: player.size(), aspect: display_aspect(&player),
    });
    Ok(Played { still, pictures: player.shown, sound_frames: player.heard, outcome, at_ms, duration_ms: player.duration_ms() })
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
        let ok = files::write(window, RESUME_FILE, &out).is_ok();
        sex_pdx::serial_record!("[play.resume.saved] ms={} kept={} ok={}", ms, keep as u8, ok as u8);
    }
}

fn is_subtitles(w: &[u8]) -> bool {
    [&b".srt"[..], b".ass", b".ssa"].iter().any(|e| w.len() > e.len() && w[w.len() - e.len()..].eq_ignore_ascii_case(e))
}

/// Plays the playlist: each video, with the subtitle file named right after it.
fn playlist(window: &mut Window, words: &[&[u8]], headers: &sex_fetch::media_headers::MediaHeaders, torrent_dir: Option<&[u8]>) -> Option<Still> {
    let mut still = None;
    let mut items: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    for w in words.iter().copied().filter(|w| !w.starts_with(b"--")) {
        match items.last_mut() {
            Some(last) if is_subtitles(w) && last.1.is_none() => last.1 = Some(w.to_vec()),
            _ => items.push((w.to_vec(), None)),
        }
    }
    if items.is_empty() { fail(window, b"Usage: run qupid @VIDEO.mp4 [@SUBTITLES.srt] [@MORE.mp4 ...], or run qupid --library @FOLDER"); return None; }
    let mut resume = Resume::load(window);
    let mut ui = Ui { viewport: Default::default(), subs: None, controls: captions::Painter::new(), controls_until: 0, controls_hovered: false, hover: None, drag: None, menu: None, focus: 0, volume: 100,
        audio_labels: Vec::new(), subtitle_labels: Vec::new(), embedded_text: String::new(), embedded_painter: None, item: (0, items.len()), drawn_ms: 0,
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
        let label = core::str::from_utf8(path).unwrap_or("?");
        let is_http = sex_fetch::is_http_url(label);
        sex_pdx::serial_record!("[play.item] n={} of={} file={}", i, items.len(), if is_http { "(web stream)" } else { label });
        let mut stream_storage_failed = None;
        let (src, start): (Box<dyn Source>, u64) = if is_http {
            say(window, b"Buffering stream...");
            let url = core::str::from_utf8(path).unwrap_or("");
            let torrent = torrent_dir.and_then(|dir| torrent_file::TorrentFile::new(dir, url));
            match HttpSource::open(window, url, if i == 0 { headers.clone() } else { Default::default() }, torrent) {
                Ok(hs) => {
                    stream_storage_failed = Some(hs.storage_failed.clone());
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
                Some(Subs { label: String::from_utf8_lossy(file.rsplit(|b| *b == b'/').next().unwrap_or(&file)).trim_start_matches('@').into(), track, painter: captions::Painter::new()?, on: true, text: alloc::string::String::new() })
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
        match play(unsafe { &mut *wp }, src, &mut ui, start, i + 1 == items.len(), &mut save) {
            _ if stream_storage_failed.is_some_and(|failed| failed.get()) => {
                fail(window, SWINGERS_STORAGE_ERROR.as_bytes());
            }
            Ok(p) => {
                still = p.still;
                // Where it was left; an item played to its end starts afresh next time.
                let at = if p.outcome == Outcome::Ended { 0 } else { p.at_ms.max(0) as u64 };
                if !is_http { resume.set(window, path, at, p.duration_ms); }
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
    if let Some(last) = &still { last.show(window); }
    sex_pdx::serial_record!("[play.playlist.done] items={}", items.len());
    still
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
    if sex_fetch::is_http_url(text) { return None; }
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

fn read_stream_url(window: &mut Window, path: &[u8], request_file: bool) -> Result<(alloc::string::String, sex_fetch::media_headers::MediaHeaders), &'static [u8]> {
    // Provider responses are bounded at 768 KiB. Keep the complete signed URL
    // or report an error rather than opening a silently truncated address.
    let (path, len) = match files::size(window, path) {
        Ok(n) => (path, n),
        Err(e) => {
            let legacy = path.strip_prefix(b"@").ok_or_else(|| files::message(e))?;
            (legacy, files::size(window, legacy).map_err(files::message)?)
        }
    };
    if len > 1024 * 1024 { return Err(b"Stream URL exceeds 1 MiB."); }
    let mut data = alloc::vec![0; len as usize];
    let n = files::read(window, path, &mut data).map_err(files::message)?;
    if n != data.len() { return Err(b"Stream URL file changed while opening."); }
    let text = core::str::from_utf8(&data).map_err(|_| &b"Invalid stream URL encoding."[..])?;
    let (headers, url) = if request_file {
        sex_fetch::media_headers::MediaHeaders::decode_file(text).ok_or(&b"Invalid stream request file."[..])?
    } else { (Default::default(), text.trim()) };
    if !sex_fetch::is_http_url(url) { return Err(b"Expected an HTTP or HTTPS stream URL."); }
    Ok((alloc::string::String::from(url), headers))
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
    let args: Vec<&[u8]> = given.split(|b| *b == b' ').filter(|w| !w.is_empty()).collect();
    let words = if args.first().copied() == Some(b"--fullscreen") {
        window.request_fullscreen(true);
        &args[1..]
    } else {
        args.as_slice()
    };
    let number = |w: Option<&&[u8]>| w.and_then(|w| core::str::from_utf8(w).ok()).and_then(|t| t.parse::<u32>().ok());
    if words.is_empty() { library::run(&mut window, &[]); }
    if words.first() == Some(&&b"--library"[..]) { library::run(&mut window, &words[1..]); }
    if matches!(words.first().copied(), Some(b"--addons" | b"--add-repo" | b"--graft" | b"--install")) { kodi::run(&mut window, &words); }
    let mut still = None;
    let file = if words.first() == Some(&&b"--encode-proof"[..]) {
        match encode_proof::run(&mut window, words.get(1).copied().unwrap_or(b"")) {
            Ok(()) => say(&mut window, b"Synthetic encoder proof saved. This is not a desktop recording."),
            Err(why) => fail(&mut window, why),
        }
        None
    } else if words.first() == Some(&&b"--listen"[..]) {
        listen(&mut window, number(words.get(1)).unwrap_or(2));
        None
    } else if words.first().copied() == Some(b"--torrent-dir") {
        if let [_, dir, url] = words {
            if core::str::from_utf8(url).ok().and_then(|url| torrent_file::TorrentFile::new(dir, url)).is_some() {
                still = playlist(&mut window, &[url], &Default::default(), Some(dir));
            } else { fail(&mut window, b"Invalid torrent directory or stream address."); }
        } else { fail(&mut window, b"Missing torrent directory or stream address."); }
        None
    } else if matches!(words.first().copied(), Some(b"--url-file" | b"--request-file")) {
        let path = words.get(1).copied().unwrap_or(b"");
        let url = read_stream_url(&mut window, path, words.first().copied() == Some(b"--request-file"));
        if words.get(2).copied() == Some(b"--consume") && path.starts_with(b"@/data/brootlite/stream-") {
            let _ = files::remove(&mut window, path);
        }
        match url {
            Ok((url, headers)) => still = playlist(&mut window, &[url.as_bytes()], &headers, None),
            Err(why) => fail(&mut window, why),
        }
        None
    } else if words.first() == Some(&&b"--tone"[..]) {
        tone(&mut window, number(words.get(1)).unwrap_or(440), number(words.get(2)).unwrap_or(sex_app::sound::RATE),
            words.get(3) == Some(&&b"live"[..]));
        None
    } else { words.first().map(|f| f.to_vec()) };
    if file.is_some() { still = playlist(&mut window, &words, &Default::default(), None); }
    else if !words.first().is_some_and(|w| w.starts_with(b"--")) { fail(&mut window, b"Usage: run qupid @VIDEO.mp4 [@SUBTITLES.srt] [@MORE.mp4 ...], or run qupid --library @FOLDER"); }
    sex_pdx::serial_record!("[play.ready] target={} task={}", window.target, window.task);
    loop {
        let event = window.next();
        if matches!(event, Event::Resize { .. }) {
            if let Some(last) = &still { last.show(&mut window); }
        }
        if let Event::Close = event {
            sex_pdx::serial_record!("[play.closed] target={} task={}", window.target, window.task);
            window.close()
        }
    }
}
