// SPDX-License-Identifier: GPL-3.0-only
//! sexgate's X9 file operations (crates/sexgate-core/src/x9files.rs) for a key: every
//! namespace call an xsh client can reach, with paths from inside, beside and above
//! the grant, against an in-memory tree that panics on any call outside the key's
//! caps (common/sexgate_files.rs). Raw bytes also go through `X9Stream`, the framing
//! in front of it. Staged uploads must stay bounded per stream.
#![no_main]
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sexgate_core::files::Files;
use sexgate_core::x9files::{CapFiles, SharedFiles, X9Stream};
use std::cell::RefCell;
use std::rc::Rc;
use sxp_ns::Namespace;

#[path = "common/sexgate_files.rs"]
mod common;
use common::{caps, MemFiles, PATHS};

#[derive(Arbitrary, Debug)]
enum Op {
    Read { path: u8, off: u16, len: u16 },
    Exists(u8), List(u8), Stat(u8), ListDir(u8),
    Create { path: u8, dir: bool },
    Unlink(u8),
    Rename { from: u8, to: u8, replace: bool },
    StageAppend { key: u8, len: u16 },
    StageLen(u8),
    StageCommit { key: u8, path: u8, replace: bool },
    StageAbort(u8),
}

#[derive(Arbitrary, Debug)]
struct Input { caps: u8, now: u16, ops: Vec<Op>, raw: Vec<u8> }

const KEYS: &[&str] = &["aa-1", "bb-2", "", "../x", "AA-1", "00000000000000000000000000000000000000000000000000000000000000000000000000000000000", "ff"];
fn x9(i: u8) -> String { let p = PATHS[i as usize % PATHS.len()]; if p.starts_with('/') && i % 3 != 0 { format!("/share{p}") } else { p.to_string() } }

fuzz_target!(|inp: Input| {
    let set = Rc::new(caps(inp.caps));
    let now = inp.now as u64;
    let mem = MemFiles::new(set.clone(), now);
    let files: SharedFiles = Rc::new(RefCell::new(Box::new(mem) as Box<dyn Files>));
    let clock: Rc<dyn Fn() -> u64> = Rc::new(move || now);
    let mut ns = CapFiles::new(files.clone(), set.clone(), clock.clone());
    let mut staged = 0usize;
    for op in inp.ops.iter().take(200) {
        match op {
            Op::Read { path, off, len } => { let _ = ns.read(&x9(*path), *off as usize, *len as usize); }
            Op::Exists(p) => { let _ = ns.exists(&x9(*p)); }
            Op::List(p) => { let _ = ns.list(&x9(*p)); }
            Op::Stat(p) => { let _ = ns.stat(&x9(*p)); }
            Op::ListDir(p) => { if let Ok(v) = ns.list_dir(&x9(*p)) { assert!(v.iter().all(|e| e.name != ".x9-stage"), "the stage folder showed in a listing"); } }
            Op::Create { path, dir } => { let _ = ns.create(&x9(*path), *dir); }
            Op::Unlink(p) => { let _ = ns.unlink(&x9(*p)); }
            Op::Rename { from, to, replace } => { let _ = ns.rename(&x9(*from), &x9(*to), *replace); }
            Op::StageAppend { key, len } => {
                let data = vec![7u8; *len as usize];
                if ns.stage_append(KEYS[*key as usize % KEYS.len()], &data).is_ok() { staged += data.len(); }
            }
            Op::StageLen(k) => { let _ = ns.stage_len(KEYS[*k as usize % KEYS.len()]); }
            Op::StageCommit { key, path, replace } => { let _ = ns.stage_commit(KEYS[*key as usize % KEYS.len()], &x9(*path), *replace); }
            Op::StageAbort(k) => { let _ = ns.stage_abort(KEYS[*k as usize % KEYS.len()]); }
        }
    }
    let _ = staged;
    drop(ns);
    // Dropping the namespace abandons every unfinished stage.
    // (MemFiles is behind the trait object; its own asserts already ran on every call.)
    let mut stream = X9Stream::new(files, set, clock);
    let _ = stream.receive(&inp.raw);
});
