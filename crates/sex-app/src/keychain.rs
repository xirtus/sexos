// SPDX-License-Identifier: GPL-3.0-only
//! The Leeloo keychain (`sex_config::keychain`): keys and passwords the person keeps
//! once, for every program. A program sees names, kinds, hosts and notes, never a value:
//! it writes `{{secret NAME}}` where the value goes in a request and sends that with
//! [`crate::net::Exchange::start_secret`]; the network service fills it in on the way
//! out, and only for a host the entry names. A program may also seal and open files in
//! its own folder under a key it never sees, the same on each of the person's
//! computers ([`seal`], [`open`]).
extern crate alloc;
use super::{is_answer, mailbox, FILES};
use alloc::string::String;
use alloc::vec::Vec;
pub use sex_pdx::config::schema::keychain as k;
pub use k::message;

/// Why a request failed: a `sex_config::keychain` status, or `UNAVAILABLE`.
pub type Error = u8;
pub const UNAVAILABLE: Error = 0xFF;

/// An entry as a program sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item { pub name: String, pub kind: String, pub hosts: Vec<String>, pub note: String }

fn mine(m: &sex_pdx::PdxMessage) -> bool { m.type_id == 1 && m.caller_pd == FILES && k::decode_reply(m.arg0).is_some() }

/// Puts `staged` (PUT pieces, unanswered), then asks `verb`; its (status, value).
fn call(staged: &[u8], verb: u8, key: u16, arg1: u64) -> Result<(u8, u64), Error> {
    if staged.len() > k::STAGE_BYTES { return Err(k::INVALID); }
    let mut words: Vec<(u64, u64)> = staged.chunks(8).enumerate().map(|(i, c)| {
        let mut w = [0u8; 8];
        w[..c.len()].copy_from_slice(c);
        (sex_pdx::config::schema::wire::request(k::PUT, i as u16), u64::from_le_bytes(w))
    }).collect();
    words.push((sex_pdx::config::schema::wire::request(verb, key), arg1));
    for (i, &(x, y)) in words.iter().enumerate() {
        let last = i + 1 == words.len();
        loop {
            let call = if last { sex_pdx::pdx_call_wait } else { sex_pdx::pdx_call };
            match call(sex_pdx::SLOT_STORAGE, k::OP, x, y, 0) {
                (0, _) => break,
                (sex_pdx::ERR_SERVICE_NOT_READY, _) => sex_pdx::sys_yield(),
                _ => return Err(UNAVAILABLE),
            }
        }
    }
    // What was staged may be an entry's value (Settings adding it).
    for w in words.iter_mut() { unsafe { core::ptr::write_volatile(&mut w.1, 0) }; }
    let give_up = sex_pdx::get_ticks().saturating_add(10_000);
    loop {
        let m = match mailbox::take(mine).or_else(|| sex_pdx::pdx_try_listen_raw(0)) {
            Some(m) => m,
            None => {
                if sex_pdx::get_ticks() > give_up { return Err(UNAVAILABLE); }
                let _ = sex_pdx::sys_wait_self_ticks(2);
                continue;
            }
        };
        if mine(&m) { return k::decode_reply(m.arg0).ok_or(UNAVAILABLE); }
        if is_answer(&m) || m.caller_pd == super::SHELL { mailbox::put(m); }
    }
}
fn ok((status, value): (u8, u64)) -> Result<u64, Error> { if status == k::OK { Ok(value) } else { Err(status) } }

/// How many entries this program may use.
pub fn count() -> Result<u64, Error> { ok(call(&[], k::STATE, 0, 0)?) }

/// The entries this program may use (names, kinds, hosts and notes; never values).
pub fn list() -> Result<Vec<Item>, Error> {
    let n = ok(call(&[], k::LIST, 0, 0)?)?;
    let buf = own_file(k::LIST_FILE, 32 * 1024)?;
    let text = core::str::from_utf8(&buf).map_err(|_| k::DAMAGED)?;
    let items: Vec<Item> = text.lines().filter_map(|l| {
        let mut f = l.split('\t');
        Some(Item { name: f.next()?.into(), kind: f.next()?.into(), hosts: f.next()?.split(',').filter(|h| !h.is_empty()).map(String::from).collect(), note: f.next().unwrap_or("").into() })
    }).collect();
    if items.len() as u64 != n { return Err(k::DAMAGED); }
    Ok(items)
}

/// An entry as Settings sees it: also the programs that may use it and when one last did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry { pub item: Item, pub programs: Vec<String>, pub last_used: u64 }

fn own_file(name: &str, max: usize) -> Result<Vec<u8>, Error> {
    let mut path = Vec::from(&b"/"[..]);
    path.extend_from_slice(name.as_bytes());
    let mut buf = alloc::vec![0u8; max];
    let got = super::files::direct::read_at(&path, 0, &mut buf).map_err(|_| UNAVAILABLE)?;
    buf.truncate(got);
    Ok(buf)
}

/// Settings' Keychain page: every entry (never a value).
pub fn list_all() -> Result<Vec<Entry>, Error> {
    let n = ok(call(&[], k::LIST, 0, 0)?)?;
    let buf = own_file(k::LIST_FILE, 32 * 1024)?;
    let text = core::str::from_utf8(&buf).map_err(|_| k::DAMAGED)?;
    let out: Vec<Entry> = text.lines().filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        let list = |s: &str| s.split(',').filter(|h| !h.is_empty()).map(String::from).collect::<Vec<_>>();
        Some(Entry {
            item: Item { name: (*f.first()?).into(), kind: (*f.get(1)?).into(), hosts: list(f.get(2)?), note: (*f.get(3)?).into() },
            programs: list(f.get(4).copied().unwrap_or("")),
            last_used: f.get(5).and_then(|v| v.parse().ok()).unwrap_or(0),
        })
    }).collect();
    if out.len() as u64 != n { return Err(k::DAMAGED); }
    Ok(out)
}

/// Settings' Keychain page: the use log, oldest first: (time, program, entry).
pub fn uses() -> Result<Vec<(u64, String, String)>, Error> {
    ok(call(&[], k::USES, 0, 0)?)?;
    let buf = own_file(k::USES_FILE, 64 * 1024)?;
    let text = core::str::from_utf8(&buf).map_err(|_| k::DAMAGED)?;
    Ok(text.lines().filter_map(|l| {
        let mut f = l.split('\t');
        Some((f.next()?.parse().ok()?, f.next()?.into(), f.next()?.into()))
    }).collect())
}

/// Lets the network service fill entry `name` into the next `SEND_SECRET` on this
/// program's flow `flow` (for 30 seconds). `NONE` when there is no such entry or it is
/// not this program's to use.
pub fn authorize(flow: u8, name: &str) -> Result<(), Error> {
    ok(call(name.as_bytes(), k::AUTHORIZE, flow as u16, name.len() as u64)?).map(|_| ())
}

fn paths(src: &str, dst: &str) -> Result<Vec<u8>, Error> {
    let (src, dst) = (src.trim_start_matches('/'), dst.trim_start_matches('/'));
    if !k::own_path(src.as_bytes()) || !k::own_path(dst.as_bytes()) { return Err(k::INVALID); }
    let mut v = Vec::with_capacity(src.len() + dst.len() + 1);
    v.extend_from_slice(src.as_bytes());
    v.push(0);
    v.extend_from_slice(dst.as_bytes());
    Ok(v)
}
fn run(verb: u8, src: &str, dst: &str, mut progress: impl FnMut(u64, u64)) -> Result<u64, Error> {
    let p = paths(src, dst)?;
    let total = ok(call(&p, verb, 0, p.len() as u64)?)?;
    loop {
        match call(&[], k::STEP, 0, 0)? {
            (k::WAIT, done) => progress(done, total),
            (k::OK, size) => { progress(total, total); return Ok(size); }
            (status, _) => return Err(status),
        }
    }
}
/// Seals `src` into `dst`, both in this program's own folder (paths inside it, like
/// `saves/zelda.zip`), under this program's keychain key. `progress` gets (bytes done,
/// bytes in all). The sealed file's size.
pub fn seal(src: &str, dst: &str, progress: impl FnMut(u64, u64)) -> Result<u64, Error> { run(k::SEAL, src, dst, progress) }
/// Opens a file [`seal`] made (here or on another of the person's computers with the
/// same keychain). `WRONG_KEY` when another program or keychain sealed it, `DAMAGED`
/// when it was changed or cut short; nothing is left in `dst` then.
pub fn open(src: &str, dst: &str, progress: impl FnMut(u64, u64)) -> Result<u64, Error> { run(k::OPEN, src, dst, progress) }

/// Settings' Keychain page: adds or replaces an entry.
pub fn add(name: &str, kind: &str, hosts: &str, programs: &str, note: &str, value: &str) -> Result<(), Error> {
    let t = k::entry_text(name, kind, hosts, programs, note, value);
    if t.over() { return Err(k::INVALID); }
    ok(call(t.as_bytes(), k::ADD, 0, t.as_bytes().len() as u64)?).map(|_| ())
}
/// Settings' Keychain page: prunes an entry.
pub fn prune(name: &str) -> Result<(), Error> { ok(call(name.as_bytes(), k::PRUNE, 0, name.len() as u64)?).map(|_| ()) }
