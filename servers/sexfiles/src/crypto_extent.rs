// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` RFC 8439 ChaCha20-Poly1305 per-extent AEAD encryption
//! and decryption for `sexfiles`.
//!
//! Security properties:
//! - 256-bit encryption key (`KEY_LEN = 32`), 96-bit nonce (`NONCE_LEN = 12`),
//!   128-bit Poly1305 authentication tag (`TAG_LEN = 16`).
//! - Per-extent nonce derived deterministically from `(inode_id, extent_idx, generation)`
//!   through a domain-separated ChaCha20 permutation so all 160 input bits diffuse
//!   into the 96-bit nonce.
//! - Per-extent AAD canonically binds `(inode_id, extent_idx, flags)` (16 bytes LE),
//!   preventing extent-swap, cross-inode replay, and flag-downgrade attacks.
//! - Constant-time Poly1305 tag verification; failed decryption zeroizes output
//!   before returning [`CryptoError::AuthenticationFailed`].
//! - All intermediate keystream blocks, ChaCha20 states, and Poly1305 one-time keys
//!   are zeroized on drop using volatile writes + compiler fences.

extern crate alloc;

use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{compiler_fence, Ordering};

/// 256-bit AEAD key length in bytes.
pub const KEY_LEN: usize = 32;
/// 96-bit RFC 8439 nonce length in bytes.
pub const NONCE_LEN: usize = 12;
/// 128-bit Poly1305 authentication tag length in bytes.
pub const TAG_LEN: usize = 16;
/// Canonical per-extent AAD length in bytes (`inode_id: u64 || extent_idx: u32 || flags: u32`).
pub const EXTENT_AAD_LEN: usize = 16;

/// ChaCha20 constants: `"expand 32-byte k"`.
const CHACHA_CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

/// Domain separation key for deterministic 96-bit extent nonce derivation:
/// `"sexfiles-extent-nonce-derive-v1!"` (32 bytes).
const NONCE_DERIVE_DOMAIN: [u8; 32] = *b"sexfiles-extent-nonce-derive-v1!";

/// Errors returned by extent AEAD operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    /// Poly1305 tag did not match (ciphertext, tag, nonce, key, or AAD tampered).
    AuthenticationFailed,
    /// Ciphertext buffer is shorter than `TAG_LEN` (16 bytes).
    CiphertextTooShort,
    /// Message exceeds RFC 8439 ChaCha20 block counter limit (`(2^32 - 1) * 64` bytes).
    MessageTooLong,
}

/// Per-extent cryptographic binding metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtentContext {
    pub inode_id: u64,
    pub extent_idx: u32,
    pub generation: u64,
    pub flags: u32,
}

impl ExtentContext {
    /// Derives the 96-bit nonce from `(inode_id, extent_idx, generation)`.
    #[inline]
    pub fn nonce(&self) -> [u8; NONCE_LEN] {
        derive_nonce(self.inode_id, self.extent_idx, self.generation)
    }

    /// Derives the 16-byte canonical AAD binding `(inode_id, extent_idx, flags)`.
    #[inline]
    pub fn aad(&self) -> [u8; EXTENT_AAD_LEN] {
        derive_aad(self.inode_id, self.extent_idx, self.flags)
    }
}

/// Volatile zeroization of a byte slice (cannot be optimized away by the compiler).
#[inline]
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned mutable reference to a `u8`.
        unsafe { ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Volatile zeroization of a `u32` slice.
#[inline]
fn zeroize_u32s(buf: &mut [u32]) {
    for w in buf.iter_mut() {
        // SAFETY: `w` is a valid, aligned mutable reference to a `u32`.
        unsafe { ptr::write_volatile(w, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Fixed-size byte buffer that zeroizes itself on drop.
struct ZeroizingBytes<const N: usize>([u8; N]);

impl<const N: usize> ZeroizingBytes<N> {
    #[inline]
    const fn zeroed() -> Self {
        Self([0u8; N])
    }
}

impl<const N: usize> Drop for ZeroizingBytes<N> {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

/// Fixed-size `u32` state buffer that zeroizes itself on drop.
struct ZeroizingWords<const N: usize>([u32; N]);

impl<const N: usize> ZeroizingWords<N> {
    #[inline]
    const fn zeroed() -> Self {
        Self([0u32; N])
    }
}

impl<const N: usize> Drop for ZeroizingWords<N> {
    fn drop(&mut self) {
        zeroize_u32s(&mut self.0);
    }
}

#[inline]
fn read_u32_le(src: &[u8]) -> u32 {
    u32::from_le_bytes([src[0], src[1], src[2], src[3]])
}

#[inline]
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);

    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

/// RFC 8439 Section 2.3 ChaCha20 block function.
fn chacha20_block(key: &[u8; KEY_LEN], counter: u32, nonce: &[u8; NONCE_LEN]) -> ZeroizingBytes<64> {
    let mut initial = ZeroizingWords::<16>::zeroed();
    initial.0[0] = CHACHA_CONSTANTS[0];
    initial.0[1] = CHACHA_CONSTANTS[1];
    initial.0[2] = CHACHA_CONSTANTS[2];
    initial.0[3] = CHACHA_CONSTANTS[3];
    for i in 0..8 {
        initial.0[4 + i] = read_u32_le(&key[i * 4..i * 4 + 4]);
    }
    initial.0[12] = counter;
    initial.0[13] = read_u32_le(&nonce[0..4]);
    initial.0[14] = read_u32_le(&nonce[4..8]);
    initial.0[15] = read_u32_le(&nonce[8..12]);

    let mut working = ZeroizingWords::<16>(initial.0);
    for _ in 0..10 {
        // Column rounds
        quarter_round(&mut working.0, 0, 4, 8, 12);
        quarter_round(&mut working.0, 1, 5, 9, 13);
        quarter_round(&mut working.0, 2, 6, 10, 14);
        quarter_round(&mut working.0, 3, 7, 11, 15);
        // Diagonal rounds
        quarter_round(&mut working.0, 0, 5, 10, 15);
        quarter_round(&mut working.0, 1, 6, 11, 12);
        quarter_round(&mut working.0, 2, 7, 8, 13);
        quarter_round(&mut working.0, 3, 4, 9, 14);
    }

    let mut out = ZeroizingBytes::<64>::zeroed();
    for i in 0..16 {
        let word = working.0[i].wrapping_add(initial.0[i]).to_le_bytes();
        out.0[i * 4..i * 4 + 4].copy_from_slice(&word);
    }
    out
}

/// Applies ChaCha20 XOR keystream in-place starting at `initial_counter`.
fn chacha20_xor_in_place(
    key: &[u8; KEY_LEN],
    initial_counter: u32,
    nonce: &[u8; NONCE_LEN],
    data: &mut [u8],
) -> Result<(), CryptoError> {
    let mut counter = initial_counter;
    let mut offset = 0usize;
    while offset < data.len() {
        let block = chacha20_block(key, counter, nonce);
        let chunk = (data.len() - offset).min(64);
        for i in 0..chunk {
            data[offset + i] ^= block.0[i];
        }
        offset += chunk;
        if offset < data.len() {
            counter = counter.checked_add(1).ok_or(CryptoError::MessageTooLong)?;
        }
    }
    Ok(())
}

/// Constant-time RFC 8439 Section 2.5 Poly1305 authenticator (26-bit limbs).
struct Poly1305 {
    r: [u32; 5],
    s: [u32; 4],
    h: [u32; 5],
    buf: [u8; 16],
    buf_len: usize,
}

impl Poly1305 {
    fn new(otk: &[u8; 32]) -> Self {
        let t0 = read_u32_le(&otk[0..4]);
        let t1 = read_u32_le(&otk[4..8]);
        let t2 = read_u32_le(&otk[8..12]);
        let t3 = read_u32_le(&otk[12..16]);

        // Clamp r per RFC 8439 Section 2.5 in 26-bit limb representation.
        let r = [
            t0 & 0x03ff_ffff,
            ((t0 >> 26) | (t1 << 6)) & 0x03ff_ff03,
            ((t1 >> 20) | (t2 << 12)) & 0x03ff_c0ff,
            ((t2 >> 14) | (t3 << 18)) & 0x03f0_3fff,
            (t3 >> 8) & 0x000f_ffff,
        ];
        let s = [
            read_u32_le(&otk[16..20]),
            read_u32_le(&otk[20..24]),
            read_u32_le(&otk[24..28]),
            read_u32_le(&otk[28..32]),
        ];

        Self {
            r,
            s,
            h: [0; 5],
            buf: [0; 16],
            buf_len: 0,
        }
    }

    fn process_block(&mut self, block: &[u8; 16], hibit: u32) {
        let t0 = read_u32_le(&block[0..4]);
        let t1 = read_u32_le(&block[4..8]);
        let t2 = read_u32_le(&block[8..12]);
        let t3 = read_u32_le(&block[12..16]);

        let h0 = (self.h[0] + (t0 & 0x03ff_ffff)) as u64;
        let h1 = (self.h[1] + (((t0 >> 26) | (t1 << 6)) & 0x03ff_ffff)) as u64;
        let h2 = (self.h[2] + (((t1 >> 20) | (t2 << 12)) & 0x03ff_ffff)) as u64;
        let h3 = (self.h[3] + (((t2 >> 14) | (t3 << 18)) & 0x03ff_ffff)) as u64;
        let h4 = (self.h[4] + ((t3 >> 8) | hibit)) as u64;

        let r0 = self.r[0] as u64;
        let r1 = self.r[1] as u64;
        let r2 = self.r[2] as u64;
        let r3 = self.r[3] as u64;
        let r4 = self.r[4] as u64;

        let s1 = r1 * 5;
        let s2 = r2 * 5;
        let s3 = r3 * 5;
        let s4 = r4 * 5;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut c = d0 >> 26;
        let mut out0 = (d0 as u32) & 0x03ff_ffff;
        d1 += c;
        c = d1 >> 26;
        let mut out1 = (d1 as u32) & 0x03ff_ffff;
        d2 += c;
        c = d2 >> 26;
        let out2 = (d2 as u32) & 0x03ff_ffff;
        d3 += c;
        c = d3 >> 26;
        let out3 = (d3 as u32) & 0x03ff_ffff;
        d4 += c;
        c = d4 >> 26;
        let out4 = (d4 as u32) & 0x03ff_ffff;

        out0 += (c as u32) * 5;
        let c0 = out0 >> 26;
        out0 &= 0x03ff_ffff;
        out1 += c0;

        self.h = [out0, out1, out2, out3, out4];
    }

    fn update(&mut self, mut data: &[u8]) {
        if self.buf_len > 0 {
            let take = (16 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 16 {
                let block = self.buf;
                self.buf_len = 0;
                self.process_block(&block, 1 << 24);
            }
        }

        while data.len() >= 16 {
            let mut block = [0u8; 16];
            block.copy_from_slice(&data[..16]);
            self.process_block(&block, 1 << 24);
            data = &data[16..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn pad16(&mut self, len: usize) {
        let rem = len & 15;
        if rem != 0 {
            let zeros = [0u8; 16];
            self.update(&zeros[..16 - rem]);
        }
    }

    fn finalize(mut self) -> [u8; TAG_LEN] {
        if self.buf_len > 0 {
            let mut block = [0u8; 16];
            block[..self.buf_len].copy_from_slice(&self.buf[..self.buf_len]);
            block[self.buf_len] = 1;
            self.process_block(&block, 0);
            zeroize_bytes(&mut block);
        }

        // Full carry propagation.
        let mut h0 = self.h[0];
        let mut h1 = self.h[1];
        let mut h2 = self.h[2];
        let mut h3 = self.h[3];
        let mut h4 = self.h[4];

        let mut c = h1 >> 26;
        h1 &= 0x03ff_ffff;
        h2 += c;
        c = h2 >> 26;
        h2 &= 0x03ff_ffff;
        h3 += c;
        c = h3 >> 26;
        h3 &= 0x03ff_ffff;
        h4 += c;
        c = h4 >> 26;
        h4 &= 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;

        // Compute h + 5 - 2^130 to conditionally reduce mod (2^130 - 5) in constant time.
        let mut g0 = h0.wrapping_add(5);
        c = g0 >> 26;
        g0 &= 0x03ff_ffff;
        let mut g1 = h1.wrapping_add(c);
        c = g1 >> 26;
        g1 &= 0x03ff_ffff;
        let mut g2 = h2.wrapping_add(c);
        c = g2 >> 26;
        g2 &= 0x03ff_ffff;
        let mut g3 = h3.wrapping_add(c);
        c = g3 >> 26;
        g3 &= 0x03ff_ffff;
        let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);

        // If g4 did not underflow (top bit 0), select g; otherwise select h.
        let mask = (g4 >> 31).wrapping_sub(1);
        g0 &= mask;
        g1 &= mask;
        g2 &= mask;
        g3 &= mask;
        let nmask = !mask;
        h0 = (h0 & nmask) | g0;
        h1 = (h1 & nmask) | g1;
        h2 = (h2 & nmask) | g2;
        h3 = (h3 & nmask) | g3;
        h4 = (h4 & nmask) | (g4 & mask);

        // Pack 5×26-bit limbs into 4×32-bit words (mod 2^128).
        let w0 = h0 | (h1 << 26);
        let w1 = (h1 >> 6) | (h2 << 20);
        let w2 = (h2 >> 12) | (h3 << 14);
        let w3 = (h3 >> 18) | (h4 << 8);

        // Add s mod 2^128.
        let mut f = (w0 as u64) + (self.s[0] as u64);
        let out0 = f as u32;
        f = (w1 as u64) + (self.s[1] as u64) + (f >> 32);
        let out1 = f as u32;
        f = (w2 as u64) + (self.s[2] as u64) + (f >> 32);
        let out2 = f as u32;
        f = (w3 as u64) + (self.s[3] as u64) + (f >> 32);
        let out3 = f as u32;

        let mut tag = [0u8; TAG_LEN];
        tag[0..4].copy_from_slice(&out0.to_le_bytes());
        tag[4..8].copy_from_slice(&out1.to_le_bytes());
        tag[8..12].copy_from_slice(&out2.to_le_bytes());
        tag[12..16].copy_from_slice(&out3.to_le_bytes());
        tag
    }
}

impl Drop for Poly1305 {
    fn drop(&mut self) {
        zeroize_u32s(&mut self.r);
        zeroize_u32s(&mut self.s);
        zeroize_u32s(&mut self.h);
        zeroize_bytes(&mut self.buf);
    }
}

/// Constant-time 16-byte Poly1305 tag comparison.
#[inline(never)]
pub fn ct_eq_tag(a: &[u8; TAG_LEN], b: &[u8; TAG_LEN]) -> bool {
    let mut diff = 0u8;
    for i in 0..TAG_LEN {
        diff |= a[i] ^ b[i];
    }
    core::hint::black_box(diff) == 0
}

/// Computes the RFC 8439 Section 2.8 Poly1305 tag over `(aad, ciphertext)`.
fn compute_aead_tag(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext: &[u8],
) -> [u8; TAG_LEN] {
    let block0 = chacha20_block(key, 0, nonce);
    let mut otk = ZeroizingBytes::<32>::zeroed();
    otk.0.copy_from_slice(&block0.0[..32]);

    let mut mac = Poly1305::new(&otk.0);
    mac.update(aad);
    mac.pad16(aad.len());
    mac.update(ciphertext);
    mac.pad16(ciphertext.len());
    mac.update(&(aad.len() as u64).to_le_bytes());
    mac.update(&(ciphertext.len() as u64).to_le_bytes());
    mac.finalize()
}

/// RFC 8439 ChaCha20-Poly1305 in-place authenticated encryption.
/// Encrypts `buffer` in place and returns the 16-byte authentication tag.
pub fn aead_seal_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    buffer: &mut [u8],
) -> Result<[u8; TAG_LEN], CryptoError> {
    chacha20_xor_in_place(key, 1, nonce, buffer)?;
    Ok(compute_aead_tag(key, nonce, aad, buffer))
}

/// RFC 8439 ChaCha20-Poly1305 in-place authenticated decryption.
/// Verifies `tag` in constant time before decrypting `buffer`.
/// On verification failure, `buffer` is zeroized to prevent leaking unauthenticated data.
pub fn aead_open_in_place(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    buffer: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> Result<(), CryptoError> {
    let expected = compute_aead_tag(key, nonce, aad, buffer);
    if !ct_eq_tag(&expected, tag) {
        zeroize_bytes(buffer);
        return Err(CryptoError::AuthenticationFailed);
    }
    chacha20_xor_in_place(key, 1, nonce, buffer)
}

/// RFC 8439 ChaCha20-Poly1305 encrypting `plaintext` into `ciphertext || tag`.
pub fn aead_encrypt(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut out = Vec::with_capacity(plaintext.len() + TAG_LEN);
    out.extend_from_slice(plaintext);
    let tag = aead_seal_in_place(key, nonce, aad, &mut out)?;
    out.extend_from_slice(&tag);
    Ok(out)
}

/// RFC 8439 ChaCha20-Poly1305 decrypting `ciphertext || tag` into plaintext.
pub fn aead_decrypt(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ciphertext_and_tag.len() < TAG_LEN {
        return Err(CryptoError::CiphertextTooShort);
    }
    let split = ciphertext_and_tag.len() - TAG_LEN;
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&ciphertext_and_tag[split..]);
    let mut out = Vec::with_capacity(split);
    out.extend_from_slice(&ciphertext_and_tag[..split]);
    aead_open_in_place(key, nonce, aad, &mut out, &tag)?;
    Ok(out)
}

/// Derives a deterministic 96-bit nonce from `(inode_id, extent_idx, generation)`
/// using a domain-separated 20-round ChaCha20 block.
pub fn derive_nonce(inode_id: u64, extent_idx: u32, generation: u64) -> [u8; NONCE_LEN] {
    let mut input_nonce = [0u8; NONCE_LEN];
    input_nonce[0..8].copy_from_slice(&inode_id.to_le_bytes());
    input_nonce[8..12].copy_from_slice(&extent_idx.to_le_bytes());

    // Fold generation (64-bit) into the domain key and counter so all 160 bits
    // participate in the ChaCha20 permutation.
    let mut domain_key = ZeroizingBytes::<KEY_LEN>(NONCE_DERIVE_DOMAIN);
    let gen_bytes = generation.to_le_bytes();
    for i in 0..8 {
        domain_key.0[i] ^= gen_bytes[i];
    }
    let counter = (generation as u32) ^ ((generation >> 32) as u32);
    let block = chacha20_block(&domain_key.0, counter, &input_nonce);

    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&block.0[..NONCE_LEN]);
    nonce
}

/// Constructs canonical 16-byte AAD binding `(inode_id, extent_idx, flags)`.
#[inline]
pub fn derive_aad(inode_id: u64, extent_idx: u32, flags: u32) -> [u8; EXTENT_AAD_LEN] {
    let mut aad = [0u8; EXTENT_AAD_LEN];
    aad[0..8].copy_from_slice(&inode_id.to_le_bytes());
    aad[8..12].copy_from_slice(&extent_idx.to_le_bytes());
    aad[12..16].copy_from_slice(&flags.to_le_bytes());
    aad
}

/// Encrypts an extent buffer in place using per-extent nonce and AAD binding.
pub fn seal_extent_in_place(
    key: &[u8; KEY_LEN],
    ctx: &ExtentContext,
    buffer: &mut [u8],
) -> Result<[u8; TAG_LEN], CryptoError> {
    let nonce = ctx.nonce();
    let aad = ctx.aad();
    aead_seal_in_place(key, &nonce, &aad, buffer)
}

/// Decrypts an extent buffer in place, verifying per-extent AAD and tag.
pub fn open_extent_in_place(
    key: &[u8; KEY_LEN],
    ctx: &ExtentContext,
    buffer: &mut [u8],
    tag: &[u8; TAG_LEN],
) -> Result<(), CryptoError> {
    let nonce = ctx.nonce();
    let aad = ctx.aad();
    aead_open_in_place(key, &nonce, &aad, buffer, tag)
}

/// Encrypts an extent into `ciphertext || tag`.
pub fn encrypt_extent(
    key: &[u8; KEY_LEN],
    ctx: &ExtentContext,
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let nonce = ctx.nonce();
    let aad = ctx.aad();
    aead_encrypt(key, &nonce, &aad, plaintext)
}

/// Decrypts `ciphertext || tag` for an extent, enforcing nonce & AAD binding.
pub fn decrypt_extent(
    key: &[u8; KEY_LEN],
    ctx: &ExtentContext,
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let nonce = ctx.nonce();
    let aad = ctx.aad();
    aead_decrypt(key, &nonce, &aad, ciphertext_and_tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 8439 Section 2.8.2 — AEAD_CHACHA20_POLY1305 official test vector.
    #[test]
    fn rfc8439_section_2_8_2_test_vector() {
        let key: [u8; 32] = [
            0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
            0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f,
            0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
            0x98, 0x99, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e, 0x9f,
        ];
        let nonce: [u8; 12] = [
            0x07, 0x00, 0x00, 0x00,
            0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
        ];
        let aad: [u8; 12] = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3,
            0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let expected_ciphertext: [u8; 114] = [
            0xd3, 0x1a, 0x8d, 0x34, 0x64, 0x8e, 0x60, 0xdb,
            0x7b, 0x86, 0xaf, 0xbc, 0x53, 0xef, 0x7e, 0xc2,
            0xa4, 0xad, 0xed, 0x51, 0x29, 0x6e, 0x08, 0xfe,
            0xa9, 0xe2, 0xb5, 0xa7, 0x36, 0xee, 0x62, 0xd6,
            0x3d, 0xbe, 0xa4, 0x5e, 0x8c, 0xa9, 0x67, 0x12,
            0x82, 0xfa, 0xfb, 0x69, 0xda, 0x92, 0x72, 0x8b,
            0x1a, 0x71, 0xde, 0x0a, 0x9e, 0x06, 0x0b, 0x29,
            0x05, 0xd6, 0xa5, 0xb6, 0x7e, 0xcd, 0x3b, 0x36,
            0x92, 0xdd, 0xbd, 0x7f, 0x2d, 0x77, 0x8b, 0x8c,
            0x98, 0x03, 0xae, 0xe3, 0x28, 0x09, 0x1b, 0x58,
            0xfa, 0xb3, 0x24, 0xe4, 0xfa, 0xd6, 0x75, 0x94,
            0x55, 0x85, 0x80, 0x8b, 0x48, 0x31, 0xd7, 0xbc,
            0x3f, 0xf4, 0xde, 0xf0, 0x8e, 0x4b, 0x7a, 0x9d,
            0xe5, 0x76, 0xd2, 0x65, 0x86, 0xce, 0xc6, 0x4b,
            0x61, 0x16,
        ];
        let expected_tag: [u8; 16] = [
            0x1a, 0xe1, 0x0b, 0x59, 0x4f, 0x09, 0xe2, 0x6a,
            0x7e, 0x90, 0x2e, 0xcb, 0xd0, 0x60, 0x06, 0x91,
        ];

        let mut buf = plaintext.to_vec();
        let tag = aead_seal_in_place(&key, &nonce, &aad, &mut buf).expect("seal");
        assert_eq!(buf.as_slice(), expected_ciphertext.as_slice());
        assert_eq!(tag, expected_tag);

        aead_open_in_place(&key, &nonce, &aad, &mut buf, &tag).expect("open");
        assert_eq!(buf.as_slice(), plaintext.as_slice());
    }

    #[test]
    fn extent_encrypt_decrypt_round_trip() {
        let key = [0x3Cu8; KEY_LEN];
        let ctx = ExtentContext {
            inode_id: 42,
            extent_idx: 7,
            generation: 1001,
            flags: 0x01,
        };
        let mut plaintext = Vec::with_capacity(4096);
        for i in 0..4096usize {
            plaintext.push((i.wrapping_mul(29) ^ 0xA5) as u8);
        }

        let sealed = encrypt_extent(&key, &ctx, &plaintext).expect("encrypt");
        assert_eq!(sealed.len(), plaintext.len() + TAG_LEN);
        assert_ne!(&sealed[..plaintext.len()], plaintext.as_slice());

        let opened = decrypt_extent(&key, &ctx, &sealed).expect("decrypt");
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn bit_flip_tamper_rejected_and_buffer_zeroized() {
        let key = [0x77u8; KEY_LEN];
        let ctx = ExtentContext {
            inode_id: 99,
            extent_idx: 0,
            generation: 5,
            flags: 0x03,
        };
        let plaintext = b"SexFiles authenticated extent payload 4096-byte test";

        // Flip every byte position across ciphertext and tag.
        let sealed = encrypt_extent(&key, &ctx, plaintext).expect("encrypt");
        for pos in 0..sealed.len() {
            let mut tampered = sealed.clone();
            tampered[pos] ^= 0x01;
            assert_eq!(
                decrypt_extent(&key, &ctx, &tampered),
                Err(CryptoError::AuthenticationFailed),
                "tampering byte {pos} must fail authentication"
            );
        }

        // Verify in-place open zeroizes the buffer on auth failure.
        let mut in_place = plaintext.to_vec();
        let mut tag = seal_extent_in_place(&key, &ctx, &mut in_place).expect("seal");
        tag[15] ^= 0x80;
        assert_eq!(
            open_extent_in_place(&key, &ctx, &mut in_place, &tag),
            Err(CryptoError::AuthenticationFailed)
        );
        assert!(
            in_place.iter().all(|&b| b == 0),
            "failed in-place open must zeroize buffer"
        );
    }

    #[test]
    fn aad_and_context_mismatch_rejected() {
        let key = [0xABu8; KEY_LEN];
        let ctx = ExtentContext {
            inode_id: 100,
            extent_idx: 3,
            generation: 9,
            flags: 0x01,
        };
        let sealed = encrypt_extent(&key, &ctx, b"secret extent data").expect("encrypt");

        // Flags mismatch (changes AAD only, same nonce).
        let wrong_flags = ExtentContext { flags: 0x02, ..ctx };
        assert_eq!(
            decrypt_extent(&key, &wrong_flags, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );

        // Extent index mismatch (changes nonce + AAD).
        let wrong_ext = ExtentContext { extent_idx: 4, ..ctx };
        assert_eq!(
            decrypt_extent(&key, &wrong_ext, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );

        // Inode ID mismatch (changes nonce + AAD).
        let wrong_ino = ExtentContext { inode_id: 101, ..ctx };
        assert_eq!(
            decrypt_extent(&key, &wrong_ino, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );

        // Generation mismatch (changes nonce only).
        let wrong_gen = ExtentContext { generation: 10, ..ctx };
        assert_eq!(
            decrypt_extent(&key, &wrong_gen, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );

        // Key mismatch.
        let mut wrong_key = key;
        wrong_key[0] ^= 1;
        assert_eq!(
            decrypt_extent(&wrong_key, &ctx, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );
    }

    #[test]
    fn nonce_derivation_is_sensitive_to_all_inputs() {
        let base = derive_nonce(1, 2, 3);
        assert_ne!(base, derive_nonce(2, 2, 3));
        assert_ne!(base, derive_nonce(1, 3, 3));
        assert_ne!(base, derive_nonce(1, 2, 4));
        assert_ne!(base, derive_nonce(1, 2, 3 | (1u64 << 63)));
        assert_eq!(base, derive_nonce(1, 2, 3));
    }

    #[test]
    fn empty_extent_and_short_ciphertext_handled() {
        let key = [0x11u8; KEY_LEN];
        let ctx = ExtentContext {
            inode_id: 1,
            extent_idx: 0,
            generation: 1,
            flags: 0,
        };
        let sealed = encrypt_extent(&key, &ctx, b"").expect("encrypt empty");
        assert_eq!(sealed.len(), TAG_LEN);
        let opened = decrypt_extent(&key, &ctx, &sealed).expect("decrypt empty");
        assert!(opened.is_empty());

        assert_eq!(
            decrypt_extent(&key, &ctx, &[0u8; TAG_LEN - 1]),
            Err(CryptoError::CiphertextTooShort)
        );
    }
}
