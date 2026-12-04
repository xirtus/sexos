// SPDX-License-Identifier: GPL-3.0-only
//! Unpacking a verified download into the game's folder: zip, tar (gz, xz, zst) and
//! 7z through sex-archive. Paths that climb out (`..`, absolute names) are refused by
//! sex-archive and counted here; links are skipped, never followed. A single folder
//! wrapping everything is taken off, so every game's files sit at its folder's top.
//!
//! A port may say how it starts with a `sexport.txt` beside its files:
//! `program=bin/game`, `saves=saves`, `title=…`. Without one, the first ELF program at
//! the shallowest depth (one marked executable first) is the one Play starts.
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use sex_archive::{Archive, Entry, EntryKind, ExtractVisitor, Flow, IoError, Progress};

use crate::disk::{self, Disk, Source};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unpacked {
    pub files: usize,
    pub bytes: u64,
    /// Members refused (unsafe paths) or skipped (links, devices).
    pub skipped: usize,
    /// The program Play starts, relative to the game's folder.
    pub program: Option<String>,
    pub saves: Option<String>,
    pub title: Option<String>,
}

/// The top folder every member shares, if all of them sit inside one.
fn common_top(entries: &[Entry]) -> Option<String> {
    let mut top: Option<&str> = None;
    for e in entries.iter().filter(|e| e.safe && e.kind != EntryKind::Other) {
        let (first, rest) = match e.path.split_once('/') { Some((f, r)) => (f, r), None => (e.path.as_str(), "") };
        if rest.is_empty() && e.kind != EntryKind::Dir { return None; }
        match top { None => top = Some(first), Some(t) if t == first => {}, _ => return None }
    }
    top.map(String::from)
}

struct Writer<'a, 'b> {
    disk: &'a RefCell<&'b mut dyn Disk>,
    dest: String,
    strip: Option<String>,
    out: Unpacked,
    /// The file being written: its path relative to dest, how far, its first bytes, mode.
    cur: Option<(String, u64, [u8; 4], Option<u32>)>,
    programs: Vec<(usize, usize, String)>,
    manifest: Option<Vec<u8>>,
    /// True while the member being written is the top-level sexport.txt.
    in_manifest: bool,
    failed: Option<String>,
}

impl ExtractVisitor for Writer<'_, '_> {
    fn begin(&mut self, entry: &Entry, path: &str) -> bool {
        let rel = match &self.strip { Some(t) => path.strip_prefix(t.as_str()).and_then(|r| r.strip_prefix('/')).unwrap_or(path), None => path };
        if rel.is_empty() { return false; }
        let full = disk::join(&self.dest, rel);
        let mut d = self.disk.borrow_mut();
        match entry.kind {
            EntryKind::Dir => { if let Err(e) = disk::mkdirs(&mut **d, &full) { self.failed.get_or_insert(e); } false }
            EntryKind::File => {
                if let Err(e) = disk::mkdirs(&mut **d, disk::parent(&full)).and_then(|_| d.create(&full)) { self.failed.get_or_insert(e); return false; }
                self.cur = Some((rel.to_string(), 0, [0; 4], entry.mode));
                self.in_manifest = rel == "sexport.txt";
                if self.in_manifest { self.manifest = Some(Vec::new()); }
                true
            }
            _ => { self.out.skipped += 1; false }
        }
    }
    fn data(&mut self, bytes: &[u8]) -> Result<(), IoError> {
        let Some((rel, at, head, _)) = self.cur.as_mut() else { return Ok(()) };
        for (i, b) in bytes.iter().take(4usize.saturating_sub(*at as usize)).enumerate() { head[*at as usize + i] = *b; }
        if self.in_manifest {
            if let Some(m) = self.manifest.as_mut() { let room = MANIFEST_MAX.saturating_sub(m.len()); m.extend_from_slice(&bytes[..bytes.len().min(room)]); }
        }
        let full = disk::join(&self.dest, rel);
        self.disk.borrow_mut().write_at(&full, *at, bytes).map_err(|_| IoError("could not write a game file (is the disk full?)"))?;
        *at += bytes.len() as u64;
        Ok(())
    }
    fn end(&mut self, _entry: &Entry) -> Result<(), IoError> {
        self.in_manifest = false;
        if let Some((rel, n, head, mode)) = self.cur.take() {
            self.out.files += 1;
            self.out.bytes += n;
            let exec = mode.map_or(true, |m| m & 0o111 != 0);
            let plain = !rel.rsplit('/').next().unwrap_or("").contains('.') || rel.ends_with(".x86_64") || rel.ends_with(".elf");
            // Zips often lose the mode bits, so an ELF with a plain name counts either
            // way; one marked executable wins.
            if &head == b"\x7fELF" && plain && !rel.contains(".so") { self.programs.push((!exec as usize, rel.matches('/').count(), rel)); }
        }
        Ok(())
    }
    fn rejected(&mut self, _entry: &Entry) { self.out.skipped += 1; }
}

/// The most of sexport.txt that is read.
const MANIFEST_MAX: usize = 4096;

/// `key=value` lines of a port's sexport.txt.
fn read_manifest(text: &str, out: &mut Unpacked) {
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let safe = !v.is_empty() && !v.starts_with('/') && !v.split('/').any(|p| p == "..");
        match k.trim() { "program" if safe => out.program = Some(v.into()), "saves" if safe => out.saves = Some(v.into()), "title" => out.title = Some(v.chars().take(80).collect()), _ => {} }
    }
}

/// Unpacks the archive at `path` (its release name `name` tells the format when the
/// bytes can't) into `dest`. `progress(done, total)` returns false to stop.
pub fn unpack(d: &mut dyn Disk, path: &str, name: &str, dest: &str, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<Unpacked, String> {
    let len = d.size(path).ok_or("the download is missing")?;
    disk::mkdirs(d, dest)?;
    let cell = RefCell::new(d);
    let archive = Archive::open_named(Source { disk: &cell, path: path.into(), len }, Some(name)).map_err(|e| alloc::format!("This archive can't be opened: {e}"))?;
    let strip = common_top(archive.entries());
    let mut w = Writer { disk: &cell, dest: dest.into(), strip, out: Unpacked::default(), cur: None, programs: Vec::new(), manifest: None, in_manifest: false, failed: None };
    let mut prog = |p: Progress| if progress(p.done, p.total) { Flow::Continue } else { Flow::Cancel };
    archive.extract_all(&mut w, &mut prog).map_err(|e| alloc::format!("Unpacking stopped: {e}"))?;
    if let Some(e) = w.failed { return Err(e); }
    let mut out = w.out;
    if let Some(m) = w.manifest { read_manifest(&String::from_utf8_lossy(&m), &mut out); }
    if out.program.is_none() {
        w.programs.sort();
        out.program = w.programs.first().map(|(_, _, p)| p.clone());
    }
    Ok(out)
}

/// A release file that is a program itself (an AppImage or a bare ELF): it moves into
/// `dest` under its own name.
pub fn place(d: &mut dyn Disk, path: &str, name: &str, dest: &str) -> Result<Unpacked, String> {
    disk::mkdirs(d, dest)?;
    let to = disk::join(dest, name);
    let size = d.size(path).unwrap_or(0);
    d.rename(path, &to)?;
    Ok(Unpacked { files: 1, bytes: size, skipped: 0, program: Some(name.into()), saves: None, title: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::MemDisk;
    use sex_archive::{ArchiveBuilder, OutputFormat};

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = ArchiveBuilder::new(OutputFormat::Zip);
        for (p, data) in files { b.add_file(p, data.len() as u64, 0, *data).unwrap(); }
        let mut out = Vec::new();
        b.write(&mut out, &mut sex_archive::no_progress).unwrap();
        out
    }

    #[test]
    fn unpacks_strips_the_wrapper_and_finds_the_program() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/dl").unwrap();
        let elf = b"\x7fELF\x02\x01\x01rest";
        disk::write_all(&mut d, "/dl/g.zip", &zip(&[("Game-1.0/Game", elf), ("Game-1.0/assets/a.bin", b"aaaa"), ("Game-1.0/lib/libx.so.1", elf)])).unwrap();
        let mut calls = 0;
        let u = unpack(&mut d, "/dl/g.zip", "Game-Linux.zip", "/games/g", &mut |_, _| { calls += 1; true }).unwrap();
        assert_eq!((u.files, u.program.as_deref()), (3, Some("Game")));
        assert_eq!(disk::read_all(&mut d, "/games/g/assets/a.bin", 99).unwrap(), b"aaaa");
        assert!(calls > 0);
    }

    #[test]
    fn a_manifest_names_program_and_saves() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/dl").unwrap();
        let data = zip(&[("bin/game", b"\x7fELF"), ("other", b"\x7fELF"), ("sexport.txt", b"program=bin/game\nsaves=user/saves\ntitle=My Game\n")]);
        disk::write_all(&mut d, "/dl/g.zip", &data).unwrap();
        let u = unpack(&mut d, "/dl/g.zip", "g.zip", "/games/g", &mut |_, _| true).unwrap();
        assert_eq!((u.program.as_deref(), u.saves.as_deref(), u.title.as_deref()), (Some("bin/game"), Some("user/saves"), Some("My Game")));
        let mut bad = Unpacked::default();
        read_manifest("program=../../bin/sh\nsaves=/etc", &mut bad);
        assert_eq!((bad.program, bad.saves), (None, None));
    }

    #[test]
    fn only_sexport_txt_is_read_as_the_manifest() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/dl").unwrap();
        let data = zip(&[("sexport.txt", b"program=bin/game\n"), ("bin/game", b"\x7fELF"), ("config.ini", b"\nprogram=config.ini\nsaves=elsewhere\n")]);
        disk::write_all(&mut d, "/dl/g.zip", &data).unwrap();
        let u = unpack(&mut d, "/dl/g.zip", "g.zip", "/games/g", &mut |_, _| true).unwrap();
        assert_eq!((u.program.as_deref(), u.saves.as_deref()), (Some("bin/game"), None));
    }

    #[test]
    fn refuses_paths_that_climb_out() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/dl").unwrap();
        // The builder refuses unsafe names, so patch one in: same length as "x/evil".
        let mut data = zip(&[("ok", b"1"), ("x/evil", b"2")]);
        for i in 0..data.len() - 6 { if &data[i..i + 6] == b"x/evil" { data[i..i + 6].copy_from_slice(b"../evi"); } }
        disk::write_all(&mut d, "/dl/g.zip", &data).unwrap();
        let u = unpack(&mut d, "/dl/g.zip", "g.zip", "/games/g", &mut |_, _| true).unwrap();
        assert_eq!((u.files, u.skipped), (1, 1));
        assert!(d.files.keys().all(|k| k.starts_with("/games/g/") || k.starts_with("/dl/")));
    }

    #[test]
    fn places_an_appimage() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/dl").unwrap();
        disk::write_all(&mut d, "/dl/part", b"\x7fELF...").unwrap();
        let u = place(&mut d, "/dl/part", "Game.AppImage", "/games/g").unwrap();
        assert_eq!(u.program.as_deref(), Some("Game.AppImage"));
        assert_eq!(d.size("/games/g/Game.AppImage"), Some(7));
    }
}
