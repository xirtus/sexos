// SPDX-License-Identifier: GPL-3.0-only
//! Handles (`sex_pdx::fs::OPEN`, `AT`): folders and files a client holds open.
//!
//! A handle on the SexOS filesystem (the system disk's, or home's) is the object's id.
//! A request's path is walked down from that id one plain name at a time, so it names
//! the object or something inside it whatever was renamed meanwhile, and the only way
//! in is the client's first OPEN from its own names (`w::NAMESPACE`), which `confine`
//! checks as it checks every path request. The path a handle was opened by is kept
//! beside the id as a note for the organizer, never as what the handle names.
//!
//! Other systems' volumes under `/media` have no ids to hold: a handle there is the
//! path it was opened by, on that mount, and ends when the volume goes.
//!
//! Rights only narrow: a handle opened through another asks for no more than it has.
use super::{commit_writes, confine, forget_stats, status, writes_pending, Binding, Disk};
use crate::handle_table::Table;
use alloc::vec::Vec;
use sex_pdx::fs as w;
use sexfs::{Fs, ROOT};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vol { System, Home, Media }
struct Node { vol: Vol, id: u64, dir: bool, rights: u64, path: Vec<u8> }
/// What a request names: `rel` walked from `base` on `vol`. `path` is where that was
/// when the handle was opened (on `/media`, what it is).
struct Place { vol: Vol, base: u64, rel: Vec<u8>, path: Vec<u8>, rights: u64 }

static mut TABLES: Vec<Option<Table<Node>>> = Vec::new();
fn table(index: usize) -> &'static mut Table<Node> {
    let tables = unsafe { &mut *core::ptr::addr_of_mut!(TABLES) };
    if tables.len() <= index { tables.resize_with(index + 1, || None); }
    // A table after a restart of Files starts its numbers elsewhere.
    tables[index].get_or_insert_with(|| Table::new(sex_pdx::get_ticks() as u32))
}
/// The client at `index` is a new run: the run before it left nothing open.
pub(super) fn forget(index: usize) {
    let tables = unsafe { &mut *core::ptr::addr_of_mut!(TABLES) };
    if let Some(Some(t)) = tables.get_mut(index) { t.clear(); }
}
/// A volume went (eject, home lock): every handle on it or inside it closes.
pub(super) fn revoke_under(prefix: &[u8]) -> usize {
    let tables = unsafe { &mut *core::ptr::addr_of_mut!(TABLES) };
    let under = |n: &Node| n.vol != Vol::System && n.path.starts_with(prefix) && (n.path.len() == prefix.len() || n.path[prefix.len()] == b'/');
    tables.iter_mut().flatten().map(|t| t.revoke(under)).sum()
}

fn first_is(rel: &[u8], name: &[u8]) -> bool { rel.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest[0] == b'/') }
fn join(path: &[u8], rel: &[u8]) -> Vec<u8> {
    let mut out = path.to_vec();
    if rel.is_empty() { return out; }
    if out.last() != Some(&b'/') { out.push(b'/'); }
    out.extend_from_slice(rel);
    out
}
/// `rel` (clean, see `w::relative`) from the filesystem's root: the volumes mounted
/// over `/media` and `/home` start at those two names and nowhere else.
fn from_root(rel: Vec<u8>, rights: u64) -> Place {
    let path = join(b"/", &rel);
    if first_is(&rel, &w::MEDIA[1..]) { return Place { vol: Vol::Media, base: 0, rel: Vec::new(), path, rights }; }
    let home = &sex_pdx::home_lock::HOME[1..];
    if first_is(&rel, home) {
        let inner = rel.get(home.len() + 1..).unwrap_or(&[]).to_vec();
        return Place { vol: Vol::Home, base: ROOT, rel: inner, path, rights };
    }
    Place { vol: Vol::System, base: ROOT, rel, path, rights }
}
fn clean(raw: &[u8]) -> Result<Vec<u8>, u8> {
    let mut out = alloc::vec![0u8; raw.len()];
    let n = w::relative(raw, &mut out).ok_or(w::NAME)?;
    out.truncate(n);
    Ok(out)
}
/// `noted`: whether the request needs to know where the object was opened (a read of
/// the SexOS filesystem does not, and is spared the copy).
fn resolve(index: usize, binding: Option<&Binding>, handle: u32, raw: &[u8], noted: bool) -> Result<Place, u8> {
    if handle == w::NAMESPACE {
        // The client's own names, checked as a path request's are. A terminal's are
        // the filesystem's.
        let rel = match binding {
            Some(b) => {
                let mut own = alloc::boxed::Box::new([0u8; w::PATH_BYTES]);
                let n = confine(b, raw, &mut own).ok_or(w::NAME)?;
                clean(&own[..n])?
            }
            None => clean(raw)?,
        };
        return Ok(from_root(rel, w::open::RIGHTS));
    }
    let node = table(index).get(handle).ok_or(w::BAD_HANDLE)?;
    let rel = clean(raw)?;
    if !rel.is_empty() && !node.dir { return Err(w::NOT_DIR); }
    if node.vol == Vol::System && node.id == ROOT { return Ok(from_root(rel, node.rights)); }
    let path = if noted || node.vol == Vol::Media { join(&node.path, &rel) } else { Vec::new() };
    Ok(Place { vol: node.vol, base: node.id, rel, path, rights: node.rights })
}

fn word(data: &[u8], i: usize) -> u64 { u64::from_le_bytes(data[i * 8..i * 8 + 8].try_into().unwrap()) }
fn changes(kind: u8, flags: u64) -> bool {
    !(matches!(kind, w::STAT | w::LIST | w::READ) || kind == w::OPEN && flags & (w::open::CREATE | w::open::TRUNC) == 0)
}

/// One handle request from the client at `index`; `binding` is a program's (None for a
/// terminal). The reply word.
pub(super) fn request(index: usize, binding: Option<&Binding>, r: w::Request, region: &mut [u8], fs: Option<&mut Fs<'static, Disk>>) -> u64 {
    match answer(index, binding, r, region, fs) {
        Ok(value) => w::reply(r.seq, w::OK, value),
        Err(st) => w::reply(r.seq, st, 0),
    }
}
fn answer(index: usize, binding: Option<&Binding>, r: w::Request, region: &mut [u8], fs: Option<&mut Fs<'static, Disk>>) -> Result<u32, u8> {
    let kind = r.kind & !w::AT;
    let at = r.kind & w::AT != 0;
    let known = if at { matches!(kind, w::STAT | w::LIST | w::MKDIR | w::CREATE | w::REMOVE | w::RENAME | w::READ | w::WRITE | w::TRUNCATE) } else { matches!(kind, w::OPEN | w::CLOSE) };
    if !known { return Err(w::INVALID); }
    // The client can still write its region: its words are copied before they are read.
    let area = region[..(r.path_len as usize).min(w::PATH_BYTES)].to_vec();
    let (handle, rest) = w::split_handle(&area).ok_or(w::INVALID)?;
    if kind == w::CLOSE {
        if !rest.is_empty() { return Err(w::INVALID); }
        return table(index).remove(handle).map(|_| 0).ok_or(w::BAD_HANDLE);
    }
    let noted = !matches!(kind, w::STAT | w::LIST | w::READ);
    // RENAME: both handles, then the two paths with a NUL between.
    let (place, to) = if kind == w::RENAME {
        let (second, paths) = w::split_handle(rest).ok_or(w::INVALID)?;
        let split = paths.iter().position(|b| *b == 0).ok_or(w::NAME)?;
        (resolve(index, binding, handle, &paths[..split], noted)?, Some(resolve(index, binding, second, &paths[split + 1..], noted)?))
    } else {
        (resolve(index, binding, handle, rest, noted)?, None)
    };
    let flags = if kind == w::OPEN { r.offset } else { 0 };
    if flags & !(w::open::FLAGS | w::open::RIGHTS) != 0 { return Err(w::INVALID); }
    let wanted = flags & w::open::RIGHTS;
    let need = match kind {
        w::LIST | w::READ => w::open::READ,
        w::WRITE | w::TRUNCATE => w::open::WRITE,
        w::MKDIR | w::CREATE | w::REMOVE | w::RENAME => w::open::MODIFY,
        // A new handle has no more than the one it is opened through; making the
        // entry changes the folder, and cutting the file changes the file.
        w::OPEN => wanted | if flags & w::open::CREATE != 0 { w::open::MODIFY } else { 0 } | if flags & w::open::TRUNC != 0 { w::open::WRITE } else { 0 },
        _ => 0,
    };
    if need & !place.rights != 0 || to.as_ref().is_some_and(|t| need & !t.rights != 0) { return Err(w::DENIED); }
    if flags & w::open::TRUNC != 0 && wanted & w::open::WRITE == 0 { return Err(w::INVALID); }
    if to.as_ref().is_some_and(|t| t.vol != place.vol) { return Err(w::OTHER_DISK); }
    if kind == w::OPEN && table(index).open() >= w::HANDLES_MAX { return Err(w::TOO_MANY); }
    let mut plain = r;
    plain.kind = kind;
    let data = &mut region[w::PATH_BYTES..w::CACHE_AT];
    let mut fs = fs;
    // REMOVE of only a file or only a folder: looked at and removed in this one request.
    if kind == w::REMOVE && r.offset != 0 {
        if r.offset != w::open::FILE && r.offset != w::open::DIR { return Err(w::INVALID); }
        on_volume(fs.as_deref_mut(), w::Request { kind: w::STAT, offset: 0, ..plain }, &place, None, data)?;
        match (word(data, 0) != 0, r.offset == w::open::DIR) { (true, false) => return Err(w::IS_DIR), (false, true) => return Err(w::NOT_DIR), _ => {} }
    }
    let value = on_volume(fs, plain, &place, to.as_ref(), data)?;
    if kind != w::OPEN { return Ok(value); }
    let node = Node { vol: place.vol, id: word(data, 3), dir: word(data, 0) != 0, rights: wanted, path: place.path };
    table(index).insert(node).ok_or(w::TOO_MANY)
}
/// The request on the volume that holds what it names.
fn on_volume(fs: Option<&mut Fs<'static, Disk>>, r: w::Request, place: &Place, to: Option<&Place>, data: &mut [u8]) -> Result<u32, u8> {
    match place.vol {
        Vol::Media => media(fs, r, place, to, data),
        Vol::Home => {
            let fs = fs.ok_or(w::UNAVAILABLE)?;
            if changes(r.kind, r.offset) {
                if writes_pending() { commit_writes(fs); }
                forget_stats(None);
            }
            let rel = both(&place.rel, to.map(|t| &t.rel[..]));
            crate::home::run_from(fs, r, place.base, &rel, to.map_or(ROOT, |t| t.base), data)
        }
        Vol::System => system(fs.ok_or(w::UNAVAILABLE)?, r, place, to, data),
    }
}
/// A RENAME's two paths as the filesystem's request spells them.
fn both(rel: &[u8], to: Option<&[u8]>) -> Vec<u8> {
    let mut out = rel.to_vec();
    if let Some(to) = to { out.push(0); out.extend_from_slice(to); }
    out
}

/// On the system disk's filesystem, with everything a path request there observes:
/// waiting writes commit before any other change, clients forget what they were told
/// of what changes, home's sealed file and a mounted image change only through their
/// volumes, and the organizer hears of arrivals.
fn system(fs: &mut Fs<'static, Disk>, r: w::Request, place: &Place, to: Option<&Place>, data: &mut [u8]) -> Result<u32, u8> {
    let flags = if r.kind == w::OPEN { r.offset } else { 0 };
    let changing = changes(r.kind, flags);
    let batched = r.kind == w::WRITE;
    if changing && !batched && writes_pending() {
        commit_writes(fs);
        if fs.has_changes() { return Err(w::IO); }
    }
    let target = fs.open_in(place.base, &place.rel).ok();
    let over = to.and_then(|t| fs.open_in(t.base, &t.rel).ok());
    if changing {
        match r.kind {
            w::REMOVE | w::RENAME => forget_stats(None),
            _ => if let Some(st) = target { forget_stats(Some(st.id)); },
        }
        // Home's sealed file. A handle with WRITE is never one on it (refused at OPEN,
        // below), so a write through a handle itself has nothing to look up.
        let through_handle = place.rel.is_empty() && matches!(r.kind, w::WRITE | w::TRUNCATE);
        if !through_handle {
            let image = sex_pdx::home_lock::IMAGE;
            let sealed = fs.open(image).ok().map(|st| st.id);
            let mut names_image = |p: &Place| fs.entry_in(p.base, &p.rel).is_ok_and(|(dir, name)| dir == ROOT && name == &image[1..]);
            if target.is_some_and(|st| Some(st.id) == sealed) || names_image(place) || to.is_some_and(&mut names_image) { return Err(w::DENIED); }
        }
        let cuts = matches!(r.kind, w::WRITE | w::TRUNCATE | w::REMOVE) || flags & w::open::TRUNC != 0;
        if cuts && target.is_some_and(|st| crate::volumes::busy(st.id)) || over.is_some_and(|st| crate::volumes::busy(st.id)) { return Err(w::DENIED); }
    }
    if flags & w::open::WRITE != 0 && target.is_some_and(|st| fs.open(sex_pdx::home_lock::IMAGE).is_ok_and(|image| image.id == st.id)) { return Err(w::DENIED); }
    let rel = both(&place.rel, to.map(|t| &t.rel[..]));
    match super::run_from(fs, r, place.base, &rel, to.map_or(ROOT, |t| t.base), data) {
        Ok(value) => {
            if batched && value != 0 { super::wrote_some(fs, value as u64); }
            if changing { tell_organizer(fs, r.kind, place, to, target.map(|st| st.id)); }
            Ok(value)
        }
        Err(e) => {
            // Nothing half done becomes durable: back to the last commit.
            if changing && !batched && !matches!(e, sexfs::Error::Io | sexfs::Error::Corrupt | sexfs::Error::Poisoned) { let _ = fs.rollback(); forget_stats(None); }
            Err(status(e))
        }
    }
}
/// The organizer works by path. A handle's path is where its object was when it was
/// opened: if the object is still there it is told as a path request would tell it; if
/// something above was renamed since, it looks the folders over itself.
fn tell_organizer(fs: &mut Fs<'static, Disk>, kind: u8, place: &Place, to: Option<&Place>, before: Option<u64>) {
    let (as_kind, lands, id) = match (kind, to) {
        (w::RENAME, Some(t)) => (w::RENAME, &t.path, before),
        (w::CREATE | w::WRITE | w::TRUNCATE | w::OPEN, _) => (if kind == w::OPEN { w::CREATE } else { kind }, &place.path, fs.open_in(place.base, &place.rel).ok().map(|st| st.id)),
        _ => { crate::organize::after(fs, kind, &place.path); return; }
    };
    if id.is_none() || fs.open(lands).ok().map(|st| st.id) != id {
        crate::organize::scan_owed();
        crate::organize::after(fs, w::MKDIR, lands);
        return;
    }
    if as_kind == w::RENAME { crate::organize::after(fs, w::RENAME, &both(&place.path, Some(lands))); } else { crate::organize::after(fs, as_kind, lands); }
}

/// On another system's volume, by path: `place.path` on its mount.
fn media(mut fs: Option<&mut Fs<'static, Disk>>, r: w::Request, place: &Place, to: Option<&Place>, data: &mut [u8]) -> Result<u32, u8> {
    let path = &place.path[..];
    if path.len() > w::PATH_BYTES || to.is_some_and(|t| t.path.len() > w::PATH_BYTES) { return Err(w::NAME); }
    let mut run = |kind: u8, offset: u64, data: &mut [u8]| crate::volumes::run(fs.as_deref_mut(), w::Request { kind, offset, ..r }, path, data);
    match (r.kind, to) {
        (w::RENAME, Some(t)) => crate::volumes::rename(fs, path, &t.path),
        (w::OPEN, _) => {
            let flags = r.offset;
            let dir = flags & w::open::DIR != 0;
            match run(w::STAT, 0, data) {
                Ok(_) if flags & (w::open::CREATE | w::open::EXCL) == w::open::CREATE | w::open::EXCL => Err(w::EXISTS),
                Ok(_) if dir && word(data, 0) == 0 => Err(w::NOT_DIR),
                Ok(_) if word(data, 0) != 0 && flags & (w::open::FILE | w::open::TRUNC) != 0 => Err(w::IS_DIR),
                Ok(_) if flags & w::open::TRUNC != 0 => { run(w::TRUNCATE, 0, data)?; run(w::STAT, 0, data) }
                Ok(n) => Ok(n),
                Err(w::NOT_FOUND) if flags & w::open::CREATE != 0 => { run(if dir { w::MKDIR } else { w::CREATE }, 0, data)?; run(w::STAT, 0, data) }
                Err(e) => Err(e),
            }
        }
        _ => run(r.kind, r.offset, data),
    }
}
