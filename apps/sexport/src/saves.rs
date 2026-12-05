// SPDX-License-Identifier: GPL-3.0-only
//! Save games: each game's save folder backed up as a zip in Sexport's backups
//! folder (by hand, and on its own before an update, a restore or a prune), listed
//! newest first, and put back when the person asks. A restore first backs up what is
//! there, so nothing is ever lost by restoring the wrong one.
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use sex_archive::{Archive, ArchiveBuilder, Entry, EntryKind, ExtractVisitor, IoError, OutputFormat, VecReader};

use crate::disk::{self, Disk, Source};

/// The largest save file copied (save folders are small; this keeps a wrong folder
/// from filling memory).
pub const FILE_MAX: u64 = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup { pub name: String, pub size: u64 }

impl Backup {
    /// `2026-12-04 10:41` from `id-2026-12-04_10-41-07.zip`.
    pub fn when(&self) -> String {
        let s = self.name.trim_end_matches(".zip");
        let Some(at) = s.len().checked_sub(19) else { return self.name.clone() };
        let t = &s[at..];
        if t.as_bytes().get(10) != Some(&b'_') { return self.name.clone(); }
        alloc::format!("{} {}", &t[..10], t[11..16].replace('-', ":"))
    }
}

/// `id-2026-12-04_10-41-07.zip` for civil milliseconds `ms`.
pub fn name_for(id: &str, ms: u64) -> String {
    let s = ms / 1000;
    let (y, m, d) = crate::library::civil((s / 86_400) as i64);
    alloc::format!("{id}-{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}.zip", s / 3600 % 24, s / 60 % 60, s % 60)
}

/// Backups in `dir`, newest first.
pub fn list(d: &mut dyn Disk, dir: &str) -> Vec<Backup> {
    let mut v: Vec<Backup> = d.list(dir).unwrap_or_default().into_iter().filter(|i| !i.dir && i.name.ends_with(".zip")).map(|i| Backup { name: i.name, size: i.size }).collect();
    v.sort_by(|a, b| b.name.cmp(&a.name));
    v
}

/// Zips every file under `saves` into `zip`. Returns how many files went in; an
/// empty or missing save folder makes no backup and returns 0.
pub fn backup(d: &mut dyn Disk, saves: &str, zip: &str, mtime: i64) -> Result<usize, String> {
    let files = disk::walk(d, saves);
    if files.is_empty() { return Ok(0); }
    let mut b = ArchiveBuilder::new(OutputFormat::Zip);
    for (rel, size) in &files {
        if *size > FILE_MAX { return Err(alloc::format!("{rel} is too large to be a save file")); }
        let data = disk::read_all(d, &disk::join(saves, rel), FILE_MAX)?;
        b.add_file(rel, data.len() as u64, mtime, VecReader::new(data)).map_err(|e| alloc::format!("{e}"))?;
    }
    let mut out = Vec::new();
    b.write(&mut out, &mut sex_archive::no_progress).map_err(|e| alloc::format!("{e}"))?;
    disk::mkdirs(d, disk::parent(zip))?;
    disk::write_all(d, zip, &out)?;
    Ok(files.len())
}

struct Put<'a, 'b> { disk: &'a RefCell<&'b mut dyn Disk>, dest: String, cur: Option<(String, u64)>, files: usize, failed: Option<String> }

impl ExtractVisitor for Put<'_, '_> {
    fn begin(&mut self, entry: &Entry, path: &str) -> bool {
        if entry.kind != EntryKind::File { return false; }
        let full = disk::join(&self.dest, path);
        let mut d = self.disk.borrow_mut();
        match disk::mkdirs(&mut **d, disk::parent(&full)).and_then(|_| d.create(&full)) {
            Ok(()) => { self.cur = Some((full, 0)); true }
            Err(e) => { self.failed.get_or_insert(e); false }
        }
    }
    fn data(&mut self, bytes: &[u8]) -> Result<(), IoError> {
        let Some((p, at)) = self.cur.as_mut() else { return Ok(()) };
        self.disk.borrow_mut().write_at(p, *at, bytes).map_err(|_| IoError("could not write a save file"))?;
        *at += bytes.len() as u64;
        Ok(())
    }
    fn end(&mut self, _: &Entry) -> Result<(), IoError> { if self.cur.take().is_some() { self.files += 1; } Ok(()) }
}

/// Replaces everything in `saves` with the backup `zip`. Back up first (see
/// [`backup`]): this empties the folder.
pub fn restore(d: &mut dyn Disk, zip: &str, saves: &str) -> Result<usize, String> {
    let len = d.size(zip).ok_or("That backup is missing")?;
    let cell = RefCell::new(d);
    // Opened before anything is emptied, so a damaged backup changes nothing.
    let archive = Archive::open_named(Source { disk: &cell, path: zip.into(), len }, Some("backup.zip")).map_err(|e| alloc::format!("That backup can't be read: {e}"))?;
    {
        let mut d = cell.borrow_mut();
        disk::remove_tree(&mut **d, saves)?;
        disk::mkdirs(&mut **d, saves)?;
    }
    let mut put = Put { disk: &cell, dest: saves.into(), cur: None, files: 0, failed: None };
    archive.extract_all(&mut put, &mut sex_archive::no_progress).map_err(|e| alloc::format!("{e}"))?;
    match put.failed { Some(e) => Err(e), None => Ok(put.files) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::MemDisk;
    #[test]
    fn backs_up_and_restores_a_save_folder() {
        let mut d = MemDisk::new();
        disk::mkdirs(&mut d, "/g/saves/slot").unwrap();
        disk::write_all(&mut d, "/g/saves/slot/1.sav", b"one").unwrap();
        disk::write_all(&mut d, "/g/saves/config.ini", b"cfg").unwrap();
        let zip = alloc::format!("/b/g/{}", name_for("g", 1_764_844_903_000));
        assert_eq!(backup(&mut d, "/g/saves", &zip, 0).unwrap(), 2);
        disk::write_all(&mut d, "/g/saves/slot/1.sav", b"overwritten").unwrap();
        disk::write_all(&mut d, "/g/saves/new.sav", b"new").unwrap();
        assert_eq!(restore(&mut d, &zip, "/g/saves").unwrap(), 2);
        assert_eq!(disk::read_all(&mut d, "/g/saves/slot/1.sav", 99).unwrap(), b"one");
        assert_eq!(d.size("/g/saves/new.sav"), None);
        let l = list(&mut d, "/b/g");
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].when(), "2025-12-04 10:41");
    }
    #[test]
    fn nothing_to_back_up_and_damaged_backups() {
        let mut d = MemDisk::new();
        assert_eq!(backup(&mut d, "/nowhere", "/b/x.zip", 0).unwrap(), 0);
        disk::mkdirs(&mut d, "/g/saves").unwrap();
        disk::write_all(&mut d, "/g/saves/keep", b"k").unwrap();
        disk::mkdirs(&mut d, "/b").unwrap();
        disk::write_all(&mut d, "/b/bad.zip", b"not a zip").unwrap();
        assert!(restore(&mut d, "/b/bad.zip", "/g/saves").is_err());
        assert_eq!(disk::read_all(&mut d, "/g/saves/keep", 9).unwrap(), b"k");
    }
}
