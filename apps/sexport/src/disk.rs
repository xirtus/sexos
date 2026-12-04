// SPDX-License-Identifier: GPL-3.0-only
//! The few file operations Sexport needs, as a trait: Files on SexOS (main.rs), a
//! map in memory for the host tests. Paths are absolute, `/` separated, inside
//! Sexport's own folder.
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

/// Why a file operation failed, in words for the person.
pub type Error = String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item { pub name: String, pub dir: bool, pub size: u64 }

pub trait Disk {
    /// Up to `out.len()` bytes from `offset`; fewer at the end.
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, Error>;
    /// Writes `data` at `offset` of a file that exists.
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), Error>;
    /// Makes an empty file there, emptying one that exists.
    fn create(&mut self, path: &str) -> Result<(), Error>;
    /// Makes a folder; one that exists is fine.
    fn mkdir(&mut self, path: &str) -> Result<(), Error>;
    /// Removes a file or an empty folder.
    fn remove(&mut self, path: &str) -> Result<(), Error>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), Error>;
    fn list(&mut self, dir: &str) -> Result<Vec<Item>, Error>;
    /// `Some(size)` for a file, `Some(0)` for a folder, `None` when nothing is there.
    fn size(&mut self, path: &str) -> Option<u64>;
}

pub fn join(dir: &str, name: &str) -> String {
    let mut s = String::from(dir.trim_end_matches('/'));
    s.push('/');
    s.push_str(name.trim_start_matches('/'));
    s
}

pub fn parent(path: &str) -> &str { match path.rfind('/') { Some(0) => "/", Some(i) => &path[..i], None => "" } }

/// Makes `path` and every folder above it.
pub fn mkdirs(d: &mut dyn Disk, path: &str) -> Result<(), Error> {
    let mut at = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        at.push('/');
        at.push_str(part);
        d.mkdir(&at)?;
    }
    Ok(())
}

pub fn read_all(d: &mut dyn Disk, path: &str, max: u64) -> Result<Vec<u8>, Error> {
    let size = d.size(path).ok_or_else(|| alloc::format!("{path} is missing"))?;
    if size > max { return Err(alloc::format!("{path} is larger than expected")); }
    let mut out = alloc::vec![0u8; size as usize];
    let mut at = 0;
    while at < out.len() {
        let n = d.read_at(path, at as u64, &mut out[at..])?;
        if n == 0 { break; }
        at += n;
    }
    out.truncate(at);
    Ok(out)
}

pub fn write_all(d: &mut dyn Disk, path: &str, data: &[u8]) -> Result<(), Error> {
    d.create(path)?;
    if !data.is_empty() { d.write_at(path, 0, data)?; }
    Ok(())
}

/// Removes `path` and everything inside it.
pub fn remove_tree(d: &mut dyn Disk, path: &str) -> Result<(), Error> {
    if let Ok(items) = d.list(path) {
        for i in items {
            let p = join(path, &i.name);
            if i.dir { remove_tree(d, &p)?; } else { d.remove(&p)?; }
        }
    }
    if d.size(path).is_some() { d.remove(path)?; }
    Ok(())
}

/// Every file under `dir`: (path relative to `dir`, size), folders first walked in name order.
pub fn walk(d: &mut dyn Disk, dir: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    fn go(d: &mut dyn Disk, base: &str, rel: &str, out: &mut Vec<(String, u64)>) {
        let here = if rel.is_empty() { String::from(base) } else { join(base, rel) };
        let Ok(mut items) = d.list(&here) else { return };
        items.sort_by(|a, b| a.name.cmp(&b.name));
        for i in items {
            let r = if rel.is_empty() { i.name.clone() } else { join(rel, &i.name) };
            if i.dir { go(d, base, &r, out); } else { out.push((r, i.size)); }
        }
    }
    go(d, dir, "", &mut out);
    out
}

/// A file on a [`Disk`] as an archive's random-access source.
pub struct Source<'a, 'b> { pub disk: &'a RefCell<&'b mut dyn Disk>, pub path: String, pub len: u64 }

impl sex_archive::ByteSource for Source<'_, '_> {
    fn len(&self) -> u64 { self.len }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, sex_archive::IoError> {
        self.disk.borrow_mut().read_at(&self.path, offset, buf).map_err(|_| sex_archive::IoError("could not read the download"))
    }
}

/// Files in memory, for tests and previews.
#[derive(Default, Debug, Clone)]
pub struct MemDisk { pub files: BTreeMap<String, Vec<u8>>, pub dirs: BTreeSet<String> }

impl MemDisk {
    pub fn new() -> MemDisk { let mut m = MemDisk::default(); m.dirs.insert("/".into()); m }
    fn has_parent(&self, path: &str) -> Result<(), Error> {
        if self.dirs.contains(parent(path)) { Ok(()) } else { Err(alloc::format!("no folder {}", parent(path))) }
    }
}

impl Disk for MemDisk {
    fn read_at(&mut self, path: &str, offset: u64, out: &mut [u8]) -> Result<usize, Error> {
        let f = self.files.get(path).ok_or_else(|| alloc::format!("{path} is missing"))?;
        let at = (offset as usize).min(f.len());
        let n = (f.len() - at).min(out.len());
        out[..n].copy_from_slice(&f[at..at + n]);
        Ok(n)
    }
    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), Error> {
        let f = self.files.get_mut(path).ok_or_else(|| alloc::format!("{path} is missing"))?;
        let end = offset as usize + data.len();
        if f.len() < end { f.resize(end, 0); }
        f[offset as usize..end].copy_from_slice(data);
        Ok(())
    }
    fn create(&mut self, path: &str) -> Result<(), Error> { self.has_parent(path)?; self.files.insert(path.into(), Vec::new()); Ok(()) }
    fn mkdir(&mut self, path: &str) -> Result<(), Error> {
        if self.files.contains_key(path) { return Err("a file is in the way".to_string()); }
        if path != "/" { self.has_parent(path)?; }
        self.dirs.insert(path.into());
        Ok(())
    }
    fn remove(&mut self, path: &str) -> Result<(), Error> {
        if self.files.remove(path).is_some() { return Ok(()); }
        let prefix = join(path, "");
        if self.files.keys().any(|k| k.starts_with(&prefix)) || self.dirs.iter().any(|k| k.starts_with(&prefix)) { return Err("the folder is not empty".into()); }
        if self.dirs.remove(path) { Ok(()) } else { Err(alloc::format!("{path} is missing")) }
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        self.has_parent(to)?;
        let f = self.files.remove(from).ok_or_else(|| alloc::format!("{from} is missing"))?;
        self.files.insert(to.into(), f);
        Ok(())
    }
    fn list(&mut self, dir: &str) -> Result<Vec<Item>, Error> {
        if !self.dirs.contains(dir) { return Err(alloc::format!("{dir} is missing")); }
        let prefix = join(dir, "");
        let direct = |k: &String| k.len() > prefix.len() && k.starts_with(&prefix) && !k[prefix.len()..].contains('/');
        let mut out: Vec<Item> = self.dirs.iter().filter(|k| direct(k)).map(|k| Item { name: k[prefix.len()..].into(), dir: true, size: 0 }).collect();
        out.extend(self.files.iter().filter(|(k, _)| direct(k)).map(|(k, v)| Item { name: k[prefix.len()..].into(), dir: false, size: v.len() as u64 }));
        Ok(out)
    }
    fn size(&mut self, path: &str) -> Option<u64> {
        self.files.get(path).map(|f| f.len() as u64).or_else(|| self.dirs.contains(path).then_some(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folders_files_and_trees() {
        let mut m = MemDisk::new();
        mkdirs(&mut m, "/data/sexport/games/a").unwrap();
        write_all(&mut m, "/data/sexport/games/a/x.bin", b"hello").unwrap();
        mkdirs(&mut m, "/data/sexport/games/a/sub").unwrap();
        write_all(&mut m, "/data/sexport/games/a/sub/y", b"!").unwrap();
        assert_eq!(read_all(&mut m, "/data/sexport/games/a/x.bin", 99).unwrap(), b"hello");
        assert_eq!(walk(&mut m, "/data/sexport/games/a"), alloc::vec![("sub/y".into(), 1), ("x.bin".into(), 5)]);
        assert!(m.remove("/data/sexport/games/a").is_err());
        remove_tree(&mut m, "/data/sexport/games/a").unwrap();
        assert_eq!(m.size("/data/sexport/games/a"), None);
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
    }
}
