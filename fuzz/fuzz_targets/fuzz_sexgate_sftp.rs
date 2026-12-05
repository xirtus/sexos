// SPDX-License-Identifier: GPL-3.0-only
//! sexgate's SFTP server (crates/sexgate-core/src/sftp.rs) after login: every request
//! a client can send, against an in-memory tree that panics if a request reaches a
//! path its key's caps do not allow (see common/sexgate_files.rs). Also checks the
//! cap parser and path cleaner the server relies on, and that a closed channel leaves no upload behind.
#![no_main]
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sexgate_core::caps::{clean, CapSet};
use sexgate_core::sftp::Sftp;
use std::rc::Rc;

#[path = "common/sexgate_files.rs"]
mod common;
use common::{caps, MemFiles, PATHS};

#[derive(Arbitrary, Debug)]
enum Req {
    Raw(Vec<u8>),
    Path { kind: u8, path: u8 },
    Open { path: u8, flags: u8 },
    Read { handle: u8, off: u32, len: u16 },
    Write { handle: u8, off: u32, len: u16 },
    Close { handle: u8 },
    Rename { from: u8, to: u8, posix: bool },
    Handle { kind: u8, handle: u8 },
}

#[derive(Arbitrary, Debug)]
struct Input { caps: u8, now: u16, split: u8, reqs: Vec<Req>, tokens: Vec<String>, path: String }

fn packet(body: &[u8]) -> Vec<u8> { let mut v = (body.len() as u32).to_be_bytes().to_vec(); v.extend_from_slice(body); v }
fn s(v: &mut Vec<u8>, b: &[u8]) { v.extend_from_slice(&(b.len() as u32).to_be_bytes()); v.extend_from_slice(b); }
fn p(i: u8) -> &'static [u8] { PATHS[i as usize % PATHS.len()].as_bytes() }

fn encode(id: u32, r: &Req) -> Vec<u8> {
    let mut v = Vec::new();
    match r {
        Req::Raw(b) => return packet(b),
        Req::Path { kind, path } => { v.push([7, 17, 11, 13, 14, 15, 16][*kind as usize % 7]); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, p(*path)); }
        Req::Open { path, flags } => { v.push(3); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, p(*path)); v.extend_from_slice(&(*flags as u32 & 0x3f).to_be_bytes()); v.extend_from_slice(&0u32.to_be_bytes()); }
        Req::Read { handle, off, len } => { v.push(5); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, &(*handle as u32).to_be_bytes()); v.extend_from_slice(&(*off as u64).to_be_bytes()); v.extend_from_slice(&(*len as u32).to_be_bytes()); }
        Req::Write { handle, off, len } => { v.push(6); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, &(*handle as u32).to_be_bytes()); v.extend_from_slice(&(*off as u64 * 4096).to_be_bytes()); s(&mut v, &vec![0x5a; *len as usize % 40000]); }
        Req::Close { handle } => { v.push(4); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, &(*handle as u32).to_be_bytes()); }
        Req::Rename { from, to, posix } => {
            if *posix { v.push(200); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, b"posix-rename@openssh.com"); } else { v.push(18); v.extend_from_slice(&id.to_be_bytes()); }
            s(&mut v, p(*from)); s(&mut v, p(*to));
        }
        Req::Handle { kind, handle } => { v.push([8, 10, 12][*kind as usize % 3]); v.extend_from_slice(&id.to_be_bytes()); s(&mut v, &(*handle as u32).to_be_bytes()); }
    }
    packet(&v)
}

fuzz_target!(|inp: Input| {
    // The cleaner never lets a path climb, and is idempotent.
    if let Some(c) = clean(&inp.path) {
        assert!(c.starts_with('/') && !c.split('/').any(|x| x == ".." || x == "."), "{c:?}");
        assert_eq!(clean(&c).as_deref(), Some(c.as_str()));
    }
    // Caps from an authorized_keys line: every file prefix is clean.
    if let Ok(set) = CapSet::parse(&inp.tokens) { for c in &set.files { assert_eq!(clean(&c.prefix).as_deref(), Some(c.prefix.as_str())); } }

    let caps = Rc::new(caps(inp.caps));
    let now = inp.now as u64;
    let mut files = MemFiles::new(caps.clone(), now);
    let mut sftp = Sftp::new();
    let mut stream = packet(&[1, 0, 0, 0, 3]);
    for (i, r) in inp.reqs.iter().take(256).enumerate() { stream.extend_from_slice(&encode(i as u32, r)); }
    let step = 1 + inp.split as usize * 17;
    let mut out = 0usize;
    for chunk in stream.chunks(step) {
        let ok = sftp.receive(chunk, &mut files, &caps, now).is_ok();
        out += sftp.output().len();
        if !ok { break; }
    }
    sftp.close(&mut files);
    assert_eq!(files.held, 0, "uploads left open after the channel closed");
    let _ = out;
});
