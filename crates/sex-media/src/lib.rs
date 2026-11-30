// SPDX-License-Identifier: GPL-3.0-only
//! Video and sound for SexOS programs. FFmpeg (libavformat, libavcodec, libswscale,
//! libswresample) runs inside the calling program's own confinement, linked against
//! sex-libc: the C code reads the file only through a [`Source`], so it holds exactly
//! what the program holds. A hostile file can only crash that program.
//!
//! - [`Decoder`] opens a stream and gives its pictures (scaled to any size, as
//!   0x00RRGGBB) and its sound (48 kHz stereo i16) in order.
//! - [`Player`] plays one: sound goes to the program's sound ring, and the sound
//!   card's clock paces the pictures (ticks pace them when there is no sound). It never
//!   waits: call [`Player::step`] often, from a program's own loop or a browser's.
//!
//! Formats: MP4/MOV, Matroska/WebM, Ogg, MP3, AAC, FLAC and WAV, with H.264, HEVC,
//! VP8, VP9, MPEG-4 and AV1 (dav1d) video and AAC, MP3, Opus, Vorbis, FLAC and PCM sound. A build
//! without FFmpeg (see build.rs) refuses every file as unsupported.
#![no_std]

extern crate alloc;
extern crate sex_libc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
#[allow(unused_imports)]
use core::ffi::{c_char, c_int, c_void};
use sex_app::sound::{Sound, RATE};

mod source;
pub mod subtitles;
#[cfg(any(ffmpeg, test))]
mod track_labels;
pub use source::{Source, Growing, AHEAD, NEAR};
pub mod recording;
pub mod export;
pub mod live;
pub use sex_episodes::{episodes, segments};
pub mod audio_dsp;
pub mod bench;
pub mod frames;

/// FFmpeg's error number, with its text through [`Error::text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub i32);

impl Error {
    /// No FFmpeg in this build.
    pub const UNSUPPORTED: Error = Error(-0x5355_5050);
    pub const NO_MEMORY: Error = Error(-12);
    /// FFmpeg's words for it, such as "Invalid data found when processing input".
    pub fn text(self, buf: &mut [u8]) -> &str {
        if self == Error::UNSUPPORTED {
            let t = b"this build has no video or sound decoder";
            let n = t.len().min(buf.len());
            buf[..n].copy_from_slice(&t[..n]);
            return core::str::from_utf8(&buf[..n]).unwrap_or("");
        }
        if buf.is_empty() { return ""; }
        ffi::error(self.0, buf);
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        core::str::from_utf8(&buf[..n]).unwrap_or("?")
    }
}

/// What a stream holds.
#[derive(Clone, Debug, Default)]
pub struct Info {
    /// 0 when there are no pictures.
    pub width: u32,
    pub height: u32,
    /// Width and height of one sample, or 1:1 for square pixels.
    pub sample_aspect: (u32, u32),
    /// Pictures per second, as a fraction; 0/0 when unknown.
    pub fps: (u32, u32),
    /// 0 when unknown.
    pub duration_ms: u64,
    pub video_codec: Name,
    /// 0 when there is no sound.
    pub sample_rate: u32,
    pub channels: u32,
    pub audio_codec: Name,
    pub format: Name,
}

/// A short name from FFmpeg, such as "h264" or "matroska,webm" (at most 15 bytes).
#[derive(Clone, Copy, Default)]
pub struct Name([u8; 16]);

impl Name {
    pub fn as_str(&self) -> &str {
        let n = self.0.iter().position(|&c| c == 0).unwrap_or(16);
        core::str::from_utf8(&self.0[..n]).unwrap_or("?")
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str(self.as_str()) }
}
impl core::fmt::Display for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str(self.as_str()) }
}

/// What [`Decoder::next`] gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// A picture is in `out`; its time from the stream's start, or -1.
    Picture { at_ms: i64 },
    /// `frames` frames of sound are in `pcm`.
    Sound { frames: usize, at_ms: i64 },
    /// Nothing until more of a growing stream arrives (it ran out at a segment's end).
    Later,
    End,
}

#[cfg(ffmpeg)]
mod ffi {
    use core::ffi::{c_char, c_int, c_void};
    #[repr(C)]
    pub struct RawInfo {
        pub width: c_int,
        pub height: c_int,
        pub fps_num: c_int,
        pub fps_den: c_int,
        pub duration_ms: i64,
        pub codec: [c_char; 16],
        pub sample_rate: c_int,
        pub channels: c_int,
        pub audio_codec: [c_char; 16],
        pub format: [c_char; 16],
        pub sar_num: c_int,
        pub sar_den: c_int,
    }
    pub type ReadFn = unsafe extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int;
    pub type SeekFn = unsafe extern "C" fn(*mut c_void, i64, c_int) -> i64;
    extern "C" {
        pub fn sx_open(opaque: *mut c_void, read: ReadFn, seek: SeekFn, info: *mut RawInfo, err: *mut c_int, growing: c_int) -> *mut c_void;
        pub fn sx_next(s: *mut c_void, out: *mut u32, w: c_int, h: c_int, pcm: *mut i16, cap: c_int,
                       frames: *mut c_int, at_ms: *mut i64) -> c_int;
        pub fn sx_seek(s: *mut c_void, ms: i64) -> c_int;
        pub fn sx_tag(s: *mut c_void, key: *const c_char, out: *mut c_char, cap: c_int) -> c_int;
        pub fn sx_audio_tracks(s: *mut c_void, current: *mut c_int) -> c_int;
        pub fn sx_track_label(s: *mut c_void, subtitles: c_int, n: c_int, title: *mut c_char, lang: *mut c_char, cap: c_int) -> c_int;
        pub fn sx_set_subtitle(s: *mut c_void, n: c_int, cue: unsafe extern "C" fn(*mut c_void, c_int, i64, i64, *const u8, c_int)) -> c_int;
        pub fn sx_set_audio_track(s: *mut c_void, n: c_int) -> c_int;
        pub fn sx_chapter(s: *mut c_void, n: c_int, out: *mut c_char, cap: c_int, start_ms: *mut i64) -> c_int;
        pub fn sx_close(s: *mut c_void);
        fn sx_error(err: c_int, buf: *mut c_char, len: c_int);
    }
    pub fn error(err: i32, buf: &mut [u8]) {
        unsafe { sx_error(err, buf.as_mut_ptr().cast(), buf.len() as c_int) };
    }
}

#[cfg(not(ffmpeg))]
mod ffi {
    pub fn error(_: i32, buf: &mut [u8]) { buf[0] = 0; }
}

/// The source with FFmpeg's read position, at a fixed address for the C callbacks.
#[cfg_attr(not(ffmpeg), allow(dead_code))]
struct Io {
    subtitle: Option<usize>,
    cues: subtitles::Track,
    src: Box<dyn Source>,
    at: u64,
}

#[cfg(ffmpeg)]
const AVERROR_EOF: c_int = -0x2046_4f45; // FFERRTAG('E','O','F',' ')
#[cfg(ffmpeg)]
const AVERROR_EIO: c_int = -5;
#[cfg(ffmpeg)]
const AVSEEK_SIZE: c_int = 0x10000;

#[cfg(ffmpeg)]
unsafe extern "C" fn io_read(opaque: *mut c_void, buf: *mut u8, size: c_int) -> c_int {
    let io = unsafe { &mut *opaque.cast::<Io>() };
    if io.src.len().is_some_and(|len| io.at >= len) || size <= 0 {
        return AVERROR_EOF;
    }
    let out = unsafe { core::slice::from_raw_parts_mut(buf, size as usize) };
    match io.src.read_at(io.at, out) {
        Some(0) => AVERROR_EOF,
        Some(n) => { io.at += n as u64; n as c_int }
        None => AVERROR_EIO,
    }
}

#[cfg(ffmpeg)]
unsafe extern "C" fn io_seek(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    let io = unsafe { &mut *opaque.cast::<Io>() };
    let len = io.src.len().map(|l| l as i64);
    if whence & AVSEEK_SIZE != 0 {
        return len.unwrap_or(-1);
    }
    let base = match (whence & 3, len) { (0, _) => 0, (1, _) => io.at as i64, (2, Some(l)) => l, _ => return -1 };
    let to = base + offset;
    if to < 0 || len.is_some_and(|l| to > l) {
        return -1;
    }
    io.at = to as u64;
    to
}

#[cfg(ffmpeg)]
unsafe extern "C" fn subtitle_packet(opaque: *mut c_void, kind: c_int, start: i64, duration: i64, data: *const u8, len: c_int) {
    if data.is_null() || len <= 0 { return; }
    let io = unsafe { &mut *opaque.cast::<Io>() };
    let bytes = unsafe { core::slice::from_raw_parts(data, len as usize) };
    subtitles::push_packet(&mut io.cues, kind, start, duration, bytes);
}

/// An open stream.
pub struct Decoder {
    #[allow(dead_code)]
    s: *mut c_void,
    io: Box<Io>,
    pub info: Info,
    /// The stream ended where another will follow (`Source::next_stream`).
    parked: bool,
    /// A read found its bytes not here yet; go on once they are.
    #[allow(dead_code)]
    stalled: bool,
    /// The last seek, until a frame comes from it: a stalled read after it lost its
    /// place in the demuxer, so it is done again.
    #[allow(dead_code)]
    sought: Option<u64>,
}

#[cfg_attr(not(ffmpeg), allow(dead_code))]
fn name(raw: &[c_char; 16]) -> Name {
    let mut n = [0u8; 16];
    for (d, s) in n.iter_mut().zip(raw.iter()).take(15) { *d = *s as u8; }
    Name(n)
}

impl Decoder {
    /// Open a stream: its container and codecs must be among those built in.
    /// A growing source should have [`AHEAD`] bytes (or all of them) first.
    pub fn open(src: Box<dyn Source>) -> Result<Decoder, Error> {
        Self::open_io(Box::new(Io { src, at: 0, subtitle: None, cues: subtitles::Track::default() }))
    }

    /// Whether decoding can go on without reading past what has arrived.
    pub fn ready(&self) -> bool {
        source::ready_to_decode(self.io.src.as_ref(), self.io.at, self.parked,
                                self.stalled, self.sought.is_some())
    }

    #[cfg(not(ffmpeg))]
    fn open_io(_: Box<Io>) -> Result<Decoder, Error> { Err(Error::UNSUPPORTED) }

    #[cfg(ffmpeg)]
    fn open_io(mut io: Box<Io>) -> Result<Decoder, Error> {
        let (s, info) = Self::open_raw(&mut io)?;
        Ok(Decoder { s, io, info, parked: false, stalled: false, sought: None })
    }

    /// Opens FFmpeg on `io`, which must stay where it is while the stream is open.
    #[cfg(ffmpeg)]
    fn open_raw(io: &mut Io) -> Result<(*mut c_void, Info), Error> {
        init_libc();
        let mut raw: ffi::RawInfo = unsafe { core::mem::zeroed() };
        let mut err = 0;
        let opaque: *mut Io = io;
        let growing = io.src.growing() as c_int;
        let s = unsafe { ffi::sx_open(opaque.cast(), io_read, io_seek, &mut raw, &mut err, growing) };
        if s.is_null() {
            return Err(Error(err));
        }
        let pos = |v: c_int| v.max(0) as u32;
        let info = Info {
            width: pos(raw.width),
            height: pos(raw.height),
            sample_aspect: if raw.sar_num > 0 && raw.sar_den > 0 { (raw.sar_num as u32, raw.sar_den as u32) } else { (1, 1) },
            fps: if raw.fps_num > 0 && raw.fps_den > 0 { (raw.fps_num as u32, raw.fps_den as u32) } else { (0, 0) },
            duration_ms: raw.duration_ms.max(0) as u64,
            video_codec: name(&raw.codec),
            sample_rate: pos(raw.sample_rate),
            channels: pos(raw.channels),
            audio_codec: name(&raw.audio_codec),
            format: name(&raw.format),
        };
        Ok((s, info))
    }

    /// The next picture or piece of sound. A picture is scaled to `w` x `h` into `out`
    /// (at least `w * h` long); sound goes into `pcm`.
    #[cfg(ffmpeg)]
    pub fn next(&mut self, out: &mut [u32], w: usize, h: usize, pcm: &mut [[i16; 2]]) -> Result<Next, Error> {
        assert!(out.len() >= w * h);
        if self.parked { return self.go_on(out, w, h, pcm); }
        if self.s.is_null() { return Err(Error::UNSUPPORTED); }
        if core::mem::take(&mut self.stalled) {
            if let Some(ms) = self.sought {
                let r = unsafe { ffi::sx_seek(self.s, ms as i64) };
                if r < 0 { return Err(Error(r)); }
                self.io.cues.cues.clear();
            }
        }
        let (mut frames, mut at): (c_int, i64) = (0, -1);
        let r = unsafe {
            ffi::sx_next(self.s, out.as_mut_ptr(), w as c_int, h as c_int, pcm.as_mut_ptr().cast(),
                         pcm.len() as c_int, &mut frames, &mut at)
        };
        match r {
            0 => self.go_on(out, w, h, pcm),
            1 => { self.sought = None; Ok(Next::Picture { at_ms: at }) }
            2 => { self.sought = None; Ok(Next::Sound { frames: frames.max(0) as usize, at_ms: at }) }
            // Bytes still to come: wait for them. A source that says they are here
            // (a file) failed for good: the stream ends there, as before.
            3 if self.io.src.available(self.io.at) == 0 => { self.stalled = true; Ok(Next::Later) }
            3 => Ok(Next::End),
            e => Err(Error(e)),
        }
    }
    #[cfg(not(ffmpeg))]
    pub fn next(&mut self, _: &mut [u32], _: usize, _: usize, _: &mut [[i16; 2]]) -> Result<Next, Error> {
        Err(Error::UNSUPPORTED)
    }

    /// Go to `ms` from the start: decoding restarts at the key frame at or before it.
    #[cfg(ffmpeg)]
    pub fn seek(&mut self, ms: u64) -> Result<(), Error> {
        if self.io.src.restart(ms) { return self.reopen(); }
        if self.s.is_null() { return Err(Error::UNSUPPORTED); }
        let r = unsafe { ffi::sx_seek(self.s, ms as i64) };
        if r < 0 { return Err(Error(r)); }
        self.io.cues.cues.clear();
        (self.sought, self.stalled) = (Some(ms), false);
        Ok(())
    }

    /// The stream ended: carry on with the one that follows, if any.
    #[cfg(ffmpeg)]
    fn go_on(&mut self, out: &mut [u32], w: usize, h: usize, pcm: &mut [[i16; 2]]) -> Result<Next, Error> {
        match self.io.src.next_stream() {
            None => { self.parked = false; Ok(Next::End) }
            Some(false) => { self.parked = true; Ok(Next::Later) }
            Some(true) => {
                self.reopen()?;
                self.next(out, w, h, pcm)
            }
        }
    }

    /// Opens FFmpeg again on the source, which starts over (`restart`, `next_stream`).
    #[cfg(ffmpeg)]
    fn reopen(&mut self) -> Result<(), Error> {
        unsafe { ffi::sx_close(self.s) };
        self.s = core::ptr::null_mut();
        self.io.at = 0;
        self.io.cues.cues.clear();
        self.parked = false;
        let (s, info) = Self::open_raw(&mut self.io)?;
        self.s = s;
        self.info = info;
        if let Some(n) = self.io.subtitle {
            if unsafe { ffi::sx_set_subtitle(s, n as c_int, subtitle_packet) } < 0 { self.io.subtitle = None; }
        }
        Ok(())
    }
    #[cfg(not(ffmpeg))]
    pub fn seek(&mut self, _: u64) -> Result<(), Error> { Err(Error::UNSUPPORTED) }

    /// The file's tag `key` ("title", "artist", "album", "track"...), if it has one.
    pub fn tag(&self, key: &str) -> Option<alloc::string::String> {
        #[cfg(ffmpeg)]
        if !self.s.is_null() {
            let mut k = [0u8; 32];
            let n = key.len().min(31);
            k[..n].copy_from_slice(&key.as_bytes()[..n]);
            let mut out = [0u8; 128];
            let got = unsafe { ffi::sx_tag(self.s, k.as_ptr().cast(), out.as_mut_ptr().cast(), out.len() as c_int) };
            if got < 0 { return None; }
            return Some(alloc::string::String::from_utf8_lossy(&out[..got as usize]).into_owned());
        }
        let _ = key;
        None
    }

    /// How many sound tracks the stream has, and which plays (None for none).
    pub fn audio_tracks(&self) -> (usize, Option<usize>) {
        #[cfg(ffmpeg)]
        if !self.s.is_null() {
            let mut current: c_int = -1;
            let n = unsafe { ffi::sx_audio_tracks(self.s, &mut current) };
            return (n.max(0) as usize, (current >= 0).then_some(current as usize));
        }
        (0, None)
    }

    fn track_labels(&self, subtitles: bool) -> Vec<String> {
        let mut labels = Vec::new();
        #[cfg(ffmpeg)]
        if !self.s.is_null() {
            loop {
                let (mut title, mut lang) = ([0u8; 128], [0u8; 128]);
                let n = labels.len();
                let found = unsafe { ffi::sx_track_label(self.s, subtitles as c_int, n as c_int,
                    title.as_mut_ptr().cast(), lang.as_mut_ptr().cast(), title.len() as c_int) };
                if found == 0 { break; }
                let field = |bytes: &[u8]| String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or(&[])).into_owned();
                labels.push(track_labels::display(&field(&title), &field(&lang), subtitles, n));
            }
        }
        let _ = subtitles;
        labels
    }

    /// The file's chapters in its own order: (title, start in ms). Untitled chapters
    /// have an empty title.
    pub fn chapters(&self) -> Vec<(alloc::string::String, u64)> {
        #[cfg_attr(not(ffmpeg), allow(unused_mut))]
        let mut out = Vec::new();
        #[cfg(ffmpeg)]
        if !self.s.is_null() {
            let count = unsafe { ffi::sx_chapter(self.s, -1, core::ptr::null_mut(), 0, core::ptr::null_mut()) };
            for n in 0..count.clamp(0, 256) {
                let mut title = [0u8; 128];
                let mut start: i64 = 0;
                unsafe { ffi::sx_chapter(self.s, n, title.as_mut_ptr().cast(), title.len() as c_int, &mut start) };
                let len = title.iter().position(|b| *b == 0).unwrap_or(0);
                out.push((alloc::string::String::from_utf8_lossy(&title[..len]).into_owned(), start.max(0) as u64));
            }
        }
        out
    }

    /// Decode sound track `n` instead; seek next so it starts in step.
    pub fn set_audio_track(&mut self, n: usize) -> Result<(), Error> {
        #[cfg(ffmpeg)]
        if !self.s.is_null() {
            let r = unsafe { ffi::sx_set_audio_track(self.s, n as c_int) };
            return if r < 0 { Err(Error(r)) } else { Ok(()) };
        }
        let _ = n;
        Err(Error::UNSUPPORTED)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        #[cfg(ffmpeg)]
        unsafe { ffi::sx_close(self.s) };
    }
}

/// sex-libc's log, exit and clock, unless the program set its own.
#[cfg(ffmpeg)]
fn init_libc() {
    static mut DONE: bool = false;
    unsafe {
        if DONE { return; }
        DONE = true;
    }
    fn log(bytes: &[u8]) {
        sex_pdx::serial_record!("[media.ffmpeg] {}", core::str::from_utf8(bytes).unwrap_or("?").trim_end());
    }
    fn exit(code: c_int) -> ! { sex_pdx::task_finish(code as u64) }
    fn clock() -> (i64, u64) { (0, sex_pdx::get_ticks() * 1_000_000) }
    sex_libc::set_log_default(log);
    sex_libc::set_exit_default(exit);
    sex_libc::time::set_clock_default(clock);
}

/// The most pixels [`decode_picture`] takes in a source picture.
pub const MAX_PICTURE_PIXELS: usize = 16 << 20;

/// Decodes one still picture, such as an AVIF image, or the first picture of any video
/// FFmpeg reads: `(width, height, pixels)` fitted within `max_w` x `max_h`, as opaque
/// 0xFFRRGGBB. An AVIF's alpha plane (a separate item) is not read.
pub fn decode_picture(bytes: &[u8], max_w: usize, max_h: usize) -> Result<(usize, usize, Vec<u32>), Error> {
    let mut owned = Vec::new();
    owned.try_reserve_exact(bytes.len()).map_err(|_| Error::NO_MEMORY)?;
    owned.extend_from_slice(bytes);
    let mut d = Decoder::open(Box::new(owned))?;
    let (sw, sh) = (d.info.width as usize, d.info.height as usize);
    if sw == 0 || sh == 0 || sw.saturating_mul(sh) > MAX_PICTURE_PIXELS {
        return Err(Error::UNSUPPORTED);
    }
    let (w, h) = fit(sw, sh, max_w.max(1), max_h.max(1));
    let mut out = Vec::new();
    out.try_reserve_exact(w * h).map_err(|_| Error::NO_MEMORY)?;
    out.resize(w * h, 0);
    let mut pcm = [[0i16; 2]; 1024];
    loop {
        match d.next(&mut out, w, h, &mut pcm)? {
            Next::Picture { .. } => break,
            Next::Sound { .. } => continue,
            Next::End | Next::Later => return Err(Error::UNSUPPORTED),
        }
    }
    for p in out.iter_mut() { *p |= 0xFF00_0000; }
    Ok((w, h, out))
}

/// The largest size with the stream's aspect ratio that fits in `max_w` x `max_h`.
pub fn fit(w: usize, h: usize, max_w: usize, max_h: usize) -> (usize, usize) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    if w <= max_w && h <= max_h {
        return (w, h);
    }
    if w * max_h >= h * max_w { (max_w, (h * max_w / w).max(1)) } else { ((w * max_h / h).max(1), max_h) }
}

/// What sets the pace: the sound card's clock while sound plays, ticks otherwise.
/// The card reports in whole periods (about 43 ms), so between reports the clock runs
/// on ticks from the last one, never more than a period ahead of it.
struct Clock {
    /// Ticks when PLAYED last moved, and what it read then.
    moved: u64,
    last_played: u64,
    had_pending: bool,
    /// The sound clock reads `base_ms` when the ring's PLAYED reaches `played_base`.
    started: bool,
    base_ms: i64,
    played_base: u64,
    /// The last time this clock gave, and the tick it gave it at.
    last_ms: i64,
    last_tick: u64,
    paused: bool,
    /// Playback speed in percent: time on ticks runs this much faster. Sound sets its
    /// own pace (the ring's rate is raised by as much), so its clock needs no change.
    speed: u32,
}

/// Why sound stopped, when it did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Silence {
    /// Sound was queued and nothing played for 750 ms: no card, or a stuck one.
    Stalled { played: u64, pending: u64 },
}

impl Clock {
    fn new(t: u64) -> Clock {
        Clock { moved: t, last_played: 0, had_pending: false, started: false, base_ms: 0, played_base: 0, last_ms: 0, last_tick: t, paused: false, speed: 100 }
    }

    /// Media time now, in ms. It never goes backwards, except by `set`.
    fn now(&mut self, sound: &mut Option<Sound>) -> (i64, Option<Silence>) {
        let counters = sound.as_ref().map(|s| (s.played_total(), s.written_total()));
        let sample = self.sample(sex_pdx::get_ticks(), counters);
        if sample.1.is_some() { *sound = None; }
        sample
    }

    fn sample(&mut self, ticks: u64, counters: Option<(u64, u64)>) -> (i64, Option<Silence>) {
        if self.paused {
            self.last_tick = ticks;
            self.moved = ticks;
            return (self.last_ms, None);
        }
        let mut at = self.last_ms + ((ticks - self.last_tick) * self.speed as u64 / 100) as i64;
        let mut silence = None;
        if let (Some((played, written)), true) = (counters, self.started) {
            let advanced = played != self.last_played;
            let pending = written.saturating_sub(played);
            if advanced || (pending > 0 && !self.had_pending) {
                self.moved = ticks;
            }
            self.last_played = played;
            self.had_pending = pending > 0;
            let heard = self.base_ms + (played.saturating_sub(self.played_base) * 1000 / RATE as u64) as i64;
            if pending > 0 && ticks.saturating_sub(self.moved) > 750 {
                silence = Some(Silence::Stalled { played, pending });
            } else if pending > 0 {
                at = heard + (((ticks - self.moved) * self.speed as u64 / 100) as i64).min(43 * self.speed as i64 / 100);
            } else if advanced {
                // The ring drained between observations, possibly while a source read
                // blocked. Count only frames actually heard during that interval.
                at = heard;
            }
            // Subsequent empty samples continue on ticks (sound gaps and video-only tails).
        }
        let at = at.max(self.last_ms);
        self.last_ms = at;
        self.last_tick = ticks;
        (at, silence)
    }

    /// Jump to `ms` (a seek); the sound clock starts again with the next sound.
    fn set(&mut self, ms: i64) {
        self.last_ms = ms;
        self.last_tick = sex_pdx::get_ticks();
        self.started = false;
        self.had_pending = false;
    }
}

#[cfg(test)]
mod clock_tests {
    use super::{Clock, Silence};

    #[test]
    fn drained_ring_does_not_charge_a_blocked_read_to_media_time() {
        let mut clock = Clock::new(0);
        clock.started = true;
        assert_eq!(clock.sample(1000, Some((48_000, 50_400))), (1000, None));
        assert_eq!(clock.sample(2000, Some((50_400, 50_400))), (1050, None));
        assert_eq!(clock.sample(2001, Some((50_400, 80_000))), (1050, None));
        assert_eq!(clock.sample(2250, Some((62_400, 80_000))), (1300, None));
    }

    #[test]
    fn empty_audio_tail_continues_on_ticks_and_new_writes_get_a_full_watchdog_interval() {
        let mut clock = Clock::new(0);
        clock.started = true;
        assert_eq!(clock.sample(1000, Some((48_000, 48_000))), (1000, None));
        assert_eq!(clock.sample(2200, Some((48_000, 48_000))), (2200, None));
        assert_eq!(clock.sample(2201, Some((48_000, 96_000))), (2200, None));
        assert_eq!(clock.sample(2952, Some((48_000, 96_000))).1,
                   Some(Silence::Stalled { played: 48_000, pending: 48_000 }));
        assert_eq!(Clock::new(0).sample(900, None), (900, None));
    }
}

/// A decoded picture waiting for its time.
struct Pic {
    due: i64,
    px: Vec<u32>,
}

/// What [`Player::step`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A new picture is due: [`Player::picture`] has it. `n` counts pictures shown.
    Picture { n: u32, at_ms: i64 },
    /// Nothing to show yet; there is no point in calling again for about `ms`.
    Wait { ms: u64 },
    /// Paused: nothing happens until [`Player::play`].
    Paused,
    /// The stream has played to its end.
    Ended,
}

const PCM_CAP: usize = 16384;
/// Pictures decoded ahead: up to about two seconds, within a memory budget, so sound
/// keeps flowing while the program is busy with other work.
const QUEUE_BYTES: usize = 32 * 1024 * 1024;
const QUEUE_MAX: usize = 48;
/// Silence that goes before sound starting later than the pictures; at most this long.
const PAD_MAX_MS: i64 = 30_000;
static SILENCE: [[i16; 2]; 1024] = [[0; 2]; 1024];
/// How long one step may decode before it gives the caller its loop back.
const STEP_BUDGET_MS: u64 = 12;
/// With less than this much sound queued (a quarter second), a step may decode for
/// up to LOW_BUDGET_MS.
const LOW_FRAMES: u64 = RATE as u64 / 4;
const LOW_BUDGET_MS: u64 = 40;

/// Plays one stream. Sound goes to this program's sound ring; pictures are decoded
/// ahead into a short queue and each becomes current at its time.
pub struct Player {
    dec: Decoder,
    /// Sound from a stream of its own (Media Source: separate video and audio
    /// SourceBuffers). Decoding pulls from whichever ready stream is behind.
    audio: Option<Decoder>,
    /// Which streams reached their end, and the last time each gave (ms).
    ended_parts: (bool, bool),
    last_at: (i64, i64),
    w: usize,
    h: usize,
    sound: Option<Sound>,
    clock: Clock,
    queue: VecDeque<Pic>,
    free: Vec<Vec<u32>>,
    cap: usize,
    current: Vec<u32>,
    pcm: Vec<[i16; 2]>,
    /// Decoded sound not yet in the ring: pcm[left.0..left.1].
    left: (usize, usize),
    pad: u64,
    decoded: u64,
    eof: bool,
    ended: bool,
    /// After a seek: drop what comes before this.
    skip_until: i64,
    /// A paused seek decodes just its target picture. Resume repositions the
    /// demuxer so audio skipped during the preview starts at the requested time.
    preview_pending: bool,
    preview_decoded: bool,
    error: Option<Error>,
    silence: Option<Silence>,
    // What was shown and heard, for logs and tests.
    pub shown: u32,
    pub heard: u64,
    pub late_ms: i64,
    volume: u8,
    muted: bool,
    /// Sound boost, equalizer and dialogue lift, applied to every frame decoded (None:
    /// sound as the file has it).
    effects: Option<audio_dsp::AudioDsp>,
    /// Sound is held back, and the clock with it, until this much is queued, so a
    /// slow start (FFmpeg warming up, a busy page) doesn't open with a gap.
    priming: bool,
    /// The ring's WRITTEN count when priming began: sound before it was skipped.
    prime_from: u64,
    /// Whether this player plays sound: it takes the ring when it first plays, and
    /// can give it up (`release_sound`) for another player in the same program.
    wants_sound: bool,
}

/// Sound queued before it starts: half a second.
const PRIME_FRAMES: u64 = RATE as u64 / 2;

impl Player {
    /// Play `dec` with pictures scaled to `w` x `h` (see [`fit`]). With `sound` false
    /// the stream plays silent, paced by ticks. It starts paused if `paused`.
    pub fn new(dec: Decoder, w: usize, h: usize, sound: bool, paused: bool) -> Player {
        let pictures = dec.info.width > 0 && dec.info.height > 0 && w > 0 && h > 0;
        let (w, h) = if pictures { (w, h) } else { (0, 0) };
        let cap = (QUEUE_BYTES / (w * h * 4).max(1)).clamp(2, QUEUE_MAX);
        let wants_sound = sound && dec.info.sample_rate > 0;
        let mut p = Player {
            dec, audio: None, ended_parts: (false, false), last_at: (i64::MIN, i64::MIN), w, h, sound: None, clock: Clock::new(sex_pdx::get_ticks()), queue: VecDeque::new(), free: Vec::new(), cap,
            current: Vec::new(), pcm: Vec::new(), left: (0, 0), pad: 0, decoded: 0, eof: false, ended: false,
            skip_until: i64::MIN, preview_pending: false, preview_decoded: false, error: None, silence: None, shown: 0, heard: 0, late_ms: 0, volume: 100, muted: false, effects: None, priming: false, prime_from: 0, wants_sound,
        };
        if paused {
            p.clock.paused = true;
        } else {
            p.claim_sound();
        }
        p
    }

    /// Play pictures from `video` and sound from `audio`, two streams of one
    /// presentation on the same clock (Media Source's separate SourceBuffers).
    pub fn pair(mut video: Decoder, audio: Decoder, w: usize, h: usize, sound: bool, paused: bool) -> Player {
        video.info.sample_rate = audio.info.sample_rate;
        video.info.channels = audio.info.channels;
        video.info.audio_codec = audio.info.audio_codec;
        video.info.duration_ms = video.info.duration_ms.max(audio.info.duration_ms);
        let mut p = Player::new(video, w, h, sound, true);
        p.audio = Some(audio);
        p.wants_sound = sound && p.dec.info.sample_rate > 0;
        if !paused { p.play(); }
        p
    }

    pub fn info(&self) -> &Info { &self.dec.info }
    /// The picture size, (0, 0) for sound only.
    pub fn size(&self) -> (usize, usize) { (self.w, self.h) }
    /// The picture shown now, `w * h` pixels, empty before the first.
    pub fn picture(&self) -> &[u32] { &self.current }
    /// Whether this player holds the program's sound ring: false before it first
    /// plays, after `release_sound`, with no ring, or after the sound stalled.
    pub fn has_sound(&self) -> bool { self.sound.is_some() }
    pub fn silence(&self) -> Option<Silence> { self.silence }
    /// FFmpeg's error, if decoding stopped on one.
    pub fn error(&self) -> Option<Error> { self.error }
    pub fn paused(&self) -> bool { self.clock.paused }
    pub fn ended(&self) -> bool { self.ended }
    /// Frames of sound the card has played since this player opened its ring.
    pub fn played(&self) -> u64 { self.sound.as_ref().map_or(0, |s| s.played()) }
    pub fn duration_ms(&self) -> u64 { self.dec.info.duration_ms }

    /// Media time now, in ms.
    pub fn time_ms(&mut self) -> i64 {
        let (at, silence) = self.clock.now(&mut self.sound);
        if silence.is_some() { self.silence = silence; }
        at
    }

    pub fn pause(&mut self) {
        if self.clock.paused { return; }
        let _ = self.time_ms();
        self.clock.paused = true;
        if let Some(s) = self.sound.as_mut() { s.pause(true); }
    }

    pub fn play(&mut self) {
        let claimed = self.claim_sound();
        if self.ended {
            // Playing an ended stream starts it again, as a browser does.
            self.seek(0);
        } else if self.preview_decoded || (claimed && self.decoded > 0) {
            // Sound decoded while the ring was elsewhere was dropped: decode again
            // from here so sound and pictures line up.
            let at = self.clock.last_ms.max(0) as u64;
            self.seek(at);
        }
        self.preview_pending = false;
        self.preview_decoded = false;
        if !self.clock.paused { return; }
        self.clock.paused = false;
        let t = sex_pdx::get_ticks();
        self.clock.last_tick = t;
        self.clock.moved = t;
        if self.priming { return; }
        if let Some(s) = self.sound.as_mut() { s.pause(false); }
    }

    /// Takes this program's sound ring if this player wants sound and has none.
    /// True when it did. A program has one ring: before this, every other player
    /// in the program must have called `release_sound`.
    fn claim_sound(&mut self) -> bool {
        if !self.wants_sound || self.sound.is_some() { return false; }
        self.sound = Sound::open();
        if self.sound.is_none() { self.wants_sound = false; return false; }
        self.apply_volume();
        if self.clock.speed != 100 { let r = RATE * self.clock.speed / 100; if let Some(s) = self.sound.as_mut() { s.set_rate(r); } }
        self.clock.started = false;
        self.prime();
        true
    }

    /// Gives up the sound ring without touching it, so another player in this
    /// program can take it. Sound decoded meanwhile is dropped; `play` takes the
    /// ring back. Pause the player too, or it plays on silent, paced by ticks.
    pub fn release_sound(&mut self) {
        if let Some(s) = self.sound.take() {
            // The ring is the next owner's now: closing or pausing it would be theirs.
            core::mem::forget(s);
        }
        self.priming = false;
        self.left = (0, 0);
        self.pad = 0;
    }

    /// Hold the sound ring until PRIME_FRAMES are queued (see `step`).
    fn prime(&mut self) {
        if let Some(s) = self.sound.as_mut() {
            s.pause(true);
            self.prime_from = s.written_total();
            self.priming = true;
        }
    }

    /// Whether priming is still under way; ends it once enough sound is queued.
    fn priming(&mut self) -> bool {
        if !self.priming { return false; }
        let lead = self.sound.as_ref().map_or(u64::MAX, |s| s.written_total().saturating_sub(s.played_total().max(self.prime_from)));
        // A ring with no room ends it too: Bell applies a seek's skip only while
        // the ring plays, so a held ring can stay full of the skipped sound.
        let blocked = self.left.0 < self.left.1 || self.pad > 0;
        let full = self.queue.len() >= self.cap;
        if lead < PRIME_FRAMES && !self.eof && !full && !blocked && self.error.is_none() {
            // Time stands still meanwhile, as when paused.
            let t = sex_pdx::get_ticks();
            self.clock.last_tick = t;
            self.clock.moved = t;
            return true;
        }
        self.priming = false;
        let t = sex_pdx::get_ticks();
        self.clock.last_tick = t;
        self.clock.moved = t;
        if !self.clock.paused {
            if let Some(s) = self.sound.as_mut() { s.pause(false); }
        }
        false
    }

    /// Playback speed in percent, 25..=400 (sound at 48 kHz stays within Bell's rates).
    /// Sound is played faster or slower as it is, so its pitch moves with it.
    pub fn set_speed(&mut self, percent: u32) {
        let percent = percent.clamp(25, 400);
        let _ = self.time_ms();
        self.clock.speed = percent;
        if let Some(s) = self.sound.as_mut() { s.set_rate(RATE * percent / 100); }
    }
    pub fn speed(&self) -> u32 { self.clock.speed }

    /// Sound tracks: how many, and which plays.
    pub fn audio_tracks(&self) -> (usize, Option<usize>) {
        match self.audio.as_ref() { Some(a) => a.audio_tracks(), None => self.dec.audio_tracks() }
    }
    pub fn audio_track_labels(&self) -> Vec<String> {
        self.audio.as_ref().unwrap_or(&self.dec).track_labels(false)
    }
    pub fn subtitle_track_labels(&self) -> Vec<String> { self.dec.track_labels(true) }
    pub fn subtitle_track(&self) -> Option<usize> { self.dec.io.subtitle }
    pub fn embedded_subtitle_at(&self, ms: u64, out: &mut String) -> bool { self.dec.io.cues.at(ms, out) }
    pub fn set_subtitle_track(&mut self, track: Option<usize>) -> Result<(), Error> {
        if track == self.subtitle_track() { return Ok(()); }
        #[cfg(ffmpeg)]
        if !self.dec.s.is_null() {
            let index = match track { Some(n) => c_int::try_from(n).map_err(|_| Error(-22))?, None => -1 };
            let result = unsafe { ffi::sx_set_subtitle(self.dec.s, index, subtitle_packet) };
            if result < 0 { return Err(Error(result)); }
            self.dec.io.subtitle = track;
            self.dec.io.cues.cues.clear();
            if track.is_some() {
                let at = self.time_ms().max(0) as u64;
                self.seek(at);
            }
            return Ok(());
        }
        Err(Error::UNSUPPORTED)
    }
    /// The video's chapters: (title, start in ms).
    pub fn chapters(&self) -> Vec<(alloc::string::String, u64)> { self.dec.chapters() }
    /// Play sound track `n` from where playback is now.
    pub fn set_audio_track(&mut self, n: usize) -> Result<(), Error> {
        let at = self.time_ms().max(0) as u64;
        match self.audio.as_mut() { Some(a) => a.set_audio_track(n)?, None => self.dec.set_audio_track(n)? }
        self.seek(at);
        Ok(())
    }

    /// Sound boost (50-300%), equalizer preset or bands, and dialogue lift, from the
    /// next sound decoded on. The identity settings turn the effects off.
    pub fn set_sound_effects(&mut self, config: audio_dsp::AudioDspConfig) {
        let config = config.normalized();
        if config.is_identity() { self.effects = None; return; }
        match self.effects.as_mut() {
            Some(fx) => fx.set_config(config),
            None => self.effects = Some(audio_dsp::AudioDsp::new(RATE, config)),
        }
    }
    pub fn sound_effects(&self) -> audio_dsp::AudioDspConfig {
        self.effects.as_ref().map(|fx| fx.config()).unwrap_or_default()
    }

    /// 0..=100.
    pub fn set_volume(&mut self, percent: u8) {
        self.volume = percent.min(100);
        self.apply_volume();
    }
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.apply_volume();
    }
    fn apply_volume(&mut self) {
        let v = if self.muted { 0 } else { self.volume };
        if let Some(s) = self.sound.as_mut() { s.set_volume(v); }
    }

    /// Go to `ms` from the start. The picture at that time shows once it is decoded.
    pub fn seek(&mut self, ms: u64) {
        let ms = if self.dec.info.duration_ms > 0 { ms.min(self.dec.info.duration_ms) } else { ms };
        if let Err(e) = self.dec.seek(ms) {
            sex_pdx::serial_record!("[media.seek.failed] ms={} err={}", ms, e.0);
            return;
        }
        if let Some(a) = self.audio.as_mut() {
            if let Err(e) = a.seek(ms) { sex_pdx::serial_record!("[media.seek.failed] ms={} err={} part=audio", ms, e.0); }
        }
        self.ended_parts = (false, false);
        self.last_at = (i64::MIN, i64::MIN);
        while let Some(p) = self.queue.pop_front() { self.free.push(p.px); }
        self.left = (0, 0);
        self.pad = 0;
        self.eof = false;
        self.ended = false;
        self.skip_until = ms as i64;
        self.preview_pending = self.clock.paused && self.w > 0;
        self.preview_decoded = false;
        // A stream that reached its end closed its ring: open it again first, or Bell
        // drops the stream the moment the skip empties it.
        if let Some(s) = self.sound.as_mut() { s.reopen(); s.skip(); }
        self.clock.set(ms as i64);
        self.prime();
    }

    /// Advance asynchronous input while waiting for the next picture or sound
    /// period, without decoding or touching the playback clock.
    pub fn poll_sources(&mut self) -> bool {
        let pending = self.dec.io.src.poll();
        self.audio.as_mut().is_some_and(|audio| audio.io.src.poll()) || pending
    }

    /// Do the work there is now without waiting: decode ahead, keep the sound ring
    /// fed, and make the next picture current when its time has come.
    pub fn step(&mut self) -> Step {
        if self.ended {
            return Step::Ended;
        }
        self.poll_sources();
        if self.clock.paused {
            if self.preview_pending {
                let begun = sex_pdx::get_ticks();
                while !self.eof && self.queue.is_empty() && self.next_part().is_some() {
                    self.preview_decoded = true;
                    self.decode();
                    if sex_pdx::get_ticks().saturating_sub(begun) >= STEP_BUDGET_MS { break; }
                }
                if let Some(pic) = self.queue.pop_front() {
                    let old = core::mem::replace(&mut self.current, pic.px);
                    if !old.is_empty() { self.free.push(old); }
                    self.preview_pending = false;
                    self.shown += 1;
                    return Step::Picture { n: self.shown - 1, at_ms: pic.due };
                }
                if self.eof {
                    self.preview_pending = false;
                    if !self.current.is_empty() {
                        self.shown += 1;
                        return Step::Picture { n: self.shown - 1, at_ms: self.skip_until };
                    }
                } else { return Step::Wait { ms: 1 }; }
            }
            return Step::Paused;
        }
        let begun = sex_pdx::get_ticks();
        loop {
            self.feed();
            self.priming();
            let now = self.time_ms();
            // The oldest picture whose time has come becomes current. A caller that
            // only draws now and then calls again until it gets no picture, then
            // draws the last.
            if self.queue.front().is_some_and(|p| p.due <= now) {
                let p = self.queue.pop_front().unwrap();
                self.late_ms = self.late_ms.max(now - p.due);
                let old = core::mem::replace(&mut self.current, p.px);
                if !old.is_empty() { self.free.push(old); }
                self.shown += 1;
                return Step::Picture { n: self.shown - 1, at_ms: p.due };
            }
            let sound_waits = self.left.0 < self.left.1 || self.pad > 0;
            let full = self.queue.len() >= self.cap;
            if self.eof && self.queue.is_empty() && !sound_waits {
                // Let the last sound play out before calling it ended.
                let pending = self.sound.as_ref().map_or(0, |s| s.written_total().saturating_sub(s.played_total()));
                if pending == 0 {
                    self.ended = true;
                    self.dec.io.src.playback_finished();
                    if let Some(audio) = &mut self.audio { audio.io.src.playback_finished(); }
                    return Step::Ended;
                }
                return Step::Wait { ms: 10 };
            }
            let starved = self.next_part().is_none();
            // Sound running low gets a longer turn: a gap is worse than a late picture.
            let low = self.sound.as_ref().is_some_and(|s| s.written_total().saturating_sub(s.played_total()) < LOW_FRAMES);
            let budget = if low && !self.priming { LOW_BUDGET_MS } else { STEP_BUDGET_MS };
            if self.eof || full || sound_waits || starved || sex_pdx::get_ticks() - begun >= budget {
                let until = self.queue.front().map_or(10, |p| (p.due - now).clamp(1, 16) as u64);
                return Step::Wait { ms: if sound_waits || starved { until.min(5) } else { until } };
            }
            self.decode();
        }
    }

    /// Put waiting sound into the ring; false if some still waits for room.
    fn feed(&mut self) -> bool {
        while self.pad > 0 {
            let Some(s) = self.sound.as_mut() else { self.pad = 0; break };
            let n = s.write(&SILENCE[..self.pad.min(SILENCE.len() as u64) as usize]);
            self.pad -= n as u64;
            if n == 0 { return false; }
        }
        if self.left.0 < self.left.1 {
            let Some(s) = self.sound.as_mut() else { self.left = (0, 0); return true };
            let n = s.write(&self.pcm[self.left.0..self.left.1]);
            self.left.0 += n;
            self.heard += n as u64;
            if self.left.0 < self.left.1 { return false; }
        }
        true
    }

    /// Decode one thing. False when it gave nothing to queue (sound, or a dropped
    /// picture), so the caller may go on.
    fn decode(&mut self) -> bool {
        let (w, h) = (self.w, self.h);
        let mut px = match self.free.pop() {
            Some(px) => px,
            None => {
                let mut px = Vec::new();
                if px.try_reserve_exact(w * h).is_err() {
                    self.fail(Error::NO_MEMORY);
                    return true;
                }
                px.resize(w * h, 0u32);
                px
            }
        };
        if self.pcm.is_empty() {
            self.pcm = alloc::vec![[0; 2]; PCM_CAP];
        }
        let Some(second) = self.next_part() else { self.free.push(px); return false };
        let dec = if second { self.audio.as_mut().unwrap() } else { &mut self.dec };
        let got = dec.next(&mut px, w, h, &mut self.pcm);
        match &got {
            Ok(Next::Picture { at_ms }) | Ok(Next::Sound { at_ms, .. }) if *at_ms >= 0 => {
                if second { self.last_at.1 = *at_ms } else { self.last_at.0 = *at_ms }
            }
            Ok(Next::End) => {
                if second { self.ended_parts.1 = true } else { self.ended_parts.0 = true }
                if self.audio.is_some() && !(self.ended_parts.0 && self.ended_parts.1) {
                    self.free.push(px);
                    return true;
                }
            }
            _ => {}
        }
        match got {
            Err(e) => {
                self.free.push(px);
                self.fail(e);
                true
            }
            Ok(Next::Later) => {
                self.free.push(px);
                false
            }
            Ok(Next::End) => {
                self.free.push(px);
                self.eof = true;
                if let Some(s) = self.sound.as_mut() { s.close(); }
                true
            }
            Ok(Next::Picture { at_ms }) => {
                let (num, den) = match self.dec.info.fps { (0, _) | (_, 0) => (25, 1), f => f };
                let due = if at_ms >= 0 { at_ms } else { (self.decoded * 1000 * den as u64 / num as u64) as i64 };
                self.decoded += 1;
                if due < self.skip_until {
                    // Keep the last picture if the paused target falls past the
                    // final timestamp. The UI redraws only after reaching EOF.
                    if self.preview_pending { core::mem::swap(&mut self.current, &mut px); }
                    if !px.is_empty() { self.free.push(px); }
                    return false;
                }
                self.queue.push_back(Pic { due, px });
                true
            }
            Ok(Next::Sound { frames, at_ms }) => {
                self.free.push(px);
                if self.preview_pending || self.sound.is_none() || (at_ms >= 0 && at_ms < self.skip_until) {
                    return false;
                }
                if !self.clock.started {
                    // The sound clock reads this stream time once its first frame plays.
                    // Sound that starts later than now waits behind silence, keeping its
                    // place.
                    let (now, _) = self.clock.now(&mut self.sound);
                    let at = at_ms.max(0);
                    let s = self.sound.as_ref().unwrap();
                    self.clock.started = true;
                    self.clock.base_ms = at.min(now);
                    self.clock.played_base = s.written_total();
                    self.clock.moved = sex_pdx::get_ticks();
                    self.pad = ((at - at.min(now)).min(PAD_MAX_MS) as u64) * RATE as u64 / 1000;
                }
                self.left = (0, frames.min(self.pcm.len()));
                if let Some(fx) = self.effects.as_mut() { fx.process_stereo_frames(&mut self.pcm[..self.left.1]); }
                false
            }
        }
    }

    /// Which stream to decode from next: Some(false) the main one, Some(true) the
    /// separate sound, None when neither has enough here to go on.
    fn next_part(&self) -> Option<bool> {
        let main = !self.ended_parts.0 && self.dec.ready();
        let Some(a) = self.audio.as_ref() else { return main.then_some(false) };
        let second = !self.ended_parts.1 && a.ready();
        match (main, second) {
            (true, true) => Some(self.last_at.1 < self.last_at.0),
            (true, false) => Some(false),
            (false, true) => Some(true),
            (false, false) => None,
        }
    }

    fn fail(&mut self, e: Error) {
        sex_pdx::serial_record!("[media.decode.failed] err={}", e.0);
        self.error = Some(e);
        self.eof = true;
        if let Some(s) = self.sound.as_mut() { s.close(); }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(s) = self.sound.as_mut() {
            s.skip();
            s.close();
        }
    }
}
