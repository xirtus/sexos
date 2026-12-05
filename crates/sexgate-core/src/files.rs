// SPDX-License-Identifier: GPL-3.0-only
//! What sexgate needs from a file system, and the std::fs version of it (SexOS's
//! std maps onto Files; on a host it is a folder, for tests).
//!
//! There are no in-place writes: an upload goes to a hidden part file in the same
//! folder and is renamed over the target when it is complete, so readers see the old
//! file or the whole new one (X9's staged commit, over SFTP).

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsErr { NotFound, Exists, Denied, NotEmpty, Failed }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta { pub dir: bool, pub size: u64, pub mtime: u64 }

pub trait Files {
    fn stat(&self, path: &str) -> Result<Meta, FsErr>;
    fn list(&self, path: &str) -> Result<Vec<(String, Meta)>, FsErr>;
    fn read(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, FsErr>;
    fn mkdir(&mut self, path: &str) -> Result<(), FsErr>;
    fn remove_file(&mut self, path: &str) -> Result<(), FsErr>;
    fn remove_dir(&mut self, path: &str) -> Result<(), FsErr>;
    fn rename(&mut self, from: &str, to: &str, replace: bool) -> Result<(), FsErr>;
    /// Starts an upload that will land at `path`; returns its id.
    fn upload_begin(&mut self, path: &str) -> Result<u64, FsErr>;
    fn upload_append(&mut self, id: u64, data: &[u8]) -> Result<(), FsErr>;
    /// Makes the upload visible at its path in one step.
    fn upload_commit(&mut self, id: u64, replace: bool) -> Result<(), FsErr>;
    fn upload_abort(&mut self, id: u64);
}

fn err(e: std::io::Error) -> FsErr {
    use std::io::ErrorKind::*;
    match e.kind() { NotFound => FsErr::NotFound, AlreadyExists => FsErr::Exists, PermissionDenied => FsErr::Denied, DirectoryNotEmpty => FsErr::NotEmpty, _ => FsErr::Failed }
}

const PART: &str = ".sexgate-part-";

/// Files under `root` (`/` on SexOS). Paths given to it are already cleaned and
/// cap-checked; it still refuses to follow a symlink out of `root`.
pub struct StdFiles {
    root: PathBuf,
    uploads: Vec<(u64, PathBuf, PathBuf, fs::File)>,
    next: u64,
}

impl StdFiles {
    pub fn new(root: &Path) -> std::io::Result<Self> { Ok(Self { root: fs::canonicalize(root)?, uploads: Vec::new(), next: 1 }) }

    fn host(&self, path: &str) -> Result<PathBuf, FsErr> {
        let mut p = self.root.clone();
        for c in Path::new(path.trim_start_matches('/')).components() {
            match c { Component::Normal(s) => p.push(s), Component::CurDir => {}, _ => return Err(FsErr::Denied) }
        }
        // The parent must resolve inside the root; the last part is never followed if it
        // is a symlink (refused below).
        if let Some(parent) = p.parent().filter(|_| p != self.root) {
            let canon = fs::canonicalize(parent).map_err(err)?;
            if !canon.starts_with(&self.root) { return Err(FsErr::Denied); }
            let p = canon.join(p.file_name().unwrap());
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) { return Err(FsErr::Denied); }
            return Ok(p);
        }
        Ok(p)
    }

    fn meta(m: &fs::Metadata) -> Meta {
        Meta { dir: m.is_dir(), size: if m.is_dir() { 0 } else { m.len() }, mtime: m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()) }
    }
}

impl Files for StdFiles {
    fn stat(&self, path: &str) -> Result<Meta, FsErr> { Ok(Self::meta(&fs::metadata(self.host(path)?).map_err(err)?)) }

    fn list(&self, path: &str) -> Result<Vec<(String, Meta)>, FsErr> {
        let mut out = Vec::new();
        for e in fs::read_dir(self.host(path)?).map_err(err)? {
            let Ok(e) = e else { continue };
            let Ok(name) = e.file_name().into_string() else { continue };
            if name.starts_with(PART) { continue; }
            let Ok(m) = e.metadata() else { continue };
            if m.file_type().is_symlink() { continue; }
            out.push((name, Self::meta(&m)));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    fn read(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, FsErr> {
        let mut f = fs::File::open(self.host(path)?).map_err(err)?;
        f.seek(SeekFrom::Start(offset)).map_err(err)?;
        let mut buf = Vec::with_capacity(len.min(1 << 20));
        f.take(len as u64).read_to_end(&mut buf).map_err(err)?;
        Ok(buf)
    }

    fn mkdir(&mut self, path: &str) -> Result<(), FsErr> { fs::create_dir(self.host(path)?).map_err(err) }
    fn remove_file(&mut self, path: &str) -> Result<(), FsErr> {
        let p = self.host(path)?;
        if fs::metadata(&p).map_err(err)?.is_dir() { return Err(FsErr::Failed); }
        fs::remove_file(p).map_err(err)
    }
    fn remove_dir(&mut self, path: &str) -> Result<(), FsErr> {
        let p = self.host(path)?;
        if fs::read_dir(&p).map_err(err)?.next().is_some() { return Err(FsErr::NotEmpty); }
        fs::remove_dir(p).map_err(err)
    }
    fn rename(&mut self, from: &str, to: &str, replace: bool) -> Result<(), FsErr> {
        let (a, b) = (self.host(from)?, self.host(to)?);
        fs::symlink_metadata(&a).map_err(err)?;
        if !replace && fs::symlink_metadata(&b).is_ok() { return Err(FsErr::Exists); }
        fs::rename(a, b).map_err(err)
    }

    fn upload_begin(&mut self, path: &str) -> Result<u64, FsErr> {
        let target = self.host(path)?;
        if target.is_dir() { return Err(FsErr::Exists); }
        let id = self.next;
        self.next += 1;
        let part = target.with_file_name(format!("{PART}{id}-{}", std::process::id()));
        let f = fs::OpenOptions::new().write(true).create_new(true).open(&part).map_err(err)?;
        self.uploads.push((id, part, target, f));
        Ok(id)
    }
    fn upload_append(&mut self, id: u64, data: &[u8]) -> Result<(), FsErr> {
        let u = self.uploads.iter_mut().find(|u| u.0 == id).ok_or(FsErr::NotFound)?;
        u.3.write_all(data).map_err(err)
    }
    fn upload_commit(&mut self, id: u64, replace: bool) -> Result<(), FsErr> {
        let i = self.uploads.iter().position(|u| u.0 == id).ok_or(FsErr::NotFound)?;
        let (_, part, target, f) = self.uploads.remove(i);
        let r = (|| {
            f.sync_all().map_err(err)?;
            drop(f);
            if replace { fs::rename(&part, &target).map_err(err) } else { fs::hard_link(&part, &target).map_err(err)?; fs::remove_file(&part).map_err(err) }
        })();
        if r.is_err() { let _ = fs::remove_file(&part); }
        r
    }
    fn upload_abort(&mut self, id: u64) {
        if let Some(i) = self.uploads.iter().position(|u| u.0 == id) { let (_, part, ..) = self.uploads.remove(i); let _ = fs::remove_file(part); }
    }
}

impl Drop for StdFiles {
    fn drop(&mut self) { for (_, part, ..) in self.uploads.drain(..) { let _ = fs::remove_file(part); } }
}
