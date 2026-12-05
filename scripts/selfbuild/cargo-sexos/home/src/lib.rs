// SPDX-License-Identifier: GPL-3.0-only
//! `home` for the native SexOS cargo. A SexOS program sees its own folder as `/`, so the
//! home folder is `$HOME` when the launcher sets it and `/home` inside that folder otherwise.
use std::env;
use std::io;
use std::path::{Path, PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    Some(env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/home")))
}

fn named(var: &str, dot: &str, cwd: &Path) -> io::Result<PathBuf> {
    match env::var_os(var).filter(|value| !value.is_empty()) {
        Some(value) => {
            let path = PathBuf::from(value);
            Ok(if path.is_absolute() { path } else { cwd.join(path) })
        }
        None => home_dir().map(|home| home.join(dot)).ok_or_else(|| io::Error::other("no home folder")),
    }
}

pub fn cargo_home() -> io::Result<PathBuf> {
    cargo_home_with_cwd(&env::current_dir()?)
}
pub fn cargo_home_with_cwd(cwd: &Path) -> io::Result<PathBuf> {
    named("CARGO_HOME", ".cargo", cwd)
}
pub fn rustup_home() -> io::Result<PathBuf> {
    rustup_home_with_cwd(&env::current_dir()?)
}
pub fn rustup_home_with_cwd(cwd: &Path) -> io::Result<PathBuf> {
    named("RUSTUP_HOME", ".rustup", cwd)
}
