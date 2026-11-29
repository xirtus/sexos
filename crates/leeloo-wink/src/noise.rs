// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The hybrid tunnel's encryption: a Noise handshake (`KNpsk0` for a QR code, P-256,
//! AES-256-GCM, SHA-256) and then [`Crypter`] frames.
//!
//! The computer is the initiator. Its static key is the identity key whose compressed
//! public half is in the QR code, so the phone knows it ("K"); the phone is anonymous
//! ("N"); and the PSK comes from the QR secret and the Bluetooth advert, so only the phone
//! that both saw the screen and is in radio range can finish the handshake.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::Aes256Gcm;
use alloc::vec::Vec;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::kdf::hkdf;
use crate::{Error, Result};

/// An uncompressed P-256 point (X9.62).
pub type Point = [u8; 65];
/// The handshake response: the phone's ephemeral point and an empty AEAD payload's tag.
pub const RESPONSE_LEN: usize = 65 + 16;

pub fn public_point(sk: &SecretKey) -> Point {
    sk.public_key().to_encoded_point(false).as_bytes().try_into().expect("65 bytes")
}

pub fn compressed_point(sk: &SecretKey) -> [u8; 33] {
    sk.public_key().to_encoded_point(true).as_bytes().try_into().expect("33 bytes")
}

pub fn parse_point(bytes: &[u8]) -> Result<PublicKey> {
    PublicKey::from_sec1_bytes(bytes).map_err(|_| Error::Malformed)
}

fn ecdh(sk: &SecretKey, peer: &PublicKey) -> [u8; 32] {
    let s = p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), peer.as_affine());
    (*s.raw_secret_bytes()).into()
}

/// The two handshake patterns the hybrid transport uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    /// QR code: the initiator's static key is known to the responder.
    KNpsk0,
    /// Linked phone: the responder's static key is known to the initiator.
    NKpsk0,
}

impl Pattern {
    fn name(self) -> &'static [u8] {
        match self {
            Pattern::KNpsk0 => b"Noise_KNpsk0_P256_AESGCM_SHA256",
            Pattern::NKpsk0 => b"Noise_NKpsk0_P256_AESGCM_SHA256",
        }
    }
}

/// Noise's SymmetricState and CipherState together.
struct Noise { ck: [u8; 32], h: [u8; 32], k: [u8; 32], n: u32 }

impl Drop for Noise {
    fn drop(&mut self) { self.ck.zeroize(); self.k.zeroize() }
}

impl Noise {
    fn new(p: Pattern) -> Noise {
        let mut ck = [0u8; 32];
        ck[..p.name().len()].copy_from_slice(p.name());
        Noise { ck, h: ck, k: [0; 32], n: 0 }
    }
    fn mix_hash(&mut self, data: &[u8]) {
        let mut s = Sha256::new();
        s.update(self.h);
        s.update(data);
        self.h = s.finalize().into();
    }
    fn mix_key(&mut self, ikm: &[u8]) {
        let mut out = [0u8; 64];
        hkdf(&mut out, ikm, &self.ck, &[]);
        self.ck.copy_from_slice(&out[..32]);
        self.k.copy_from_slice(&out[32..]);
        self.n = 0;
        out.zeroize();
    }
    fn mix_key_and_hash(&mut self, ikm: &[u8]) {
        let mut out = [0u8; 96];
        hkdf(&mut out, ikm, &self.ck, &[]);
        self.ck.copy_from_slice(&out[..32]);
        let th: [u8; 32] = out[32..64].try_into().unwrap();
        self.mix_hash(&th);
        self.k.copy_from_slice(&out[64..]);
        self.n = 0;
        out.zeroize();
    }
    fn nonce(&mut self) -> [u8; 12] {
        // Chromium's Noise puts the counter in the FIRST four bytes, big-endian.
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&self.n.to_be_bytes());
        self.n += 1;
        nonce
    }
    fn encrypt_and_hash(&mut self, plaintext: &[u8]) -> Vec<u8> {
        let nonce = self.nonce();
        let c = Aes256Gcm::new_from_slice(&self.k).unwrap()
            .encrypt((&nonce).into(), Payload { msg: plaintext, aad: &self.h })
            .expect("AES-GCM seals any length we send");
        self.mix_hash(&c);
        c
    }
    fn decrypt_and_hash(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let nonce = self.nonce();
        let p = Aes256Gcm::new_from_slice(&self.k).unwrap()
            .decrypt((&nonce).into(), Payload { msg: ciphertext, aad: &self.h })
            .map_err(|_| Error::Crypto)?;
        self.mix_hash(ciphertext);
        Ok(p)
    }
    fn split(&self) -> ([u8; 32], [u8; 32]) {
        let mut out = [0u8; 64];
        hkdf(&mut out, &[], &self.ck, &[]);
        let r = (out[..32].try_into().unwrap(), out[32..].try_into().unwrap());
        out.zeroize();
        r
    }
}

/// What a finished handshake leaves: the traffic keys and the handshake hash (which the
/// phone signs when it offers to link).
pub struct Session { pub crypter: Crypter, pub handshake_hash: [u8; 32] }

/// The computer's half of the QR handshake.
pub struct Initiator { noise: Noise, ephemeral: SecretKey, identity: SecretKey }

impl Initiator {
    /// `identity` is the key whose public half went into the QR code; `ephemeral` is fresh
    /// randomness for this attempt. Returns the first message to send through the tunnel.
    pub fn start(psk: &[u8; 32], identity: SecretKey, ephemeral: SecretKey) -> (Initiator, Vec<u8>) {
        let mut noise = Noise::new(Pattern::KNpsk0);
        noise.mix_hash(&[1]); // prologue: QR handshake
        noise.mix_hash(&public_point(&identity));
        noise.mix_key_and_hash(psk);
        let e = public_point(&ephemeral);
        noise.mix_hash(&e);
        noise.mix_key(&e);
        let tag = noise.encrypt_and_hash(&[]);
        let mut msg = Vec::with_capacity(65 + tag.len());
        msg.extend_from_slice(&e);
        msg.extend_from_slice(&tag);
        (Initiator { noise, ephemeral, identity }, msg)
    }

    /// Takes the phone's response and finishes the handshake.
    pub fn finish(mut self, response: &[u8]) -> Result<Session> {
        if response.len() != RESPONSE_LEN { return Err(Error::Malformed) }
        let peer_bytes = &response[..65];
        let peer = parse_point(peer_bytes)?;
        self.noise.mix_hash(peer_bytes);
        self.noise.mix_key(peer_bytes);
        self.noise.mix_key(&ecdh(&self.ephemeral, &peer));
        self.noise.mix_key(&ecdh(&self.identity, &peer));
        let p = self.noise.decrypt_and_hash(&response[65..])?;
        if !p.is_empty() { return Err(Error::Malformed) }
        let (write, read) = self.noise.split();
        Ok(Session { crypter: Crypter::new(read, write), handshake_hash: self.noise.h })
    }
}

/// The phone's half of the QR handshake (used by the software phone and by tests).
pub fn respond(psk: &[u8; 32], initiator_identity: &Point, ephemeral: SecretKey, msg: &[u8]) -> Result<(Session, Vec<u8>)> {
    if msg.len() < 65 { return Err(Error::Malformed) }
    let (peer_bytes, ciphertext) = msg.split_at(65);
    let mut noise = Noise::new(Pattern::KNpsk0);
    noise.mix_hash(&[1]);
    noise.mix_hash(initiator_identity);
    noise.mix_key_and_hash(psk);
    noise.mix_hash(peer_bytes);
    noise.mix_key(peer_bytes);
    let peer = parse_point(peer_bytes)?;
    let identity = parse_point(initiator_identity)?;
    let p = noise.decrypt_and_hash(ciphertext)?;
    if !p.is_empty() { return Err(Error::Malformed) }
    let e = public_point(&ephemeral);
    noise.mix_hash(&e);
    noise.mix_key(&e);
    noise.mix_key(&ecdh(&ephemeral, &peer));
    noise.mix_key(&ecdh(&ephemeral, &identity));
    let tag = noise.encrypt_and_hash(&[]);
    let mut out = Vec::with_capacity(RESPONSE_LEN);
    out.extend_from_slice(&e);
    out.extend_from_slice(&tag);
    let (read, write) = noise.split();
    Ok((Session { crypter: Crypter::new(read, write), handshake_hash: noise.h }, out))
}

/// Frames after the handshake: AES-256-GCM, a counter nonce per direction, and padding to
/// a multiple of 32 bytes (the last byte counts the zeros before it).
pub struct Crypter { read: [u8; 32], write: [u8; 32], read_n: u32, write_n: u32 }

impl Drop for Crypter {
    fn drop(&mut self) { self.read.zeroize(); self.write.zeroize() }
}

const MAX_SEQUENCE: u32 = (1 << 24) - 1;

fn frame_nonce(n: u32) -> Result<[u8; 12]> {
    if n > MAX_SEQUENCE { return Err(Error::TooLarge) }
    let mut nonce = [0u8; 12];
    nonce[8..].copy_from_slice(&n.to_be_bytes());
    Ok(nonce)
}

impl Crypter {
    pub fn new(read: [u8; 32], write: [u8; 32]) -> Crypter { Crypter { read, write, read_n: 0, write_n: 0 } }

    pub fn encrypt(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        let padded_len = (message.len() + 1).div_ceil(32) * 32;
        let mut padded = Vec::with_capacity(padded_len);
        padded.extend_from_slice(message);
        padded.resize(padded_len, 0);
        padded[padded_len - 1] = (padded_len - message.len() - 1) as u8;
        let nonce = frame_nonce(self.write_n)?;
        self.write_n += 1;
        let c = Aes256Gcm::new_from_slice(&self.write).unwrap()
            .encrypt((&nonce).into(), padded.as_slice())
            .map_err(|_| Error::Crypto);
        padded.zeroize();
        c
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let nonce = frame_nonce(self.read_n)?;
        let mut p = Aes256Gcm::new_from_slice(&self.read).unwrap()
            .decrypt((&nonce).into(), ciphertext)
            .map_err(|_| Error::Crypto)?;
        self.read_n += 1;
        let pad = *p.last().ok_or(Error::Malformed)? as usize;
        if pad + 1 > p.len() { return Err(Error::Malformed) }
        p.truncate(p.len() - pad - 1);
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SecretKey {
        let mut b = [seed; 32];
        b[0] = 0x11;
        SecretKey::from_slice(&b).unwrap()
    }

    #[test]
    fn kn_handshake_agrees_and_wrong_psk_fails() {
        let psk = [7u8; 32];
        let identity_pub = public_point(&key(2));
        let (init, msg) = Initiator::start(&psk, key(2), key(3));
        let (mut phone, response) = respond(&psk, &identity_pub, key(4), &msg).unwrap();
        let mut computer = init.finish(&response).unwrap();
        assert_eq!(computer.handshake_hash, phone.handshake_hash);
        let c = computer.crypter.encrypt(b"\x01hello").unwrap();
        assert_eq!(phone.crypter.decrypt(&c).unwrap(), b"\x01hello");
        let c = phone.crypter.encrypt(b"back").unwrap();
        assert_eq!(computer.crypter.decrypt(&c).unwrap(), b"back");

        let mut wrong = psk;
        wrong[0] ^= 1;
        assert!(respond(&wrong, &identity_pub, key(4), &msg).is_err());
        // A phone that thinks the QR code showed another computer's key fails too.
        assert!(respond(&psk, &public_point(&key(9)), key(4), &msg).is_err());
    }

    #[test]
    fn frames_pad_and_reject_tampering() {
        let mut a = Crypter::new([1; 32], [2; 32]);
        let mut b = Crypter::new([2; 32], [1; 32]);
        let mut msg = Vec::new();
        for i in 0..530usize {
            let mut c = a.encrypt(&msg).unwrap();
            assert_eq!(c.len() % 32, 16);
            assert_eq!(b.decrypt(&c).unwrap(), msg);
            let at = (13 * i) % c.len();
            c[at] ^= 1;
            assert!(b.decrypt(&c).is_err()); // a replay of the good frame fails too
            msg.push(i as u8);
        }
    }
}
