// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The folder layout's move-once, without anything of Files around it, so the host test
//! in `crates/sexfs/tests/layout_migration.rs` runs exactly this code on a RAM disk.
//!
//! The person's folders that grew at the root (`/Inbox`, `/Documents`, ...) move into
//! `/Home/<handle>` (`super::places::LEGACY`). A folder moves whole when its new place is
//! free; otherwise its entries move one by one, and any name already taken there is kept,
//! with the rest of the old folder, in `<new>/Older copies`, so nothing is ever replaced
//! and nothing is hidden by the alias. After the move the old names are aliases (`alias`).
use sexfs::{Device, Error, Fs, Kind, NAME_MAX};

/// Old root folders that belong to the person, in the order they move.
pub const PERSON: [&[u8]; 8] = [
    b"/Desktop", b"/Documents", b"/Downloads", b"/Inbox", b"/Music", b"/Pictures", b"/Videos", b"/recordings",
];
/// Where each of [`PERSON`] goes inside the home.
fn new_name(old: &[u8]) -> &'static [u8] {
    match old {
        b"/recordings" => b"/Videos/Recordings",
        b"/Desktop" => b"/Desktop", b"/Documents" => b"/Documents", b"/Downloads" => b"/Downloads",
        b"/Inbox" => b"/Inbox", b"/Music" => b"/Music", b"/Pictures" => b"/Pictures", _ => b"/Videos",
    }
}

pub const PATH_MAX: usize = 256;

/// `home` + `tail`, or None when it does not fit.
fn cat(home: &[u8], tail: &[u8], out: &mut [u8]) -> Option<usize> {
    let n = home.len() + tail.len();
    if n > out.len() { return None; }
    out[..home.len()].copy_from_slice(home);
    out[home.len()..n].copy_from_slice(tail);
    Some(n)
}

/// The new spelling of `path` once the move is done: `/Documents/a.pdf` is
/// `/Home/andreas/Documents/a.pdf`. None when `path` is not one of the old names.
pub fn alias(home: &[u8], path: &[u8], out: &mut [u8]) -> Option<usize> {
    let old = PERSON.iter().find(|o| path.starts_with(o) && (path.len() == o.len() || path[o.len()] == b'/'))?;
    let new = new_name(old);
    let rest = &path[old.len()..];
    let n = cat(home, new, out)?;
    if n + rest.len() > out.len() { return None; }
    out[n..n + rest.len()].copy_from_slice(rest);
    Some(n + rest.len())
}

/// What one step of the move did, for the serial log.
pub enum Moved<'p> {
    /// A whole folder, old → new.
    Folder(&'p [u8], &'p [u8]),
    /// Entries of a folder whose new place already existed: how many moved, how many
    /// stayed because the name was taken.
    Merged(&'p [u8], usize, usize),
}

/// Makes `path` and every folder above it.
pub fn make_dirs<D: Device>(fs: &mut Fs<'_, D>, path: &[u8], now: u64) -> Result<(), Error> {
    for (i, b) in path.iter().enumerate().skip(1).chain(core::iter::once((path.len(), &b'/'))) {
        if *b != b'/' { continue; }
        match fs.open(&path[..i]) {
            Ok(st) if st.kind == Kind::Dir => {}
            Ok(_) => return Err(Error::NotDir),
            Err(Error::NotFound) => { fs.mkdir(&path[..i], now)?; }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Moves the person's root folders into `home` (`/Home/<handle>`) and makes the home's
/// standard folders. One transaction: the caller commits, or rolls back on error.
pub fn migrate<D: Device>(fs: &mut Fs<'_, D>, home: &[u8], folders: &[&[u8]], now: u64, say: &mut dyn FnMut(Moved<'_>)) -> Result<(), Error> {
    make_dirs(fs, home, now)?;
    for old in PERSON {
        let st = match fs.open(old) { Ok(st) => st, Err(Error::NotFound) => continue, Err(e) => return Err(e) };
        if st.kind != Kind::Dir { continue; }
        let mut to = [0u8; PATH_MAX];
        let Some(n) = cat(home, new_name(old), &mut to) else { return Err(Error::Name) };
        let parent = to[..n].iter().rposition(|b| *b == b'/').unwrap_or(0);
        make_dirs(fs, &to[..parent], now)?;
        match fs.open(&to[..n]) {
            Err(Error::NotFound) => {
                fs.rename(old, &to[..n])?;
                say(Moved::Folder(old, &to[..n]));
            }
            Ok(dst) if dst.kind == Kind::Dir => {
                let (moved, stayed) = merge(fs, old, st.id, &to[..n])?;
                if stayed == 0 {
                    fs.remove_path(old)?;
                } else {
                    // What could not move (a name already taken in the home) goes, still
                    // in its folder, to `<new>/Older copies`, so the alias hides nothing.
                    let mut kept = [0u8; PATH_MAX];
                    let k = free_name(fs, &to[..n], KEPT, &mut kept)?;
                    fs.rename(old, &kept[..k])?;
                }
                say(Moved::Merged(old, moved, stayed));
            }
            Ok(_) => return Err(Error::NotDir),
            Err(e) => return Err(e),
        }
    }
    for f in folders {
        let mut p = [0u8; PATH_MAX];
        let Some(n) = cat(home, b"/", &mut p) else { return Err(Error::Name) };
        if n + f.len() > p.len() { return Err(Error::Name); }
        p[n..n + f.len()].copy_from_slice(f);
        make_dirs(fs, &p[..n + f.len()], now)?;
    }
    Ok(())
}

/// Moves each entry of `from` (folder `id`) into `to` unless `to` already has that name.
/// Returns (moved, stayed).
fn merge<D: Device>(fs: &mut Fs<'_, D>, from: &[u8], id: u64, to: &[u8]) -> Result<(usize, usize), Error> {
    const BATCH: usize = 32;
    let mut moved = 0usize;
    let mut names = [[0u8; NAME_MAX]; BATCH];
    let mut lens = [0usize; BATCH];
    // Each pass gathers up to BATCH names that can move, then moves them (moving changes
    // the folder being read). A pass that finds none ends it.
    loop {
        let (mut count, mut cursor) = (0usize, 0u64);
        while count < BATCH {
            let Some((len, _, _, next)) = fs.read_dir(id, cursor, &mut names[count])? else { break };
            cursor = next;
            if !taken(fs, to, &names[count][..len])? { lens[count] = len; count += 1; }
        }
        if count == 0 { break; }
        for i in 0..count {
            let name = &names[i][..lens[i]];
            let (mut a, mut b) = ([0u8; PATH_MAX], [0u8; PATH_MAX]);
            let (Some(x), Some(y)) = (join(from, name, &mut a), join(to, name, &mut b)) else { return Err(Error::Name) };
            fs.rename(&a[..x], &b[..y])?;
            moved += 1;
        }
    }
    let (mut stayed, mut cursor) = (0usize, 0u64);
    while let Some((_, _, _, next)) = fs.read_dir(id, cursor, &mut names[0])? { cursor = next; stayed += 1; }
    Ok((moved, stayed))
}

/// Where the entries that could not move are kept, inside the new folder.
pub const KEPT: &[u8] = b"Older copies";

/// `dir/name`, or `dir/name 2`, `dir/name 3`, ... whichever is free first.
fn free_name<D: Device>(fs: &mut Fs<'_, D>, dir: &[u8], name: &[u8], out: &mut [u8; PATH_MAX]) -> Result<usize, Error> {
    for i in 1..1000u32 {
        let mut n = join(dir, name, out).ok_or(Error::Name)?;
        if i > 1 {
            let mut d = [0u8; 10];
            let mut v = i; let mut l = 0;
            while v > 0 { d[l] = b'0' + (v % 10) as u8; v /= 10; l += 1; }
            if n + 1 + l > PATH_MAX { return Err(Error::Name); }
            out[n] = b' '; n += 1;
            for j in 0..l { out[n + j] = d[l - 1 - j]; }
            n += l;
        }
        match fs.open(&out[..n]) { Err(Error::NotFound) => return Ok(n), Ok(_) => {}, Err(e) => return Err(e) }
    }
    Err(Error::Name)
}

/// `dir/name`, or None when it does not fit.
fn join(dir: &[u8], name: &[u8], out: &mut [u8; PATH_MAX]) -> Option<usize> {
    let n = dir.len() + 1 + name.len();
    if n > out.len() { return None; }
    out[..dir.len()].copy_from_slice(dir);
    out[dir.len()] = b'/';
    out[dir.len() + 1..n].copy_from_slice(name);
    Some(n)
}

/// Whether `to/name` exists already (or cannot be spelled): such an entry stays put,
/// because `rename` would replace the file there.
fn taken<D: Device>(fs: &mut Fs<'_, D>, to: &[u8], name: &[u8]) -> Result<bool, Error> {
    let mut b = [0u8; PATH_MAX];
    let Some(y) = join(to, name, &mut b) else { return Ok(true) };
    match fs.open(&b[..y]) { Ok(_) => Ok(true), Err(Error::NotFound) => Ok(false), Err(e) => Err(e) }
}
