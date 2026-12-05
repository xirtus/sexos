// SPDX-License-Identifier: GPL-3.0-only
//! Brings the offline store up to date with an IMAP server: the folder list, then per
//! folder new mail (newest first, a few at a time), flag changes and messages removed
//! elsewhere. A changed UIDVALIDITY empties the folder and starts it over.
//!
//! Whole messages go to [`Bodies`]; the program keeps them as files.
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::imap::Client;
use crate::store::{self, flags_from_imap, Mailstore, Role, Summary};
use crate::{Conn, Result};

/// Where whole messages are kept.
pub trait Bodies {
    fn put(&mut self, path: &str, data: &[u8]);
    fn remove(&mut self, path: &str);
    /// A folder's messages are no longer valid (UIDVALIDITY changed, or it is gone).
    fn remove_dir(&mut self, dir: &str);
}

/// Bodies kept in memory (tests, and a program that keeps none).
#[derive(Default)]
pub struct MemoryBodies(pub alloc::collections::BTreeMap<String, Vec<u8>>);
impl Bodies for MemoryBodies {
    fn put(&mut self, path: &str, data: &[u8]) { self.0.insert(path.into(), data.to_vec()); }
    fn remove(&mut self, path: &str) { self.0.remove(path); }
    fn remove_dir(&mut self, dir: &str) { let p = format!("{dir}/"); self.0.retain(|k, _| !k.starts_with(&p)); }
}

/// What a folder sync did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report { pub new: Vec<u32>, pub changed: usize, pub removed: usize, pub reset: bool, pub more: bool }

/// Messages fetched per command.
pub const BATCH: usize = 20;

/// Updates the account's folder list from LIST: new folders are added, roles set,
/// folders gone from the server forgotten. Returns the folder names in sidebar order.
pub fn folders<C: Conn>(c: &mut Client<C>, s: &mut Mailstore, account: &str, bodies: &mut dyn Bodies) -> Result<Vec<String>> {
    let list = c.list()?;
    let names: Vec<String> = list.iter().filter(|m| !m.flags.iter().any(|f| f.eq_ignore_ascii_case("\\Noselect") || f.eq_ignore_ascii_case("\\NonExistent"))).map(|m| m.name.clone()).collect();
    for m in &list {
        if !names.contains(&m.name) { continue; }
        let f = s.folder_entry(account, &m.name);
        f.role = Some(Role::of(&m.name, &m.flags));
    }
    let gone: Vec<(String, u32)> = s.folders.iter().filter(|f| f.account == account && !names.contains(&f.name)).map(|f| (f.name.clone(), f.uid_validity)).collect();
    for (name, v) in gone {
        bodies.remove_dir(&store::folder_dir(account, &name, v));
        s.folders.retain(|f| !(f.account == account && f.name == name));
    }
    Ok(s.sidebar(account).iter().map(|f| f.name.clone()).collect())
}

/// Syncs one folder: flags and removals of what is kept, then up to `max_new` new
/// messages, newest first. `more` says whether new ones are still waiting.
pub fn folder<C: Conn>(c: &mut Client<C>, s: &mut Mailstore, account: &str, name: &str, max_new: usize, bodies: &mut dyn Bodies) -> Result<Report> {
    let sel = c.select(name)?;
    let mut r = Report::default();
    let f = s.folder_entry(account, name);
    if f.uid_validity != sel.uid_validity {
        if f.uid_validity != 0 || !f.mail.is_empty() { r.reset = true; bodies.remove_dir(&store::folder_dir(account, name, f.uid_validity)); }
        f.mail.clear();
        f.uid_validity = sel.uid_validity;
        f.uid_next = 0;
    }
    let validity = f.uid_validity;
    let last = f.mail.last().map_or(0, |m| m.uid);
    // What is kept: flags changed elsewhere, messages removed elsewhere.
    if last > 0 {
        let server = if sel.exists == 0 { Vec::new() } else { c.uid_fetch_flags(&format!("1:{last}"))? };
        let f = s.folder_entry(account, name);
        let mut keep = Vec::with_capacity(f.mail.len());
        for mut m in core::mem::take(&mut f.mail) {
            match server.binary_search_by_key(&m.uid, |(u, _)| *u).ok().or_else(|| server.iter().position(|(u, _)| *u == m.uid)) {
                Some(i) => {
                    let fl = flags_from_imap(&server[i].1);
                    if fl != m.flags { m.flags = fl; r.changed += 1; }
                    keep.push(m);
                }
                None => { r.removed += 1; bodies.remove(&store::body_path(account, name, validity, m.uid)); }
            }
        }
        f.mail = keep;
    }
    // New mail.
    let f = s.folder_entry(account, name);
    // UIDNEXT moves only once a folder is whole, so older mail left by a round
    // ("more") is still asked for; what is kept already is skipped.
    let start = f.uid_next.max(1);
    if sel.exists > 0 && (sel.uid_next == 0 || start < sel.uid_next) {
        let kept = &s.folder_entry(account, name).mail;
        let mut uids: Vec<u32> = c.uid_search(&format!("UID {start}:*"))?.into_iter().filter(|u| *u >= start && kept.binary_search_by_key(u, |m| m.uid).is_err()).collect();
        uids.sort_unstable();
        uids.dedup();
        // Newest first; what does not fit waits for the next round.
        if uids.len() > max_new { r.more = true; uids.drain(..uids.len() - max_new); }
        for chunk in uids.rchunks(BATCH) {
            let set: Vec<String> = chunk.iter().map(u32::to_string).collect();
            for m in c.uid_fetch(&set.join(","))? {
                if m.uid < start { continue; }
                bodies.put(&store::body_path(account, name, validity, m.uid), &m.body);
                let sum = Summary::of(m.uid, flags_from_imap(&m.flags), &m.body);
                s.folder_entry(account, name).put(sum);
                r.new.push(m.uid);
            }
        }
        let f = s.folder_entry(account, name);
        // Only once every new message is in: what was left waits under the old UIDNEXT.
        if !r.more { f.uid_next = sel.uid_next.max(f.mail.last().map_or(0, |m| m.uid + 1)); }
    } else {
        let f = s.folder_entry(account, name);
        f.uid_next = sel.uid_next.max(f.uid_next);
    }
    Ok(r)
}

/// Changes a message's flag on the server and in the store.
pub fn set_flag<C: Conn>(c: &mut Client<C>, s: &mut Mailstore, account: &str, name: &str, uid: u32, flag: u8, on: bool) -> Result<()> {
    c.select(name)?;
    c.uid_store(&uid.to_string(), if on { "+FLAGS" } else { "-FLAGS" }, &[store::imap_flag(flag)])?;
    if let Some(m) = s.folder_mut(account, name).and_then(|f| f.get_mut(uid)) { if on { m.flags |= flag } else { m.flags &= !flag } }
    Ok(())
}

/// Moves a message to another folder (Trash, Archive, Junk or any). The moved copy
/// arrives with the next sync of its new folder.
pub fn move_to<C: Conn>(c: &mut Client<C>, s: &mut Mailstore, account: &str, from: &str, uid: u32, to: &str, bodies: &mut dyn Bodies) -> Result<()> {
    c.select(from)?;
    c.uid_move(&uid.to_string(), to)?;
    if let Some(f) = s.folder_mut(account, from) {
        let v = f.uid_validity;
        if f.remove(uid).is_some() { bodies.remove(&store::body_path(account, from, v, uid)); }
    }
    Ok(())
}

/// Deletes for good (from Trash).
pub fn expunge<C: Conn>(c: &mut Client<C>, s: &mut Mailstore, account: &str, name: &str, uid: u32, bodies: &mut dyn Bodies) -> Result<()> {
    c.select(name)?;
    c.uid_store(&uid.to_string(), "+FLAGS", &["\\Deleted"])?;
    c.uid_expunge(&uid.to_string())?;
    if let Some(f) = s.folder_mut(account, name) {
        let v = f.uid_validity;
        if f.remove(uid).is_some() { bodies.remove(&store::body_path(account, name, v, uid)); }
    }
    Ok(())
}
