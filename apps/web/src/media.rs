// SPDX-License-Identifier: GPL-3.0-only
//! `<video>` and `<audio>`: each element gets a sex-media player. Its pictures become
//! the page picture `video:N` (and the controls of a sound element `audio:N`), which
//! the browser repaints alone when nothing covers them. Sound goes to this program's
//! sound ring. Scripts drive players through `HTMLMediaElement` (sex-js), and hear
//! back through `media` dispatches.
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use sex_html::dom::{Dom, NodeId};
use sex_media::{Decoder, Player, Step};
use sex_web::sex_html;
use sex_web::{Fonts, Image};

/// Largest decoded picture: the window's content area, which is all a video can fill.
pub const MAX_W: usize = 1280;
pub const MAX_H: usize = 720;
/// Height of the control bar drawn over a video with `controls`.
const BAR_H: usize = 20;
/// How often a playing element reports `timeupdate`, as browsers do (about 4 Hz).
const REPORT_MS: u64 = 250;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Has a source not loaded yet.
    Waiting,
    /// Its source is downloading; it opens once enough has come.
    Loading,
    /// No source.
    Empty,
    Ready,
    Failed,
}

pub struct Media {
    pub node: NodeId,
    pub audio: bool,
    pub src: String,
    pub state: State,
    pub player: Option<Player>,
    pub want_play: bool,
    pub looped: bool,
    pub controls: bool,
    pub muted: bool,
    pub volume: u8,
    /// Events not yet told to the page, in order.
    pub events: Vec<&'static str>,
    last_report: u64,
    /// The picture size, once known.
    pub size: (usize, usize),
    /// Pictures shown, for logs and tests.
    pub frames: u32,
    /// The page feeds this element through a MediaSource.
    pub mse: Option<crate::mse::Mse>,
    /// The picture size became known while playing on (lay the page out again).
    pub resized: bool,
    /// A Media Source element waits to seek here (seconds) until its segments come.
    pub pending: Option<f64>,
    /// It was playing when that seek came: play on after it.
    resume: bool,
    /// Where the last seek landed, until the report that carries its `seeked`: the
    /// page sees that time with the event, however long playing on took to report.
    seeked_at: Option<f64>,
    /// Shows the camera (a `MediaStream` as `srcObject`), from when (ticks).
    pub live: Option<u64>,
    /// Which live picture: `video` (the camera), `rtc:ID:N` (a remote track), or `-`.
    pub live_src: String,
    /// The remote sound it plays (`rtc:ID:N`), if any.
    pub live_sound: String,
    /// What it shows live is the shared screen (or window), not the camera.
    pub live_screen: bool,
    /// The camera picture shown last (`capture::Capture::seq`).
    pub live_seq: u32,
    /// It showed the camera and no longer does: its picture goes.
    pub blank: bool,
}

impl Media {
    pub fn new(dom: &Dom, node: NodeId) -> Media {
        let audio = dom.tag(node) == Some("audio");
        let src = source(dom, node);
        // A MediaSource's object URL is not loaded: the page attaches it ("mse").
        let waits = !src.is_empty() && !src.starts_with("blob:");
        Media {
            node, audio, state: if waits { State::Waiting } else { State::Empty }, src, player: None, mse: None, resized: false, pending: None, resume: false, seeked_at: None, live: None, live_src: String::new(), live_sound: String::new(), live_screen: false, live_seq: 0, blank: false,
            want_play: dom.attr(node, "autoplay").is_some(), looped: dom.attr(node, "loop").is_some(),
            controls: dom.attr(node, "controls").is_some(), muted: dom.attr(node, "muted").is_some(), volume: 100,
            events: Vec::new(), last_report: 0, size: (0, 0), frames: 0,
        }
    }

    pub fn picture_name(&self) -> String {
        alloc::format!("{}:{}", if self.audio { "audio" } else { "video" }, self.node)
    }

    /// Opens a loaded body. True when the picture size became known (lay out again).
    pub fn open(&mut self, body: Vec<u8>) -> bool {
        let bytes: Rc<[u8]> = Rc::from(body);
        self.open_source(Box::new(bytes), true)
    }

    /// Opens a body still downloading, which plays while the rest comes. `last` says
    /// no more tries will follow: a failure is final then; otherwise the element stays
    /// loading and is tried again once the whole body is here (an MP4 whose index sits
    /// at its end opens only then).
    pub fn open_growing(&mut self, body: Rc<core::cell::RefCell<sex_media::Growing>>, last: bool) -> bool {
        self.open_source(Box::new(body), last)
    }

    fn open_source(&mut self, src: Box<dyn sex_media::Source>, last: bool) -> bool {
        match Decoder::open(src) {
            Err(e) => {
                let mut text = [0u8; 80];
                web_record!("[web.media.failed] node={} err={} why={} last={}", self.node, e.0, e.text(&mut text), last as u8);
                if last {
                    self.state = State::Failed;
                    self.events.push("error");
                }
                false
            }
            Ok(dec) => self.start(dec, None),
        }
    }

    /// Plays `dec` (and `sound`, a separate sound stream, if any). True when the
    /// picture size became known.
    fn start(&mut self, dec: Decoder, sound: Option<Decoder>) -> bool {
        let info = dec.info.clone();
        let (w, h) = if self.audio { (0, 0) } else { sex_media::fit(info.width as usize, info.height as usize, MAX_W, MAX_H) };
        let mut player = match sound {
            Some(s) => Player::pair(dec, s, w, h, true, !self.want_play),
            None => Player::new(dec, w, h, true, !self.want_play),
        };
        let info = player.info().clone();
        player.set_volume(self.volume);
        player.set_muted(self.muted);
        web_record!("[web.media.opened] node={} format={} video={} audio={} w={} h={} ms={} sound={}",
            self.node, info.format, info.video_codec, info.audio_codec, w, h, info.duration_ms, player.has_sound() as u8);
        self.size = player.size();
        self.player = Some(player);
        self.state = State::Ready;
        self.events.extend_from_slice(&["durationchange", "loadedmetadata", "loadeddata", "canplay", "canplaythrough"]);
        if self.want_play { self.events.extend_from_slice(&["play", "playing"]); }
        self.size.0 > 0
    }

    /// Carries out a script's request. True if the element must be loaded (again).
    pub fn request(&mut self, dom: &Dom, verb: &str, arg: &str) -> bool {
        match verb {
            "live" => {
                self.player = None;
                self.mse = None;
                self.pending = None;
                self.frames = 0;
                self.live_seq = 0;
                // "SOURCE [SOUND]": the picture to show and the remote sound to play.
                let mut w = arg.split(' ');
                let (pic, sound) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
                self.blank |= self.live.is_some() && pic != self.live_src;
                self.live = (!arg.is_empty()).then(sex_pdx::get_ticks);
                self.live_src = pic.into();
                self.live_sound = sound.into();
                self.live_screen = pic == "screen";
                self.state = if self.live.is_some() { State::Ready } else { State::Empty };
                self.events.push(if self.live.is_some() { "loadstart" } else { "emptied" });
            }
            "play" if self.live.is_some() => {
                if !self.want_play { self.want_play = true; self.events.extend_from_slice(&["play", "playing"]); }
            }
            "pause" if self.live.is_some() => {
                if self.want_play { self.want_play = false; self.events.push("pause"); }
            }
            "play" => {
                self.want_play = true;
                if let Some(p) = self.player.as_mut() {
                    if p.paused() || p.ended() { p.play(); self.events.extend_from_slice(&["play", "playing"]); }
                }
            }
            "pause" => {
                self.want_play = false;
                self.resume = false;
                if let Some(p) = self.player.as_mut() {
                    if !p.paused() { p.pause(); self.events.push("pause"); }
                }
            }
            "seek" => {
                let s: f64 = arg.parse().unwrap_or(0.0);
                if self.mse.is_some() {
                    // Played once the page has appended what holds it; the picture
                    // holds still meanwhile, as a browser's does.
                    self.pending = Some(s.max(0.0));
                    if let Some(p) = self.player.as_mut() { if !p.paused() { p.pause(); self.resume = true; } }
                    self.events.push("seeking");
                } else if let Some(p) = self.player.as_mut() {
                    p.seek((s.max(0.0) * 1000.0) as u64);
                    self.seeked_at = Some(s.max(0.0));
                    self.events.extend_from_slice(&["seeking", "seeked", "timeupdate"]);
                }
            }
            "volume" => {
                let v: f64 = arg.parse().unwrap_or(1.0);
                self.volume = (v.clamp(0.0, 1.0) * 100.0) as u8;
                if let Some(p) = self.player.as_mut() { p.set_volume(self.volume); }
                self.events.push("volumechange");
            }
            "muted" => {
                self.muted = arg == "1";
                if let Some(p) = self.player.as_mut() { p.set_muted(self.muted); }
                self.events.push("volumechange");
            }
            "loop" => self.looped = arg == "1",
            "mse" => {
                self.player = None;
                self.pending = None;
                self.frames = 0;
                self.mse = Some(crate::mse::Mse::new());
                self.state = State::Empty;
                self.events.push("emptied");
                sex_pdx::serial_record!("[web.mse.attached] node={}", self.node);
            }
            "add" | "duration" | "end" | "reopen" | "remove" | "offset" | "abort" | "type" | "drop" => {
                let node = self.node;
                let Some(m) = self.mse.as_mut() else { return false };
                match verb {
                    "add" => m.add(arg),
                    "duration" => { m.duration = arg.parse().unwrap_or(f64::NAN); self.events.push("durationchange"); }
                    "end" => m.end(),
                    "reopen" => m.reopen(),
                    "remove" | "offset" | "abort" | "type" => m.buffer_request(node, verb, arg),
                    _ => if let Some(b) = arg.parse::<usize>().ok().and_then(|i| m.buffers.get_mut(i)) { b.dropped = true; },
                }
            }
            // A Blob's object URL: its bytes come next (sex-js MEDIA_FILE) and play as a file.
            "blob" => {
                self.blank |= self.live.take().is_some();
                self.player = None;
                self.mse = None;
                self.pending = None;
                self.frames = 0;
                self.src = String::from("blob");
                self.state = State::Loading;
                self.events.extend_from_slice(&["emptied", "loadstart"]);
                self.want_play |= dom.attr(self.node, "autoplay").is_some();
            }
            "load" => {
                self.blank |= self.live.take().is_some();
                self.player = None;
                self.frames = 0;
                self.src = source(dom, self.node);
                self.state = if self.src.is_empty() { State::Empty } else { State::Waiting };
                self.events.push("emptied");
                self.want_play |= dom.attr(self.node, "autoplay").is_some();
                return self.state == State::Waiting;
            }
            _ => {}
        }
        false
    }

    /// Plays on: shows what is due into the page picture. Returns whether the picture
    /// changed and how soon to come back (None: nothing to do until something happens).
    pub fn step(&mut self, fonts: &mut Fonts) -> (bool, Option<u64>) {
        self.mse_step();
        let name = self.picture_name();
        let controls = self.controls;
        let Some(p) = self.player.as_mut() else { return (false, None) };
        let mut drew = false;
        let mut wait = None;
        loop {
            match p.step() {
                Step::Picture { at_ms, .. } => {
                    if self.frames == 0 {
                        sex_pdx::serial_record!("[web.media.first_frame] node={} at_ms={} w={} h={} mse={}",
                            self.node, at_ms, self.size.0, self.size.1, self.mse.is_some() as u8);
                    }
                    drew = true;
                    self.frames += 1;
                }
                Step::Wait { ms } => { wait = Some(ms); break; }
                Step::Paused => break,
                Step::Ended => {
                    if self.looped {
                        p.seek(0);
                        p.play();
                        continue;
                    }
                    if self.want_play {
                        self.want_play = false;
                        self.events.extend_from_slice(&["timeupdate", "pause", "ended"]);
                        web_record!("[web.media.ended] node={} frames={} sound_frames={} played={} err={}", self.node, self.frames, p.heard, p.played(), p.error().map_or(0, |e| e.0));
                    }
                    break;
                }
            }
        }
        let now = sex_pdx::get_ticks();
        if wait.is_some() && now >= self.last_report + REPORT_MS {
            self.last_report = now;
            self.events.push("timeupdate");
        }
        if drew || (controls && self.events.iter().any(|e| matches!(*e, "play" | "pause" | "timeupdate" | "seeked" | "ended"))) {
            publish(fonts, &name, p, controls, self.audio);
            return (true, wait.map(|w| w.min(REPORT_MS)));
        }
        (false, wait.map(|w| w.min(REPORT_MS)))
    }

    /// A Media Source element: open its decoders once the segments are here, and seek
    /// once the target's segments are.
    fn mse_step(&mut self) {
        let Some(m) = self.mse.as_ref() else { return };
        if self.state == State::Failed { return; }
        let ms = |t: f64| (t * 1000.0) as u64;
        if self.player.is_none() {
            let t = match self.pending {
                Some(t) => m.ready_at(t).then_some(t),
                // A stream that starts later than 0 plays from where it starts.
                None => if m.ready_at(0.0) { Some(0.0) } else { m.first().filter(|&f| m.ready_at(f)) },
            };
            let Some(t) = t else { return };
            match m.decoders(t) {
                Ok((Some(v), a)) => self.resized |= self.start(v, a),
                Ok((None, Some(a))) => self.resized |= self.start(a, None),
                Ok((None, None)) => return,
                Err(e) => {
                    let mut text = [0u8; 80];
                    web_record!("[web.mse.failed] node={} err={} why={}", self.node, e.0, e.text(&mut text));
                    self.state = State::Failed;
                    self.events.push("error");
                    return;
                }
            }
            if t > 0.0 { if let Some(p) = self.player.as_mut() { p.seek(ms(t)); } }
            if self.pending.take().is_some() { self.seeked_at = Some(t); self.events.extend_from_slice(&["seeked", "timeupdate"]); }
            return;
        }
        let p = self.player.as_mut().unwrap();
        if let Some(t) = self.pending {
            if m.ready_at(t) {
                web_record!("[web.mse.seek] node={} to={}", self.node, t);
                p.seek(ms(t));
                if core::mem::take(&mut self.resume) { p.play(); }
                self.pending = None;
                self.seeked_at = Some(t);
                self.events.extend_from_slice(&["seeked", "timeupdate"]);
            }
        }
        let now = p.time_ms().max(0) as f64 / 1000.0;
        m.playhead(now);
    }

    /// Shows the camera's newest picture (seq `seq`), when this element shows the
    /// camera and that picture is new. True when it did.
    pub fn live_step(&mut self, fonts: &mut Fonts, picture: &Rc<Image>, seq: u32) -> bool {
        if self.live.is_none() || seq == self.live_seq { return false; }
        // Paused, a stream element holds its first picture.
        if !self.want_play && self.frames > 0 { return false; }
        self.live_seq = seq;
        let name = self.picture_name();
        match fonts.images.iter().position(|(s, _)| *s == name) {
            Some(i) => fonts.images[i].1 = picture.clone(),
            None => fonts.images.push((name, picture.clone())),
        }
        let size = (picture.width, picture.height);
        if self.size != size {
            if self.size.0 > 0 { self.events.push("resize"); }
            self.size = size;
            self.resized = true;
        }
        if self.frames == 0 {
            self.events.extend_from_slice(&["loadedmetadata", "loadeddata", "canplay", "canplaythrough"]);
            if self.want_play { self.events.extend_from_slice(&["play", "playing"]); }
        }
        self.frames += 1;
        // Like playback, a live element tells the page its time (and frame count) every
        // REPORT_MS, or getVideoPlaybackQuality() would stop at the first picture.
        let now = sex_pdx::get_ticks();
        if now >= self.last_report + REPORT_MS {
            self.last_report = now;
            if !self.events.contains(&"timeupdate") { self.events.push("timeupdate"); }
        }
        true
    }

    /// The `media` dispatch for the page: state, then the events since the last one.
    pub fn report(&mut self) -> Option<String> {
        if self.events.is_empty() { return None; }
        let events = self.events.join(",");
        let seeked_at = self.seeked_at.take().filter(|_| self.events.contains(&"seeked"));
        self.events.clear();
        if let Some(from) = self.live {
            let t = sex_pdx::get_ticks().saturating_sub(from) as f64 / 1000.0;
            let ready = if self.frames > 0 { 4 } else { 0 };
            return Some(alloc::format!("media\t{}\t{}\t{}\tInfinity\t{}\t0\t{}\t{}\t{}\t{}", self.node, events, t, !self.want_play as u8, self.size.0, self.size.1, ready, self.frames));
        }
        let (t, d, paused, ended, w, h, ready) = match self.player.as_mut() {
            Some(p) => {
                let d = p.duration_ms();
                (self.pending.or(seeked_at).unwrap_or_else(|| p.time_ms().max(0) as f64 / 1000.0), if d > 0 { alloc::format!("{}", d as f64 / 1000.0) } else { String::new() },
                 p.paused() || p.ended(), p.ended(), self.size.0, self.size.1, 4)
            }
            None => (0.0, String::new(), true, false, 0, 0, 0),
        };
        Some(alloc::format!("media\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", self.node, events, t, d, paused as u8, ended as u8, w, h, ready, self.frames))
    }

    /// Space/K: play or pause.
    /// Whether a toggle would start it playing.
    pub fn stopped(&self) -> bool {
        self.player.as_ref().map_or(true, |p| p.paused() || p.ended())
    }

    /// Whether it plays sound through the program's ring now.
    pub fn sounding(&self) -> bool { self.player.as_ref().is_some_and(|p| p.has_sound() && !p.paused() && !p.ended()) }

    /// Another element is about to play: give up the program's one sound ring, and
    /// pause if playing (only one element plays sound at a time).
    pub fn hush(&mut self) {
        let Some(p) = self.player.as_mut() else { return };
        if !p.has_sound() { return; }
        p.release_sound();
        if !p.paused() && !p.ended() {
            p.pause();
            self.events.push("pause");
        }
        self.want_play = false;
    }

    pub fn toggle(&mut self, dom: &Dom) {
        let playing = self.player.as_ref().is_some_and(|p| !p.paused() && !p.ended());
        self.request(dom, if playing { "pause" } else { "play" }, "");
    }

    pub fn seek_by(&mut self, dom: &Dom, ms: i64) {
        let Some(p) = self.player.as_mut() else { return };
        let to = (p.time_ms() + ms).max(0) as f64 / 1000.0;
        self.request(dom, "seek", &alloc::format!("{to}"));
    }

    /// Draws the element's picture: a poster or nothing until it plays.
    pub fn poster(fonts: &mut Fonts, name: &str, img: Image) {
        put(fonts, name, img.width, img.height, |px| px.copy_from_slice(&img.pixels));
    }
}

/// The address an element plays: its `src`, or its first `<source>` of a kind sex-media
/// can play.
fn source(dom: &Dom, node: NodeId) -> String {
    if let Some(src) = dom.attr(node, "src").filter(|s| !s.trim().is_empty()) {
        return String::from(src.trim());
    }
    for &c in &dom.nodes[node].children {
        if dom.tag(c) != Some("source") { continue; }
        let Some(src) = dom.attr(c, "src").filter(|s| !s.trim().is_empty()) else { continue };
        if media_type_supported(dom.attr(c, "type").unwrap_or("")) {
            return String::from(src.trim());
        }
    }
    String::new()
}

/// A `<source type>` is a hint, not an instruction to try an unsupported first
/// download. Check the full MIME token and its codecs before choosing a URL.
/// An absent type still lets the decoder sniff the bytes.
fn media_type_supported(ty: &str) -> bool {
    let mut parts = ty.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    if mime.is_empty() { return true; }
    let container = match mime.as_str() {
        "video/mp4" | "audio/mp4" | "video/quicktime" | "audio/x-m4a" => 0,
        "video/webm" | "audio/webm" | "video/x-matroska" => 1,
        "video/ogg" | "audio/ogg" => 2,
        "audio/mpeg" | "audio/mp3" | "audio/aac" | "audio/flac" | "audio/wav" | "audio/x-wav" => 3,
        _ => return false,
    };
    for part in parts {
        let Some((key, value)) = part.trim().split_once('=') else { continue };
        if !key.trim().eq_ignore_ascii_case("codecs") { continue; }
        let value = value.trim().trim_matches('"');
        if value.is_empty() { return false; }
        for codec in value.split(',') {
            let codec = codec.trim().to_ascii_lowercase();
            let family = codec.split('.').next().unwrap_or("");
            let known = match container {
                0 => matches!(family, "avc1" | "avc3" | "hvc1" | "hev1" | "av01" | "mp4v" | "mp4a" | "mp3"),
                1 => matches!(family, "vp8" | "vp9" | "vp09" | "av01" | "opus" | "vorbis"),
                2 => matches!(family, "vorbis" | "opus" | "flac"),
                _ => false,
            };
            if !known { return false; }
        }
    }
    true
}

#[cfg(test)]
mod source_tests {
    use super::media_type_supported;

    #[test]
    fn source_type_checks_container_and_codecs() {
        assert!(media_type_supported(""));
        assert!(media_type_supported("video/mp4; codecs=\"avc1.640028, mp4a.40.2\""));
        assert!(media_type_supported("video/webm; codecs=\"vp09.00.51.08, opus\""));
        assert!(!media_type_supported("application/not-video-mp4"));
        assert!(!media_type_supported("video/mp4; codecs=\"vp09.00.51.08\""));
        assert!(!media_type_supported("video/webm; codecs=\"avc1.640028\""));
        assert!(!media_type_supported("video/mp4; codecs=\"\""));
    }
}

/// The video and audio elements in the tree, in document order.
pub fn elements(dom: &Dom) -> Vec<NodeId> {
    dom.descendants(Dom::ROOT).into_iter().filter(|&n| matches!(dom.tag(n), Some("video" | "audio"))).collect()
}

/// Writes the page picture `name`, in place when nothing else holds it.
fn put(fonts: &mut Fonts, name: &str, w: usize, h: usize, fill: impl FnOnce(&mut [u32])) {
    let i = fonts.images.iter().position(|(s, _)| s == name);
    if let Some(i) = i {
        let img = &mut fonts.images[i].1;
        if img.width == w && img.height == h {
            if let Some(img) = Rc::get_mut(img) {
                fill(&mut img.pixels);
                return;
            }
        }
    }
    let mut pixels = alloc::vec![0xFF00_0000u32; w * h];
    fill(&mut pixels);
    let img = Rc::new(Image { width: w, height: h, pixels });
    match i {
        Some(i) => fonts.images[i].1 = img,
        None => fonts.images.push((String::from(name), img)),
    }
}

/// The current picture, with the control bar over it when the element has `controls`.
/// A sound element's picture is the bar alone.
fn publish(fonts: &mut Fonts, name: &str, p: &mut Player, controls: bool, audio: bool) {
    let playing = !p.paused() && !p.ended();
    let (t, d) = (p.time_ms().max(0) as u64, p.duration_ms());
    if audio {
        put(fonts, name, 300, 32, |px| {
            px.fill(0xFFF1_F3F4);
            bar(px, 300, 32, 0, 32, playing, t, d, false);
        });
        return;
    }
    let (w, h) = p.size();
    let pic = p.picture();
    if pic.len() < w * h || w == 0 { return; }
    put(fonts, name, w, h, |px| {
        px.copy_from_slice(&pic[..w * h]);
        if controls && h > BAR_H * 2 { bar(px, w, h, h - BAR_H, BAR_H, playing, t, d, true); }
    });
}

/// Hit test the same source-pixel rectangle the video bar paints.
pub fn fullscreen_button(source: (usize, usize), local: (i32, i32), display: (i32, i32)) -> bool {
    let ((w, h), (x, y), (dw, dh)) = (source, local, display);
    w >= 64 && h > BAR_H * 2 && x >= 0 && x < dw && y >= 0 && y < dh
        && x as i64 * w as i64 / dw as i64 >= (w - 28) as i64
        && y as i64 * h as i64 / dh as i64 >= (h - BAR_H) as i64
}

/// A control bar `rows` high at row `top`: the play or pause sign, then the progress.
/// Over a picture it darkens what is under it.
#[allow(clippy::too_many_arguments)]
fn bar(px: &mut [u32], w: usize, h: usize, top: usize, rows: usize, playing: bool, t: u64, d: u64, over: bool) {
    let rows = rows.min(h - top);
    for y in top..top + rows {
        for p in &mut px[y * w..(y + 1) * w] {
            *p = if over { 0xFF00_0000 | ((*p >> 2) & 0x3F_3F3F) } else { 0xFFDD_DFE1 };
        }
    }
    let ink = if over { 0xFFFF_FFFF } else { 0xFF3C_4043 };
    let mid = top + rows / 2;
    // The sign, 10 px tall, at the left.
    for dy in 0..10usize {
        let y = mid - 5 + dy;
        if y >= h { continue; }
        let row = &mut px[y * w..(y + 1) * w];
        if playing {
            for x in [8usize, 9, 10, 13, 14, 15] { if x < w { row[x] = ink; } }
        } else {
            let half = if dy < 5 { dy } else { 9 - dy };
            for x in 8..(9 + half * 2).min(w) { row[x] = ink; }
        }
    }
    let button = over && w >= 64;
    if button {
        // Four corners distinguish fullscreen from progress and play.
        let left = w - 21;
        for dy in 0..12 {
            let row = &mut px[(mid - 6 + dy) * w..(mid - 5 + dy) * w];
            if dy == 0 || dy == 11 {
                row[left..left + 4].fill(ink);
                row[left + 8..left + 12].fill(ink);
            } else if !(4..8).contains(&dy) {
                row[left] = ink;
                row[left + 11] = ink;
            }
        }
    }
    // Progress: a track and how far along it is.
    let (x0, x1) = (24usize, w.saturating_sub(if button { 30 } else { 8 }));
    if x1 <= x0 { return; }
    let done = if d > 0 { x0 + ((x1 - x0) as u64 * t.min(d) / d) as usize } else { x0 };
    for y in mid - 1..=mid + 1 {
        if y >= h { continue; }
        for x in x0..x1 { px[y * w + x] = if x < done { 0xFF1A_73E8 } else if over { 0xFF80_8080 } else { 0xFF9A_A0A6 }; }
    }
}

/// AVIF pictures for `<img>`: sex-image reads no AV1, so they go through FFmpeg's dav1d.
pub fn decode_avif(bytes: &[u8], max_w: usize, max_h: usize) -> Option<Image> {
    match sex_media::decode_picture(bytes, max_w, max_h) {
        Ok((width, height, pixels)) => {
            let centre = pixels[(height / 2) * width + width / 2];
            web_record!("[web.avif] w={} h={} bytes={} centre={:06x}", width, height, bytes.len(), centre & 0xFF_FFFF);
            Some(Image { width, height, pixels })
        }
        Err(e) => {
            let mut buf = [0u8; 64];
            web_record!("[web.avif] failed: {}", e.text(&mut buf));
            None
        }
    }
}
