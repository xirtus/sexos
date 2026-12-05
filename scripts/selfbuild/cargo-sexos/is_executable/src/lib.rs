// SPDX-License-Identifier: GPL-3.0-only
//! `is_executable` for the native SexOS cargo. SexOS files carry no execute bit: any
//! regular file that starts with the ELF magic can be run as a program.
use std::io::Read;
use std::path::Path;

pub fn is_executable<P: AsRef<Path>>(path: P) -> bool {
    path.as_ref().is_executable()
}

pub trait IsExecutable {
    fn is_executable(&self) -> bool;
}

impl IsExecutable for Path {
    fn is_executable(&self) -> bool {
        let mut magic = [0u8; 4];
        self.is_file() && std::fs::File::open(self).and_then(|mut file| file.read_exact(&mut magic)).is_ok() && magic == *b"\x7fELF"
    }
}
