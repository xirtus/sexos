// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The Leeloo keychain (`leeloo_keychain`): one store of keys, tokens and passwords for
//! every app, kept by Files in [`STORE_PATH`] and never handed to an app.
//!
//! - An app sees names, kinds, hosts and notes ([`LIST`]), never values.
//! - To use a key, an app opens a TLS flow to the host, asks Files to [`AUTHORIZE`]
//!   that flow for the entry, and sends its request with `{{secret NAME}}` where the
//!   value goes as the network service's `SEND_SECRET` (`sex_pdx::web`). Files checks
//!   the program and hands the network service a one-use grant on its own route
//!   ([`NET_OP`]); the network service fills the value in only on that program's flow
//!   and only when the flow's TLS host is one the entry allows. No app holds the value.
//! - [`SEAL`] and [`OPEN`] encrypt and decrypt a file inside the caller's own folder
//!   under a key only that program gets, the same on every computer holding this
//!   keychain (cloud saves). The key never leaves Files.
//! - Entries are added, changed and pruned only by Settings (`tatami`), from its
//!   Keychain page. Every use is logged ([`USES`]).
//!
//! Request: `type_id` [`OP`], arg0 = verb | key << 8 ([`crate::wire::request`]), arg1.
//! Reply: tag 0xCB << 56 | status << 48 | value. [`PUT`] gets no reply.

pub const OP: u64 = 0x2C1;

/// key = piece 0..[`STAGE_PIECES`], arg1 = 8 bytes of what the next verb needs (a name,
/// two paths, or an entry). Piece 0 starts over. No reply.
pub const PUT: u8 = 1;
/// value = how many entries the caller may use.
pub const STATE: u8 = 2;
/// Files writes the entries the caller may use to [`LIST_FILE`] in the caller's own
/// folder, one per line: name, kind, hosts (comma-joined), note, separated by tabs
/// (Settings also gets programs and when it was last used). value = how many.
pub const LIST: u8 = 3;
/// key = the caller's flow number, arg1 = the length of the entry name put.
pub const AUTHORIZE: u8 = 4;
/// arg1 = the length of `source NUL destination` put: two paths in the caller's own
/// folder. value = the source's size. Then [`STEP`] until done.
pub const SEAL: u8 = 5;
pub const OPEN: u8 = 6;
/// Moves the caller's SEAL or OPEN on. `WAIT` with the source bytes done so far, or
/// `OK` with the destination's size once finished.
pub const STEP: u8 = 7;
/// Settings only. arg1 = the length of the entry put: name, kind, hosts, programs,
/// note and value on lines of their own ([`entry_text`]).
pub const ADD: u8 = 8;
/// Settings only. arg1 = the length of the entry name put.
pub const PRUNE: u8 = 9;
/// Settings only. Files copies the use log to [`USES_FILE`] in Settings' folder, one
/// use per line: time, program, entry, separated by tabs. value = how many.
pub const USES: u8 = 10;

pub const OK: u8 = 0;
/// No such entry, or not one the caller may use (the same answer, so a program cannot
/// learn what others hold); or no SEAL/OPEN to step.
pub const NONE: u8 = 1;
pub const DENIED: u8 = 2;
pub const INVALID: u8 = 3;
pub const NOT_SAVED: u8 = 4;
pub const WAIT: u8 = 5;
/// The store or a sealed file is damaged.
pub const DAMAGED: u8 = 6;
/// The file was sealed by another program or under another keychain.
pub const WRONG_KEY: u8 = 7;
/// The network service could not be told.
pub const FAILED: u8 = 8;
pub const FULL: u8 = 9;

const TAG: u64 = 0xCB;
pub const STAGE_BYTES: usize = 1024;
pub const STAGE_PIECES: usize = STAGE_BYTES / 8;
/// Where Files keeps the store (beside the lock password and the trousseau key). It
/// travels in the Leeloo Trousseau backup, sealed end to end.
pub const STORE_PATH: &str = "/system/keychain/store";
pub const USES_PATH: &str = "/system/keychain/uses";
pub const USES_MAX: usize = 200;
/// File names in the caller's own folder.
pub const LIST_FILE: &str = ".keychain.list";
pub const USES_FILE: &str = ".keychain.uses";
/// Bytes of source a STEP takes at most.
pub const STEP_BYTES: usize = 1024 * 1024;
pub const SETTINGS: &[u8] = b"tatami";

pub const fn reply(status: u8, value: u64) -> u64 { TAG << 56 | (status as u64) << 48 | value & 0xFFFF_FFFF_FFFF }
pub const fn decode_reply(word: u64) -> Option<(u8, u64)> {
    if word >> 56 != TAG { return None; }
    Some(((word >> 48) as u8, word & 0xFFFF_FFFF_FFFF))
}
pub const fn answered(verb: u8) -> bool { verb != PUT }

/// Words for a status.
pub fn message(status: u8) -> &'static str {
    match status {
        OK => "done",
        NONE => "no such key in the keychain",
        DENIED => "only Settings may change the keychain",
        INVALID => "invalid request",
        NOT_SAVED => "the keychain could not be saved",
        WAIT => "still working",
        DAMAGED => "damaged",
        WRONG_KEY => "sealed by another program or another keychain",
        FAILED => "the network service could not be reached",
        FULL => "the keychain is full",
        _ => "unknown answer",
    }
}

/// A path inside a program's own folder: names of letters, digits and `. _ -` joined
/// by `/`, never `.` or `..`, at most 200 bytes.
pub fn own_path(p: &[u8]) -> bool {
    !p.is_empty() && p.len() <= 200 && p.split(|c| *c == b'/').all(|n| {
        !n.is_empty() && n != b"." && n != b".." && n.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b' '))
    })
}

/// The entry text ADD takes: name, kind word, hosts, programs, note, value, one per
/// line (lists comma-joined).
pub fn entry_text(name: &str, kind: &str, hosts: &str, programs: &str, note: &str, value: &str) -> Staged {
    let mut t = Staged::new();
    for (i, part) in [name, kind, hosts, programs, note, value].iter().enumerate() {
        if i > 0 { t.push(b'\n'); }
        t.extend(part.as_bytes());
    }
    t
}
/// What a caller stages with PUT before a verb, wiped when dropped.
pub struct Staged { bytes: [u8; STAGE_BYTES], len: usize, over: bool }
impl Staged {
        pub const fn new() -> Staged { Staged { bytes: [0; STAGE_BYTES], len: 0, over: false } }
        /// More than [`STAGE_BYTES`] was pushed: the verb would see it cut short.
        pub fn over(&self) -> bool { self.over }
        pub fn push(&mut self, b: u8) { if self.len < self.bytes.len() { self.bytes[self.len] = b; self.len += 1; } else { self.over = true; } }
        pub fn extend(&mut self, b: &[u8]) { for c in b { self.push(*c); } }
        pub fn as_bytes(&self) -> &[u8] { &self.bytes[..self.len] }
        /// The 8-byte pieces PUT sends.
        pub fn pieces(&self) -> impl Iterator<Item = (u16, u64)> + '_ {
            self.as_bytes().chunks(8).enumerate().map(|(k, c)| { let mut w = [0u8; 8]; w[..c.len()].copy_from_slice(c); (k as u16, u64::from_le_bytes(w)) })
        }
}
impl Drop for Staged {
    fn drop(&mut self) { for b in self.bytes.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; } }
}

// ---- Files to the network service ----

/// Files' route to the network service, for keychain grants alone.
pub const NET_SLOT: u64 = 1020;
/// Files' pd: the network service takes grants from it alone.
pub const FILES_PD: u32 = 11;
/// Grant words, Files to the network service, none answered. arg0 = verb | more.
pub const NET_OP: u64 = 0x2CF;
/// arg0 = verb | flow << 8; arg1 = owner pd | task << 32; arg2 = hosts length | name
/// length << 16 | value length << 32.
pub const NET_BEGIN: u8 = 1;
/// arg0 = verb | piece << 8; arg1, arg2 = 16 bytes of hosts, name and value in a row.
pub const NET_PUT: u8 = 2;
/// The grant is whole: the network service keeps it for [`GRANT_TICKS`], for one
/// `SEND_SECRET` on that flow.
pub const NET_COMMIT: u8 = 3;
pub const GRANT_BYTES: usize = 1024;
pub const GRANT_TICKS: u64 = 30_000;

/// The words that hand the network service a grant.
pub fn grant_words(owner_pd: u32, owner_task: u32, flow: u8, hosts: &[u8], name: &[u8], value: &[u8], mut each: impl FnMut(u64, u64, u64) -> bool) -> bool {
    let total = hosts.len() + name.len() + value.len();
    if hosts.len() > u16::MAX as usize || name.len() > u16::MAX as usize || total > GRANT_BYTES { return false; }
    let owner = owner_pd as u64 | (owner_task as u64) << 32;
    if !each(NET_BEGIN as u64 | (flow as u64) << 8, owner, hosts.len() as u64 | (name.len() as u64) << 16 | (value.len() as u64) << 32) { return false; }
    let at = |i: usize| -> u8 {
        if i < hosts.len() { hosts[i] } else if i < hosts.len() + name.len() { name[i - hosts.len()] } else if i < total { value[i - hosts.len() - name.len()] } else { 0 }
    };
    for piece in 0..total.div_ceil(16) {
        let mut w = [0u8; 16];
        for (k, b) in w.iter_mut().enumerate() { *b = at(piece * 16 + k); }
        let (a, b) = (u64::from_le_bytes(w[..8].try_into().unwrap()), u64::from_le_bytes(w[8..].try_into().unwrap()));
        let ok = each(NET_PUT as u64 | (piece as u64) << 8, a, b);
        for b in w.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
        if !ok { return false; }
    }
    each(NET_COMMIT as u64, 0, 0)
}

/// One grant as the network service keeps it.
pub struct Grant { pub owner_pd: u32, pub owner_task: u32, pub flow: u8, pub bytes: [u8; GRANT_BYTES], pub hosts: usize, pub name: usize, pub value: usize, pub until: u64 }
impl Grant {
    pub fn host_list(&self) -> &[u8] { &self.bytes[..self.hosts] }
    pub fn name(&self) -> &[u8] { &self.bytes[self.hosts..self.hosts + self.name] }
    pub fn value(&self) -> &[u8] { &self.bytes[self.hosts + self.name..self.hosts + self.name + self.value] }
}
impl Drop for Grant {
    fn drop(&mut self) { for b in self.bytes.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; } }
}

/// The network service's side: grant words in, a whole grant out at COMMIT.
pub struct GrantStage { open: Option<Grant>, got: usize }
impl GrantStage {
    pub const fn new() -> GrantStage { GrantStage { open: None, got: 0 } }
    /// Takes one word from Files; the grant once it is whole (good until `now +
    /// GRANT_TICKS`).
    pub fn take(&mut self, a0: u64, a1: u64, a2: u64, now: u64) -> Option<Grant> {
        match a0 as u8 {
            NET_BEGIN => {
                let (hosts, name, value) = ((a2 & 0xFFFF) as usize, (a2 >> 16 & 0xFFFF) as usize, (a2 >> 32 & 0xFFFF) as usize);
                self.open = None;
                if hosts == 0 || name == 0 || value == 0 || hosts + name + value > GRANT_BYTES { return None; }
                self.got = 0;
                self.open = Some(Grant { owner_pd: a1 as u32, owner_task: (a1 >> 32) as u32, flow: (a0 >> 8) as u8, bytes: [0; GRANT_BYTES], hosts, name, value, until: 0 });
                None
            }
            NET_PUT => {
                let g = self.open.as_mut()?;
                let piece = (a0 >> 8 & 0xFFFF) as usize;
                // Pieces come in order; anything else drops the grant.
                if piece * 16 != self.got || self.got >= g.hosts + g.name + g.value { self.open = None; return None; }
                let mut w = [0u8; 16];
                w[..8].copy_from_slice(&a1.to_le_bytes());
                w[8..].copy_from_slice(&a2.to_le_bytes());
                let n = (g.hosts + g.name + g.value - self.got).min(16);
                g.bytes[self.got..self.got + n].copy_from_slice(&w[..n]);
                self.got += n;
                for b in w.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
                None
            }
            NET_COMMIT => {
                let mut g = self.open.take()?;
                if self.got != g.hosts + g.name + g.value { return None; }
                g.until = now.saturating_add(GRANT_TICKS);
                Some(g)
            }
            _ => { self.open = None; None }
        }
    }
}

#[cfg(feature = "keychain")]
pub use serve::*;

#[cfg(feature = "keychain")]
mod serve {
    extern crate alloc;
    use super::*;
    use alloc::string::String;
    use alloc::vec::Vec;
    use leeloo_keychain as lk;

    /// What [`Keychain`] needs from Files.
    pub trait Host {
        /// The whole file, None when missing or longer than `max`.
        fn read(&mut self, path: &str, max: usize) -> Option<Vec<u8>>;
        /// Replaces the file (making its folder).
        fn write(&mut self, path: &str, data: &[u8]) -> bool;
        fn size(&mut self, path: &str) -> Option<u64>;
        fn read_at(&mut self, path: &str, at: u64, out: &mut [u8]) -> Option<usize>;
        /// Writes at `at`; at 0 the file is made or emptied first.
        fn write_at(&mut self, path: &str, at: u64, data: &[u8]) -> bool;
        fn remove(&mut self, path: &str);
        fn random(&mut self) -> [u8; 16];
        /// Seconds since 1970, UTC (0 when the clock is not set).
        fn now(&mut self) -> u64;
        /// Hands the network service one grant word ([`grant_words`]); false when it
        /// could not be sent.
        fn grant(&mut self, a0: u64, a1: u64, a2: u64) -> bool;
    }

    /// Who asks: the program row, its task and the folder Files bound the run to.
    pub struct Caller<'a> { pub pd: u32, pub task: u32, pub program: Option<&'a [u8]> }

    enum Work { Seal(lk::Sealer), Open(lk::Opener) }
    struct Job { pd: u32, work: Work, src: String, dst: String, at: u64, out: u64, size: u64 }

    pub struct Keychain { staged: Vec<(u32, Vec<u8>)>, jobs: Vec<Job> }

    fn wiped(mut v: Vec<u8>) { lk::wipe(&mut v); }

    impl Keychain {
        pub const fn new() -> Keychain { Keychain { staged: Vec::new(), jobs: Vec::new() } }

        fn take_staged(&mut self, pd: u32, len: u64) -> Option<Vec<u8>> {
            let i = self.staged.iter().position(|(p, _)| *p == pd)?;
            let (_, mut bytes) = self.staged.swap_remove(i);
            let len = len as usize;
            if len > bytes.len() { wiped(bytes); return None; }
            let out = bytes[..len].to_vec();
            lk::wipe(&mut bytes);
            Some(out)
        }

        /// Forgets what a program row staged and was doing (it ended).
        pub fn retire(&mut self, pd: u32) {
            if let Some(i) = self.staged.iter().position(|(p, _)| *p == pd) { wiped(self.staged.swap_remove(i).1); }
            self.jobs.retain(|j| j.pd != pd);
        }

        /// Serves one request; the reply word, or None for a PUT (which gets none).
        pub fn serve(&mut self, host: &mut impl Host, who: Caller, arg0: u64, arg1: u64) -> Option<u64> {
            let Some((verb, key)) = crate::wire::decode_request(arg0) else { return Some(reply(INVALID, 0)) };
            let Some(program) = who.program else { return (verb != PUT).then_some(reply(DENIED, 0)) };
            let settings = program == SETTINGS;
            if verb == PUT {
                let k = key as usize;
                if k >= STAGE_PIECES { return None; }
                let i = match self.staged.iter().position(|(p, _)| *p == who.pd) {
                    Some(i) => i,
                    None => { self.staged.push((who.pd, Vec::new())); self.staged.len() - 1 }
                };
                let buf = &mut self.staged[i].1;
                if k == 0 { lk::wipe(buf); buf.clear(); }
                if buf.len() < (k + 1) * 8 { buf.resize((k + 1) * 8, 0); }
                buf[k * 8..k * 8 + 8].copy_from_slice(&arg1.to_le_bytes());
                return None;
            }
            let (status, value) = match verb {
                STATE => match load(host) {
                    Ok(s) => (OK, if settings { s.entries.len() } else { s.usable(program).count() } as u64),
                    Err(e) => (e, 0),
                },
                LIST => self.list(host, program, settings),
                AUTHORIZE => match self.take_staged(who.pd, arg1) {
                    Some(name) if key < 255 => authorize(host, &who, program, key as u8, &name),
                    _ => (INVALID, 0),
                },
                SEAL | OPEN => match self.take_staged(who.pd, arg1) {
                    Some(paths) => self.start(host, &who, program, verb == SEAL, &paths),
                    None => (INVALID, 0),
                },
                STEP => self.step(host, who.pd),
                ADD | PRUNE | USES if !settings => (DENIED, 0),
                ADD => match self.take_staged(who.pd, arg1) { Some(text) => add(host, text), None => (INVALID, 0) },
                PRUNE => match self.take_staged(who.pd, arg1) {
                    Some(name) => match load(host) {
                        Ok(mut s) => if s.prune(&name) { save(host, &s) } else { (NONE, 0) },
                        Err(e) => (e, 0),
                    },
                    None => (INVALID, 0),
                },
                USES => {
                    let log = host.read(USES_PATH, 64 * 1024).unwrap_or_default();
                    let n = log.iter().filter(|b| **b == b'\n').count() as u64;
                    if host.write(&own(program, USES_FILE), &log) { (OK, n) } else { (NOT_SAVED, 0) }
                }
                _ => (INVALID, 0),
            };
            Some(reply(status, value))
        }

        fn list(&mut self, host: &mut impl Host, program: &[u8], settings: bool) -> (u8, u64) {
            let s = match load(host) { Ok(s) => s, Err(e) => return (e, 0) };
            let mut t = String::new();
            let mut n = 0;
            for e in s.entries.iter().filter(|e| settings || e.allows_program(program)) {
                t.push_str(&e.name); t.push('\t');
                t.push_str(e.kind.word()); t.push('\t');
                t.push_str(&e.host_list()); t.push('\t');
                t.push_str(&e.note);
                if settings {
                    t.push('\t'); t.push_str(&e.programs.join(","));
                    t.push('\t'); push_number(&mut t, e.last_used);
                }
                t.push('\n');
                n += 1;
            }
            if host.write(&own(program, LIST_FILE), t.as_bytes()) { (OK, n) } else { (NOT_SAVED, 0) }
        }

        fn start(&mut self, host: &mut impl Host, who: &Caller, program: &[u8], seal: bool, paths: &[u8]) -> (u8, u64) {
            let Some(cut) = paths.iter().position(|b| *b == 0) else { return (INVALID, 0) };
            let (src, dst) = (&paths[..cut], &paths[cut + 1..]);
            if !own_path(src) || !own_path(dst) || src == dst { return (INVALID, 0); }
            let (Ok(src_s), Ok(dst_s)) = (core::str::from_utf8(src), core::str::from_utf8(dst)) else { return (INVALID, 0) };
            let (src, dst) = (own(program, src_s), own(program, dst_s));
            let Some(size) = host.size(&src) else { return (NONE, 0) };
            let store = match load(host) { Ok(s) => s, Err(e) => return (e, 0) };
            // The master key is made on first use and kept: sealed files must open later.
            if store.entries.is_empty() && host.size(STORE_PATH).is_none() && save(host, &store).0 != OK { return (NOT_SAVED, 0); }
            let mut key = lk::program_key(&store.master, program);
            let (work, at) = if seal {
                let mut prefix = host.random();
                let sealer = lk::Sealer::new(&key, prefix);
                lk::wipe(&mut prefix);
                if !host.write_at(&dst, 0, sealer.header()) { lk::wipe(&mut key); return (NOT_SAVED, 0); }
                (Work::Seal(sealer), 0)
            } else {
                let mut header = [0u8; lk::SEAL_HEADER];
                if size < (lk::SEAL_HEADER + lk::TAG) as u64 || host.read_at(&src, 0, &mut header) != Some(lk::SEAL_HEADER) { lk::wipe(&mut key); return (DAMAGED, 0); }
                match lk::Opener::new(&key, &header) {
                    Ok(o) => (Work::Open(o), lk::SEAL_HEADER as u64),
                    Err(e) => { lk::wipe(&mut key); return (seal_status(e), 0); }
                }
            };
            lk::wipe(&mut key);
            drop(store);
            self.jobs.retain(|j| j.pd != who.pd);
            let out = if seal { lk::SEAL_HEADER as u64 } else { 0 };
            self.jobs.push(Job { pd: who.pd, work, src, dst, at, out, size });
            (OK, size)
        }

        fn step(&mut self, host: &mut impl Host, pd: u32) -> (u8, u64) {
            let Some(i) = self.jobs.iter().position(|j| j.pd == pd) else { return (NONE, 0) };
            let j = &mut self.jobs[i];
            let piece = match j.work { Work::Seal(_) => lk::CHUNK, Work::Open(_) => lk::CHUNK + lk::TAG };
            let mut buf = alloc::vec![0u8; piece];
            let mut taken = 0;
            let result = loop {
                if taken >= STEP_BYTES { break Ok(false); }
                let left = j.size - j.at;
                let n = (left as usize).min(piece);
                let last = left as usize <= piece;
                if matches!(j.work, Work::Open(_)) && n == 0 { break Err(DAMAGED); }
                if host.read_at(&j.src, j.at, &mut buf[..n]) != Some(n) { break Err(NONE); }
                let out = match &mut j.work {
                    Work::Seal(s) => s.seal(&buf[..n], last).map_err(seal_status),
                    Work::Open(o) => o.open(&buf[..n], last).map_err(seal_status),
                };
                let mut out = match out { Ok(o) => o, Err(e) => break Err(e) };
                let wrote = host.write_at(&j.dst, j.out, &out);
                j.out += out.len() as u64;
                lk::wipe(&mut out);
                if !wrote { break Err(NOT_SAVED); }
                j.at += n as u64;
                taken += n.max(1);
                if last { break Ok(true); }
            };
            lk::wipe(&mut buf);
            match result {
                Ok(false) => (WAIT, j.at),
                Ok(true) => { let out = j.out; self.jobs.swap_remove(i); (OK, out) }
                Err(e) => {
                    let j = self.jobs.swap_remove(i);
                    // Nothing half-opened or half-sealed stays behind.
                    host.remove(&j.dst);
                    (e, 0)
                }
            }
        }
    }

    fn seal_status(e: lk::SealError) -> u8 {
        match e { lk::SealError::Damaged => DAMAGED, lk::SealError::WrongKey => WRONG_KEY, lk::SealError::TooBig => INVALID }
    }

    fn own(program: &[u8], name: &str) -> String {
        let mut p = String::from("/data/");
        p.push_str(core::str::from_utf8(program).unwrap_or("-"));
        p.push('/');
        p.push_str(name);
        p
    }

    fn push_number(t: &mut String, mut v: u64) {
        let mut digits = [0u8; 20];
        let mut k = 0;
        loop { digits[k] = b'0' + (v % 10) as u8; k += 1; v /= 10; if v == 0 { break } }
        while k > 0 { k -= 1; t.push(digits[k] as char); }
    }

    /// The store, a new empty one when there is none yet, or why it cannot be read.
    pub fn load(host: &mut impl Host) -> Result<lk::Store, u8> {
        match host.read(STORE_PATH, lk::STORE_MAX) {
            Some(mut bytes) => {
                let s = lk::Store::decode(&bytes).map_err(|_| DAMAGED);
                lk::wipe(&mut bytes);
                s
            }
            None if host.size(STORE_PATH).is_some() => Err(DAMAGED),
            None => {
                let mut m = [0u8; 32];
                let (a, b) = (host.random(), host.random());
                m[..16].copy_from_slice(&a);
                m[16..].copy_from_slice(&b);
                Ok(lk::Store::new(m))
            }
        }
    }
    fn save(host: &mut impl Host, s: &lk::Store) -> (u8, u64) {
        let mut bytes = s.encode();
        let ok = host.write(STORE_PATH, &bytes);
        lk::wipe(&mut bytes);
        if ok { (OK, s.entries.len() as u64) } else { (NOT_SAVED, 0) }
    }

    fn authorize(host: &mut impl Host, who: &Caller, program: &[u8], flow: u8, name: &[u8]) -> (u8, u64) {
        let mut s = match load(host) { Ok(s) => s, Err(e) => return (e, 0) };
        let now = host.now();
        let Some(e) = s.entries.iter_mut().find(|e| e.name.as_bytes() == name && e.allows_program(program)) else { return (NONE, 0) };
        let hosts = e.host_list();
        if !grant_words(who.pd, who.task, flow, hosts.as_bytes(), e.name.as_bytes(), &e.value, |a, b, c| host.grant(a, b, c)) { return (FAILED, 0); }
        e.last_used = now;
        // The use is logged even if the store cannot record when it was last used.
        let mut log = host.read(USES_PATH, 64 * 1024).unwrap_or_default();
        let mut line = String::new();
        push_number(&mut line, now);
        line.push('\t');
        line.push_str(core::str::from_utf8(program).unwrap_or("-"));
        line.push('\t');
        line.push_str(&e.name);
        line.push('\n');
        log.extend_from_slice(line.as_bytes());
        let lines = log.iter().filter(|b| **b == b'\n').count();
        if lines > USES_MAX {
            let mut drop_n = lines - USES_MAX;
            let cut = log.iter().position(|b| { if *b == b'\n' { drop_n -= 1; } drop_n == 0 }).map_or(0, |i| i + 1);
            log.drain(..cut);
        }
        host.write(USES_PATH, &log);
        save(host, &s);
        (OK, 0)
    }

    fn add(host: &mut impl Host, mut text: Vec<u8>) -> (u8, u64) {
        let parsed = (|| {
            let t = core::str::from_utf8(&text).ok()?;
            let mut l = t.splitn(6, '\n');
            let (name, kind, hosts, programs, note, value) = (l.next()?, l.next()?, l.next()?, l.next()?, l.next()?, l.next()?);
            let list = |s: &str| s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect::<Vec<_>>();
            Some(lk::Entry {
                name: name.into(), kind: lk::Kind::from_word(kind)?, hosts: list(hosts), programs: list(programs),
                note: note.into(), value: value.as_bytes().to_vec(), created: 0, last_used: 0,
            })
        })();
        lk::wipe(&mut text);
        let Some(mut e) = parsed else { return (INVALID, 0) };
        e.created = host.now();
        let mut s = match load(host) { Ok(s) => s, Err(err) => return (err, 0) };
        match s.put(e) {
            Ok(()) => save(host, &s),
            Err(lk::Invalid::Full) => (FULL, 0),
            Err(_) => (INVALID, 0),
        }
    }

    #[cfg(test)]
    mod tests {
        extern crate std;
        use super::*;
        use std::collections::BTreeMap;

        #[derive(Default)]
        struct Fake { files: BTreeMap<String, Vec<u8>>, grants: Vec<(u64, u64, u64)>, net_down: bool, n: u8 }
        impl Host for Fake {
            fn read(&mut self, path: &str, max: usize) -> Option<Vec<u8>> { self.files.get(path).filter(|d| d.len() <= max).cloned() }
            fn write(&mut self, path: &str, data: &[u8]) -> bool { self.files.insert(path.into(), data.to_vec()); true }
            fn size(&mut self, path: &str) -> Option<u64> { self.files.get(path).map(|d| d.len() as u64) }
            fn read_at(&mut self, path: &str, at: u64, out: &mut [u8]) -> Option<usize> {
                let d = self.files.get(path)?;
                let at = at as usize;
                let n = out.len().min(d.len().saturating_sub(at));
                out[..n].copy_from_slice(&d[at..at + n]);
                Some(n)
            }
            fn write_at(&mut self, path: &str, at: u64, data: &[u8]) -> bool {
                let d = self.files.entry(path.into()).or_default();
                if at == 0 { d.clear(); }
                if d.len() != at as usize { return false; }
                d.extend_from_slice(data);
                true
            }
            fn remove(&mut self, path: &str) { self.files.remove(path); }
            fn random(&mut self) -> [u8; 16] { self.n += 1; [self.n; 16] }
            fn now(&mut self) -> u64 { 1_800_000_000 }
            fn grant(&mut self, a: u64, b: u64, c: u64) -> bool { if self.net_down { return false; } self.grants.push((a, b, c)); true }
        }

        const SEXPORT: u32 = 40;
        const TATAMI: u32 = 41;
        fn who(pd: u32) -> Caller<'static> {
            Caller { pd, task: 7, program: Some(if pd == TATAMI { b"tatami" } else if pd == SEXPORT { b"sexport" } else { b"loom" }) }
        }
        fn put(k: &mut Keychain, h: &mut Fake, pd: u32, bytes: &[u8]) {
            let mut st = Staged::new();
            st.extend(bytes);
            for (piece, word) in st.pieces() { assert_eq!(k.serve(h, who(pd), crate::wire::request(PUT, piece), word), None); }
        }
        fn ask(k: &mut Keychain, h: &mut Fake, pd: u32, verb: u8, key: u16, staged: &[u8]) -> (u8, u64) {
            if !staged.is_empty() { put(k, h, pd, staged); }
            decode_reply(k.serve(h, who(pd), crate::wire::request(verb, key), staged.len() as u64).unwrap()).unwrap()
        }

        fn with_nexus() -> (Keychain, Fake) {
            let (mut k, mut h) = (Keychain::new(), Fake::default());
            let t = entry_text("nexusmods.com", "api_key", "api.nexusmods.com", "sexport", "Nexus Mods", "SECRET-KEY-1");
            assert_eq!(ask(&mut k, &mut h, TATAMI, ADD, 0, t.as_bytes()), (OK, 1));
            (k, h)
        }

        #[test]
        fn only_settings_changes_the_keychain() {
            let (mut k, mut h) = with_nexus();
            let t = entry_text("x", "token", "a.com", "loom", "", "v");
            assert_eq!(ask(&mut k, &mut h, SEXPORT, ADD, 0, t.as_bytes()).0, DENIED);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, PRUNE, 0, b"nexusmods.com").0, DENIED);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, USES, 0, b"").0, DENIED);
            let unbound = Caller { pd: 50, task: 1, program: None };
            assert_eq!(decode_reply(k.serve(&mut h, unbound, crate::wire::request(STATE, 0), 0).unwrap()).unwrap().0, DENIED);
            let bad = entry_text("x", "token", "a.com", "loom", "", "v\r\nX: y");
            assert_eq!(ask(&mut k, &mut h, TATAMI, ADD, 0, bad.as_bytes()).0, INVALID);
        }

        #[test]
        fn apps_list_names_never_values() {
            let (mut k, mut h) = with_nexus();
            assert_eq!(ask(&mut k, &mut h, SEXPORT, LIST, 0, b""), (OK, 1));
            let list = String::from_utf8(h.files["/data/sexport/.keychain.list"].clone()).unwrap();
            assert_eq!(list, "nexusmods.com\tapi_key\tapi.nexusmods.com\tNexus Mods\n");
            assert_eq!(ask(&mut k, &mut h, 42, LIST, 0, b""), (OK, 0));
            assert_eq!(ask(&mut k, &mut h, 42, STATE, 0, b""), (OK, 0));
            for (path, f) in &h.files {
                if path.starts_with("/data/") { assert!(!f.windows(12).any(|w| w == b"SECRET-KEY-1"), "{path}"); }
            }
        }

        #[test]
        fn authorize_hands_the_network_service_one_grant() {
            let (mut k, mut h) = with_nexus();
            assert_eq!(ask(&mut k, &mut h, 42, AUTHORIZE, 3, b"nexusmods.com").0, NONE);
            assert!(h.grants.is_empty());
            assert_eq!(ask(&mut k, &mut h, SEXPORT, AUTHORIZE, 3, b"nexusmods.com"), (OK, 0));
            let mut stage = GrantStage::new();
            let mut got = None;
            for (a, b, c) in h.grants.drain(..) { if let Some(g) = stage.take(a, b, c, 100) { got = Some(g); } }
            let g = got.unwrap();
            assert_eq!((g.owner_pd, g.owner_task, g.flow, g.until), (SEXPORT, 7, 3, 100 + GRANT_TICKS));
            assert_eq!((g.host_list(), g.name(), g.value()), (&b"api.nexusmods.com"[..], &b"nexusmods.com"[..], &b"SECRET-KEY-1"[..]));
            assert!(String::from_utf8(h.files[USES_PATH].clone()).unwrap().ends_with("\tsexport\tnexusmods.com\n"));
            h.net_down = true;
            assert_eq!(ask(&mut k, &mut h, SEXPORT, AUTHORIZE, 3, b"nexusmods.com").0, FAILED);
            assert_eq!(ask(&mut k, &mut h, TATAMI, PRUNE, 0, b"nexusmods.com"), (OK, 0));
            h.net_down = false;
            assert_eq!(ask(&mut k, &mut h, SEXPORT, AUTHORIZE, 3, b"nexusmods.com").0, NONE);
        }

        #[test]
        fn grant_pieces_out_of_order_are_dropped() {
            let mut words = Vec::new();
            assert!(grant_words(40, 7, 1, b"a.com", b"n", &[b'v'; 40], |a, b, c| { words.push((a, b, c)); true }));
            words.swap(1, 2);
            let mut stage = GrantStage::new();
            assert!(words.into_iter().all(|(a, b, c)| stage.take(a, b, c, 0).is_none()));
        }

        #[test]
        fn seal_and_open_round_trip_inside_the_own_folder() {
            let (mut k, mut h) = with_nexus();
            let save: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
            h.files.insert("/data/sexport/saves/zelda.zip".into(), save.clone());
            assert_eq!(ask(&mut k, &mut h, SEXPORT, SEAL, 0, b"saves/zelda.zip\0saves/zelda.sealed"), (OK, save.len() as u64));
            let size = loop { match ask(&mut k, &mut h, SEXPORT, STEP, 0, b"") { (WAIT, _) => {}, (OK, n) => break n, other => panic!("{other:?}") } };
            assert_eq!(size, leeloo_keychain::sealed_size(save.len() as u64));
            let sealed = h.files["/data/sexport/saves/zelda.sealed"].clone();
            assert!(!sealed.windows(64).any(|w| save.windows(64).next() == Some(w)));
            assert_eq!(ask(&mut k, &mut h, SEXPORT, OPEN, 0, b"saves/zelda.sealed\0saves/back.zip").0, OK);
            loop { match ask(&mut k, &mut h, SEXPORT, STEP, 0, b"") { (WAIT, _) => {}, (OK, n) => { assert_eq!(n, save.len() as u64); break } other => panic!("{other:?}") } }
            assert_eq!(h.files["/data/sexport/saves/back.zip"], save);
            // Another program cannot open it, even with the file in its own folder.
            h.files.insert("/data/loom/z.sealed".into(), sealed.clone());
            assert_eq!(ask(&mut k, &mut h, 42, OPEN, 0, b"z.sealed\0z.zip").0, WRONG_KEY);
            // A damaged file opens to nothing, and nothing is left behind.
            let mut bent = sealed;
            let at = bent.len() - 5;
            bent[at] ^= 1;
            h.files.insert("/data/sexport/bent.sealed".into(), bent);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, OPEN, 0, b"bent.sealed\0bent.zip").0, OK);
            let end = loop { match ask(&mut k, &mut h, SEXPORT, STEP, 0, b"") { (WAIT, _) => {}, other => break other } };
            assert_eq!(end.0, DAMAGED);
            assert!(!h.files.contains_key("/data/sexport/bent.zip"));
        }

        #[test]
        fn seal_paths_stay_in_the_own_folder() {
            let (mut k, mut h) = with_nexus();
            for bad in [&b"../loom/x\0y"[..], b"/system/keychain/store\0y", b"a\0a", b"a", b"./a\0b", b"a//b\0c"] {
                assert_eq!(ask(&mut k, &mut h, SEXPORT, SEAL, 0, bad).0, INVALID, "{:?}", core::str::from_utf8(bad));
            }
            assert_eq!(ask(&mut k, &mut h, SEXPORT, SEAL, 0, b"missing\0out").0, NONE);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, STEP, 0, b"").0, NONE);
        }

        #[test]
        fn a_damaged_store_is_never_overwritten() {
            let (mut k, mut h) = with_nexus();
            h.files.insert(STORE_PATH.into(), b"LKCHAIN1 broken".to_vec());
            let t = entry_text("y", "token", "a.com", "loom", "", "v");
            assert_eq!(ask(&mut k, &mut h, TATAMI, ADD, 0, t.as_bytes()).0, DAMAGED);
            assert_eq!(h.files[STORE_PATH], b"LKCHAIN1 broken".to_vec());
        }

        #[test]
        fn the_seal_key_survives_its_first_use() {
            let (mut k, mut h) = (Keychain::new(), Fake::default());
            h.files.insert("/data/sexport/a".into(), b"hello".to_vec());
            assert_eq!(ask(&mut k, &mut h, SEXPORT, SEAL, 0, b"a\0b").0, OK);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, STEP, 0, b"").0, OK);
            assert!(h.files.contains_key(STORE_PATH));
            assert_eq!(ask(&mut k, &mut h, SEXPORT, OPEN, 0, b"b\0c").0, OK);
            assert_eq!(ask(&mut k, &mut h, SEXPORT, STEP, 0, b"").0, OK);
            assert_eq!(h.files["/data/sexport/c"], b"hello".to_vec());
        }
    }
}
