// SPDX-License-Identifier: GPL-3.0-only
//! Valentine, the SexOS mail app (a love letter): IMAP and SMTP accounts kept on the
//! computer so mail opens, reads and searches offline; conversations; an Outbox that
//! sends once the network is back; rich-text writing with attachments through Loom;
//! passwords only in the Leeloo keychain, filled in by the network service on the
//! mail server's checked TLS connection, never seen by Valentine.
//!
//! The protocols and the store are `sex_mail`; the window is [`app`]. Everything but
//! the files and the network lives here, so the host tests drive it.
//! See docs/handoff/ledger/2026-12-05-valentine.md.
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod app;

pub use app::{Do, Ref, Valentine, View};
