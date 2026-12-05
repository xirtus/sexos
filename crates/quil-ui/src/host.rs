// SPDX-License-Identifier: GPL-3.0-only
//! What Quil needs from the system: files, the file picker, the clipboard, a clock and
//! a log. `apps/quil` implements it over `sex_app`; tests and snapshots over memory.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use quil_core::buffer::Source;
use quil_core::project::Entry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat { pub size: u64, pub dir: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick { Open, Save, Folder }

/// Errors are the system's one-byte status codes.
pub type Err = u8;

pub trait Host {
    fn stat(&mut self, path: &[u8]) -> Result<Stat, Err>;
    fn read_at(&mut self, path: &[u8], at: u64, out: &mut [u8]) -> Result<usize, Err>;
    /// A file read on demand, for files too big to read whole.
    fn lazy(&mut self, path: &[u8], len: usize) -> Box<dyn Source>;
    fn list(&mut self, path: &[u8]) -> Option<Vec<Entry>>;
    fn create(&mut self, path: &[u8]) -> Result<(), Err>;
    fn truncate(&mut self, path: &[u8], len: u64) -> Result<(), Err>;
    fn write_at(&mut self, path: &[u8], at: u64, data: &[u8]) -> Result<usize, Err>;
    fn remove(&mut self, path: &[u8]) -> Result<(), Err>;
    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Err>;
    fn sync(&mut self);
    fn not_found(&self) -> Err;
    fn no_space(&self) -> Err;
    fn message(&self, e: Err) -> String;
    /// Asks the person for a file to open, a place to save (suggesting `name`) or a folder.
    fn pick(&mut self, kind: Pick, name: &[u8]) -> Option<Vec<u8>>;
    fn copy(&mut self, text: &str);
    fn paste(&mut self) -> Option<String>;
    /// Milliseconds since some start.
    fn ticks(&self) -> u64;
    /// One serial record (gates read these).
    fn log(&mut self, line: &str);
    /// Ends the program.
    fn quit(&mut self);
    /// Replaces a document whole and keeps what it replaced as a version (revision
    /// history); `auto` marks an autosave. None where the system keeps no versions:
    /// Quil then writes the file as before.
    fn save_document(&mut self, _path: &[u8], _data: &[u8], _auto: bool) -> Option<Result<(), Err>> { None }
    /// Whether saved documents save changes on their own (on by default in SexOS).
    fn autosave(&self) -> bool { false }
}

/// The project folder through the host, for `quil_core::project`.
pub struct HostFs<'a>(pub &'a mut dyn Host);

impl quil_core::project::Fs for HostFs<'_> {
    fn list(&mut self, path: &[u8]) -> Option<Vec<Entry>> { self.0.list(path) }
    fn read(&mut self, path: &[u8]) -> Option<Vec<u8>> {
        let st = self.0.stat(path).ok()?;
        let mut v = alloc::vec![0u8; st.size as usize];
        let n = self.0.read_at(path, 0, &mut v).ok()?;
        v.truncate(n);
        Some(v)
    }
    fn write(&mut self, path: &[u8], data: &[u8]) -> bool {
        if self.0.stat(path).is_err() && self.0.create(path).is_err() { return false; }
        self.0.truncate(path, 0).is_ok() && self.0.write_at(path, 0, data).is_ok_and(|n| n == data.len())
    }
}
