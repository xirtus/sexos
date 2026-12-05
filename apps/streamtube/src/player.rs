// SPDX-License-Identifier: GPL-3.0-only
//! Inline playback. The decoder only reads cached bytes; the window's event loop owns HTTP.
use alloc::{
    boxed::Box,
    collections::VecDeque,
    format,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::cell::RefCell;
use sex_app::{Window, files, net};
use sex_media::{Decoder, Player, Source, Step};

const PIECE: u64 = 256 * 1024;
const CACHE: usize = 4 * 1024 * 1024;
const VIDEO_START: u64 = 2 * PIECE;
const LIVE_START: u64 = 128 * 1024;
const AHEAD: u64 = 192 * 1024;
const LIVE_AHEAD: u64 = 192 * 1024;
const PREFETCH: u64 = 2 * PIECE;
const RETRY_LIMIT: u8 = 5;

pub enum Update {
    Buffering,
    Frame,
    Waiting,
    Paused,
    Ended,
    Failed(String),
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
    url: String,
    redirects: u8,
    exchange: net::Exchange,
}

struct Remote {
    url: String,
    kind: &'static str,
    request: Option<Request>,
    retry_at: u64,
    retries: u8,
}

impl Remote {
    fn start(window: &mut Window, at: u64, url: &str, redirects: u8) -> Result<Request, net::Error> {
        let range = format!("bytes={at}-{}", at + PIECE - 1);
        let headers = [("Range", range.as_str())];
        let request = sex_fetch::Request {
            method: "GET",
            url,
            headers: &headers,
            body: &[],
            trusted_origin: false,
            referrer: None,
        };
        let exchange = net::Exchange::start(window, &request, None, PIECE as usize)?;
        Ok(Request {
            at,
            url: url.into(),
            redirects,
            exchange,
        })
    }

    fn cancel(&mut self, window: &mut Window) {
        if let Some(mut request) = self.request.take() {
            request.exchange.cancel(window);
        }
    }

    fn retry(&mut self, cache: &mut Cache, at: u64, message: &str) -> Result<(), String> {
        self.retries += 1;
        if self.retries > RETRY_LIMIT {
            sex_pdx::serial_record!(
                "[streamtube.media.failed] track={} offset={} error={}",
                self.kind,
                at,
                message
            );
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
            match Self::start(window, at, &self.url, 0) {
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
        if let Some(url) = crate::redirect::target(&request.url, &response.head, request.redirects)?
        {
            if request.at == 0 {
                sex_pdx::serial_record!(
                    "[streamtube.media.redirect] track={} status={} hop={}",
                    self.kind,
                    response.head.status,
                    request.redirects + 1
                );
            }
            match Self::start(window, request.at, &url, request.redirects + 1) {
                Ok(next) => self.request = Some(next),
                Err(error) => {
                    let message = core::str::from_utf8(net::message(error))
                        .unwrap_or("Media connection failed.");
                    return self.retry(&mut cache, request.at, message);
                }
            }
            return Ok(());
        }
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
                "The media server stopped sending bytes.",
            );
        }
        if response.head.status != 206 {
            sex_pdx::serial_record!(
                "[streamtube.media.http] track={} status={} offset={} retries={}",
                self.kind,
                response.head.status,
                request.at,
                self.retries
            );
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
        if start != request.at || end - start + 1 != response.body.len() as u64 {
            return Err("The media server returned the wrong bytes.".into());
        }
        if start == 1_048_576 {
            sex_pdx::serial_record!(
                "[streamtube.media.range] track={} status=206 offset={} bytes={} total={}",
                self.kind,
                start,
                response.body.len(),
                total.unwrap_or(0)
            );
        }
        if let Some(total) = total {
            if cache.total.is_some_and(|old| old != total) {
                return Err("The media changed during playback.".into());
            }
            cache.total = Some(total);
        }
        cache.insert(start, response.body);
        self.retries = 0;
        Ok(())
    }
}

/// A live HLS stream: the playlist's MPEG-TS segments joined into one growing byte
/// stream, which the decoder reads like any other live source.
struct Hls {
    playlist: String,
    next_seq: Option<u64>,
    queue: VecDeque<(u64, String)>,
    ended: bool,
    offset: u64,
    refresh_at: u64,
    target_ms: u64,
    request: Option<(HlsFetch, net::Exchange)>,
    failures: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum HlsFetch {
    Playlist,
    Segment(u64),
}

/// How far the stream may run ahead of the decoder. The cache keeps 4 MiB.
const HLS_AHEAD: u64 = 2 * 1024 * 1024;
const HLS_SEGMENT_MAX: usize = 3 * 1024 * 1024;

impl Hls {
    fn get(window: &mut Window, url: &str, max: usize) -> Result<net::Exchange, String> {
        net::Exchange::start(window, &sex_fetch::Request::get(url), None, max).map_err(|e| {
            core::str::from_utf8(net::message(e))
                .unwrap_or("Live connection failed.")
                .to_string()
        })
    }

    fn pump(&mut self, window: &mut Window, cache: &Rc<RefCell<Cache>>) -> Result<(), String> {
        let now = sex_pdx::get_ticks();
        if self.request.is_none() {
            let hint = cache.borrow().hint;
            if let Some(&(seq, ref url)) = self.queue.front()
                && self.offset < hint + HLS_AHEAD
            {
                let exchange = Self::get(window, url, HLS_SEGMENT_MAX)?;
                self.request = Some((HlsFetch::Segment(seq), exchange));
            } else if !self.ended && now >= self.refresh_at {
                let exchange = Self::get(window, &self.playlist, 512 * 1024)?;
                self.request = Some((HlsFetch::Playlist, exchange));
            } else if self.ended && self.queue.is_empty() {
                cache.borrow_mut().total.get_or_insert(self.offset);
                return Ok(());
            } else {
                return Ok(());
            }
        }
        let (kind, exchange) = self.request.as_mut().unwrap();
        match exchange.poll(window) {
            Ok(false) => return Ok(()),
            Ok(true) => {}
            Err(e) => {
                self.request = None;
                return self.fail(core::str::from_utf8(net::message(e)).unwrap_or("Live download failed."));
            }
        }
        let kind = *kind;
        let (_, exchange) = self.request.take().unwrap();
        let reply = match exchange.finish() {
            Ok(reply) if reply.head.status == 200 => reply,
            Ok(reply) => return self.fail(&format!("Live server returned HTTP {}.", reply.head.status)),
            Err(e) => return self.fail(core::str::from_utf8(net::message(e)).unwrap_or("Live download failed.")),
        };
        self.failures = 0;
        match kind {
            HlsFetch::Playlist => {
                let text = String::from_utf8_lossy(&reply.body);
                let list = crate::native::hls_media(&text, &self.playlist);
                self.target_ms = list.target_ms;
                self.refresh_at = now + list.target_ms / 2;
                self.ended = list.ended;
                let first = self.next_seq.unwrap_or_else(|| {
                    // Join a live stream three segments from its edge.
                    let count = list.segments.len() as u64;
                    if list.ended { list.sequence } else { list.sequence + count.saturating_sub(3) }
                });
                for (i, url) in list.segments.into_iter().enumerate() {
                    let seq = list.sequence + i as u64;
                    let queued = self.queue.back().map_or(self.next_seq.unwrap_or(first), |(last, _)| last + 1);
                    if seq >= queued {
                        self.queue.push_back((seq, url));
                    }
                }
                if self.next_seq.is_none() {
                    self.next_seq = Some(first);
                    sex_pdx::serial_record!(
                        "[streamtube.live.playlist] first={} queued={} target_ms={} ended={}",
                        first,
                        self.queue.len(),
                        self.target_ms,
                        self.ended
                    );
                }
            }
            HlsFetch::Segment(seq) => {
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
            sex_pdx::serial_record!("[streamtube.live.failed] error={}", message);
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
    File(Vec<u8>),
    Hls(Hls),
}

struct Track {
    input: Input,
    cache: Rc<RefCell<Cache>>,
    open_at: u64,
    open_wait: Option<u64>,
    decoder: Option<Decoder>,
}

impl Track {
    fn new(input: Input, live: bool, total: Option<u64>) -> Self {
        Self {
            input,
            cache: Rc::new(RefCell::new(Cache::new(live, total))),
            open_at: if live { LIVE_START } else { VIDEO_START },
            open_wait: None,
            decoder: None,
        }
    }
    fn remote(window: &mut Window, url: &str, live: bool, kind: &'static str) -> Result<Self, String> {
        let mut remote = Remote {
            url: url.into(),
            kind,
            request: None,
            retry_at: 0,
            retries: 0,
        };
        remote.request = Some(Remote::start(window, 0, url, 0).map_err(|error| {
            core::str::from_utf8(net::message(error))
                .unwrap_or("Media connection failed.")
                .to_string()
        })?);
        let playback = Self::new(Input::Remote(remote), live, None);
        playback.cache.borrow_mut().wanted = None;
        Ok(playback)
    }

    fn pump(&mut self, window: &mut Window) -> Result<(), String> {
        match &mut self.input {
            Input::Remote(net) => net.pump(window, &self.cache),
            Input::Hls(hls) => hls.pump(window, &self.cache),
            Input::File(path) => {
                let mut cache = self.cache.borrow_mut();
                let Some(at) = cache.needed() else {
                    return Ok(());
                };
                let count = cache.total.unwrap().saturating_sub(at).min(PIECE) as usize;
                let mut bytes = vec![0; count];
                let got = files::read_at(window, path, at, &mut bytes)
                    .map_err(|_| "Could not read saved media.".to_string())?;
                if got != count {
                    return Err("Saved media changed during playback.".into());
                }
                cache.insert(at, bytes);
                Ok(())
            }
        }
    }

    fn start_decoder(&mut self) -> Result<bool, String> {
        let (header, ready) = {
            let cache = self.cache.borrow();
            let n = cache.reach(0);
            let waiting = self.open_wait.is_some_and(|at| cache.find(at).is_none());
            (
                n,
                !waiting && (n >= self.open_at || cache.total.is_some_and(|size| n >= size)),
            )
        };
        if !ready {
            return Ok(false);
        }
        match Decoder::open(Box::new(BufferedSource(self.cache.clone()))) {
            Ok(decoder) => {
                self.decoder = Some(decoder);
                Ok(true)
            }
            Err(error) => {
                let mut message = [0; 128];
                let message = error.text(&mut message).to_string();
                let mut cache = self.cache.borrow_mut();
                if let Some(at) = cache.wanted.filter(|_| header < CACHE as u64) {
                    // An index can point beyond the bytes that made the container recognizable.
                    // Wait for the requested piece, then retry from the preserved header.
                    self.open_at = header;
                    self.open_wait = Some(at);
                    return Ok(false);
                }
                if header < PREFETCH && cache.total.is_none_or(|size| header < size) {
                    cache.hint = header;
                    cache.want(header);
                    self.open_at = header.saturating_add(PIECE);
                    self.open_wait = Some(header);
                    return Ok(false);
                }
                Err(format!("Could not decode media ({message})."))
            }
        }
    }
}
pub struct Playback {
    primary: Track,
    audio: Option<Track>,
    player: Option<Player>,
    position: u64,
    shown: bool,
    pause: bool,
    volume: u8,
    muted: bool,
    speed: u32,

    source_quality: Option<(u32, u32)>,
    queued_seek: Option<u64>,
    high_resolution: bool,
}

impl Playback {
    fn new(primary: Track, audio: Option<Track>) -> Self {
        Self {
            primary,
            audio,
            player: None,
            position: 0,
            shown: false,
            pause: false,
            volume: 100,
            muted: false,
            speed: 100,

            source_quality: None,
            queued_seek: None,
            high_resolution: false,
        }
    }

    pub fn open(
        window: &mut Window,
        url: &str,
        audio_url: Option<&str>,
        live: bool,
    ) -> Result<Self, String> {
        let mut primary = Track::remote(window, url, live, "video")?;
        let audio = match audio_url
            .map(|url| Track::remote(window, url, false, "audio"))
            .transpose()
        {
            Ok(audio) => audio,
            Err(error) => {
                if let Input::Remote(remote) = &mut primary.input {
                    remote.cancel(window);
                }
                return Err(error);
            }
        };
        Ok(Self::new(primary, audio))
    }

    /// A live (or just-ended live) HLS stream of MPEG-TS segments.
    pub fn open_hls(playlist: &str) -> Self {
        let hls = Hls {
            playlist: playlist.into(),
            next_seq: None,
            queue: VecDeque::new(),
            ended: false,
            offset: 0,
            refresh_at: 0,
            target_ms: 5000,
            request: None,
            failures: 0,
        };
        let track = Track::new(Input::Hls(hls), true, None);
        track.cache.borrow_mut().wanted = None;
        Self::new(track, None)
    }

    /// A saved video with its separately saved sound track.
    pub fn open_files(window: &mut Window, video: &[u8], audio: &[u8]) -> Result<Self, String> {
        let mut playback = Self::open_file(window, video)?;
        let size = files::size(window, audio).map_err(|_| "Could not open saved sound.".to_string())?;
        playback.audio = Some(Track::new(Input::File(audio.to_vec()), false, Some(size)));
        Ok(playback)
    }

    pub fn open_file(window: &mut Window, path: &[u8]) -> Result<Self, String> {
        let size = files::size(window, path).map_err(|error| {
            core::str::from_utf8(files::message(error))
                .unwrap_or("Could not open saved media.")
                .to_string()
        })?;
        if size == 0 {
            return Err("Saved media is empty.".into());
        }
        Ok(Self::new(
            Track::new(Input::File(path.to_vec()), false, Some(size)),
            None,
        ))
    }

    pub fn cancel(&mut self, window: &mut Window) {
        for track in core::iter::once(&mut self.primary).chain(self.audio.iter_mut()) {
            match &mut track.input {
                Input::Remote(remote) => remote.cancel(window),
                Input::Hls(hls) => hls.cancel(window),
                Input::File(_) => {}
            }
        }
        self.player = None;
    }

    pub fn step(&mut self, window: &mut Window) -> Update {
        let mut ready = true;
        for track in core::iter::once(&mut self.primary).chain(self.audio.iter_mut()) {
            if let Err(error) = track.pump(window) {
                return Update::Failed(error);
            }
            if self.player.is_none() && track.decoder.is_none() {
                match track.start_decoder() {
                    Ok(opened) => ready &= opened,
                    Err(error) => return Update::Failed(error),
                }
            }
        }
        if !ready {
            return Update::Buffering;
        }
        if self.player.is_none() {
            let decoder = self.primary.decoder.take().unwrap();
            let viewport = window.size();
            let info = &decoder.info;
            let (width, height) = if info.width > 0 && info.height > 0 {
                let (numerator, denominator) = info.fps;
                let fps = numerator
                    .saturating_add(denominator / 2)
                    .checked_div(denominator)
                    .unwrap_or(0);
                self.source_quality = Some((info.height, fps));
                let (max_w, max_h) = if self.high_resolution {
                    (viewport.0.clamp(960, 1920), viewport.1.clamp(540, 1080))
                } else {
                    (960, 540)
                };
                sex_media::fit(info.width as usize, info.height as usize, max_w, max_h)
            } else {
                (0, 0)
            };
            sex_pdx::serial_record!(
                "[streamtube.player.opened] format={} video={} w={} h={} audio={} hz={} live={}",
                info.format,
                info.video_codec,
                width,
                height,
                info.audio_codec,
                info.sample_rate,
                self.primary.cache.borrow().live as u8
            );
            let mut player = if let Some(audio) = &mut self.audio {
                let audio = audio.decoder.take().unwrap();
                sex_pdx::serial_record!(
                    "[streamtube.native.pair] audio={} hz={}",
                    audio.info.audio_codec,
                    audio.info.sample_rate
                );
                Player::pair(decoder, audio, width, height, true, self.pause)
            } else {
                Player::new(decoder, width, height, true, self.pause)
            };
            player.set_volume(self.volume);
            player.set_muted(self.muted);
            player.set_speed(self.speed);
            if let Some(ms) = self.queued_seek.take().filter(|ms| *ms != 0) {
                player.seek(ms);
            }
            self.player = Some(player);
        }
        let player = self.player.as_mut().unwrap();
        let step = player.step();
        self.position = player.time_ms().max(0) as u64;
        if let Some(error) = player.error() {
            let mut text = [0; 128];
            return Update::Failed(format!("Playback failed ({})", error.text(&mut text)));
        }
        match step {
            Step::Picture { n, at_ms } => {
                self.shown = true;
                if n < 3 || n % 150 == 0 {
                    sex_pdx::serial_record!(
                        "[streamtube.player.frame] n={} ms={} pcm_played={} worst_late_ms={}",
                        n,
                        at_ms,
                        player.played(),
                        player.late_ms
                    );
                }
                Update::Frame
            }
            Step::Wait { .. } => Update::Waiting,
            Step::Paused => Update::Paused,
            Step::Ended => Update::Ended,
        }
    }

    pub fn picture(&self) -> Option<(&[u32], usize, usize)> {
        let player = self.player.as_ref()?;
        let (width, height) = player.size();
        let picture = player.picture();
        (self.shown && width > 0 && height > 0 && picture.len() == width * height)
            .then_some((picture, width, height))
    }

    pub fn position_ms(&self) -> u64 {
        self.position
    }

    pub fn duration_ms(&self) -> u64 {
        self.player.as_ref().map_or(0, Player::duration_ms)
    }

    pub fn paused(&self) -> bool {
        self.player.as_ref().map_or(self.pause, Player::paused)
    }

    pub fn toggle_pause(&mut self) {
        self.pause = !self.paused();
        if let Some(player) = self.player.as_mut() {
            if self.pause {
                player.pause();
            } else {
                player.play();
            }
        }
    }

    pub fn seek(&mut self, ms: u64) {
        if !self.primary.cache.borrow().live {
            if let Some(player) = self.player.as_mut() {
                player.seek(ms);
            } else {
                self.queued_seek = Some(ms);
            }
        }
    }

    pub fn set_high_resolution(&mut self, enabled: bool) {
        self.high_resolution = enabled;
    }

    pub fn source_quality(&self) -> Option<(u32, u32)> {
        self.source_quality
    }

    pub fn set_volume(&mut self, volume: u8) {
        self.volume = volume.min(100);
        if let Some(player) = self.player.as_mut() {
            player.set_volume(self.volume);
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if let Some(player) = self.player.as_mut() {
            player.set_muted(muted);
        }
    }

    pub fn set_speed(&mut self, speed: u32) {
        self.speed = speed.clamp(25, 400);
        if let Some(player) = self.player.as_mut() {
            player.set_speed(self.speed);
        }
    }
}
