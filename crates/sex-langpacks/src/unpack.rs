// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Checking and unpacking a downloaded pack (feature `unpack`): the bytes must be the pinned
//! size and SHA-256, and only the files a pack may hold come out, within the size limits.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use sex_archive::{Archive, Entry, EntryKind, ExtractVisitor, IoError};
use sha2::{Digest, Sha256};

use crate::{member_target, Pack, MAX_MEMBER, MAX_MEMBERS, MAX_UNPACKED};

/// Why a pack was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not the size the pinned index gives.
    Size,
    /// Not the pinned SHA-256.
    Digest,
    /// Not a readable `.tar.zst`.
    Archive,
    /// Too many files, or more bytes than allowed.
    TooLarge,
    /// No `pack.toml` or no `spelling.dic`.
    Incomplete,
}

impl Refused {
    /// A sentence for the person.
    pub fn message(self) -> &'static str {
        match self {
            Refused::Size => "The download was not the expected size.",
            Refused::Digest => "The download did not match its pinned SHA-256 digest.",
            Refused::Archive => "The download is not a readable language pack.",
            Refused::TooLarge => "The language pack unpacks larger than allowed.",
            Refused::Incomplete => "The language pack is missing its dictionary.",
        }
    }
}

/// `bytes` is exactly the pinned download of `pack`.
pub fn verify(pack: &Pack, bytes: &[u8]) -> Result<(), Refused> {
    if bytes.len() != pack.bytes as usize { return Err(Refused::Size); }
    let got: [u8; 32] = Sha256::digest(bytes).into();
    if got != pack.digest() { return Err(Refused::Digest); }
    Ok(())
}

/// One file to write into the pack's folder: its name there and its bytes.
pub struct Member {
    pub name: String,
    pub data: Vec<u8>,
}

/// The files a pack holds, `pack.toml` last (a reader skips a folder without it, so a
/// half-written pack is never read). Call [`verify`] first.
pub fn members(bytes: Vec<u8>) -> Result<Vec<Member>, Refused> {
    let archive = Archive::open(bytes).map_err(|_| Refused::Archive)?;
    let mut v = Collect { out: Vec::new(), total: 0, over: false, current: None };
    archive.extract_all(&mut v, &mut sex_archive::no_progress).map_err(|_| if v.over { Refused::TooLarge } else { Refused::Archive })?;
    if v.over { return Err(Refused::TooLarge); }
    let mut out = v.out;
    if !out.iter().any(|m| m.name == "pack.toml") || !out.iter().any(|m| m.name == "spelling.dic") {
        return Err(Refused::Incomplete);
    }
    out.sort_by_key(|m| m.name == "pack.toml");
    Ok(out)
}

struct Collect {
    out: Vec<Member>,
    total: u64,
    over: bool,
    current: Option<Member>,
}

impl ExtractVisitor for Collect {
    fn begin(&mut self, entry: &Entry, path: &str) -> bool {
        if entry.kind != EntryKind::File { return false; }
        let Some(name) = member_target(path) else { return false };
        if self.out.len() >= MAX_MEMBERS || self.out.iter().any(|m| m.name == name) {
            self.over |= self.out.len() >= MAX_MEMBERS;
            return false;
        }
        self.current = Some(Member { name: String::from(name), data: Vec::new() });
        true
    }
    fn data(&mut self, bytes: &[u8]) -> Result<(), IoError> {
        let Some(m) = self.current.as_mut() else { return Ok(()) };
        self.total += bytes.len() as u64;
        if m.data.len() as u64 + bytes.len() as u64 > MAX_MEMBER || self.total > MAX_UNPACKED {
            self.over = true;
            return Err(IoError("too large"));
        }
        m.data.extend_from_slice(bytes);
        Ok(())
    }
    fn end(&mut self, _entry: &Entry) -> Result<(), IoError> {
        if let Some(m) = self.current.take() { self.out.push(m); }
        Ok(())
    }
}
