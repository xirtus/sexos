// SPDX-License-Identifier: GPL-3.0-only
//! Thumbnails in Files: the Icons view (Ctrl+G) shows pictures as themselves.
//!
//! Pictures (PNG, JPEG, GIF, WebP) are made small in the background, one per piece of
//! work between keys, and kept in Files' own folder (`thumbs/`), named by path, size and
//! modification time; the folder opened again draws from there without decoding anything.
//! Other files and folders show their icon from the SexOS icon set (`sex_icons`).
//!
//! Documents are drawn by their own program, one at a time, run with no window:
//! `NAME --thumb @/in @/out 112` writes the thumbnail straight into the same cache, in
//! the same format (u16 LE width, u16 LE height, RGB rows). A helper that is missing,
//! fails or takes too long leaves the kind tile.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sex_app::files::{self, Entry};
use sex_app::Window;

use crate::{at, join};


/// Largest side of a thumbnail, in pixels.
pub const SIDE: usize = 112;
const DIR: &[u8] = b"thumbs";
/// Pictures larger than this are not read for a thumbnail.
const FILE_MAX: u64 = 48 * 1024 * 1024;

/// The tile pictures are drawn over (they may be transparent).
const TILE: u32 = 0x181C28;

/// A picture, or the kind of file whose tile stays its icon (the label says why: `PICTURE?` failed).
#[allow(dead_code)]
pub enum Thumb { Picture { w: usize, h: usize, px: Vec<u32> }, Kind(&'static str) }

/// What one folder's thumbnails took.
#[derive(Default, Clone, Copy)]
pub struct Tally { pub pictures: usize, pub made: usize, pub cached: usize, pub failed: usize, pub started: u64,
                   /// Files a helper program draws: how many, drawn now, from the cache.
                   pub documents: usize, pub drawn: usize, pub from_cache: usize,
                   /// When the last picture was done: `ms` counts pictures only.
                   pub pictures_done: u64 }

/// Kinds a program draws a thumbnail of with `--thumb`, and that program.
const HELPERS: &[(&str, &[u8])] = &[("PDF", b"vellum"), ("RAW", b"gaze")];
/// A helper run that has not ended by now is ended.
const HELPER_MS: u64 = 20_000;
static HELPER_RUNS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x7B00_0000);

/// The helper drawing one document: (cookie, document path, cache name, started at).
struct Helping { cookie: u32, program: &'static [u8], path: Vec<u8>, name: Vec<u8>, started: u64 }

pub struct Thumbs {
    pub on: bool,
    made: BTreeMap<Vec<u8>, Thumb>,
    queue: VecDeque<(Vec<u8>, u64)>,
    /// Documents waiting for their helper, after the pictures.
    documents: VecDeque<(Vec<u8>, u64, &'static [u8])>,
    helping: Option<Helping>,
    /// Helpers found missing this run, so they are not asked again.
    missing: Vec<&'static [u8]>,
    /// Where Files' own folder is as an absolute path, if helpers may write there.
    own: Option<Vec<u8>>,
    pub tally: Tally,
    /// The folder whose thumbnails are being made, logged when the queue empties.
    folder: Vec<u8>,
    dir_ready: bool,
}

pub fn kind(name: &[u8], dir: bool) -> Option<&'static str> {
    if dir { return Some("FOLDER"); }
    let ext = match name.iter().rposition(|b| *b == b'.') { Some(i) => &name[i + 1..], None => return Some("FILE") };
    let mut e = [0u8; 5];
    if ext.len() > e.len() { return Some("FILE"); }
    for (o, b) in e.iter_mut().zip(ext) { *o = b.to_ascii_lowercase(); }
    Some(match &e[..ext.len()] {
        b"png" | b"jpg" | b"jpeg" | b"gif" | b"webp" => return None,
        b"pdf" => "PDF",
        // Camera RAW: Gaze draws the embedded preview.
        b"dng" | b"cr2" | b"cr3" | b"nef" | b"arw" | b"orf" | b"rw2" | b"pef" | b"raf" => "RAW",
        b"mp4" | b"webm" | b"mkv" | b"mov" | b"avi" | b"m4v" => "VIDEO",
        b"mp3" | b"ogg" | b"opus" | b"flac" | b"wav" | b"m4a" => "AUDIO",
        b"txt" | b"md" | b"rs" | b"toml" | b"json" | b"csv" | b"log" | b"html" | b"css" | b"js" => "TEXT",
        b"zip" | b"tar" | b"gz" | b"xz" | b"zst" => "ARCHIVE",
        _ => "FILE",
    })
}

fn fnv(bytes: &[u8]) -> u64 { bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)) }

impl Thumbs {
    pub const fn new() -> Self {
        Thumbs { on: false, made: BTreeMap::new(), queue: VecDeque::new(), documents: VecDeque::new(), helping: None, missing: Vec::new(), own: None,
                 tally: Tally { pictures: 0, made: 0, cached: 0, failed: 0, started: 0, documents: 0, drawn: 0, from_cache: 0, pictures_done: 0 }, folder: Vec::new(),
                 dir_ready: false }
    }
    /// The picture made for `path`, if any: (width, height, pixels).
    pub fn picture(&self, path: &[u8]) -> Option<(usize, usize, &[u32])> {
        match self.made.get(path) { Some(Thumb::Picture { w, h, px }) => Some((*w, *h, px.as_slice())), _ => None }
    }
    pub fn busy(&self) -> bool { self.on && (!self.queue.is_empty() || !self.documents.is_empty() || self.helping.is_some()) }
    /// Queues the pictures of a freshly listed folder that have no thumbnail yet.
    pub fn folder(&mut self, cwd: &[u8], entries: &[Entry]) {
        self.queue.clear();
        self.documents.clear();
        // A helper still drawing for the folder left behind is ended.
        if let Some(h) = self.helping.take() { sex_app::launch::kill(h.cookie); }
        self.folder = cwd.to_vec();
        self.tally = Tally { started: sex_pdx::get_ticks(), ..Tally::default() };
        for e in entries {
            let path = join(cwd, &e.name);
            match kind(&e.name, e.dir) {
                None => {
                    self.tally.pictures += 1;
                    if !self.made.contains_key(&path) { self.queue.push_back((path, e.size)); }
                }
                Some(k) => if let Some((_, program)) = HELPERS.iter().find(|(h, _)| *h == k) {
                    if e.size == 0 { continue; }
                    self.tally.documents += 1;
                    if !self.made.contains_key(&path) { self.documents.push_back((path, e.size, program)); }
                },
            }
        }
        if self.on && !self.busy() && self.tally.pictures + self.tally.documents > 0 { self.report(); }
    }
    fn report(&self) {
        let t = &self.tally;
        sex_pdx::serial_record!("[files.app.thumbs] dir={} pictures={} made={} cached={} failed={} ms={} documents={} drawn={} from_cache={}",
            crate::shown(&self.folder), t.pictures, t.made, t.cached, t.failed,
            if t.pictures_done != 0 { t.pictures_done } else { sex_pdx::get_ticks() }.saturating_sub(t.started), t.documents, t.drawn, t.from_cache);
    }
    fn cache_name(window: &mut Window, path: &[u8], size: u64) -> Vec<u8> {
        let mtime = files::stat(window, &at(path)).map(|s| s.mtime).unwrap_or(0);
        alloc::format!("thumbs/{:016x}-{}-{}", fnv(path), size, mtime).into_bytes()
    }
    fn ready(&mut self, window: &mut Window) {
        if self.dir_ready { return; }
        let _ = files::mkdir(window, DIR);
        self.dir_ready = true;
        // Files' own folder, as a helper is handed it: `/data/NAME/thumbs` is the same
        // folder only if Files runs as `loom` and holds the whole filesystem.
        let mut own = sex_pdx::program_store::DATA.to_vec();
        own.extend_from_slice(b"loom");
        let mut probe = own.clone();
        probe.extend_from_slice(b"/thumbs");
        self.own = files::stat(window, &at(&probe)).ok().filter(|s| s.dir).map(|_| own);
    }
    /// Makes one thumbnail. True when the grid should be drawn again.
    pub fn step(&mut self, window: &mut Window) -> bool {
        let Some((path, size)) = self.queue.pop_front() else { return self.document_step(window) };
        let name = Self::cache_name(window, &path, size);
        let thumb = match self.cached(window, &name) {
            Some(t) => { self.tally.cached += 1; t }
            None => match picture(window, &path, size) {
                Some((w, h, px)) => {
                    self.tally.made += 1;
                    self.keep(window, &name, w, h, &px);
                    Thumb::Picture { w, h, px }
                }
                None => { self.tally.failed += 1; Thumb::Kind("PICTURE?") }
            },
        };
        self.made.insert(path, thumb);
        if self.queue.is_empty() { self.tally.pictures_done = sex_pdx::get_ticks(); }
        if !self.busy() { self.report(); }
        true
    }
    /// Starts the next document's helper, or looks at the one running.
    fn document_step(&mut self, window: &mut Window) -> bool {
        use sex_app::launch::{self, Event};
        if let Some(h) = &self.helping {
            let (cookie, program) = (h.cookie, h.program);
            let ended = match launch::poll(cookie) {
                Some(Event::Started { .. }) => return false,
                Some(Event::Refused { code, .. }) => {
                    // Not installed: the kind tile, and no more asking this run.
                    if code == sex_pdx::program_store::NOT_FOUND as u32 && !self.missing.contains(&program) { self.missing.push(program); }
                    Some(alloc::format!("refused code={}", code))
                }
                Some(Event::Done { status: Some(0), .. }) => None,
                Some(Event::Done { status, .. }) => Some(alloc::format!("status={}", status.map_or(-1, |s| s as i64))),
                None if sex_pdx::get_ticks().saturating_sub(h.started) > HELPER_MS => { launch::kill(cookie); Some(String::from("timeout")) }
                None => { let _ = sex_pdx::sys_wait_self_ticks(2); return false; }
            };
            let h = self.helping.take().unwrap();
            let ms = sex_pdx::get_ticks().saturating_sub(h.started);
            let thumb = match ended {
                None => self.cached(window, &h.name),
                Some(why) => {
                    sex_pdx::serial_record!("[files.app.thumbs.helper.failed] program={} path={} {} ms={}", crate::shown(program), crate::shown(&h.path), why, ms);
                    None
                }
            };
            if thumb.is_some() {
                self.tally.drawn += 1;
                sex_pdx::serial_record!("[files.app.thumbs.helper] program={} path={} ms={}", crate::shown(program), crate::shown(&h.path), ms);
            }
            let label = HELPERS.iter().find(|(_, p)| *p == program).map_or("FILE", |(k, _)| *k);
            self.made.insert(h.path, thumb.unwrap_or(Thumb::Kind(label)));
            if !self.busy() { self.report(); }
            return true;
        }
        let Some((path, size, program)) = self.documents.pop_front() else { return false };
        self.ready(window);
        let name = Self::cache_name(window, &path, size);
        if let Some(t) = self.cached(window, &name) {
            self.tally.from_cache += 1;
            self.made.insert(path, t);
            if !self.busy() { self.report(); }
            return true;
        }
        let label = HELPERS.iter().find(|(_, p)| *p == program).map_or("FILE", |(k, _)| *k);
        let mut args = [0u8; sex_pdx::fs::ARGS_MAX];
        let mut line = Vec::new();
        let started = match (&self.own, self.missing.contains(&program)) {
            (Some(own), false) => {
                let mut out = own.clone();
                out.push(b'/');
                out.extend_from_slice(&name);
                let input = sex_pdx::launch::open_args(&path, &mut args).map(|n| args[..n].to_vec());
                let output = sex_pdx::launch::open_args(&out, &mut args).map(|n| args[..n].to_vec());
                match (input, output) {
                    (Some(i), Some(o)) => {
                        line.extend_from_slice(b"--thumb ");
                        line.extend_from_slice(&i);
                        line.push(b' ');
                        line.extend_from_slice(&o);
                        line.extend_from_slice(alloc::format!(" {}", SIDE).as_bytes());
                        let cookie = HELPER_RUNS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                        (line.len() <= sex_pdx::fs::ARGS_MAX && launch::run_hidden(program, &line, cookie).is_ok()).then_some(cookie)
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        match started {
            Some(cookie) => self.helping = Some(Helping { cookie, program, path, name, started: sex_pdx::get_ticks() }),
            None => { self.made.insert(path, Thumb::Kind(label)); if !self.busy() { self.report(); } }
        }
        true
    }
    fn cached(&self, window: &mut Window, name: &[u8]) -> Option<Thumb> {
        let mut raw = vec![0u8; 4 + SIDE * SIDE * 3];
        let n = files::read(window, name, &mut raw).ok()?;
        let (w, h) = (u16::from_le_bytes([raw[0], raw[1]]) as usize, u16::from_le_bytes([raw[2], raw[3]]) as usize);
        if w == 0 || h == 0 || w > SIDE || h > SIDE || n != 4 + w * h * 3 { return None; }
        let px = raw[4..n].chunks_exact(3).map(|c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect();
        Some(Thumb::Picture { w, h, px })
    }
    fn keep(&mut self, window: &mut Window, name: &[u8], w: usize, h: usize, px: &[u32]) {
        self.ready(window);
        let mut out = Vec::with_capacity(4 + px.len() * 3);
        out.extend_from_slice(&(w as u16).to_le_bytes());
        out.extend_from_slice(&(h as u16).to_le_bytes());
        for p in px { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
        let _ = files::write(window, name, &out);
    }
}

fn blend(under: u32, over: u32, a: u32) -> u32 {
    let mix = |s: u32| ((((under >> s) & 0xFF) * (255 - a) + ((over >> s) & 0xFF) * a) / 255) << s;
    mix(16) | mix(8) | mix(0)
}

/// Reads and shrinks one picture: (width, height, 0x00RRGGBB pixels over the tile).
fn picture(window: &mut Window, path: &[u8], size: u64) -> Option<(usize, usize, Vec<u32>)> {
    if size == 0 || size > FILE_MAX { return None; }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).ok()?;
    bytes.resize(size as usize, 0);
    let n = files::read(window, &at(path), &mut bytes).ok()?;
    bytes.truncate(n);
    let image = sex_image::decode(&bytes, &sex_image::Limits::PHOTO).ok()?;
    drop(bytes);
    let small = image.fit_within(SIDE, SIDE).ok()?;
    let px = small.pixels.iter().map(|p| {
        let a = p >> 24;
        blend(TILE, p & 0xFF_FFFF, a)
    }).collect();
    Some((small.width, small.height, px))
}
