// SPDX-License-Identifier: GPL-3.0-only
//! X9 file operations for an xsh stream, held to the key's caps.
//!
//! The stream carries SXP frames, each with its length in front (4 bytes, big endian);
//! `sxp-ns` runs them against [`CapFiles`], which checks every call against the
//! [`CapSet`] before [`Files`] sees it (the same rules as SFTP: `r` to read, stat or
//! list; `w`+`c` to upload a new file, and `d` as well to replace one; `c` to make;
//! `d` to remove; `d` on the source and `c` on the target to rename). The shared
//! folder is the X9 path `/share`, as on every xsh server.
//!
//! Uploads are staged (`StageOpen`/`StageChunk`/`CommitPath`): bytes go to
//! `/.x9-stage/<checksum>-<size>`, and the file is moved to its name in one step once
//! it is whole and its BLAKE3 matches.
use crate::caps::{clean, CapSet, Ops};
use crate::files::{Files, FsErr, Meta};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use sxp_cap::{CapToken, NodeId, Rights};
use sxp_ns::{DirListing, Namespace, NsError, Session};
use sxp_wire::payload::node_kind;
use sxp_wire::{node_mode, FrameView, MimeType, NodeStat, Opcode};

pub type SharedFiles = Rc<RefCell<Box<dyn Files>>>;
pub type Clock = Rc<dyn Fn() -> u64>;

const MOUNT: &str = "/share";
pub(crate) const STAGE_DIR: &str = ".x9-stage";
/// The longest request, and the longest response.
const MAX_REQUEST: usize = 512 << 10;
const MAX_RESPONSE: usize = 1 << 20;
const MAX_READ: usize = 256 << 10;
/// Uploads one stream may have staged at once (SFTP allows 64 handles).
const MAX_STAGES: usize = 64;

fn fs(e: FsErr) -> NsError {
    match e { FsErr::NotFound => NsError::NotFound, FsErr::Exists => NsError::Exists, FsErr::Denied => NsError::PermissionDenied, FsErr::NotEmpty => NsError::NotEmpty, FsErr::Failed => NsError::ReadOnly }
}

/// The shared folder as an X9 namespace, for one key.
pub struct CapFiles {
    files: SharedFiles,
    caps: Rc<CapSet>,
    clock: Clock,
    /// Uploads under way: stage key -> (upload id, bytes so far).
    stages: BTreeMap<String, (u64, u64)>,
}

impl CapFiles {
    pub fn new(files: SharedFiles, caps: Rc<CapSet>, clock: Clock) -> Self { Self { files, caps, clock, stages: BTreeMap::new() } }

    /// The path in the shared folder for an X9 path. The stage folder is not a place.
    fn at(path: &str) -> Result<String, NsError> {
        let p = clean(path).ok_or(NsError::PermissionDenied)?;
        let rest = if p == MOUNT { "/" } else { p.strip_prefix(MOUNT).filter(|r| r.starts_with('/')).ok_or(NsError::NotFound)? };
        if rest == format!("/{STAGE_DIR}") || rest.starts_with(&format!("/{STAGE_DIR}/")) { return Err(NsError::NotFound); }
        Ok(rest.to_string())
    }
    fn can(&self, path: &str, need: Ops) -> bool { self.caps.allows(path, need, (self.clock)()) }
    fn need(&self, path: &str, need: Ops) -> Result<(), NsError> { if self.can(path, need) { Ok(()) } else { Err(NsError::PermissionDenied) } }
    /// May the key see that `path` is there: it may read it, or it leads to a folder it may use.
    fn visible(&self, path: &str) -> bool { self.can(path, Ops::R) || self.caps.leads_to_grant(path, (self.clock)()) }
    fn stage_file(key: &str) -> Result<String, NsError> {
        if key.is_empty() || key.len() > 80 || !key.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') { return Err(NsError::InvalidBody); }
        Ok(format!("/{STAGE_DIR}/{key}"))
    }
    fn entry(name: String, m: &Meta) -> DirListing {
        DirListing { name, kind: if m.dir { node_kind::DIR } else { node_kind::FILE }, size: if m.dir { 0 } else { m.size }, mtime: m.mtime }
    }
}

impl Drop for CapFiles {
    fn drop(&mut self) {
        let mut files = self.files.borrow_mut();
        for (_, (id, _)) in std::mem::take(&mut self.stages) { files.upload_abort(id); }
    }
}

impl Namespace for CapFiles {
    fn read(&self, path: &str, offset: usize, max_len: usize) -> Result<Vec<u8>, NsError> {
        let p = Self::at(path)?;
        self.need(&p, Ops::R)?;
        let files = self.files.borrow();
        if files.stat(&p).map_err(fs)?.dir { return Err(NsError::NotFound); }
        files.read(&p, offset as u64, max_len.min(MAX_READ)).map_err(fs)
    }
    fn write(&mut self, _: &str, _: &[u8]) -> Result<usize, NsError> { Err(NsError::Unsupported) }
    fn exists(&self, path: &str) -> bool {
        Self::at(path).is_ok_and(|p| self.visible(&p) && self.files.borrow().stat(&p).is_ok())
    }
    fn list(&self, prefix: &str) -> Vec<String> {
        let base = prefix.trim_end_matches('/');
        self.list_dir(prefix).map(|v| v.into_iter().map(|e| format!("{base}/{}", e.name)).collect()).unwrap_or_default()
    }
    fn stat(&self, path: &str) -> Result<NodeStat, NsError> {
        let p = Self::at(path)?;
        if !self.visible(&p) { return Err(NsError::PermissionDenied); }
        let m = self.files.borrow().stat(&p).map_err(fs)?;
        Ok(NodeStat { size: if m.dir { 0 } else { m.size }, mtime: m.mtime, etag: [0; 32], mime: MimeType::OctetStream as u16, mode: node_mode::READABLE | node_mode::WRITABLE, reserved: [0; 12] })
    }
    fn create(&mut self, path: &str, dir: bool) -> Result<(), NsError> {
        let p = Self::at(path)?;
        self.need(&p, Ops::C)?;
        let mut files = self.files.borrow_mut();
        if dir { return files.mkdir(&p).map_err(fs); }
        let id = files.upload_begin(&p).map_err(fs)?;
        files.upload_commit(id, false).map_err(fs)
    }
    fn unlink(&mut self, path: &str) -> Result<(), NsError> {
        let p = Self::at(path)?;
        self.need(&p, Ops::D)?;
        let mut files = self.files.borrow_mut();
        if files.stat(&p).map_err(fs)?.dir { files.remove_dir(&p).map_err(fs) } else { files.remove_file(&p).map_err(fs) }
    }
    fn rename(&mut self, from: &str, to: &str, replace: bool) -> Result<(), NsError> {
        let (from, to) = (Self::at(from)?, Self::at(to)?);
        self.need(&from, Ops::D)?;
        self.need(&to, Ops::C)?;
        let mut files = self.files.borrow_mut();
        if files.stat(&to).is_ok() {
            if !replace { return Err(NsError::Exists); }
            if !self.caps.allows(&to, Ops::D, (self.clock)()) { return Err(NsError::PermissionDenied); }
        }
        files.rename(&from, &to, replace).map_err(fs)
    }
    fn list_dir(&self, path: &str) -> Result<Vec<DirListing>, NsError> {
        let p = Self::at(path)?;
        let now = (self.clock)();
        let full = self.caps.allows(&p, Ops::R, now);
        if !full && !self.caps.leads_to_grant(&p, now) { return Err(NsError::PermissionDenied); }
        let mut out = Vec::new();
        for (name, m) in self.files.borrow().list(&p).map_err(fs)? {
            if p == "/" && name == STAGE_DIR { continue; }
            let child = if p == "/" { format!("/{name}") } else { format!("{p}/{name}") };
            // Above a granted folder only the way down shows.
            if full || self.caps.leads_to_grant(&child, now) || self.caps.allows(&child, Ops::R, now) { out.push(Self::entry(name, &m)); }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }
    fn stage_len(&self, key: &str) -> Result<u64, NsError> {
        Self::stage_file(key)?;
        Ok(self.stages.get(key).map_or(0, |s| s.1))
    }
    fn stage_append(&mut self, key: &str, data: &[u8]) -> Result<u64, NsError> {
        let file = Self::stage_file(key)?;
        // Only a key that may write somewhere may stage bytes at all.
        let now = (self.clock)();
        if !self.caps.files.iter().any(|c| c.ops.contains(Ops::W) && c.expires.is_none_or(|e| now <= e)) { return Err(NsError::PermissionDenied); }
        let mut files = self.files.borrow_mut();
        let (id, have) = match self.stages.get(key) {
            Some(&s) => s,
            None => {
                // Each stage holds an open upload: a stream gets a bounded number.
                if self.stages.len() >= MAX_STAGES { return Err(NsError::ReadOnly); }
                match files.mkdir(&format!("/{STAGE_DIR}")) { Ok(()) | Err(FsErr::Exists) => {}, Err(e) => return Err(fs(e)) }
                (files.upload_begin(&file).map_err(fs)?, 0)
            }
        };
        if let Err(e) = files.upload_append(id, data) {
            files.upload_abort(id);
            self.stages.remove(key);
            return Err(fs(e));
        }
        let have = have + data.len() as u64;
        self.stages.insert(key.to_string(), (id, have));
        Ok(have)
    }
    fn stage_read(&self, _: &str, _: u64, _: usize) -> Result<Vec<u8>, NsError> { Err(NsError::Unsupported) }
    fn stage_commit(&mut self, key: &str, path: &str, replace: bool) -> Result<(), NsError> {
        let file = Self::stage_file(key)?;
        let p = Self::at(path)?;
        self.need(&p, Ops::W.union(Ops::C))?;
        let mut files = self.files.borrow_mut();
        if files.stat(&p).is_ok() {
            if !replace { return Err(NsError::Exists); }
            if !self.caps.allows(&p, Ops::D, (self.clock)()) { return Err(NsError::PermissionDenied); }
        }
        let id = match self.stages.remove(key) {
            Some((id, _)) => id,
            // An empty file: nothing was appended.
            None => {
                match files.mkdir(&format!("/{STAGE_DIR}")) { Ok(()) | Err(FsErr::Exists) => {}, Err(e) => return Err(fs(e)) }
                files.upload_begin(&file).map_err(fs)?
            }
        };
        files.upload_commit(id, true).map_err(fs)?;
        files.rename(&file, &p, replace).map_err(|e| { let _ = files.remove_file(&file); fs(e) })
    }
    fn stage_abort(&mut self, key: &str) -> Result<(), NsError> {
        if let Some((id, _)) = self.stages.remove(key) { self.files.borrow_mut().upload_abort(id); }
        Ok(())
    }
}

/// Only file operations are served: a client cannot swap the stream's rights for a
/// token of its own (`Attach`) or mint tokens (`CapGrant`).
fn offered(op: Opcode) -> bool {
    use Opcode::*;
    matches!(op, Walk | Read | Stat | Clunk | Create | Unlink | Rename | StageOpen | StageChunk | CommitPath | List)
}

/// One xsh stream of X9 file operations.
pub struct X9Stream {
    session: Session<CapFiles>,
    have: Vec<u8>,
    response: Vec<u8>,
    clock: Clock,
}

impl X9Stream {
    pub fn new(files: SharedFiles, caps: Rc<CapSet>, clock: Clock) -> Self {
        // The session's own token is wide: the caps are checked by `CapFiles`, call by call.
        let rights = Rights(Rights::READ.0 | Rights::WRITE.0 | Rights::CREATE.0 | Rights::DELETE.0);
        let token = CapToken::mint(NodeId::ANY, NodeId::ANY, rights, 0, 0, MOUNT).expect("the mount is a good prefix");
        Self { session: Session::new(token, CapFiles::new(files, caps, clock.clone())), have: Vec::new(), response: vec![0; MAX_RESPONSE], clock }
    }

    /// Takes bytes from the stream; returns the bytes to send back. `Err` ends the stream.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
        self.have.extend_from_slice(bytes);
        let mut out = Vec::new();
        while self.have.len() >= 4 {
            let len = u32::from_be_bytes([self.have[0], self.have[1], self.have[2], self.have[3]]) as usize;
            if len > MAX_REQUEST { return Err("that request is too long"); }
            if self.have.len() < 4 + len { break; }
            let request = &self.have[4..4 + len];
            let view = FrameView::parse_and_validate(request).map_err(|_| "that is not an X9 request")?;
            if !view.ops().all(|op| op.header.opcode_enum().is_ok_and(offered)) { return Err("this stream serves file operations only"); }
            let n = self.session.dispatch(request, &mut self.response, (self.clock)()).map_err(|_| "that request asks for too much at once")?;
            out.extend_from_slice(&(n as u32).to_be_bytes());
            out.extend_from_slice(&self.response[..n]);
            self.have.drain(..4 + len);
        }
        Ok(out)
    }
}
