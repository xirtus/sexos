// SPDX-License-Identifier: GPL-3.0-only
//! The shell sexgate serves over xsh (crates/sexgate-core/src/shell.rs: Spindle's
//! Qlue engine on `CapHost`): command lines built from real commands and paths in,
//! beside and above the key's grant, plus raw terminal bytes. The in-memory tree
//! panics on any file call outside the caps or with an uncleaned path
//! (common/sexgate_files.rs).
#![no_main]
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sexgate_core::files::Files;
use sexgate_core::shell::{run_command, CapHost, Terminal};
use sexgate_core::x9files::SharedFiles;
use std::cell::RefCell;
use std::rc::Rc;

#[path = "common/sexgate_files.rs"]
mod common;
use common::{caps, MemFiles, PATHS};

const WORDS: &[&str] = &["ls", "cd", "cat", "cp", "mv", "rm", "rm -r", "mkdir", "touch", "echo hi >", "echo hi >>", "pwd", "find", "grep x", "head", "tail", "wc", "stat", "tree", "du", ";", "&&", "|", "*", "~", "$HOME", "-r", ">", "<"];

#[derive(Arbitrary, Debug)]
enum Tok { Word(u8), Path(u8), Text(String) }

#[derive(Arbitrary, Debug)]
struct Input { caps: u8, now: u16, lines: Vec<Vec<Tok>>, terminal: Vec<u8>, cols: u16 }

fuzz_target!(|inp: Input| {
    let set = Rc::new(caps(inp.caps));
    let now = inp.now as u64;
    let files: SharedFiles = Rc::new(RefCell::new(Box::new(MemFiles::new(set.clone(), now)) as Box<dyn Files>));
    let clock: Rc<dyn Fn() -> u64> = Rc::new(move || now);
    for line in inp.lines.iter().take(16) {
        let text: Vec<String> = line.iter().take(12).map(|t| match t {
            Tok::Word(w) => WORDS[*w as usize % WORDS.len()].to_string(),
            Tok::Path(p) => PATHS[*p as usize % PATHS.len()].replace('\0', ""),
            Tok::Text(s) => s.chars().take(64).collect(),
        }).collect();
        let _ = run_command(&text.join(" "), CapHost::new(files.clone(), set.clone(), clock.clone()));
    }
    let mut t = Terminal::new(CapHost::new(files, set, clock), inp.cols.max(1));
    let _ = t.greeting();
    for chunk in inp.terminal.chunks(7).take(512) { let _ = t.receive(chunk); }
});
