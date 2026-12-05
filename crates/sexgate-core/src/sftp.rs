// SPDX-License-Identifier: GPL-3.0-only
//! SFTP version 3 server (draft-ietf-secsh-filexfer-02, what OpenSSH's `sftp`, `scp`
//! (9.0+) and most GUI clients speak), without I/O.
//!
//! Every request is checked against the session's [`CapSet`] before [`Files`] sees it:
//! `r` to read, stat or list; `w`+`c` to upload a new file, `w`+`d` to replace one;
//! `c` for mkdir; `d` to remove; `d` on the source and `c` on the target to rename.
//! Folders above a granted one can be listed (showing only the way down), nothing
//! else outside the grants is visible.
//!
//! Writes never touch the target in place: an open-for-write starts an upload that is
//! committed atomically on CLOSE. Writes must come in order (OpenSSH sends them so);
//! a bounded window of early chunks is held while a gap fills.
use crate::caps::{clean, CapSet, Ops};
use crate::files::{FsErr, Files, Meta};
use sex_ssh::wire::{Reader, Writer};
use std::collections::BTreeMap;

const INIT: u8 = 1; const VERSION: u8 = 2; const OPEN: u8 = 3; const CLOSE: u8 = 4; const READ: u8 = 5; const WRITE: u8 = 6;
const LSTAT: u8 = 7; const FSTAT: u8 = 8; const SETSTAT: u8 = 9; const FSETSTAT: u8 = 10; const OPENDIR: u8 = 11; const READDIR: u8 = 12;
const REMOVE: u8 = 13; const MKDIR: u8 = 14; const RMDIR: u8 = 15; const REALPATH: u8 = 16; const STAT: u8 = 17; const RENAME: u8 = 18;
const EXTENDED: u8 = 200;
const STATUS: u8 = 101; const HANDLE: u8 = 102; const DATA: u8 = 103; const NAME: u8 = 104; const ATTRS: u8 = 105;

const OK: u32 = 0; const EOF: u32 = 1; const NO_SUCH_FILE: u32 = 2; const DENIED: u32 = 3; const FAILURE: u32 = 4; const BAD_MESSAGE: u32 = 5; const UNSUPPORTED: u32 = 8;
const F_READ: u32 = 1; const F_WRITE: u32 = 2; const F_APPEND: u32 = 4; const F_CREAT: u32 = 8; const F_TRUNC: u32 = 0x10; const F_EXCL: u32 = 0x20;

/// Largest packet accepted (OpenSSH sends 32 KiB writes + header).
const MAX_PACKET: usize = 256 << 10;
const MAX_READ: usize = 64 << 10;
/// Early (out-of-order) write bytes held per channel, over all its uploads, before giving up.
const MAX_EARLY: usize = 16 << 20;
const MAX_HANDLES: usize = 64;
const DIR_BATCH: usize = 100;

enum Handle {
    Read { path: String },
    Write { upload: u64, next: u64, early: BTreeMap<u64, Vec<u8>>, early_bytes: usize, replace: bool, failed: bool },
    Dir { entries: Vec<(String, Meta)>, at: usize },
}

pub struct Sftp {
    input: Vec<u8>,
    out: Vec<u8>,
    started: bool,
    handles: BTreeMap<u32, Handle>,
    next_handle: u32,
}

fn status_text(code: u32) -> &'static str {
    match code { OK => "ok", EOF => "end of file", NO_SUCH_FILE => "no such file", DENIED => "not allowed by this key's caps", BAD_MESSAGE => "bad message", UNSUPPORTED => "not supported", _ => "failed" }
}
fn fs_code(e: FsErr) -> u32 { match e { FsErr::NotFound => NO_SUCH_FILE, FsErr::Denied => DENIED, _ => FAILURE } }

fn attrs(w: &mut Writer, m: &Meta) {
    let perms = if m.dir { 0o040755 } else { 0o100644 };
    w.u32(1 | 4 | 8).u32((m.size >> 32) as u32).u32(m.size as u32).u32(perms).u32(m.mtime as u32).u32(m.mtime as u32);
}
fn longname(name: &str, m: &Meta) -> String {
    format!("{} 1 sex sex {:>10} {} {}", if m.dir { "drwxr-xr-x" } else { "-rw-r--r--" }, m.size, m.mtime, name)
}
fn u64r(r: &mut Reader) -> Option<u64> { Some((r.u32().ok()? as u64) << 32 | r.u32().ok()? as u64) }
fn path_arg(r: &mut Reader, home: &str) -> Option<String> {
    let raw = core::str::from_utf8(r.string().ok()?).ok()?;
    if raw.starts_with('/') { clean(raw) } else { clean(&format!("{home}/{raw}")) }
}
fn join(dir: &str, name: &str) -> String { if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") } }

impl Default for Sftp { fn default() -> Self { Self::new() } }

impl Sftp {
    pub fn new() -> Self { Self { input: Vec::new(), out: Vec::new(), started: false, handles: BTreeMap::new(), next_handle: 1 } }

    /// Bytes for the client.
    pub fn output(&mut self) -> Vec<u8> { std::mem::take(&mut self.out) }

    /// Takes bytes from the client. `Err` means the stream is broken; close the channel.
    pub fn receive(&mut self, bytes: &[u8], files: &mut dyn Files, caps: &CapSet, now: u64) -> Result<(), ()> {
        self.input.extend_from_slice(bytes);
        loop {
            if self.input.len() < 4 { return Ok(()); }
            let len = u32::from_be_bytes(self.input[..4].try_into().unwrap()) as usize;
            if len == 0 || len > MAX_PACKET { return Err(()); }
            if self.input.len() < 4 + len { return Ok(()); }
            let pkt: Vec<u8> = self.input.drain(..4 + len).skip(4).collect();
            self.handle(&pkt, files, caps, now)?;
        }
    }

    /// The channel closed: abandon unfinished uploads.
    pub fn close(&mut self, files: &mut dyn Files) {
        for (_, h) in std::mem::take(&mut self.handles) { if let Handle::Write { upload, .. } = h { files.upload_abort(upload); } }
    }

    fn send(&mut self, w: Writer) {
        let mut w = w;
        let body = w.finish();
        self.out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        self.out.extend_from_slice(&body);
    }
    fn status(&mut self, id: u32, code: u32) {
        let mut w = Writer::new();
        w.byte(STATUS).u32(id).u32(code).string(status_text(code).as_bytes()).string(b"en");
        self.send(w);
    }
    fn new_handle(&mut self, id: u32, h: Handle) {
        if self.handles.len() >= MAX_HANDLES { return self.status(id, FAILURE); }
        let n = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        self.handles.insert(n, h);
        let mut w = Writer::new();
        w.byte(HANDLE).u32(id).string(&n.to_be_bytes());
        self.send(w);
    }
    fn handle_arg(r: &mut Reader) -> Option<u32> { r.string().ok().and_then(|h| h.try_into().ok()).map(u32::from_be_bytes) }

    fn handle(&mut self, p: &[u8], files: &mut dyn Files, caps: &CapSet, now: u64) -> Result<(), ()> {
        let kind = *p.first().ok_or(())?;
        let mut r = Reader::new(&p[1..]);
        if kind == INIT {
            self.started = true;
            let mut w = Writer::new();
            w.byte(VERSION).u32(3).string(b"posix-rename@openssh.com").string(b"1");
            self.send(w);
            return Ok(());
        }
        if !self.started { return Err(()); }
        let id = r.u32().map_err(|_| ())?;
        let home = caps.home();
        let can = |path: &str, need: Ops| caps.allows(path, need, now);
        macro_rules! path { () => { match path_arg(&mut r, &home) { Some(p) => p, None => { self.status(id, BAD_MESSAGE); return Ok(()); } } } }
        macro_rules! need { ($p:expr, $o:expr) => { if !can(&$p, $o) { self.status(id, DENIED); return Ok(()); } } }
        match kind {
            REALPATH => {
                let p = path!();
                let mut w = Writer::new();
                w.byte(NAME).u32(id).u32(1).string(p.as_bytes()).string(p.as_bytes());
                attrs(&mut w, &Meta { dir: true, ..Meta::default() });
                self.send(w);
            }
            STAT | LSTAT => {
                let p = path!();
                if !can(&p, Ops::R) && !caps.leads_to_grant(&p, now) { return { self.status(id, DENIED); Ok(()) }; }
                match files.stat(&p) {
                    Ok(m) => { let mut w = Writer::new(); w.byte(ATTRS).u32(id); attrs(&mut w, &m); self.send(w); }
                    Err(e) => self.status(id, fs_code(e)),
                }
            }
            FSTAT => {
                let Some(h) = Self::handle_arg(&mut r) else { self.status(id, BAD_MESSAGE); return Ok(()) };
                let m = match self.handles.get(&h) {
                    Some(Handle::Read { path }) => files.stat(path).ok(),
                    Some(Handle::Write { next, .. }) => Some(Meta { dir: false, size: *next, mtime: 0 }),
                    Some(Handle::Dir { .. }) => Some(Meta { dir: true, ..Meta::default() }),
                    None => { self.status(id, FAILURE); return Ok(()); }
                };
                match m { Some(m) => { let mut w = Writer::new(); w.byte(ATTRS).u32(id); attrs(&mut w, &m); self.send(w); } None => self.status(id, NO_SUCH_FILE) }
            }
            // Ownership/permission bits mean nothing here; times are not kept yet.
            SETSTAT | FSETSTAT => self.status(id, OK),
            OPENDIR => {
                let p = path!();
                let full = can(&p, Ops::R);
                if !full && !caps.leads_to_grant(&p, now) { self.status(id, DENIED); return Ok(()); }
                match files.list(&p) {
                    Ok(mut entries) => {
                        // Above a grant: show only the way down.
                        if !full { entries.retain(|(n, _)| caps.leads_to_grant(&join(&p, n), now)); }
                        self.new_handle(id, Handle::Dir { entries, at: 0 });
                    }
                    Err(e) => self.status(id, fs_code(e)),
                }
            }
            READDIR => {
                let Some(h) = Self::handle_arg(&mut r) else { self.status(id, BAD_MESSAGE); return Ok(()) };
                let Some(Handle::Dir { entries, at }) = self.handles.get_mut(&h) else { self.status(id, FAILURE); return Ok(()) };
                if *at >= entries.len() { self.status(id, EOF); return Ok(()); }
                let batch: Vec<(String, Meta)> = entries[*at..].iter().take(DIR_BATCH).cloned().collect();
                *at += batch.len();
                let mut w = Writer::new();
                w.byte(NAME).u32(id).u32(batch.len() as u32);
                for (n, m) in &batch { w.string(n.as_bytes()).string(longname(n, m).as_bytes()); attrs(&mut w, m); }
                self.send(w);
            }
            OPEN => {
                let p = path!();
                let flags = r.u32().map_err(|_| ())?;
                if flags & F_WRITE == 0 {
                    need!(p, Ops::R);
                    match files.stat(&p) {
                        Ok(m) if !m.dir => self.new_handle(id, Handle::Read { path: p }),
                        Ok(_) => self.status(id, FAILURE),
                        Err(e) => self.status(id, fs_code(e)),
                    }
                    return Ok(());
                }
                // Files sees only paths the key may write (no existence probes outside it).
                need!(p, Ops::W);
                let exists = files.stat(&p).is_ok();
                if flags & F_READ != 0 || flags & F_APPEND != 0 || (exists && flags & F_TRUNC == 0) {
                    // Changing part of an existing file in place is exactly what the
                    // atomic model rules out.
                    self.status(id, UNSUPPORTED);
                    return Ok(());
                }
                if exists && flags & F_EXCL != 0 { self.status(id, FAILURE); return Ok(()); }
                if !exists && flags & F_CREAT == 0 { self.status(id, NO_SUCH_FILE); return Ok(()); }
                need!(p, Ops::W.union(if exists { Ops::D } else { Ops::C }));
                match files.upload_begin(&p) {
                    Ok(upload) => self.new_handle(id, Handle::Write { upload, next: 0, early: BTreeMap::new(), early_bytes: 0, replace: exists, failed: false }),
                    Err(e) => self.status(id, fs_code(e)),
                }
            }
            READ => {
                let (Some(h), Some(off), Ok(len)) = (Self::handle_arg(&mut r), u64r(&mut r), r.u32()) else { self.status(id, BAD_MESSAGE); return Ok(()) };
                let Some(Handle::Read { path }) = self.handles.get(&h) else { self.status(id, FAILURE); return Ok(()) };
                if !can(path, Ops::R) { self.status(id, DENIED); return Ok(()); }
                match files.read(path, off, (len as usize).min(MAX_READ)) {
                    Ok(d) if d.is_empty() => self.status(id, EOF),
                    Ok(d) => { let mut w = Writer::new(); w.byte(DATA).u32(id).string(&d); self.send(w); }
                    Err(e) => self.status(id, fs_code(e)),
                }
            }
            WRITE => {
                let (Some(h), Some(off), Ok(data)) = (Self::handle_arg(&mut r), u64r(&mut r), r.string()) else { self.status(id, BAD_MESSAGE); return Ok(()) };
                // Early chunks held over every handle of the channel, not per handle:
                // 64 handles would otherwise hold 1 GiB.
                let held: usize = self.handles.values().map(|h| if let Handle::Write { early_bytes, .. } = h { *early_bytes } else { 0 }).sum();
                let Some(Handle::Write { upload, next, early, early_bytes, failed, .. }) = self.handles.get_mut(&h) else { self.status(id, FAILURE); return Ok(()) };
                let code = if *failed { FAILURE } else if off < *next { UNSUPPORTED } else if off > *next {
                    if held + data.len() > MAX_EARLY || early.contains_key(&off) { *failed = true; FAILURE } else { *early_bytes += data.len(); early.insert(off, data.to_vec()); OK }
                } else {
                    let mut ok = files.upload_append(*upload, data).is_ok();
                    *next += data.len() as u64;
                    while ok {
                        let Some(d) = early.remove(next) else { break };
                        *early_bytes -= d.len();
                        ok = files.upload_append(*upload, &d).is_ok();
                        *next += d.len() as u64;
                    }
                    if ok { OK } else { *failed = true; FAILURE }
                };
                self.status(id, code);
            }
            CLOSE => {
                let Some(h) = Self::handle_arg(&mut r) else { self.status(id, BAD_MESSAGE); return Ok(()) };
                match self.handles.remove(&h) {
                    Some(Handle::Write { upload, early, failed, replace, .. }) => {
                        if failed || !early.is_empty() { files.upload_abort(upload); self.status(id, FAILURE); }
                        else { let code = files.upload_commit(upload, replace).map_or_else(fs_code, |_| OK); self.status(id, code); }
                    }
                    Some(_) => self.status(id, OK),
                    None => self.status(id, FAILURE),
                }
            }
            REMOVE | RMDIR => {
                let p = path!();
                need!(p, Ops::D);
                let res = if kind == REMOVE { files.remove_file(&p) } else { files.remove_dir(&p) };
                self.status(id, res.map_or_else(fs_code, |_| OK));
            }
            MKDIR => {
                let p = path!();
                need!(p, Ops::C);
                self.status(id, files.mkdir(&p).map_or_else(fs_code, |_| OK));
            }
            RENAME => {
                let (from, to) = (path!(), path!());
                self.rename(id, &from, &to, false, files, caps, now);
            }
            EXTENDED => {
                let name = r.string().map_err(|_| ())?.to_vec();
                if name == b"posix-rename@openssh.com" {
                    let (from, to) = (path!(), path!());
                    self.rename(id, &from, &to, true, files, caps, now);
                } else {
                    self.status(id, UNSUPPORTED);
                }
            }
            // READLINK, SYMLINK and anything else.
            _ => self.status(id, UNSUPPORTED),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn rename(&mut self, id: u32, from: &str, to: &str, replace: bool, files: &mut dyn Files, caps: &CapSet, now: u64) {
        // Checked before Files sees either path.
        if !(caps.allows(from, Ops::D, now) && caps.allows(to, Ops::C, now)) { return self.status(id, DENIED); }
        if replace && !caps.allows(to, Ops::D, now) && files.stat(to).is_ok() { return self.status(id, DENIED); }
        // SFTP v3 RENAME must fail on an existing target; posix-rename replaces.
        let code = match files.rename(from, to, replace) { Ok(()) => OK, Err(FsErr::Exists) => FAILURE, Err(e) => fs_code(e) };
        self.status(id, code);
    }
}
