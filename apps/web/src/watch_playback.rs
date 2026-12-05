// SPDX-License-Identifier: GPL-3.0-only
//! SexOS watch documents play YouTube on the device itself: YouTube's public player
//! answer names signed H.264 and AAC sources (or, live, an HLS playlist of MPEG-TS
//! segments) and the browser reads them directly. No helper machine is involved. A
//! bridge named explicitly (`--watch-bridge=` or `watch-bridge.txt`) may still supply
//! the watch page's data. The browser owns playback and its sound ring.
use alloc::{
    boxed::Box,
    collections::VecDeque,
    format,
    rc::Rc,
    string::{String, ToString},
    vec::Vec,
};
use core::cell::RefCell;
use sex_app::{files, net, Window};
use sex_media::{Decoder, Source};

const PIECE: u64 = 256 * 1024;
const CACHE: usize = 4 * 1024 * 1024;
const AHEAD: u64 = 192 * 1024;
const LIVE_AHEAD: u64 = 96 * 1024;
const PREFETCH: u64 = 2 * PIECE;
const RETRY_LIMIT: u8 = 8;

fn valid_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn bridge(window: &mut Window) -> Option<String> {
    let mut args = [0; sex_pdx::fs::ARGS_MAX];
    if let Some(address) = core::str::from_utf8(files::args(window, &mut args))
        .ok()
        .and_then(|args| {
            args.split_ascii_whitespace()
                .find_map(|arg| arg.strip_prefix("--watch-bridge="))
        })
    {
        return origin(address);
    }
    let mut data = [0u8; 256];
    for path in [
        &b"watch-bridge.txt"[..],
        b"Kaleidoscope/watch-bridge.txt",
        b"@/bin/kaleidoscope-watch-bridge.txt",
    ] {
        let Ok(n) = files::read(window, path, &mut data) else {
            continue;
        };
        let text = core::str::from_utf8(&data[..n]).ok()?.trim();
        return origin(text.trim_end_matches('/'));
    }
    None
}

fn origin(address: &str) -> Option<String> {
    let address = address.trim_end_matches('/');
    if address.contains(['@', '?', '#', '\\']) || address.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let parsed = sex_fetch::Url::parse(address).ok()?;
    (parsed.target == "/" && parsed.origin() == address).then(|| parsed.origin())
}

pub fn watch_document(window: &mut Window, id: &str) -> Option<String> {
    if !valid_id(id) {
        return None;
    }
    Some(format!("{}/watch/{id}.html", bridge(window)?))
}

pub fn source(_window: &mut Window, id: &str, live: bool) -> Option<String> {
    if !valid_id(id) {
        return None;
    }
    Some(format!(
        "kaleidoscope-watch:{}/{}",
        if live { "live" } else { "video" },
        id
    ))
}

struct Chunk {
    start: u64,
    bytes: Vec<u8>,
}

impl Chunk {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

struct Cache {
    pieces: VecDeque<Chunk>,
    bytes: usize,
    total: Option<u64>,
    hint: u64,
    wanted: Option<u64>,
    live: bool,
}

impl Cache {
    fn new(live: bool, total: Option<u64>) -> Self {
        Self {
            pieces: VecDeque::new(),
            bytes: 0,
            total,
            hint: 0,
            wanted: Some(0),
            live,
        }
    }

    fn find(&self, at: u64) -> Option<&Chunk> {
        self.pieces
            .iter()
            .find(|chunk| chunk.start <= at && at < chunk.end())
    }

    fn reach(&self, at: u64) -> u64 {
        let mut end = at;
        while let Some(chunk) = self.find(end) {
            end = chunk.end();
        }
        end
    }

    fn want(&mut self, at: u64) {
        if self.total.is_none_or(|total| at < total) {
            self.wanted = Some(at);
        }
    }

    fn insert(&mut self, start: u64, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(index) = self.pieces.iter().position(|chunk| chunk.start == start) {
            self.bytes -= self.pieces.remove(index).unwrap().bytes.len();
        }
        self.bytes += bytes.len();
        self.pieces.push_back(Chunk { start, bytes });
        while self.bytes > CACHE && self.pieces.len() > 2 {
            // Keep the container header and the pieces around the current read.
            let furthest = self
                .pieces
                .iter()
                .enumerate()
                .filter(|(_, chunk)| chunk.start != 0 && chunk.start != start)
                .max_by_key(|(_, chunk)| chunk.start.abs_diff(self.hint))
                .map(|(index, _)| index)
                .unwrap_or(0);
            self.bytes -= self.pieces.remove(furthest).unwrap().bytes.len();
        }
    }

    fn needed(&mut self) -> Option<u64> {
        if let Some(at) = self.wanted.take() {
            let start = if self.live { at } else { at / PIECE * PIECE };
            if self.find(at).is_none() && self.total.is_none_or(|total| start < total) {
                return Some(start);
            }
        }
        let edge = self.reach(self.hint);
        (edge - self.hint < PREFETCH && self.total.is_none_or(|total| edge < total)).then_some(edge)
    }
}

struct BufferedSource(Rc<RefCell<Cache>>);

impl Source for BufferedSource {
    fn len(&self) -> Option<u64> {
        self.0.borrow().total
    }

    fn read_at(&mut self, at: u64, out: &mut [u8]) -> Option<usize> {
        let mut cache = self.0.borrow_mut();
        cache.hint = at;
        if let Some(chunk) = cache.find(at) {
            let offset = (at - chunk.start) as usize;
            let n = out.len().min(chunk.bytes.len() - offset);
            out[..n].copy_from_slice(&chunk.bytes[offset..offset + n]);
            return Some(n);
        }
        if cache.total.is_some_and(|total| at >= total) {
            return Some(0);
        }
        cache.want(at);
        None
    }

    fn available(&self, at: u64) -> u64 {
        let mut cache = self.0.borrow_mut();
        cache.hint = at;
        let edge = cache.reach(at);
        if cache.total.is_some_and(|total| edge >= total) {
            return u64::MAX;
        }
        if edge == at {
            cache.want(at);
        }
        edge - at
    }

    fn ahead(&self) -> u64 {
        if self.0.borrow().live {
            LIVE_AHEAD
        } else {
            AHEAD
        }
    }

    fn growing(&self) -> bool {
        self.0.borrow().live
    }
}

struct Request {
    at: u64,
    exchange: net::Exchange,
}

struct Remote {
    url: String,
    request: Option<Request>,
    retry_at: u64,
    retries: u8,
}

impl Remote {
    fn start(&self, window: &mut Window, at: u64, _live: bool) -> Result<Request, net::Error> {
        let length = PIECE;
        let range = format!("bytes={at}-{}", at + length - 1);
        let headers = [("Range", range.as_str())];
        let request = sex_fetch::Request {
            method: "GET",
            url: &self.url,
            headers: &headers,
            body: &[],
            trusted_origin: false,
            referrer: None,
        };
        let exchange = net::Exchange::start(window, &request, None, PIECE as usize)?;
        Ok(Request { at, exchange })
    }

    fn cancel(&mut self, window: &mut Window) {
        if let Some(mut request) = self.request.take() {
            request.exchange.cancel(window);
        }
    }

    fn retry(&mut self, cache: &mut Cache, at: u64, message: &str) -> Result<(), String> {
        self.retries += 1;
        if self.retries > RETRY_LIMIT {
            return Err(message.into());
        }
        self.retry_at = sex_pdx::get_ticks().saturating_add(150);
        cache.want(at);
        Ok(())
    }

    fn pump(&mut self, window: &mut Window, cache: &Rc<RefCell<Cache>>) -> Result<(), String> {
        if self.request.as_ref().is_some_and(|request| {
            cache
                .borrow()
                .wanted
                .is_some_and(|at| at < request.at || at >= request.at + PIECE)
        }) {
            self.cancel(window);
            self.retries = 0;
            self.retry_at = 0;
        }
        if self.request.is_none() {
            if sex_pdx::get_ticks() < self.retry_at {
                return Ok(());
            }
            let Some(at) = cache.borrow_mut().needed() else {
                return Ok(());
            };
            let live = cache.borrow().live;
            match self.start(window, at, live) {
                Ok(request) => self.request = Some(request),
                Err(error) => {
                    let message = core::str::from_utf8(net::message(error))
                        .unwrap_or("Media connection failed.");
                    return self.retry(&mut cache.borrow_mut(), at, message);
                }
            }
        }
        let request = self.request.as_mut().unwrap();
        let begun = sex_pdx::get_ticks();
        let result = loop {
            match request.exchange.poll(window) {
                Ok(false) if request.exchange.idle() == 0 && sex_pdx::get_ticks() - begun < 3 => {}
                Ok(false) => return Ok(()),
                result => break result,
            }
        };
        let request = self.request.take().unwrap();
        let response = result.and_then(|_| request.exchange.finish());
        let mut cache = cache.borrow_mut();
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let message =
                    core::str::from_utf8(net::message(error)).unwrap_or("Media download failed.");
                return self.retry(&mut cache, request.at, message);
            }
        };
        if response.head.status == 416 && cache.live {
            if let Some(size) = response
                .head
                .get("content-range")
                .and_then(|range| range.strip_prefix("bytes */"))
                .and_then(|size| size.parse().ok())
            {
                cache.total = Some(size);
                return Ok(());
            }
        }
        if matches!(response.head.status, 301 | 302 | 303 | 307 | 308) {
            // Googlevideo moves a range to another server now and then.
            let moved = response
                .head
                .get("location")
                .filter(|l| sex_fetch::Url::parse(l).is_ok_and(|u| u.secure))
                .map(String::from);
            if let Some(location) = moved {
                self.url = location;
                return self.retry(&mut cache, request.at, "The media server moved.");
            }
        }
        if response.head.status == 503 || response.head.status == 408 {
            return self.retry(
                &mut cache,
                request.at,
                "The media server stopped sending bytes.",
            );
        }
        if response.head.status != 206 {
            return Err(format!(
                "Media server returned HTTP {}.",
                response.head.status
            ));
        }
        let (start, end, total) = response
            .head
            .get("content-range")
            .and_then(sex_fetch::pieces::content_range)
            .ok_or_else(|| "The media server returned an invalid range.".to_string())?;
        if start != request.at
            || end.checked_sub(start).and_then(|n| n.checked_add(1))
                != Some(response.body.len() as u64)
        {
            return Err("The media server returned the wrong bytes.".into());
        }
        if let Some(total) = total {
            if cache.total.is_some_and(|old| old != total) {
                return Err("The media changed during playback.".into());
            }
            cache.total = Some(total);
        }
        if start < 2 * PIECE {
            sex_pdx::serial_record!(
                "[web.watch.range] start={} end={} total={} live={}",
                start,
                end,
                total.map_or(-1, |t| t as i64),
                cache.live as u8
            );
        }
        cache.insert(start, response.body);
        self.retries = 0;
        Ok(())
    }
}

/// A live stream: the HLS playlist's MPEG-TS segments joined into one growing byte
/// stream for the decoder.
struct Hls {
    playlist: String,
    next_seq: Option<u64>,
    queue: VecDeque<(u64, String)>,
    ended: bool,
    offset: u64,
    refresh_at: u64,
    request: Option<(Option<u64>, net::Exchange)>,
    failures: u8,
}

const HLS_AHEAD: u64 = 2 * 1024 * 1024;

impl Hls {
    fn pump(&mut self, window: &mut Window, cache: &Rc<RefCell<Cache>>) -> Result<(), String> {
        let now = sex_pdx::get_ticks();
        if self.request.is_none() {
            let hint = cache.borrow().hint;
            let (segment, url) = match self.queue.front() {
                Some((seq, url)) if self.offset < hint + HLS_AHEAD => (Some(*seq), url.clone()),
                _ if !self.ended && now >= self.refresh_at => (None, self.playlist.clone()),
                _ => {
                    if self.ended && self.queue.is_empty() {
                        cache.borrow_mut().total.get_or_insert(self.offset);
                    }
                    return Ok(());
                }
            };
            let max = if segment.is_some() { 3 * 1024 * 1024 } else { 512 * 1024 };
            match net::Exchange::start(window, &sex_fetch::Request::get(&url), None, max) {
                Ok(exchange) => self.request = Some((segment, exchange)),
                Err(net::Error::Busy) => return Ok(()),
                Err(_) => return self.fail("The live stream could not be reached."),
            }
        }
        let (_, exchange) = self.request.as_mut().unwrap();
        match exchange.poll(window) {
            Ok(false) => return Ok(()),
            Ok(true) => {}
            Err(_) => {
                self.request = None;
                return self.fail("The live stream stopped.");
            }
        }
        let (segment, exchange) = self.request.take().unwrap();
        let reply = match exchange.finish() {
            Ok(reply) if reply.head.status == 200 => reply,
            _ => return self.fail("The live stream stopped."),
        };
        self.failures = 0;
        match segment {
            None => {
                let text = String::from_utf8_lossy(&reply.body);
                let list = sex_youtube::hls_media(&text, &self.playlist);
                self.refresh_at = now + list.target_ms / 2;
                self.ended = list.ended;
                let count = list.segments.len() as u64;
                let first = self.next_seq.unwrap_or(if list.ended {
                    list.sequence
                } else {
                    list.sequence + count.saturating_sub(3)
                });
                for (i, url) in list.segments.into_iter().enumerate() {
                    let seq = list.sequence + i as u64;
                    let queued = self
                        .queue
                        .back()
                        .map_or(self.next_seq.unwrap_or(first), |(last, _)| last + 1);
                    if seq >= queued {
                        self.queue.push_back((seq, url));
                    }
                }
                self.next_seq.get_or_insert(first);
            }
            Some(seq) => {
                self.queue.pop_front();
                self.next_seq = Some(seq + 1);
                let len = reply.body.len() as u64;
                cache.borrow_mut().insert(self.offset, reply.body);
                self.offset += len;
            }
        }
        Ok(())
    }

    fn fail(&mut self, message: &str) -> Result<(), String> {
        self.failures += 1;
        if self.failures > RETRY_LIMIT {
            return Err(message.into());
        }
        self.refresh_at = sex_pdx::get_ticks() + 500;
        Ok(())
    }

    fn cancel(&mut self, window: &mut Window) {
        if let Some((_, mut exchange)) = self.request.take() {
            exchange.cancel(window);
        }
    }
}

enum Input {
    Remote(Remote),
    Hls(Hls),
}

/// One media stream on its way to a decoder.
struct Track {
    cache: Rc<RefCell<Cache>>,
    input: Input,
    decoder: Option<Decoder>,
    open_at: u64,
    open_wait: Option<u64>,
}

impl Track {
    fn remote(url: String) -> Self {
        Self {
            cache: Rc::new(RefCell::new(Cache::new(false, None))),
            input: Input::Remote(Remote {
                url,
                request: None,
                retry_at: 0,
                retries: 0,
            }),
            decoder: None,
            open_at: 2 * PIECE,
            open_wait: None,
        }
    }

    fn hls(playlist: String) -> Self {
        let cache = Rc::new(RefCell::new(Cache::new(true, None)));
        cache.borrow_mut().wanted = None;
        Self {
            cache,
            input: Input::Hls(Hls {
                playlist,
                next_seq: None,
                queue: VecDeque::new(),
                ended: false,
                offset: 0,
                refresh_at: 0,
                request: None,
                failures: 0,
            }),
            decoder: None,
            open_at: LIVE_AHEAD,
            open_wait: None,
        }
    }

    fn cancel(&mut self, window: &mut Window) {
        match &mut self.input {
            Input::Remote(remote) => remote.cancel(window),
            Input::Hls(hls) => hls.cancel(window),
        }
    }

    /// Fetch more, and open the decoder once enough of the container is here.
    fn pump(&mut self, window: &mut Window) -> Result<(), String> {
        match &mut self.input {
            Input::Remote(remote) => remote.pump(window, &self.cache)?,
            Input::Hls(hls) => hls.pump(window, &self.cache)?,
        }
        if self.decoder.is_some() {
            return Ok(());
        }
        let cache = self.cache.borrow();
        let header = cache.reach(0);
        let waiting = self.open_wait.is_some_and(|at| cache.find(at).is_none());
        let ready =
            !waiting && (header >= self.open_at || cache.total.is_some_and(|n| header >= n));
        drop(cache);
        if !ready {
            return Ok(());
        }
        match Decoder::open(Box::new(BufferedSource(self.cache.clone()))) {
            Ok(dec) => self.decoder = Some(dec),
            Err(_) => {
                let mut cache = self.cache.borrow_mut();
                if let Some(at) = cache.wanted.filter(|_| header < CACHE as u64) {
                    self.open_at = header;
                    self.open_wait = Some(at);
                } else if header < PREFETCH && cache.total.is_none_or(|n| header < n) {
                    cache.hint = header;
                    cache.want(header);
                    self.open_at = header + PIECE;
                    self.open_wait = Some(header);
                } else if cache.live && header < CACHE as u64 / 2 {
                    self.open_at = header + PIECE;
                } else {
                    return Err("SexOS could not decode this video.".into());
                }
            }
        }
        Ok(())
    }
}

enum Stage {
    /// YouTube's player answer for the video.
    Player(Option<net::Exchange>),
    /// A live video's master playlist, to pick a variant from.
    Master(String, Option<net::Exchange>),
    Playing,
}

pub struct Relay {
    id: String,
    live: bool,
    stage: Stage,
    started: u64,
    retry_at: u64,
    tracks: Vec<Track>,
    opened: bool,
}

/// The tallest picture Kaleidoscope asks for in a watch page.
const QUALITY: u16 = 720;

impl Relay {
    pub fn new(_window: &mut Window, page: &str, source: &str) -> Option<Self> {
        let (kind, id) = source
            .strip_prefix("kaleidoscope-watch:")?
            .split_once('/')?;
        if !valid_id(id) || !matches!(kind, "live" | "video") {
            return None;
        }
        let page = sex_fetch::Url::parse(page).ok()?;
        if !page.secure
            || page.port != 443
            || !matches!(
                page.host.as_str(),
                "youtube.com" | "www.youtube.com" | "m.youtube.com"
            )
            || page.path() != "/watch"
            || page
                .target
                .split_once('?')?
                .1
                .split('&')
                .find_map(|p| p.strip_prefix("v="))
                != Some(id)
        {
            return None;
        }
        Some(Self {
            id: id.into(),
            live: kind == "live",
            stage: Stage::Player(None),
            started: sex_pdx::get_ticks(),
            retry_at: 0,
            tracks: Vec::new(),
            opened: false,
        })
    }

    pub fn cancel(&mut self, window: &mut Window) {
        match &mut self.stage {
            Stage::Player(Some(ex)) | Stage::Master(_, Some(ex)) => ex.cancel(window),
            _ => {}
        }
        self.stage = Stage::Playing;
        for track in &mut self.tracks {
            track.cancel(window);
        }
    }

    /// Ask, then read, one answer of the start-up exchange.
    fn exchange(
        window: &mut Window,
        slot: &mut Option<net::Exchange>,
        request: &sex_fetch::Request,
        max: usize,
    ) -> Result<Option<String>, String> {
        if slot.is_none() {
            match net::Exchange::start(window, request, None, max) {
                Ok(ex) => *slot = Some(ex),
                Err(net::Error::Busy) => return Ok(None),
                Err(_) => return Err("YouTube could not be reached.".into()),
            }
        }
        if !slot
            .as_mut()
            .unwrap()
            .poll(window)
            .map_err(|_| "YouTube could not be reached.")?
        {
            return Ok(None);
        }
        let reply = slot
            .take()
            .unwrap()
            .finish()
            .map_err(|_| "YouTube returned an invalid reply.")?;
        if reply.head.status != 200 {
            return Err(format!("YouTube returned HTTP {}.", reply.head.status));
        }
        Ok(Some(String::from_utf8_lossy(&reply.body).into_owned()))
    }

    pub fn poll(&mut self, window: &mut Window) -> Result<Option<(Decoder, Option<Decoder>)>, String> {
        let now = sex_pdx::get_ticks();
        if !matches!(self.stage, Stage::Playing) && now.saturating_sub(self.started) > 60_000 {
            return Err("YouTube did not answer in time.".into());
        }
        if now < self.retry_at {
            return Ok(None);
        }
        match &mut self.stage {
            Stage::Player(slot) => {
                let body = sex_youtube::player_body(&self.id);
                let request = sex_fetch::Request {
                    method: "POST",
                    url: sex_youtube::PLAYER_URL,
                    headers: &sex_youtube::PLAYER_HEADERS,
                    body: body.as_bytes(),
                    trusted_origin: false,
                    referrer: None,
                };
                let Some(answer) = Self::exchange(window, slot, &request, sex_youtube::MAX_WATCH_DATA)? else {
                    return Ok(None);
                };
                if self.live {
                    let (master, _) = sex_youtube::hls_url(&answer, &self.id).map_err(String::from)?;
                    self.stage = Stage::Master(master, None);
                } else {
                    let media = sex_youtube::source(&answer, &self.id, QUALITY, false).map_err(String::from)?;
                    sex_pdx::serial_record!(
                        "[web.watch.source] id={} tracks={}",
                        self.id,
                        1 + usize::from(media.audio.is_some())
                    );
                    self.tracks.push(Track::remote(media.video));
                    if let Some(audio) = media.audio {
                        self.tracks.push(Track::remote(audio));
                    }
                    self.stage = Stage::Playing;
                }
                return Ok(None);
            }
            Stage::Master(master, slot) => {
                let url = master.clone();
                let request = sex_fetch::Request::get(&url);
                let Some(answer) = Self::exchange(window, slot, &request, 512 * 1024)? else {
                    return Ok(None);
                };
                let playlist = sex_youtube::hls_variant(&answer, &url, QUALITY)
                    .ok_or("The live stream has no H.264 picture.")?;
                sex_pdx::serial_record!("[web.watch.live] id={}", self.id);
                self.tracks.push(Track::hls(playlist));
                self.stage = Stage::Playing;
                return Ok(None);
            }
            Stage::Playing => {}
        }
        for track in &mut self.tracks {
            track.pump(window)?;
        }
        if self.opened || self.tracks.is_empty() || self.tracks.iter().any(|t| t.decoder.is_none()) {
            return Ok(None);
        }
        self.opened = true;
        let mut decoders = self.tracks.iter_mut().filter_map(|t| t.decoder.take());
        let video = decoders.next().unwrap();
        Ok(Some((video, decoders.next())))
    }
}
