// SPDX-License-Identifier: GPL-3.0-only
//! SexOS watch documents use the paired Stream Tube companion only when a direct
//! playable public source is unavailable. The browser owns playback and its sound ring.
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

fn bridge(window: &mut Window, allow_tether: bool) -> Option<String> {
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
        b"@/system/tether.host",
    ] {
        if !allow_tether && path == b"@/system/tether.host" {
            continue;
        }
        let Ok(n) = files::read(window, path, &mut data) else {
            continue;
        };
        let text = core::str::from_utf8(&data[..n]).ok()?.trim();
        let address = if path == b"@/system/tether.host" {
            let host = text.split(':').next()?;
            if host.is_empty()
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return None;
            }
            format!("http://{host}:8797")
        } else {
            text.trim_end_matches('/').into()
        };
        return origin(&address);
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
    Some(format!("{}/watch/{id}.html", bridge(window, false)?))
}

pub fn source(window: &mut Window, id: &str, live: bool) -> Option<String> {
    if !valid_id(id) {
        return None;
    }
    bridge(window, !live)?;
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
    fn start(&self, window: &mut Window, at: u64, live: bool) -> Result<Request, net::Error> {
        // The companion waits for the requested end. Ask only for its startup buffer first.
        let length = if !live {
            PIECE
        } else if at == 0 {
            LIVE_AHEAD
        } else {
            128 * 1024
        };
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
        if response.head.status == 503 || response.head.status == 408 {
            return self.retry(
                &mut cache,
                request.at,
                "The media bridge stopped sending bytes.",
            );
        }
        if response.head.status != 206 {
            return Err(format!(
                "Media bridge returned HTTP {}.",
                response.head.status
            ));
        }
        let (start, end, total) = response
            .head
            .get("content-range")
            .and_then(sex_fetch::pieces::content_range)
            .ok_or_else(|| "The media bridge returned an invalid range.".to_string())?;
        if start != request.at
            || end.checked_sub(start).and_then(|n| n.checked_add(1))
                != Some(response.body.len() as u64)
        {
            return Err("The media bridge returned the wrong bytes.".into());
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

pub struct Relay {
    prepare: String,
    preparing: Option<net::Exchange>,
    started: u64,
    retry_at: u64,
    ready: bool,
    cache: Rc<RefCell<Cache>>,
    remote: Remote,
    opened: bool,
    open_at: u64,
    open_wait: Option<u64>,
}

impl Relay {
    pub fn new(window: &mut Window, page: &str, source: &str) -> Option<Self> {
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
        let live = kind == "live";
        let origin = bridge(window, !live)?;
        let now = sex_pdx::get_ticks();
        let mut opts = format!("quality=360&skip=0&audio=0&live={}", u8::from(live));
        if live {
            use core::sync::atomic::{AtomicU32, Ordering};
            static NEXT_PLAY: AtomicU32 = AtomicU32::new(0);
            let sequence = NEXT_PLAY.fetch_add(1, Ordering::Relaxed);
            opts.push_str(&format!("&sid={:08x}{:016x}{:08x}", window.task, now, sequence));
        }
        let prepare = format!("{origin}/prepare/{id}?{opts}");
        let url = if live {
            format!("{origin}/live/{id}.webm?{opts}")
        } else {
            format!("{origin}/video/{id}.mp4?{opts}")
        };
        Some(Self {
            prepare,
            preparing: None,
            started: now,
            retry_at: 0,
            ready: false,
            cache: Rc::new(RefCell::new(Cache::new(live, None))),
            remote: Remote {
                url,
                request: None,
                retry_at: 0,
                retries: 0,
            },
            opened: false,
            open_at: if live { LIVE_AHEAD } else { 2 * PIECE },
            open_wait: None,
        })
    }

    pub fn cancel(&mut self, window: &mut Window) {
        if let Some(mut ex) = self.preparing.take() {
            ex.cancel(window);
        }
        self.remote.cancel(window);
    }

    pub fn poll(&mut self, window: &mut Window) -> Result<Option<Decoder>, String> {
        if !self.ready {
            let now = sex_pdx::get_ticks();
            if now.saturating_sub(self.started) > 120_000 {
                return Err("The companion did not prepare this video in time.".into());
            }
            if now < self.retry_at {
                return Ok(None);
            }
            if self.preparing.is_none() {
                let request = sex_fetch::Request {
                    method: "GET",
                    url: &self.prepare,
                    headers: &[],
                    body: &[],
                    trusted_origin: false,
                    referrer: None,
                };
                match net::Exchange::start(window, &request, None, 4096) {
                    Ok(ex) => self.preparing = Some(ex),
                    Err(net::Error::Busy) => return Ok(None),
                    Err(_) => return Err("The paired media companion could not be reached.".into()),
                }
            }
            let ex = self.preparing.as_mut().unwrap();
            if !ex
                .poll(window)
                .map_err(|_| "The paired media companion could not be reached.")?
            {
                return Ok(None);
            }
            match self
                .preparing
                .take()
                .unwrap()
                .finish()
                .map_err(|_| "The companion returned an invalid reply.")?
                .head
                .status
            {
                200 => self.ready = true,
                202 => {
                    self.retry_at = now + 550;
                    return Ok(None);
                }
                503 if self.cache.borrow().live => {
                    self.retry_at = now + 2_000;
                    return Ok(None);
                }
                503 => return Err("The paired media companion is busy.".into()),
                _ => return Err("The companion could not prepare this public video.".into()),
            }
            sex_pdx::serial_record!(
                "[web.watch.prepared] live={}",
                self.cache.borrow().live as u8
            );
        }
        self.remote.pump(window, &self.cache)?;
        if self.opened {
            return Ok(None);
        }
        let cache = self.cache.borrow();
        let header = cache.reach(0);
        let waiting = self.open_wait.is_some_and(|at| cache.find(at).is_none());
        let ready =
            !waiting && (header >= self.open_at || cache.total.is_some_and(|n| header >= n));
        drop(cache);
        if !ready {
            return Ok(None);
        }
        match Decoder::open(Box::new(BufferedSource(self.cache.clone()))) {
            Ok(dec) => {
                self.opened = true;
                Ok(Some(dec))
            }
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
                } else {
                    return Err("SexOS could not decode this video.".into());
                }
                Ok(None)
            }
        }
    }
}
