// SPDX-License-Identifier: GPL-3.0-only
//! Sexport, the SexOS game launcher: a Steam-like library on Weft for native PC
//! ports of console games (static recompilations and decompilation ports) and the
//! games that come with SexOS. It finds each port's newest GitHub release, picks the
//! build for this machine, downloads it while hashing, refuses it unless its SHA-256
//! matches what GitHub or the developer published (or says plainly that the release
//! offers none), unpacks it safely and keeps every game's saves backed up.
//!
//! Everything but the files and the network lives here, so the host tests drive it.
//! See docs/handoff/ledger/2026-12-04-sexport.md.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod app;
pub mod catalog;
pub mod cover;
pub mod disk;
pub mod job;
pub mod json;
pub mod library;
pub mod release;
pub mod saves;
pub mod unpack;
pub mod verify;

pub use app::{Do, Page, Sexport};

/// The library with every game that comes with SexOS in it.
pub fn with_system_games(mut lib: library::Library) -> library::Library {
    for p in catalog::NATIVE { if lib.get(p.id).is_none() { lib.games.push(library::Game::system(p)); } }
    lib
}
