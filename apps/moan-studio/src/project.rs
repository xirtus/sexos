// SPDX-License-Identifier: GPL-3.0-only
//! Moan Studio's project file (`.moanstudio`): the arrangement as it is edited, not a
//! mixdown. Tempo, cycle, levels and every track: its name, kind, colour, instrument,
//! effects, send, mute/solo, volume, pan, MIDI notes and its audio (48 kHz stereo i16).
//! Little-endian, versioned, with an FNV-1a checksum over everything after the header.
//! Pure data in and out, so the host tests cover it.

pub const MAGIC: &[u8; 8] = b"MOANSTU\x01";
pub const VERSION: u16 = 1;
pub const EXTENSION: &str = "moanstudio";
/// Big enough for many minutes of audio across tracks, small enough to refuse junk.
pub const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_TRACKS: usize = 256;
const MAX_NOTES: usize = 65_536;
const MAX_TEXT: usize = 4096;
const MAX_FX: usize = 64;
/// Magic, version, reserved, length of the body, checksum of the body.
const HEADER: usize = 8 + 2 + 2 + 8 + 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub start_beat: f32,
    pub len_beats: f32,
    pub pitch: u8,
    pub vel: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackData {
    pub name: String,
    /// 0 instrument, 1 drummer, 2 audio.
    pub kind: u8,
    pub color: [u8; 4],
    pub instrument: String,
    pub fx: Vec<String>,
    pub send: Option<String>,
    pub mute: bool,
    pub solo: bool,
    pub volume_db: f32,
    pub pan: f32,
    pub notes: Vec<Note>,
    pub pcm: Option<Vec<[i16; 2]>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub tempo: f32,
    pub cycle: bool,
    pub master_db: f32,
    pub stereo_out_db: f32,
    pub selected: u32,
    pub tracks: Vec<TrackData>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a Moan Studio project.
    Header,
    /// Made by a newer Moan Studio.
    Version,
    /// Damaged: the checksum does not match.
    Checksum,
    /// Cut short or holds values out of range.
    Damaged,
    /// Too big to save or open.
    TooBig,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Error::Header => "That file is not a Moan Studio project",
            Error::Version => "That project was made by a newer Moan Studio",
            Error::Checksum => "That project is damaged (its checksum does not match)",
            Error::Damaged => "That project is damaged or cut short",
            Error::TooBig => "The project is too big",
        }
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) { self.0.push(v); }
    fn u32(&mut self, v: u32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn u64(&mut self, v: u64) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn f32(&mut self, v: f32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn text(&mut self, s: &str) {
        // At most MAX_TEXT bytes, cut on a character boundary.
        let n = (0..=s.len().min(MAX_TEXT)).rev().find(|&n| s.is_char_boundary(n)).unwrap_or(0);
        self.u32(n as u32);
        self.0.extend_from_slice(&s.as_bytes()[..n]);
    }
}

struct R<'a> { b: &'a [u8], at: usize }
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.at.checked_add(n).ok_or(Error::Damaged)?;
        let out = self.b.get(self.at..end).ok_or(Error::Damaged)?;
        self.at = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, Error> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32, Error> { Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap())) }
    fn u64(&mut self) -> Result<u64, Error> { Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
    fn f32(&mut self) -> Result<f32, Error> {
        let v = f32::from_le_bytes(self.take(4)?.try_into().unwrap());
        if v.is_finite() { Ok(v) } else { Err(Error::Damaged) }
    }
    fn bool(&mut self) -> Result<bool, Error> {
        match self.u8()? { 0 => Ok(false), 1 => Ok(true), _ => Err(Error::Damaged) }
    }
    fn count(&mut self, max: usize) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n > max { Err(Error::Damaged) } else { Ok(n) }
    }
    fn text(&mut self) -> Result<String, Error> {
        let n = self.count(MAX_TEXT)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| Error::Damaged)
    }
}

pub fn encode(p: &Project) -> Result<Vec<u8>, Error> {
    if p.tracks.len() > MAX_TRACKS { return Err(Error::TooBig); }
    let mut w = W(Vec::new());
    w.f32(p.tempo);
    w.u8(p.cycle as u8);
    w.f32(p.master_db);
    w.f32(p.stereo_out_db);
    w.u32(p.selected);
    w.u32(p.tracks.len() as u32);
    for t in &p.tracks {
        w.text(&t.name);
        w.u8(t.kind);
        w.0.extend_from_slice(&t.color);
        w.text(&t.instrument);
        let fx = &t.fx[..t.fx.len().min(MAX_FX)];
        w.u32(fx.len() as u32);
        for f in fx { w.text(f); }
        match &t.send { Some(s) => { w.u8(1); w.text(s); } None => w.u8(0) }
        w.u8(t.mute as u8);
        w.u8(t.solo as u8);
        w.f32(t.volume_db);
        w.f32(t.pan);
        if t.notes.len() > MAX_NOTES { return Err(Error::TooBig); }
        w.u32(t.notes.len() as u32);
        for n in &t.notes {
            w.f32(n.start_beat);
            w.f32(n.len_beats);
            w.u8(n.pitch);
            w.u8(n.vel);
        }
        match &t.pcm {
            Some(pcm) => {
                w.u8(1);
                w.u64(pcm.len() as u64);
                w.0.reserve(pcm.len() * 4);
                for f in pcm { w.0.extend_from_slice(&f[0].to_le_bytes()); w.0.extend_from_slice(&f[1].to_le_bytes()); }
            }
            None => w.u8(0),
        }
        if w.0.len() + HEADER > MAX_BYTES { return Err(Error::TooBig); }
    }
    let body = w.0;
    let mut out = Vec::with_capacity(HEADER + body.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&fnv(&body).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// The body length a header promises, to size the read before decoding.
pub fn length(header: &[u8]) -> Result<usize, Error> {
    if header.len() < HEADER || &header[..8] != MAGIC { return Err(Error::Header); }
    let n = u64::from_le_bytes(header[12..20].try_into().unwrap()) as usize;
    if n > MAX_BYTES - HEADER { return Err(Error::TooBig); }
    Ok(HEADER + n)
}

pub fn decode(bytes: &[u8]) -> Result<Project, Error> {
    if bytes.len() < HEADER || &bytes[..8] != MAGIC { return Err(Error::Header); }
    if u16::from_le_bytes([bytes[8], bytes[9]]) > VERSION { return Err(Error::Version); }
    let total = length(bytes)?;
    let body = bytes.get(HEADER..total).ok_or(Error::Damaged)?;
    if fnv(body) != u64::from_le_bytes(bytes[20..28].try_into().unwrap()) { return Err(Error::Checksum); }
    let mut r = R { b: body, at: 0 };
    let tempo = r.f32()?;
    let cycle = r.bool()?;
    let master_db = r.f32()?;
    let stereo_out_db = r.f32()?;
    let selected = r.u32()?;
    let count = r.count(MAX_TRACKS)?;
    let mut tracks = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.text()?;
        let kind = r.u8()?;
        if kind > 2 { return Err(Error::Damaged); }
        let color: [u8; 4] = r.take(4)?.try_into().unwrap();
        let instrument = r.text()?;
        let nfx = r.count(MAX_FX)?;
        let fx = (0..nfx).map(|_| r.text()).collect::<Result<Vec<_>, _>>()?;
        let send = if r.bool()? { Some(r.text()?) } else { None };
        let mute = r.bool()?;
        let solo = r.bool()?;
        let volume_db = r.f32()?;
        let pan = r.f32()?;
        let nn = r.count(MAX_NOTES)?;
        let mut notes = Vec::with_capacity(nn);
        for _ in 0..nn {
            notes.push(Note { start_beat: r.f32()?, len_beats: r.f32()?, pitch: r.u8()?, vel: r.u8()? });
        }
        let pcm = if r.bool()? {
            let n = r.u64()? as usize;
            let raw = r.take(n.checked_mul(4).ok_or(Error::Damaged)?)?;
            Some(raw.chunks_exact(4).map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]).collect())
        } else {
            None
        };
        tracks.push(TrackData { name, kind, color, instrument, fx, send, mute, solo, volume_db, pan, notes, pcm });
    }
    if r.at != body.len() { return Err(Error::Damaged); }
    if !(20.0..=400.0).contains(&tempo) { return Err(Error::Damaged); }
    Ok(Project { tempo, cycle, master_db, stereo_out_db, selected, tracks })
}

/// The file name shown for a path: its last part, without the extension.
pub fn title_of(path: &[u8]) -> String {
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or(path);
    let name = String::from_utf8_lossy(name).into_owned();
    match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(EXTENSION) && !stem.is_empty() => stem.to_string(),
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Project {
        Project {
            tempo: 124.0,
            cycle: true,
            master_db: -1.5,
            stereo_out_db: -1.9,
            selected: 1,
            tracks: vec![
                TrackData {
                    name: "Bass ♥".into(), kind: 0, color: [1, 2, 3, 255], instrument: "E-Piano".into(),
                    fx: vec!["Channel EQ".into(), "Compressor".into()], send: Some("Bus 3".into()),
                    mute: false, solo: true, volume_db: -3.5, pan: 0.25,
                    notes: vec![Note { start_beat: 0.0, len_beats: 1.5, pitch: 48, vel: 100 }], pcm: None,
                },
                TrackData {
                    name: "Vocal".into(), kind: 2, color: [9, 8, 7, 255], instrument: "Input 1".into(),
                    fx: vec![], send: None, mute: true, solo: false, volume_db: 0.0, pan: -1.0,
                    notes: vec![], pcm: Some(vec![[1, -1], [32767, -32768], [0, 0]]),
                },
            ],
        }
    }

    #[test]
    fn round_trip() {
        let p = sample();
        let bytes = encode(&p).unwrap();
        assert_eq!(length(&bytes).unwrap(), bytes.len());
        assert_eq!(decode(&bytes).unwrap(), p);
    }

    #[test]
    fn refuses_damage() {
        let mut bytes = encode(&sample()).unwrap();
        assert_eq!(decode(b"MOANPRJ\0rest"), Err(Error::Header));
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert_eq!(decode(&bytes), Err(Error::Checksum));
        let good = encode(&sample()).unwrap();
        assert_eq!(decode(&good[..good.len() - 3]), Err(Error::Damaged));
        let mut newer = good.clone();
        newer[8] = 9;
        assert_eq!(decode(&newer), Err(Error::Version));
    }

    #[test]
    fn titles() {
        assert_eq!(title_of(b"@/Music/Night Drive.moanstudio"), "Night Drive");
        assert_eq!(title_of(b"song.wav"), "song.wav");
    }
}
