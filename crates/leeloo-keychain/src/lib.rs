// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Leeloo keychain: one store of keys, tokens and passwords that every app and agent
//! on a computer shares, kept by the system and never handed to an app.
//!
//! - An [`Entry`] has a name apps see (`nexusmods.com`, `GITHUB_TOKEN`), the hosts its
//!   value may be sent to (`api.github.com`, `*.stripe.com`) and the programs that may
//!   ask for it. Its value leaves the keychain only into an outgoing request: an app
//!   writes `{{secret NAME}}` where the value goes and the network service [`fill`]s it
//!   on a connection whose TLS host the entry allows.
//! - Each program gets its own sealing key, derived from the store's master key and the
//!   program's name ([`program_key`]). Files sealed with it ([`Sealer`], [`Opener`]) can
//!   be opened only by the same program on a computer holding the same keychain: cloud
//!   saves go to storage the person picks, and only they can read them.
//! - The [`Store`] is a small binary file; this crate does no I/O and takes randomness
//!   from its caller.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;

pub const NAME_MAX: usize = 64;
pub const VALUE_MAX: usize = 512;
pub const NOTE_MAX: usize = 200;
pub const HOST_MAX: usize = 253;
pub const HOSTS_MAX: usize = 8;
pub const PROGRAM_MAX: usize = 32;
pub const PROGRAMS_MAX: usize = 16;
pub const ENTRIES_MAX: usize = 64;
/// The largest store this crate writes or reads.
/// The largest store this crate writes or reads; it travels whole in the Leeloo
/// Trousseau backup, whose items are at most 16 KiB.
pub const STORE_MAX: usize = 16 * 1024;
const STORE_MAGIC: &[u8; 8] = b"LKCHAIN1";

/// Wipes bytes so the compiler keeps the writes.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// What an entry holds. Cards always ask the person before each use (later).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { ApiKey, Password, Token, Card }
impl Kind {
    pub const ALL: [Kind; 4] = [Kind::ApiKey, Kind::Password, Kind::Token, Kind::Card];
    pub fn word(self) -> &'static str {
        match self { Kind::ApiKey => "api_key", Kind::Password => "password", Kind::Token => "token", Kind::Card => "card" }
    }
    pub fn from_word(w: &str) -> Option<Kind> { Kind::ALL.into_iter().find(|k| k.word() == w) }
    fn code(self) -> u8 { self as u8 }
    fn from_code(c: u8) -> Option<Kind> { Kind::ALL.get(c as usize).copied() }
}

/// One key or password. The value is wiped when the entry is dropped.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// Host names or `*.domain` patterns the value may be sent to.
    pub hosts: Vec<String>,
    /// Programs (by the folder name the system runs them from) that may use it.
    pub programs: Vec<String>,
    pub note: String,
    pub value: Vec<u8>,
    /// Seconds since 1970, UTC.
    pub created: u64,
    pub last_used: u64,
}
impl Drop for Entry {
    fn drop(&mut self) { wipe(&mut self.value); }
}
impl Entry {
    /// Whether `program` may use this entry.
    pub fn allows_program(&self, program: &[u8]) -> bool { self.programs.iter().any(|p| p.as_bytes() == program) }
    /// Whether the value may go to `host`.
    pub fn allows_host(&self, host: &[u8]) -> bool { self.hosts.iter().any(|p| host_matches(p.as_bytes(), host)) }
    /// The hosts joined by commas, as the network service is told them.
    pub fn host_list(&self) -> String { self.hosts.join(",") }
    /// Checks every field against the limits; the reason when one fails.
    pub fn check(&self) -> Result<(), Invalid> {
        if !valid_name(self.name.as_bytes()) { return Err(Invalid::Name); }
        if self.hosts.is_empty() || self.hosts.len() > HOSTS_MAX || !self.hosts.iter().all(|h| valid_pattern(h.as_bytes())) { return Err(Invalid::Hosts); }
        if self.programs.len() > PROGRAMS_MAX || !self.programs.iter().all(|p| valid_program(p.as_bytes())) { return Err(Invalid::Programs); }
        if self.note.len() > NOTE_MAX || self.note.contains(['\n', '\r', '\0']) { return Err(Invalid::Note); }
        if !valid_value(&self.value) { return Err(Invalid::Value); }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid { Name, Hosts, Programs, Note, Value, Kind, Damaged, Full }

/// Names: 1 to 64 of letters, digits and `. _ -`.
pub fn valid_name(n: &[u8]) -> bool {
    !n.is_empty() && n.len() <= NAME_MAX && n.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}
/// Program names: the folder a system program runs from.
pub fn valid_program(n: &[u8]) -> bool {
    !n.is_empty() && n.len() <= PROGRAM_MAX && n.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
/// Values go into a request header: printable bytes and spaces only, never a line
/// break (it would let a value add headers of its own).
pub fn valid_value(v: &[u8]) -> bool {
    !v.is_empty() && v.len() <= VALUE_MAX && v.iter().all(|c| (0x20..0x7F).contains(c))
}
fn valid_label(l: &[u8]) -> bool {
    !l.is_empty() && l.len() <= 63 && l.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
        && l[0] != b'-' && l[l.len() - 1] != b'-'
}
/// A host name, or `*.` and a name with at least two labels (`*.example.com`, never
/// `*.com` or a bare `*`).
pub fn valid_pattern(p: &[u8]) -> bool {
    let (wild, name) = match p.strip_prefix(b"*.") { Some(rest) => (true, rest), None => (false, p) };
    if name.is_empty() || name.len() > HOST_MAX { return false; }
    let labels = name.split(|c| *c == b'.').count();
    name.split(|c| *c == b'.').all(valid_label) && (!wild || labels >= 2)
}
/// Whether `host` (a connection's TLS name) matches `pattern`. Case does not matter;
/// `*.example.com` matches `a.example.com` and `a.b.example.com` but not
/// `example.com`.
pub fn host_matches(pattern: &[u8], host: &[u8]) -> bool {
    if !valid_pattern(pattern) || host.is_empty() || host.len() > HOST_MAX { return false; }
    match pattern.strip_prefix(b"*.") {
        Some(domain) => host.len() > domain.len() + 1
            && host[host.len() - domain.len() - 1] == b'.'
            && host[host.len() - domain.len()..].eq_ignore_ascii_case(domain)
            && valid_pattern(host),
        None => host.eq_ignore_ascii_case(pattern),
    }
}
/// Whether any of the comma-joined `patterns` matches `host`.
pub fn host_list_matches(patterns: &[u8], host: &[u8]) -> bool {
    patterns.split(|c| *c == b',').any(|p| host_matches(p, host))
}

/// The placeholder an app writes where a value goes.
pub const PLACEHOLDER_OPEN: &[u8] = b"{{secret ";
pub const PLACEHOLDER_CLOSE: &[u8] = b"}}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillError {
    /// The request names no `{{secret NAME}}` for this entry.
    Missing,
    /// It names another entry, or a placeholder is not closed.
    Other,
    /// The filled request would pass `max` bytes.
    TooLong,
}
/// What a placeholder may add after the name: ` base64` puts the value in base64,
/// for HTTP Basic sign-ins (`authorization: Basic {{secret nas.lan base64}}` with the
/// value `user:password`).
pub const BASE64_SUFFIX: &[u8] = b" base64";
/// The same placeholder inside an address, whose spaces the request line carries as
/// `%20` (`?key={{secret%20steampowered.com}}`).
pub const PLACEHOLDER_OPEN_IN_ADDRESS: &[u8] = b"{{secret%20";
const BASE64_SUFFIX_IN_ADDRESS: &[u8] = b"%20base64";

/// The next placeholder in `r`: where it starts, how long its opening is, and its
/// base64 suffix.
fn next_placeholder(r: &[u8]) -> Option<(usize, usize, &'static [u8])> {
    let plain = find(r, PLACEHOLDER_OPEN).map(|k| (k, PLACEHOLDER_OPEN.len(), BASE64_SUFFIX));
    let coded = find(r, PLACEHOLDER_OPEN_IN_ADDRESS).map(|k| (k, PLACEHOLDER_OPEN_IN_ADDRESS.len(), BASE64_SUFFIX_IN_ADDRESS));
    match (plain, coded) { (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }), (a, b) => a.or(b) }
}

/// `request` with every `{{secret name}}` (or `{{secret name base64}}`, or either with
/// `%20` for the space, as in an address) replaced by
/// `value`. Every placeholder must name this entry, and at least one must be there.
pub fn fill(request: &[u8], name: &[u8], value: &[u8], max: usize) -> Result<Vec<u8>, FillError> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut found = false;
    let mut coded = Vec::new();
    while let Some((k, open, suffix)) = next_placeholder(&request[at..]) {
        let start = at + k;
        let inner = start + open;
        let Some(len) = find(&request[inner..], PLACEHOLDER_CLOSE) else { wipe(&mut out); wipe(&mut coded); return Err(FillError::Other) };
        let said = &request[inner..inner + len];
        let v: &[u8] = if said == name { value }
            else if said.strip_suffix(suffix) == Some(name) { wipe(&mut coded); coded = base64(value); &coded }
            else if let Some(sasl) = sasl_form(said, name) { wipe(&mut coded); coded = sasl.encode(value); &coded }
            else { wipe(&mut out); wipe(&mut coded); return Err(FillError::Other); };
        if out.len() + (start - at) + v.len() > max { wipe(&mut out); wipe(&mut coded); return Err(FillError::TooLong); }
        out.extend_from_slice(&request[at..start]);
        out.extend_from_slice(v);
        at = inner + len + PLACEHOLDER_CLOSE.len();
        found = true;
    }
    wipe(&mut coded);
    if !found { return Err(FillError::Missing); }
    if out.len() + request.len() - at > max { wipe(&mut out); return Err(FillError::TooLong); }
    out.extend_from_slice(&request[at..]);
    Ok(out)
}

/// What a placeholder may add after the name for a mail sign-in (SASL, RFC 4616 and
/// Google/Microsoft's XOAUTH2), with the account's user name, which is not secret:
/// `{{secret mail.example plain me@example.org}}` becomes base64 of
/// `NUL me@example.org NUL value`, and `{{secret gmail xoauth2 me@gmail.com}}` base64 of
/// `user=me@gmail.com ^A auth=Bearer value ^A ^A`. The app never holds the encoded
/// value either, since it carries the secret.
pub const PLAIN_SUFFIX: &[u8] = b" plain ";
pub const XOAUTH2_SUFFIX: &[u8] = b" xoauth2 ";

enum Sasl<'a> { Plain(&'a [u8]), XOAuth2(&'a [u8]) }
impl Sasl<'_> {
    fn encode(&self, value: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(value.len() + 96);
        match self {
            Sasl::Plain(user) => { raw.push(0); raw.extend_from_slice(user); raw.push(0); raw.extend_from_slice(value); }
            Sasl::XOAuth2(user) => { raw.extend_from_slice(b"user="); raw.extend_from_slice(user); raw.extend_from_slice(b"\x01auth=Bearer "); raw.extend_from_slice(value); raw.extend_from_slice(b"\x01\x01"); }
        }
        let out = base64(&raw);
        wipe(&mut raw);
        out
    }
}
/// A user name a sign-in placeholder may carry: 1 to 254 printable bytes, no spaces
/// or braces (an e-mail address or a plain login).
pub fn valid_user(u: &[u8]) -> bool {
    !u.is_empty() && u.len() <= 254 && u.iter().all(|c| (0x21..0x7F).contains(c) && !matches!(c, b'{' | b'}'))
}
fn sasl_form<'a>(said: &'a [u8], name: &[u8]) -> Option<Sasl<'a>> {
    let rest = said.strip_prefix(name)?;
    if let Some(user) = rest.strip_prefix(PLAIN_SUFFIX) { return valid_user(user).then_some(Sasl::Plain(user)); }
    if let Some(user) = rest.strip_prefix(XOAUTH2_SUFFIX) { return valid_user(user).then_some(Sasl::XOAuth2(user)); }
    None
}

fn base64(data: &[u8]) -> Vec<u8> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 { out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' }); }
    }
    out
}
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> { hay.windows(needle.len()).position(|w| w == needle) }

/// Every entry and the master key that sealing keys come from.
#[derive(Debug, PartialEq, Eq)]
pub struct Store { pub master: [u8; 32], pub entries: Vec<Entry> }
impl Drop for Store {
    fn drop(&mut self) { wipe(&mut self.master); }
}
impl Store {
    /// A new, empty store with a master key from 32 random bytes.
    pub fn new(master: [u8; 32]) -> Store { Store { master, entries: Vec::new() } }
    pub fn get(&self, name: &[u8]) -> Option<&Entry> { self.entries.iter().find(|e| e.name.as_bytes() == name) }
    /// Adds `e`, or replaces the entry with its name (keeping when it was made).
    pub fn put(&mut self, mut e: Entry) -> Result<(), Invalid> {
        e.check()?;
        if let Some(old) = self.entries.iter_mut().find(|o| o.name == e.name) {
            e.created = old.created;
            core::mem::swap(old, &mut e);
            if self.encode().len() > STORE_MAX {
                let old = self.entries.iter_mut().find(|o| o.name == e.name).unwrap();
                core::mem::swap(old, &mut e);
                return Err(Invalid::Full);
            }
            return Ok(());
        }
        if self.entries.len() >= ENTRIES_MAX { return Err(Invalid::Full); }
        self.entries.push(e);
        if self.encode().len() > STORE_MAX { self.entries.pop(); return Err(Invalid::Full); }
        Ok(())
    }
    pub fn prune(&mut self, name: &[u8]) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.name.as_bytes() != name);
        self.entries.len() != before
    }
    /// The entries `program` may use, in the order they were added.
    pub fn usable<'a>(&'a self, program: &'a [u8]) -> impl Iterator<Item = &'a Entry> + 'a {
        self.entries.iter().filter(move |e| e.allows_program(program))
    }

    /// The store as bytes: magic, master, then each entry.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(STORE_MAGIC);
        out.extend_from_slice(&self.master);
        out.push(self.entries.len() as u8);
        for e in &self.entries {
            put_bytes(&mut out, e.name.as_bytes());
            out.push(e.kind.code());
            out.push(e.hosts.len() as u8);
            for h in &e.hosts { put_bytes(&mut out, h.as_bytes()); }
            out.push(e.programs.len() as u8);
            for p in &e.programs { put_bytes(&mut out, p.as_bytes()); }
            put_bytes(&mut out, e.note.as_bytes());
            put_bytes(&mut out, &e.value);
            out.extend_from_slice(&e.created.to_le_bytes());
            out.extend_from_slice(&e.last_used.to_le_bytes());
        }
        out
    }
    pub fn decode(bytes: &[u8]) -> Result<Store, Invalid> {
        if bytes.len() > STORE_MAX { return Err(Invalid::Damaged); }
        let mut r = Reader(bytes);
        if r.take(8)? != STORE_MAGIC { return Err(Invalid::Damaged); }
        let mut master = [0u8; 32];
        master.copy_from_slice(r.take(32)?);
        let mut store = Store::new(master);
        let n = r.byte()? as usize;
        if n > ENTRIES_MAX { return Err(Invalid::Damaged); }
        for _ in 0..n {
            let name = r.text()?;
            let kind = Kind::from_code(r.byte()?).ok_or(Invalid::Kind)?;
            let hosts = (0..r.byte()?).map(|_| r.text()).collect::<Result<Vec<_>, _>>()?;
            let programs = (0..r.byte()?).map(|_| r.text()).collect::<Result<Vec<_>, _>>()?;
            let note = r.text()?;
            let value = r.bytes()?.to_vec();
            let created = r.u64()?;
            let last_used = r.u64()?;
            let e = Entry { name, kind, hosts, programs, note, value, created, last_used };
            e.check()?;
            store.entries.push(e);
        }
        if !r.0.is_empty() { return Err(Invalid::Damaged); }
        Ok(store)
    }
}
fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Invalid> {
        if self.0.len() < n { return Err(Invalid::Damaged); }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn byte(&mut self) -> Result<u8, Invalid> { Ok(self.take(1)?[0]) }
    fn u64(&mut self) -> Result<u64, Invalid> { Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap())) }
    fn bytes(&mut self) -> Result<&'a [u8], Invalid> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
        self.take(n)
    }
    fn text(&mut self) -> Result<String, Invalid> {
        core::str::from_utf8(self.bytes()?).map(String::from).map_err(|_| Invalid::Damaged)
    }
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
    for p in parts { m.update(p); }
    m.finalize().into_bytes().into()
}
/// The sealing key of `program`: the same on every computer holding this keychain.
pub fn program_key(master: &[u8; 32], program: &[u8]) -> [u8; 32] {
    hmac(master, &[b"leeloo keychain v1 seal\0", program])
}
/// Names a sealing key without revealing it.
pub fn key_id(key: &[u8; 32]) -> [u8; 8] {
    let full = hmac(key, &[b"leeloo keychain v1 id"]);
    let mut id = [0; 8];
    id.copy_from_slice(&full[..8]);
    id
}

/// Sealed files: `SEAL_MAGIC | key id | 16-byte nonce prefix`, then the plaintext in
/// [`CHUNK`]-byte pieces, each sealed with XChaCha20-Poly1305 under the nonce prefix
/// and the piece's number (the top bit marks the last piece), the header bound in as
/// associated data. A file cut short, reordered or spliced does not open.
pub const SEAL_MAGIC: &[u8; 8] = b"LKSEAL01";
pub const SEAL_HEADER: usize = 32;
pub const CHUNK: usize = 64 * 1024;
pub const TAG: usize = 16;
const LAST: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealError {
    /// Not a sealed file, or damaged.
    Damaged,
    /// Sealed under another program's key or another keychain.
    WrongKey,
    TooBig,
}

fn nonce(prefix: &[u8; 16], counter: u64, last: bool) -> XNonce {
    let mut n = [0u8; 24];
    n[..16].copy_from_slice(prefix);
    n[16..].copy_from_slice(&(counter | if last { LAST } else { 0 }).to_le_bytes());
    *XNonce::from_slice(&n)
}

/// Seals a file piece by piece.
pub struct Sealer { cipher: XChaCha20Poly1305, header: [u8; SEAL_HEADER], counter: u64, done: bool }
impl Sealer {
    /// A sealer under `key` and 16 random bytes; the header goes first in the file.
    pub fn new(key: &[u8; 32], prefix: [u8; 16]) -> Sealer {
        let mut header = [0u8; SEAL_HEADER];
        header[..8].copy_from_slice(SEAL_MAGIC);
        header[8..16].copy_from_slice(&key_id(key));
        header[16..].copy_from_slice(&prefix);
        Sealer { cipher: XChaCha20Poly1305::new(key.into()), header, counter: 0, done: false }
    }
    pub fn header(&self) -> &[u8; SEAL_HEADER] { &self.header }
    /// Seals the next piece (at most [`CHUNK`] bytes; every piece but the last is a
    /// whole one). `last` must be set on the final piece, which may be empty.
    pub fn seal(&mut self, plain: &[u8], last: bool) -> Result<Vec<u8>, SealError> {
        if self.done || plain.len() > CHUNK || (!last && plain.len() != CHUNK) || self.counter >= LAST - 1 { return Err(SealError::TooBig); }
        let prefix: [u8; 16] = self.header[16..].try_into().unwrap();
        let out = self.cipher.encrypt(&nonce(&prefix, self.counter, last), Payload { msg: plain, aad: &self.header }).map_err(|_| SealError::TooBig)?;
        self.counter += 1;
        self.done = last;
        Ok(out)
    }
}

/// The size of a sealed file holding `plain` bytes.
pub fn sealed_size(plain: u64) -> u64 {
    let pieces = if plain == 0 { 1 } else { plain.div_ceil(CHUNK as u64) };
    SEAL_HEADER as u64 + plain + pieces * TAG as u64
}

/// Opens a sealed file piece by piece; the caller knows where the file ends, so it
/// says which piece is the last.
pub struct Opener { cipher: XChaCha20Poly1305, header: [u8; SEAL_HEADER], counter: u64, done: bool }
impl Opener {
    pub fn new(key: &[u8; 32], header: &[u8]) -> Result<Opener, SealError> {
        if header.len() != SEAL_HEADER || &header[..8] != SEAL_MAGIC { return Err(SealError::Damaged); }
        if header[8..16] != key_id(key) { return Err(SealError::WrongKey); }
        Ok(Opener { cipher: XChaCha20Poly1305::new(key.into()), header: header.try_into().unwrap(), counter: 0, done: false })
    }
    /// Opens the next sealed piece (at most `CHUNK + TAG` bytes).
    pub fn open(&mut self, sealed: &[u8], last: bool) -> Result<Vec<u8>, SealError> {
        if self.done || sealed.len() < TAG || sealed.len() > CHUNK + TAG || (!last && sealed.len() != CHUNK + TAG) { return Err(SealError::Damaged); }
        let prefix: [u8; 16] = self.header[16..].try_into().unwrap();
        let out = self.cipher.decrypt(&nonce(&prefix, self.counter, last), Payload { msg: sealed, aad: &self.header }).map_err(|_| SealError::Damaged)?;
        self.counter += 1;
        self.done = last;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
