// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Accounts on one device, the Leeloo Multipass way.
//!
//! An [`Account`] is a plain-text record (Files keeps it in `/system/accounts/`, readable
//! only by Files): name, a short handle, role, picture, the password hash (the existing
//! Argon2id text from `sex_config::secret`), phone passkeys (public keys only), the 2-step
//! secret, hashed recovery codes and an optional link to a Leeloo Passport.
//!
//! [`policy`] decides what a sign-in still needs: a password alone, a password and a
//! 6-digit code, or a phone (a passkey is two factors by itself: the phone, and Face ID or
//! a fingerprint on it). Failures slow down; they never lock the person out for good.
#![no_std]
extern crate alloc;

pub mod account;
pub mod policy;
pub mod recovery;
pub mod totp;

pub use account::{Account, Role};
