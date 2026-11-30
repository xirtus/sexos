// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Wink: sign in to a computer with the passkey on your phone, by QR code.
//!
//! This is the client side of FIDO CTAP 2.2 *hybrid* transport ("caBLE v2"), the same
//! flow Apple, Google and Chrome use for "use a passkey from your phone":
//!
//! 1. [`hybrid::QrOffer`] makes the `FIDO:/` QR code: a fresh P-256 public key and a
//!    16-byte one-time secret. A stock phone camera understands it.
//! 2. The phone sends a 20-byte Bluetooth LE advert; [`hybrid::QrOffer::match_advert`]
//!    decrypts it. Only a phone that saw the QR and is within radio range can make one.
//! 3. Both sides meet on the tunnel server named in the advert
//!    ([`hybrid::Advert::connect_url`]) and run Noise `KNpsk0` ([`noise::Initiator`]).
//! 4. The phone sends its getInfo ([`hybrid::PostHandshake`]); the computer sends a CTAP2
//!    `authenticatorGetAssertion` ([`ctap::GetAssertion`]) inside [`noise::Crypter`] frames.
//! 5. [`webauthn::verify_assertion`] checks the signature against the passkey public key
//!    saved when the phone was added ([`ctap::MakeCredential`] + [`webauthn::parse_attestation`]).
//!
//! Nothing here touches a socket, a radio or a clock: the caller brings bytes, randomness
//! and the time. [`qr`] draws any QR code (the lock screen paints its modules).
//!
//! Byte formats follow Chromium's `device/fido/cable` (BSD) and the CTAP 2.2 spec.
#![no_std]
extern crate alloc;

pub mod cbor;
pub mod ctap;
pub mod digits;
#[cfg(feature = "crypto")]
pub mod hybrid;
pub mod kdf;
#[cfg(feature = "crypto")]
pub mod noise;
#[cfg(feature = "software-phone")]
pub mod phone;
pub mod qr;
pub mod qr_art;
pub mod webauthn;

/// Why a step was refused. Deliberately coarse: callers show "try again", logs show the variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Input bytes are not what the protocol allows.
    Malformed,
    /// A MAC, AEAD tag or signature did not check.
    Crypto,
    /// The advert was for another QR code or another computer.
    NotOurs,
    /// The QR offer has expired or was already used.
    Expired,
    /// A value checked out cryptographically but is not acceptable (wrong RP, no user
    /// verification, replayed counter...).
    Rejected,
    /// The phone answered with a CTAP error status.
    Ctap(u8),
    /// The data does not fit (QR too long, counter overflow).
    TooLarge,
}

pub type Result<T> = core::result::Result<T, Error>;
