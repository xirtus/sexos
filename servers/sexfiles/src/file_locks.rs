// SPDX-License-Identifier: GPL-3.0-only
//! Advisory file locks (`sex_pdx::fs::LOCK`): what `File::lock`, `File::try_lock` and
//! the C library's `flock` ask for. A build tool takes one on its output folder's lock
//! file so two builds do not write the same files; nothing is kept from a program that
//! does not ask.
//!
//! A lock belongs to one open file of one run: the client (Files' region index), the
//! run's task, and the name the run gave its open file. Many holders may share a file;
//! one alone may hold it exclusively. Nothing here waits: a request that cannot be
//! granted now is answered `LOCKED` and the program asks again. A holder whose run has
//! ended no longer counts, and is forgotten the next time anyone asks about its file
//! or the table fills up.
#[cfg(not(test))]
use sex_pdx::fs as w;
/// The host test (scripts/sexfs_host_gate.sh) builds this file alone.
#[cfg(test)]
mod w {
    pub const LOCK_SHARED: u64 = 1;
    pub const LOCK_EXCLUSIVE: u64 = 2;
    pub const LOCK_RELEASE: u64 = 3;
    pub const OK: u8 = 0;
    pub const NO_SPACE: u8 = 8;
    pub const INVALID: u8 = 12;
    pub const LOCKED: u8 = 19;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Holder { pub client: u8, pub task: u32, pub token: u64 }
#[derive(Clone, Copy)]
struct Held { file: u64, by: Holder, exclusive: bool }

pub const SLOTS: usize = 128;
pub struct Table { held: [Option<Held>; SLOTS] }

impl Table {
    pub const fn new() -> Self { Self { held: [None; SLOTS] } }
    /// One `LOCK` request on `file` by `by`. `live` says whether a holder's run still
    /// runs. The status to answer.
    pub fn request(&mut self, file: u64, by: Holder, op: u64, live: impl Fn(Holder) -> bool) -> u8 {
        if op == w::LOCK_RELEASE {
            for slot in self.held.iter_mut() {
                if slot.is_some_and(|h| h.file == file && h.by == by) { *slot = None; }
            }
            return w::OK;
        }
        let exclusive = match op { w::LOCK_SHARED => false, w::LOCK_EXCLUSIVE => true, _ => return w::INVALID };
        let mut own = None;
        for (i, slot) in self.held.iter_mut().enumerate() {
            let Some(h) = *slot else { continue };
            if h.file != file { continue; }
            if h.by == by { own = Some(i); continue; }
            if !live(h.by) { *slot = None; continue; }
            if exclusive || h.exclusive { return w::LOCKED; }
        }
        let new = Some(Held { file, by, exclusive });
        if let Some(i) = own { self.held[i] = new; return w::OK; }
        if !self.held.iter().any(Option::is_none) {
            for slot in self.held.iter_mut() { if slot.is_some_and(|h| !live(h.by)) { *slot = None; } }
        }
        match self.held.iter_mut().find(|s| s.is_none()) {
            Some(slot) => { *slot = new; w::OK }
            None => w::NO_SPACE,
        }
    }
    /// The file named `from` is now named `to` (a file known by its path was renamed):
    /// its holders follow it, and holders of what it replaced hold nothing.
    pub fn moved(&mut self, from: u64, to: u64) {
        if from == to { return; }
        for slot in self.held.iter_mut() {
            match slot { Some(h) if h.file == to => *slot = None, Some(h) if h.file == from => h.file = to, _ => {} }
        }
    }
    /// A new run took the client's place: nothing the old one held stands.
    pub fn drop_client(&mut self, client: u8) {
        for slot in self.held.iter_mut() { if slot.is_some_and(|h| h.by.client == client) { *slot = None; } }
    }
    #[cfg(test)]
    pub fn count(&self) -> usize { self.held.iter().filter(|s| s.is_some()).count() }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: Holder = Holder { client: 20, task: 7, token: 1 };
    const A2: Holder = Holder { client: 20, task: 7, token: 2 };
    const B: Holder = Holder { client: 21, task: 9, token: 1 };
    #[test]
    fn shared_and_exclusive() {
        let mut t = Table::new();
        let live = |_| true;
        assert_eq!(t.request(5, A, w::LOCK_SHARED, live), w::OK);
        assert_eq!(t.request(5, B, w::LOCK_SHARED, live), w::OK);
        assert_eq!(t.request(5, A2, w::LOCK_EXCLUSIVE, live), w::LOCKED);
        assert_eq!(t.request(5, A, w::LOCK_EXCLUSIVE, live), w::LOCKED);
        assert_eq!(t.request(5, B, w::LOCK_RELEASE, live), w::OK);
        // Alone on the file now: the shared lock becomes exclusive.
        assert_eq!(t.request(5, A, w::LOCK_EXCLUSIVE, live), w::OK);
        assert_eq!(t.request(5, B, w::LOCK_SHARED, live), w::LOCKED);
        assert_eq!(t.request(5, A2, w::LOCK_SHARED, live), w::LOCKED);
        assert_eq!(t.request(6, B, w::LOCK_EXCLUSIVE, live), w::OK);
        assert_eq!(t.request(5, A, w::LOCK_RELEASE, live), w::OK);
        assert_eq!(t.request(5, A, w::LOCK_RELEASE, live), w::OK);
        assert_eq!(t.request(5, B, w::LOCK_EXCLUSIVE, live), w::OK);
        assert_eq!(t.count(), 2);
        assert_eq!(t.request(5, B, 9, live), w::INVALID);
    }
    #[test]
    fn locks_follow_a_rename() {
        let mut t = Table::new();
        let live = |_| true;
        assert_eq!(t.request(5, A, w::LOCK_EXCLUSIVE, live), w::OK);
        assert_eq!(t.request(6, B, w::LOCK_EXCLUSIVE, live), w::OK);
        t.moved(5, 6);
        assert_eq!(t.count(), 1);
        assert_eq!(t.request(6, B, w::LOCK_EXCLUSIVE, live), w::LOCKED);
        assert_eq!(t.request(5, B, w::LOCK_EXCLUSIVE, live), w::OK);
        assert_eq!(t.request(6, A, w::LOCK_RELEASE, live), w::OK);
        assert_eq!(t.request(6, B, w::LOCK_SHARED, live), w::OK);
    }
    #[test]
    fn ended_runs_hold_nothing() {
        let mut t = Table::new();
        assert_eq!(t.request(5, A, w::LOCK_EXCLUSIVE, |_| true), w::OK);
        assert_eq!(t.request(5, B, w::LOCK_EXCLUSIVE, |h| h != A), w::OK);
        assert_eq!(t.count(), 1);
        t.drop_client(B.client);
        assert_eq!(t.count(), 0);
        for i in 0..SLOTS as u64 { assert_eq!(t.request(i, A, w::LOCK_SHARED, |_| true), w::OK); }
        assert_eq!(t.request(999, B, w::LOCK_SHARED, |_| true), w::NO_SPACE);
        assert_eq!(t.request(999, B, w::LOCK_SHARED, |h| h != A), w::OK);
        assert_eq!(t.count(), 1);
    }
}
