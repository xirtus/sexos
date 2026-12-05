// SPDX-License-Identifier: GPL-3.0-only
//! A [`Host`] over memory, for host tests and snapshots.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use quil_core::buffer::{MemSource, Source};
use quil_core::project::Entry;

use crate::host::{Err, Host, Pick, Stat};

pub const NOT_FOUND: Err = 2;
pub const NO_SPACE: Err = 28;

#[derive(Default)]
pub struct MemHost {
    pub files: BTreeMap<Vec<u8>, Vec<u8>>,
    pub clipboard: Option<String>,
    /// What the next file picker returns.
    pub picked: Option<Vec<u8>>,
    pub log: Vec<String>,
    pub now: u64,
    pub quit: bool,
    /// Some: the host keeps versions and autosaves; each save's (path, replaced text, auto).
    pub versions: Option<Vec<(Vec<u8>, Vec<u8>, bool)>>,
}

impl MemHost {
    pub fn with(files: &[(&str, &str)]) -> MemHost {
        let mut h = MemHost::default();
        for (p, t) in files { h.files.insert(p.as_bytes().to_vec(), t.as_bytes().to_vec()); }
        h
    }
    fn is_dir(&self, path: &[u8]) -> bool {
        path.is_empty() || self.files.keys().any(|k| k.len() > path.len() && k.starts_with(path) && k[path.len()] == b'/')
    }
}

impl Host for MemHost {
    fn stat(&mut self, path: &[u8]) -> Result<Stat, Err> {
        if let Some(f) = self.files.get(path) { return Ok(Stat { size: f.len() as u64, dir: false }); }
        if self.is_dir(path) { return Ok(Stat { size: 0, dir: true }); }
        Err(NOT_FOUND)
    }
    fn read_at(&mut self, path: &[u8], at: u64, out: &mut [u8]) -> Result<usize, Err> {
        let f = self.files.get(path).ok_or(NOT_FOUND)?;
        let at = (at as usize).min(f.len());
        let n = out.len().min(f.len() - at);
        out[..n].copy_from_slice(&f[at..at + n]);
        Ok(n)
    }
    fn lazy(&mut self, path: &[u8], _len: usize) -> Box<dyn Source> { Box::new(MemSource(self.files.get(path).cloned().unwrap_or_default())) }
    fn list(&mut self, path: &[u8]) -> Option<Vec<Entry>> {
        if !self.is_dir(path) { return None; }
        let prefix: Vec<u8> = if path.is_empty() { Vec::new() } else { let mut p = path.to_vec(); p.push(b'/'); p };
        let mut out: BTreeMap<Vec<u8>, Entry> = BTreeMap::new();
        for (k, v) in &self.files {
            let Some(rest) = k.strip_prefix(prefix.as_slice()) else { continue };
            match rest.iter().position(|b| *b == b'/') {
                Some(i) => { out.entry(rest[..i].to_vec()).or_insert(Entry { name: rest[..i].to_vec(), dir: true, size: 0 }); }
                None => { out.insert(rest.to_vec(), Entry { name: rest.to_vec(), dir: false, size: v.len() as u64 }); }
            }
        }
        Some(out.into_values().collect())
    }
    fn create(&mut self, path: &[u8]) -> Result<(), Err> { self.files.entry(path.to_vec()).or_default(); Ok(()) }
    fn truncate(&mut self, path: &[u8], len: u64) -> Result<(), Err> { self.files.get_mut(path).ok_or(NOT_FOUND)?.truncate(len as usize); Ok(()) }
    fn write_at(&mut self, path: &[u8], at: u64, data: &[u8]) -> Result<usize, Err> {
        let f = self.files.get_mut(path).ok_or(NOT_FOUND)?;
        let at = at as usize;
        if f.len() < at + data.len() { f.resize(at + data.len(), 0); }
        f[at..at + data.len()].copy_from_slice(data);
        Ok(data.len())
    }
    fn remove(&mut self, path: &[u8]) -> Result<(), Err> { self.files.remove(path).map(|_| ()).ok_or(NOT_FOUND) }
    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Err> { let f = self.files.remove(from).ok_or(NOT_FOUND)?; self.files.insert(to.to_vec(), f); Ok(()) }
    fn sync(&mut self) {}
    fn not_found(&self) -> Err { NOT_FOUND }
    fn no_space(&self) -> Err { NO_SPACE }
    fn message(&self, e: Err) -> String { alloc::format!("error {e}") }
    fn pick(&mut self, _kind: Pick, _name: &[u8]) -> Option<Vec<u8>> { self.picked.take() }
    fn copy(&mut self, text: &str) { self.clipboard = Some(String::from(text)); }
    fn paste(&mut self) -> Option<String> { self.clipboard.clone() }
    fn ticks(&self) -> u64 { self.now }
    fn log(&mut self, line: &str) { self.log.push(String::from(line)); }
    fn quit(&mut self) { self.quit = true; }
    fn save_document(&mut self, path: &[u8], data: &[u8], auto: bool) -> Option<Result<(), u8>> {
        let kept = self.versions.as_mut()?;
        if let Some(old) = self.files.insert(path.to_vec(), data.to_vec()) { kept.push((path.to_vec(), old, auto)); }
        Some(Ok(()))
    }
    fn autosave(&self) -> bool { self.versions.is_some() }
}
