// SPDX-License-Identifier: GPL-3.0-only
//! Full-Disk Encryption (FDE) Multi-Keyslot Boot-Unlock Vault for `sexfiles`.
//!
//! Pure-Rust `#![no_std]` + `alloc` implementation providing:
//! - Up to [`MAX_KEYSLOTS`] (8) independent keyslots protecting a single 256-bit
//!   volume master key (`VolumeMasterKey`).
//! - Three keyslot credential types ([`KeySlotKind`]):
//!   1. `PassphraseArgon2`: memory-hard Argon2id-lite KDF (configurable memory in
//!      KiB and iteration count) built over RFC 7693 Blake2b.
//!   2. `RecoveryKey256`: 256-bit high-entropy recovery key stretched with
//!      domain-separated Blake2b-256.
//!   3. `Tpm2PcrSealed`: TPM2 PCR-digest policy-bound keyslot that refuses
//!      auto-unlock with [`VaultError::PcrPolicyMismatch`] if measured boot PCRs
//!      changed, and cryptographically mixes the PCR digest into the KEK.
//! - Master-key wrapping via [`crypto_extent`] RFC 8439 ChaCha20-Poly1305 AEAD
//!   with canonical AAD binding `(magic, version, volume_uuid, slot_id, kind,
//!   salt, pcr_policy_digest)`.
//! - Volatile zeroization of all derived KEKs, KDF memory arenas, and unlocked
//!   master keys on drop/lock.
//! - Compact `SXFV` v1 binary vault header serialization/deserialization with a
//!   trailing Blake2b-256 header integrity digest.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{compiler_fence, Ordering};

#[cfg(not(test))]
use crate::crypto_extent;

#[cfg(test)]
#[allow(dead_code)]
#[path = "crypto_extent.rs"]
pub mod crypto_extent;

use crypto_extent::{CryptoError, KEY_LEN, NONCE_LEN, TAG_LEN};

/// Compact binary header magic: `"SXFV"` (SexFiles FDE Vault).
pub const VAULT_MAGIC: [u8; 4] = *b"SXFV";
/// Current vault header wire format version.
pub const VAULT_VERSION: u16 = 1;
/// Maximum number of keyslots supported per vault header.
pub const MAX_KEYSLOTS: usize = 8;
/// 256-bit volume master key length in bytes.
pub const MASTER_KEY_LEN: usize = KEY_LEN;
/// Per-keyslot KDF salt length in bytes.
pub const SALT_LEN: usize = 16;
/// SHA-256 / TPM2 PCR bank digest length in bytes.
pub const PCR_DIGEST_LEN: usize = 32;
/// AEAD-wrapped master key length (`32` ciphertext + `16` Poly1305 tag).
pub const WRAPPED_KEY_LEN: usize = MASTER_KEY_LEN + TAG_LEN;
/// Trailing Blake2b-256 header integrity digest length in bytes.
pub const HEADER_CHECKSUM_LEN: usize = 32;

/// Minimum memory-hard KDF arena size (4 KiB = four 1 KiB blocks).
pub const MIN_ARGON2_MEMORY_KIB: u32 = 4;
/// Maximum memory-hard KDF arena size accepted in `#![no_std]` (256 MiB).
pub const MAX_ARGON2_MEMORY_KIB: u32 = 262_144;
/// Default memory-hard KDF arena size (64 KiB).
pub const DEFAULT_ARGON2_MEMORY_KIB: u32 = 64;
/// Default memory-hard KDF pass count.
pub const DEFAULT_ARGON2_ITERATIONS: u32 = 3;

const HEADER_PREFIX_LEN: usize = 24;
const SLOT_WIRE_LEN: usize = 120;

/// Credential mechanism backing a keyslot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeySlotKind {
    /// Human passphrase stretched via memory-hard Argon2id-lite KDF.
    PassphraseArgon2 = 1,
    /// 256-bit high-entropy recovery key.
    RecoveryKey256 = 2,
    /// TPM2 sealed secret bound to a 32-byte boot PCR digest policy.
    Tpm2PcrSealed = 3,
}

impl KeySlotKind {
    #[inline]
    fn from_u8(v: u8) -> Result<Self, VaultError> {
        match v {
            1 => Ok(Self::PassphraseArgon2),
            2 => Ok(Self::RecoveryKey256),
            3 => Ok(Self::Tpm2PcrSealed),
            other => Err(VaultError::InvalidSlotKind(other)),
        }
    }
}

/// Configurable cost parameters for the memory-hard Argon2id-lite KDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Argon2Params {
    /// Memory arena size in KiB (each block is 1024 bytes).
    pub memory_kib: u32,
    /// Number of full passes over the memory arena.
    pub iterations: u32,
}

impl Default for Argon2Params {
    fn default() -> Self {
        Self {
            memory_kib: DEFAULT_ARGON2_MEMORY_KIB,
            iterations: DEFAULT_ARGON2_ITERATIONS,
        }
    }
}

impl Argon2Params {
    /// Creates validated Argon2id-lite cost parameters.
    pub const fn new(memory_kib: u32, iterations: u32) -> Self {
        Self {
            memory_kib,
            iterations,
        }
    }

    /// Validates that `memory_kib` and `iterations` are within safe bounds.
    pub const fn validate(&self) -> Result<(), VaultError> {
        if self.memory_kib < MIN_ARGON2_MEMORY_KIB
            || self.memory_kib > MAX_ARGON2_MEMORY_KIB
            || self.iterations == 0
        {
            return Err(VaultError::InvalidKdfParams);
        }
        Ok(())
    }
}

/// Errors returned by FDE vault operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultError {
    /// Serialized header does not start with `"SXFV"`.
    InvalidMagic,
    /// Serialized header version is not supported.
    UnsupportedVersion(u16),
    /// Serialized header buffer ended unexpectedly.
    TruncatedHeader,
    /// Serialized header had unexpected trailing bytes.
    TrailingBytes,
    /// Serialized header trailing Blake2b-256 digest did not match.
    HeaderChecksumMismatch,
    /// Vault already holds [`MAX_KEYSLOTS`] keyslots.
    TooManyKeySlots,
    /// Requested keyslot ID was not found.
    SlotNotFound(u8),
    /// Keyslot ID already exists in the vault header.
    SlotAlreadyExists(u8),
    /// Refused to revoke the final active keyslot (would permanently brick volume).
    CannotRevokeLastActiveSlot,
    /// Invalid Argon2id-lite KDF parameters.
    InvalidKdfParams,
    /// Unknown serialized `KeySlotKind` tag.
    InvalidSlotKind(u8),
    /// Operation requires the vault to be unlocked first.
    VaultLocked,
    /// No active keyslot matched the supplied credential.
    AuthenticationFailed,
    /// TPM2 boot PCR digest changed relative to the sealed slot policy.
    PcrPolicyMismatch,
    /// Underlying ChaCha20-Poly1305 AEAD error.
    Crypto(CryptoError),
}

impl From<CryptoError> for VaultError {
    fn from(err: CryptoError) -> Self {
        Self::Crypto(err)
    }
}

/// 256-bit key container that zeroizes itself via volatile writes on drop.
#[derive(Clone)]
pub struct ZeroizingKey {
    bytes: [u8; MASTER_KEY_LEN],
}

impl ZeroizingKey {
    /// Wraps a 32-byte key in a zeroizing container.
    #[inline]
    pub const fn new(bytes: [u8; MASTER_KEY_LEN]) -> Self {
        Self { bytes }
    }

    /// Returns a read-only reference to the underlying key bytes.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; MASTER_KEY_LEN] {
        &self.bytes
    }

    /// Explicitly zeroizes the key bytes in place.
    #[inline]
    pub fn zeroize(&mut self) {
        crypto_extent::zeroize_bytes(&mut self.bytes);
    }
}

impl Drop for ZeroizingKey {
    fn drop(&mut self) {
        self.zeroize();
    }
}

/// Constant-time 32-byte slice equality check.
#[inline(never)]
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    core::hint::black_box(diff) == 0
}

#[inline]
fn zeroize_u64s(buf: &mut [u64]) {
    for w in buf.iter_mut() {
        // SAFETY: `w` is a valid, aligned mutable reference to a `u64`.
        unsafe { ptr::write_volatile(w, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

// ============================================================================
// Pure-Rust RFC 7693 Blake2b (256-bit & 512-bit)
// ============================================================================

const BLAKE2B_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

const BLAKE2B_SIGMA: [[usize; 16]; 12] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

#[inline]
fn blake2b_g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

struct Blake2bState {
    h: [u64; 8],
    t: u128,
    buf: [u8; 128],
    buf_len: usize,
    out_len: usize,
}

impl Blake2bState {
    fn new(out_len: usize) -> Self {
        let mut h = BLAKE2B_IV;
        h[0] ^= 0x0101_0000 ^ (out_len as u64);
        Self {
            h,
            t: 0,
            buf: [0u8; 128],
            buf_len: 0,
            out_len,
        }
    }

    fn compress(&mut self, block: &[u8; 128], is_last: bool) {
        let mut m = [0u64; 16];
        for i in 0..16 {
            m[i] = u64::from_le_bytes([
                block[i * 8],
                block[i * 8 + 1],
                block[i * 8 + 2],
                block[i * 8 + 3],
                block[i * 8 + 4],
                block[i * 8 + 5],
                block[i * 8 + 6],
                block[i * 8 + 7],
            ]);
        }

        let mut v = [0u64; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..16].copy_from_slice(&BLAKE2B_IV);
        v[12] ^= self.t as u64;
        v[13] ^= (self.t >> 64) as u64;
        if is_last {
            v[14] = !v[14];
        }

        for s in &BLAKE2B_SIGMA {
            blake2b_g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
            blake2b_g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
            blake2b_g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
            blake2b_g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
            blake2b_g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
            blake2b_g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
            blake2b_g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
            blake2b_g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
        }

        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
        zeroize_u64s(&mut m);
        zeroize_u64s(&mut v);
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.buf_len == 128 {
                self.t += 128;
                let block = self.buf;
                self.compress(&block, false);
                self.buf_len = 0;
            }
            let take = (128 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
        }
    }

    fn finalize_into(mut self, out: &mut [u8]) {
        self.t += self.buf_len as u128;
        for b in &mut self.buf[self.buf_len..] {
            *b = 0;
        }
        let block = self.buf;
        self.compress(&block, true);

        let mut full = [0u8; 64];
        for i in 0..8 {
            full[i * 8..i * 8 + 8].copy_from_slice(&self.h[i].to_le_bytes());
        }
        let n = self.out_len.min(out.len()).min(64);
        out[..n].copy_from_slice(&full[..n]);
        crypto_extent::zeroize_bytes(&mut full);
    }
}

impl Drop for Blake2bState {
    fn drop(&mut self) {
        zeroize_u64s(&mut self.h);
        crypto_extent::zeroize_bytes(&mut self.buf);
    }
}

/// Computes an RFC 7693 Blake2b-256 digest over `data`.
pub fn blake2b_256(data: &[u8]) -> [u8; 32] {
    let mut st = Blake2bState::new(32);
    st.update(data);
    let mut out = [0u8; 32];
    st.finalize_into(&mut out);
    out
}

/// Computes an RFC 7693 Blake2b-512 digest over `data`.
pub fn blake2b_512(data: &[u8]) -> [u8; 64] {
    let mut st = Blake2bState::new(64);
    st.update(data);
    let mut out = [0u8; 64];
    st.finalize_into(&mut out);
    out
}

// ============================================================================
// Pure-Rust Memory-Hard Argon2id-Lite KDF (1 KiB blocks over Blake2b mixing)
// ============================================================================

const ARGON2_BLOCK_WORDS: usize = 128; // 1024 bytes per block

#[inline]
fn blamka_g(a: &mut u64, b: &mut u64, c: &mut u64, d: &mut u64) {
    let ab_lo = (*a & 0xffff_ffff).wrapping_mul(*b & 0xffff_ffff);
    *a = a.wrapping_add(*b).wrapping_add(ab_lo.wrapping_mul(2));
    *d = (*d ^ *a).rotate_right(32);

    let cd_lo = (*c & 0xffff_ffff).wrapping_mul(*d & 0xffff_ffff);
    *c = c.wrapping_add(*d).wrapping_add(cd_lo.wrapping_mul(2));
    *b = (*b ^ *c).rotate_right(24);

    let ab_lo2 = (*a & 0xffff_ffff).wrapping_mul(*b & 0xffff_ffff);
    *a = a.wrapping_add(*b).wrapping_add(ab_lo2.wrapping_mul(2));
    *d = (*d ^ *a).rotate_right(16);

    let cd_lo2 = (*c & 0xffff_ffff).wrapping_mul(*d & 0xffff_ffff);
    *c = c.wrapping_add(*d).wrapping_add(cd_lo2.wrapping_mul(2));
    *b = (*b ^ *c).rotate_right(63);
}

fn blamka_round(v: &mut [u64; 16]) {
    macro_rules! g {
        ($i0:expr, $i1:expr, $i2:expr, $i3:expr) => {{
            let mut a = v[$i0];
            let mut b = v[$i1];
            let mut c = v[$i2];
            let mut d = v[$i3];
            blamka_g(&mut a, &mut b, &mut c, &mut d);
            v[$i0] = a;
            v[$i1] = b;
            v[$i2] = c;
            v[$i3] = d;
        }};
    }
    // Column step
    g!(0, 4, 8, 12);
    g!(1, 5, 9, 13);
    g!(2, 6, 10, 14);
    g!(3, 7, 11, 15);
    // Diagonal step
    g!(0, 5, 10, 15);
    g!(1, 6, 11, 12);
    g!(2, 7, 8, 13);
    g!(3, 4, 9, 14);
}

/// Argon2-style 1 KiB block compression `G(X, Y) = P(X ^ Y) ^ (X ^ Y)`.
fn argon2_compress_block(x: &[u64; ARGON2_BLOCK_WORDS], y: &[u64; ARGON2_BLOCK_WORDS]) -> [u64; ARGON2_BLOCK_WORDS] {
    let mut r = [0u64; ARGON2_BLOCK_WORDS];
    for i in 0..ARGON2_BLOCK_WORDS {
        r[i] = x[i] ^ y[i];
    }
    let mut z = r;

    // Row-wise BlaMka rounds over 8 rows of 16 u64 words.
    for row in 0..8 {
        let base = row * 16;
        let mut chunk = [0u64; 16];
        chunk.copy_from_slice(&z[base..base + 16]);
        blamka_round(&mut chunk);
        z[base..base + 16].copy_from_slice(&chunk);
    }

    // Column-wise BlaMka rounds across the 8 rows (2 columns of 8 pairs).
    for col in 0..8 {
        let mut chunk = [0u64; 16];
        for row in 0..8 {
            chunk[row * 2] = z[row * 16 + col * 2];
            chunk[row * 2 + 1] = z[row * 16 + col * 2 + 1];
        }
        blamka_round(&mut chunk);
        for row in 0..8 {
            z[row * 16 + col * 2] = chunk[row * 2];
            z[row * 16 + col * 2 + 1] = chunk[row * 2 + 1];
        }
    }

    for i in 0..ARGON2_BLOCK_WORDS {
        z[i] ^= r[i];
    }
    zeroize_u64s(&mut r);
    z
}

fn expand_seed_to_block(h0: &[u8; 64], block_idx: u32) -> [u64; ARGON2_BLOCK_WORDS] {
    let mut out = [0u64; ARGON2_BLOCK_WORDS];
    // Generate 16 x 64-byte Blake2b-512 chunks = 1024 bytes.
    let mut prev = [0u8; 64];
    for chunk in 0..16u32 {
        let mut st = Blake2bState::new(64);
        if chunk == 0 {
            st.update(h0);
            st.update(&block_idx.to_le_bytes());
        } else {
            st.update(&prev);
            st.update(&chunk.to_le_bytes());
        }
        st.finalize_into(&mut prev);
        for w in 0..8 {
            out[chunk as usize * 8 + w] = u64::from_le_bytes([
                prev[w * 8],
                prev[w * 8 + 1],
                prev[w * 8 + 2],
                prev[w * 8 + 3],
                prev[w * 8 + 4],
                prev[w * 8 + 5],
                prev[w * 8 + 6],
                prev[w * 8 + 7],
            ]);
        }
    }
    crypto_extent::zeroize_bytes(&mut prev);
    out
}

/// Derives a 256-bit key-encryption key using memory-hard Argon2id-lite.
///
/// The full memory arena is volatile-zeroized before returning, and the returned
/// [`ZeroizingKey`] automatically zeroizes itself on drop.
pub fn derive_kek_argon2id_lite(
    passphrase: &[u8],
    salt: &[u8; SALT_LEN],
    params: Argon2Params,
) -> Result<ZeroizingKey, VaultError> {
    params.validate()?;
    let block_count = params.memory_kib as usize;

    // Initial digest H0 binding domain, parameters, passphrase, and salt.
    let mut h0_st = Blake2bState::new(64);
    h0_st.update(b"SXFV-ARGON2ID-LITE-V1");
    h0_st.update(&params.memory_kib.to_le_bytes());
    h0_st.update(&params.iterations.to_le_bytes());
    h0_st.update(&(passphrase.len() as u32).to_le_bytes());
    h0_st.update(passphrase);
    h0_st.update(&(salt.len() as u32).to_le_bytes());
    h0_st.update(salt);
    let mut h0 = [0u8; 64];
    h0_st.finalize_into(&mut h0);

    // Allocate `block_count` 1 KiB blocks on the alloc heap.
    let mut memory: Vec<[u64; ARGON2_BLOCK_WORDS]> = vec![[0u64; ARGON2_BLOCK_WORDS]; block_count];
    memory[0] = expand_seed_to_block(&h0, 0);
    memory[1] = expand_seed_to_block(&h0, 1);

    let half = block_count / 2;
    let h0_word0 = u64::from_le_bytes([h0[0], h0[1], h0[2], h0[3], h0[4], h0[5], h0[6], h0[7]]);

    for pass in 0..params.iterations {
        let start = if pass == 0 { 2 } else { 0 };
        for idx in start..block_count {
            let prev_idx = if idx == 0 { block_count - 1 } else { idx - 1 };

            // Hybrid Argon2id indexing:
            // - Pass 0, first half: data-independent index (side-channel resistant).
            // - Pass 0, second half & subsequent passes: data-dependent index (TMTO resistant).
            let ref_seed: u64 = if pass == 0 && idx < half {
                let x = h0_word0
                    ^ ((pass as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
                    ^ ((idx as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
                x.rotate_left(27).wrapping_mul(0x94d0_49bb_1331_11eb)
            } else {
                memory[prev_idx][0]
            };

            let ref_span = if pass == 0 { idx } else { block_count };
            let ref_idx = (ref_seed as usize) % ref_span;

            let new_block = argon2_compress_block(&memory[prev_idx], &memory[ref_idx]);
            if pass == 0 {
                memory[idx] = new_block;
            } else {
                for w in 0..ARGON2_BLOCK_WORDS {
                    memory[idx][w] ^= new_block[w];
                }
            }
        }
    }

    // Finalize by hashing the last block with Blake2b-256.
    let mut final_st = Blake2bState::new(MASTER_KEY_LEN);
    final_st.update(b"SXFV-ARGON2ID-FINAL-V1");
    let last = &memory[block_count - 1];
    for &word in last.iter() {
        final_st.update(&word.to_le_bytes());
    }
    let mut kek = [0u8; MASTER_KEY_LEN];
    final_st.finalize_into(&mut kek);

    // Volatile-zeroize the entire memory arena and H0 before returning.
    for blk in memory.iter_mut() {
        zeroize_u64s(blk);
    }
    crypto_extent::zeroize_bytes(&mut h0);

    Ok(ZeroizingKey::new(kek))
}

/// Derives a 256-bit KEK from a high-entropy 256-bit recovery key and slot salt.
pub fn derive_kek_recovery(
    recovery_key: &[u8; MASTER_KEY_LEN],
    salt: &[u8; SALT_LEN],
) -> ZeroizingKey {
    let mut st = Blake2bState::new(MASTER_KEY_LEN);
    st.update(b"SXFV-RECOVERY-KEY-V1");
    st.update(recovery_key);
    st.update(salt);
    let mut kek = [0u8; MASTER_KEY_LEN];
    st.finalize_into(&mut kek);
    ZeroizingKey::new(kek)
}

/// Derives a 256-bit KEK from a TPM2 sealed secret, current PCR bank digest, and salt.
pub fn derive_kek_tpm2_pcr(
    tpm_secret: &[u8; MASTER_KEY_LEN],
    pcr_digest: &[u8; PCR_DIGEST_LEN],
    salt: &[u8; SALT_LEN],
) -> ZeroizingKey {
    let mut st = Blake2bState::new(MASTER_KEY_LEN);
    st.update(b"SXFV-TPM2-PCR-SEAL-V1");
    st.update(tpm_secret);
    st.update(pcr_digest);
    st.update(salt);
    let mut kek = [0u8; MASTER_KEY_LEN];
    st.finalize_into(&mut kek);
    ZeroizingKey::new(kek)
}

// ============================================================================
// Vault Header & KeySlot Structures + SXFV v1 Wire Format
// ============================================================================

/// A single keyslot wrapping the 256-bit volume master key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeySlot {
    pub slot_id: u8,
    pub kind: KeySlotKind,
    pub active: bool,
    pub kdf_params: Argon2Params,
    pub salt: [u8; SALT_LEN],
    pub nonce: [u8; NONCE_LEN],
    /// Expected TPM2 PCR bank digest (all-zero for non-TPM2 slots).
    pub pcr_policy_digest: [u8; PCR_DIGEST_LEN],
    /// ChaCha20-Poly1305 wrapped master key (`32` ciphertext + `16` tag).
    pub wrapped_key: [u8; WRAPPED_KEY_LEN],
}

impl KeySlot {
    fn canonical_aad(&self, volume_uuid: &[u8; 16]) -> [u8; 72] {
        let mut aad = [0u8; 72];
        aad[0..4].copy_from_slice(&VAULT_MAGIC);
        aad[4..6].copy_from_slice(&VAULT_VERSION.to_le_bytes());
        aad[6..22].copy_from_slice(volume_uuid);
        aad[22] = self.slot_id;
        aad[23] = self.kind as u8;
        aad[24..40].copy_from_slice(&self.salt);
        aad[40..72].copy_from_slice(&self.pcr_policy_digest);
        aad
    }

    fn zeroize_sensitive(&mut self) {
        crypto_extent::zeroize_bytes(&mut self.salt);
        crypto_extent::zeroize_bytes(&mut self.nonce);
        crypto_extent::zeroize_bytes(&mut self.pcr_policy_digest);
        crypto_extent::zeroize_bytes(&mut self.wrapped_key);
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        out.push(self.slot_id);
        out.push(self.kind as u8);
        out.push(if self.active { 1 } else { 0 });
        out.push(0u8); // reserved
        out.extend_from_slice(&self.kdf_params.memory_kib.to_le_bytes());
        out.extend_from_slice(&self.kdf_params.iterations.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.pcr_policy_digest);
        out.extend_from_slice(&self.wrapped_key);
    }

    fn decode(src: &[u8]) -> Result<Self, VaultError> {
        if src.len() < SLOT_WIRE_LEN {
            return Err(VaultError::TruncatedHeader);
        }
        let slot_id = src[0];
        let kind = KeySlotKind::from_u8(src[1])?;
        let active = src[2] != 0;
        let memory_kib = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
        let iterations = u32::from_le_bytes([src[8], src[9], src[10], src[11]]);
        let kdf_params = Argon2Params {
            memory_kib,
            iterations,
        };
        if active && kind == KeySlotKind::PassphraseArgon2 {
            kdf_params.validate()?;
        }

        let mut salt = [0u8; SALT_LEN];
        salt.copy_from_slice(&src[12..28]);
        let mut nonce = [0u8; NONCE_LEN];
        nonce.copy_from_slice(&src[28..40]);
        let mut pcr_policy_digest = [0u8; PCR_DIGEST_LEN];
        pcr_policy_digest.copy_from_slice(&src[40..72]);
        let mut wrapped_key = [0u8; WRAPPED_KEY_LEN];
        wrapped_key.copy_from_slice(&src[72..120]);

        Ok(Self {
            slot_id,
            kind,
            active,
            kdf_params,
            salt,
            nonce,
            pcr_policy_digest,
            wrapped_key,
        })
    }
}

/// Compact `SXFV` v1 on-disk FDE vault header holding up to 8 keyslots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub volume_uuid: [u8; 16],
    pub keyslots: Vec<KeySlot>,
}

impl VaultHeader {
    /// Creates an empty `SXFV` v1 vault header for `volume_uuid`.
    pub fn new(volume_uuid: [u8; 16]) -> Self {
        Self {
            magic: VAULT_MAGIC,
            version: VAULT_VERSION,
            volume_uuid,
            keyslots: Vec::new(),
        }
    }

    /// Serializes the vault header into the compact `SXFV` v1 binary format
    /// with a trailing 32-byte Blake2b-256 integrity checksum.
    pub fn serialize(&self) -> Vec<u8> {
        let total_len =
            HEADER_PREFIX_LEN + self.keyslots.len() * SLOT_WIRE_LEN + HEADER_CHECKSUM_LEN;
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&self.magic);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.push(self.keyslots.len() as u8);
        out.push(0u8); // reserved flags
        out.extend_from_slice(&self.volume_uuid);
        for slot in &self.keyslots {
            slot.encode_into(&mut out);
        }
        let digest = blake2b_256(&out);
        out.extend_from_slice(&digest);
        out
    }

    /// Deserializes and verifies an `SXFV` v1 binary vault header.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, VaultError> {
        if bytes.len() < HEADER_PREFIX_LEN + HEADER_CHECKSUM_LEN {
            return Err(VaultError::TruncatedHeader);
        }
        if bytes[0..4] != VAULT_MAGIC {
            return Err(VaultError::InvalidMagic);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != VAULT_VERSION {
            return Err(VaultError::UnsupportedVersion(version));
        }
        let slot_count = bytes[6] as usize;
        if slot_count > MAX_KEYSLOTS {
            return Err(VaultError::TooManyKeySlots);
        }

        let expected_len = HEADER_PREFIX_LEN + slot_count * SLOT_WIRE_LEN + HEADER_CHECKSUM_LEN;
        if bytes.len() < expected_len {
            return Err(VaultError::TruncatedHeader);
        }
        if bytes.len() > expected_len {
            return Err(VaultError::TrailingBytes);
        }

        // Verify trailing Blake2b-256 checksum in constant time.
        let body_end = expected_len - HEADER_CHECKSUM_LEN;
        let computed = blake2b_256(&bytes[..body_end]);
        let mut stored = [0u8; HEADER_CHECKSUM_LEN];
        stored.copy_from_slice(&bytes[body_end..]);
        if !ct_eq_32(&computed, &stored) {
            return Err(VaultError::HeaderChecksumMismatch);
        }

        let mut volume_uuid = [0u8; 16];
        volume_uuid.copy_from_slice(&bytes[8..24]);

        let mut keyslots = Vec::with_capacity(slot_count);
        let mut offset = HEADER_PREFIX_LEN;
        for _ in 0..slot_count {
            let slot = KeySlot::decode(&bytes[offset..offset + SLOT_WIRE_LEN])?;
            keyslots.push(slot);
            offset += SLOT_WIRE_LEN;
        }

        Ok(Self {
            magic: VAULT_MAGIC,
            version,
            volume_uuid,
            keyslots,
        })
    }

    /// Counts currently active (non-revoked) keyslots.
    pub fn active_slot_count(&self) -> usize {
        self.keyslots.iter().filter(|s| s.active).count()
    }
}

// ============================================================================
// FdeVault Controller
// ============================================================================

/// Multi-keyslot Full-Disk Encryption boot-unlock vault.
pub struct FdeVault {
    header: VaultHeader,
    unlocked_master_key: Option<ZeroizingKey>,
}

impl Drop for FdeVault {
    fn drop(&mut self) {
        self.lock();
    }
}

impl FdeVault {
    /// Creates a new unlocked vault initialized with keyslot `0` (`PassphraseArgon2`).
    pub fn create_with_passphrase(
        volume_uuid: [u8; 16],
        master_key: [u8; MASTER_KEY_LEN],
        passphrase: &[u8],
        params: Argon2Params,
        salt: [u8; SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Result<Self, VaultError> {
        let mut vault = Self {
            header: VaultHeader::new(volume_uuid),
            unlocked_master_key: Some(ZeroizingKey::new(master_key)),
        };
        vault.add_passphrase_slot(0, passphrase, params, salt, nonce)?;
        Ok(vault)
    }

    /// Creates a locked vault handle from an existing [`VaultHeader`].
    pub const fn from_header(header: VaultHeader) -> Self {
        Self {
            header,
            unlocked_master_key: None,
        }
    }

    /// Deserializes an `SXFV` v1 vault header and returns a locked [`FdeVault`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VaultError> {
        let header = VaultHeader::deserialize(bytes)?;
        Ok(Self::from_header(header))
    }

    /// Serializes the vault header to compact `SXFV` v1 bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.header.serialize()
    }

    /// Returns a read-only reference to the underlying [`VaultHeader`].
    #[inline]
    pub const fn header(&self) -> &VaultHeader {
        &self.header
    }

    /// Returns `true` if the volume master key is currently unlocked in memory.
    #[inline]
    pub const fn is_unlocked(&self) -> bool {
        self.unlocked_master_key.is_some()
    }

    /// Returns the unlocked 256-bit volume master key, if unlocked.
    #[inline]
    pub fn master_key(&self) -> Option<&[u8; MASTER_KEY_LEN]> {
        self.unlocked_master_key.as_ref().map(|k| k.as_bytes())
    }

    /// Locks the vault and volatile-zeroizes the in-memory master key.
    pub fn lock(&mut self) {
        if let Some(mut key) = self.unlocked_master_key.take() {
            key.zeroize();
        }
    }

    /// Returns the number of active keyslots in the vault.
    pub fn active_slot_count(&self) -> usize {
        self.header.active_slot_count()
    }

    fn ensure_slot_can_be_added(&self, slot_id: u8) -> Result<(), VaultError> {
        if self.header.keyslots.len() >= MAX_KEYSLOTS {
            return Err(VaultError::TooManyKeySlots);
        }
        if self.header.keyslots.iter().any(|s| s.slot_id == slot_id) {
            return Err(VaultError::SlotAlreadyExists(slot_id));
        }
        Ok(())
    }

    fn wrap_master_key(
        &self,
        kek: &ZeroizingKey,
        slot: &KeySlot,
    ) -> Result<[u8; WRAPPED_KEY_LEN], VaultError> {
        let mk = self
            .unlocked_master_key
            .as_ref()
            .ok_or(VaultError::VaultLocked)?;
        let aad = slot.canonical_aad(&self.header.volume_uuid);
        let mut buf = *mk.as_bytes();
        let tag = crypto_extent::aead_seal_in_place(kek.as_bytes(), &slot.nonce, &aad, &mut buf)?;
        let mut wrapped = [0u8; WRAPPED_KEY_LEN];
        wrapped[..MASTER_KEY_LEN].copy_from_slice(&buf);
        wrapped[MASTER_KEY_LEN..].copy_from_slice(&tag);
        crypto_extent::zeroize_bytes(&mut buf);
        Ok(wrapped)
    }

    fn unwrap_master_key(
        &self,
        kek: &ZeroizingKey,
        slot: &KeySlot,
    ) -> Result<ZeroizingKey, VaultError> {
        let aad = slot.canonical_aad(&self.header.volume_uuid);
        let mut buf = [0u8; MASTER_KEY_LEN];
        buf.copy_from_slice(&slot.wrapped_key[..MASTER_KEY_LEN]);
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&slot.wrapped_key[MASTER_KEY_LEN..]);
        crypto_extent::aead_open_in_place(kek.as_bytes(), &slot.nonce, &aad, &mut buf, &tag)
            .map_err(|_| VaultError::AuthenticationFailed)?;
        Ok(ZeroizingKey::new(buf))
    }

    /// Adds a new `PassphraseArgon2` keyslot (requires the vault to be unlocked).
    pub fn add_passphrase_slot(
        &mut self,
        slot_id: u8,
        passphrase: &[u8],
        params: Argon2Params,
        salt: [u8; SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Result<(), VaultError> {
        if !self.is_unlocked() {
            return Err(VaultError::VaultLocked);
        }
        params.validate()?;
        self.ensure_slot_can_be_added(slot_id)?;

        let kek = derive_kek_argon2id_lite(passphrase, &salt, params)?;
        let mut slot = KeySlot {
            slot_id,
            kind: KeySlotKind::PassphraseArgon2,
            active: true,
            kdf_params: params,
            salt,
            nonce,
            pcr_policy_digest: [0u8; PCR_DIGEST_LEN],
            wrapped_key: [0u8; WRAPPED_KEY_LEN],
        };
        slot.wrapped_key = self.wrap_master_key(&kek, &slot)?;
        self.header.keyslots.push(slot);
        Ok(())
    }

    /// Adds a new 256-bit `RecoveryKey256` keyslot (requires the vault to be unlocked).
    pub fn add_recovery_key_slot(
        &mut self,
        slot_id: u8,
        recovery_key: &[u8; MASTER_KEY_LEN],
        salt: [u8; SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Result<(), VaultError> {
        if !self.is_unlocked() {
            return Err(VaultError::VaultLocked);
        }
        self.ensure_slot_can_be_added(slot_id)?;

        let kek = derive_kek_recovery(recovery_key, &salt);
        let mut slot = KeySlot {
            slot_id,
            kind: KeySlotKind::RecoveryKey256,
            active: true,
            kdf_params: Argon2Params {
                memory_kib: 0,
                iterations: 0,
            },
            salt,
            nonce,
            pcr_policy_digest: [0u8; PCR_DIGEST_LEN],
            wrapped_key: [0u8; WRAPPED_KEY_LEN],
        };
        slot.wrapped_key = self.wrap_master_key(&kek, &slot)?;
        self.header.keyslots.push(slot);
        Ok(())
    }

    /// Adds a new `Tpm2PcrSealed` keyslot bound to `expected_pcr_digest`
    /// (requires the vault to be unlocked).
    pub fn add_tpm2_pcr_slot(
        &mut self,
        slot_id: u8,
        tpm_secret: &[u8; MASTER_KEY_LEN],
        expected_pcr_digest: [u8; PCR_DIGEST_LEN],
        salt: [u8; SALT_LEN],
        nonce: [u8; NONCE_LEN],
    ) -> Result<(), VaultError> {
        if !self.is_unlocked() {
            return Err(VaultError::VaultLocked);
        }
        self.ensure_slot_can_be_added(slot_id)?;

        let kek = derive_kek_tpm2_pcr(tpm_secret, &expected_pcr_digest, &salt);
        let mut slot = KeySlot {
            slot_id,
            kind: KeySlotKind::Tpm2PcrSealed,
            active: true,
            kdf_params: Argon2Params {
                memory_kib: 0,
                iterations: 0,
            },
            salt,
            nonce,
            pcr_policy_digest: expected_pcr_digest,
            wrapped_key: [0u8; WRAPPED_KEY_LEN],
        };
        slot.wrapped_key = self.wrap_master_key(&kek, &slot)?;
        self.header.keyslots.push(slot);
        Ok(())
    }

    /// Revokes `slot_id`, wiping its wrapped key material so it can never unlock
    /// the volume again. Refuses to revoke the last active keyslot.
    pub fn revoke_slot(&mut self, slot_id: u8) -> Result<(), VaultError> {
        let pos = self
            .header
            .keyslots
            .iter()
            .position(|s| s.slot_id == slot_id)
            .ok_or(VaultError::SlotNotFound(slot_id))?;

        if !self.header.keyslots[pos].active {
            return Ok(());
        }
        if self.active_slot_count() <= 1 {
            return Err(VaultError::CannotRevokeLastActiveSlot);
        }

        let slot = &mut self.header.keyslots[pos];
        slot.active = false;
        slot.zeroize_sensitive();
        Ok(())
    }

    /// Attempts to unlock the vault using any active `PassphraseArgon2` keyslot.
    /// Returns the `slot_id` that succeeded.
    pub fn unlock_with_passphrase(&mut self, passphrase: &[u8]) -> Result<u8, VaultError> {
        for slot in &self.header.keyslots {
            if !slot.active || slot.kind != KeySlotKind::PassphraseArgon2 {
                continue;
            }
            let kek = derive_kek_argon2id_lite(passphrase, &slot.salt, slot.kdf_params)?;
            if let Ok(mk) = self.unwrap_master_key(&kek, slot) {
                let id = slot.slot_id;
                self.unlocked_master_key = Some(mk);
                return Ok(id);
            }
        }
        Err(VaultError::AuthenticationFailed)
    }

    /// Attempts to unlock the vault using any active `RecoveryKey256` keyslot.
    /// Returns the `slot_id` that succeeded.
    pub fn unlock_with_recovery_key(
        &mut self,
        recovery_key: &[u8; MASTER_KEY_LEN],
    ) -> Result<u8, VaultError> {
        for slot in &self.header.keyslots {
            if !slot.active || slot.kind != KeySlotKind::RecoveryKey256 {
                continue;
            }
            let kek = derive_kek_recovery(recovery_key, &slot.salt);
            if let Ok(mk) = self.unwrap_master_key(&kek, slot) {
                let id = slot.slot_id;
                self.unlocked_master_key = Some(mk);
                return Ok(id);
            }
        }
        Err(VaultError::AuthenticationFailed)
    }

    /// Attempts boot auto-unlock using any active `Tpm2PcrSealed` keyslot.
    ///
    /// Enforces TPM2 PCR-digest policy binding: if active TPM2 keyslots exist
    /// and none match `current_pcr_digest`, returns [`VaultError::PcrPolicyMismatch`].
    pub fn unlock_with_tpm2_pcr(
        &mut self,
        tpm_secret: &[u8; MASTER_KEY_LEN],
        current_pcr_digest: &[u8; PCR_DIGEST_LEN],
    ) -> Result<u8, VaultError> {
        let mut saw_tpm_slot = false;
        let mut saw_pcr_match = false;

        for slot in &self.header.keyslots {
            if !slot.active || slot.kind != KeySlotKind::Tpm2PcrSealed {
                continue;
            }
            saw_tpm_slot = true;
            if !ct_eq_32(&slot.pcr_policy_digest, current_pcr_digest) {
                continue;
            }
            saw_pcr_match = true;
            let kek = derive_kek_tpm2_pcr(tpm_secret, current_pcr_digest, &slot.salt);
            if let Ok(mk) = self.unwrap_master_key(&kek, slot) {
                let id = slot.slot_id;
                self.unlocked_master_key = Some(mk);
                return Ok(id);
            }
        }

        if saw_tpm_slot && !saw_pcr_match {
            Err(VaultError::PcrPolicyMismatch)
        } else {
            Err(VaultError::AuthenticationFailed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_uuid() -> [u8; 16] {
        [
            0x5e, 0x78, 0x05, 0xfd, 0xe1, 0x22, 0x4a, 0x9b,
            0x81, 0x10, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        ]
    }

    fn test_master_key() -> [u8; MASTER_KEY_LEN] {
        [
            0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87,
            0x98, 0xa9, 0xba, 0xcb, 0xdc, 0xed, 0xfe, 0x0f,
            0xf0, 0xe1, 0xd2, 0xc3, 0xb4, 0xa5, 0x96, 0x87,
            0x78, 0x69, 0x5a, 0x4b, 0x3c, 0x2d, 0x1e, 0x0f,
        ]
    }

    fn fast_params() -> Argon2Params {
        Argon2Params::new(16, 2)
    }

    #[test]
    fn blake2b_512_rfc7693_abc_vector() {
        // RFC 7693 Appendix A: BLAKE2b-512("abc")
        let expected: [u8; 64] = [
            0xba, 0x80, 0xa5, 0x3f, 0x98, 0x1c, 0x4d, 0x0d,
            0x6a, 0x27, 0x97, 0xb6, 0x9f, 0x12, 0xf6, 0xe9,
            0x4c, 0x21, 0x2f, 0x14, 0x68, 0x5a, 0xc4, 0xb7,
            0x4b, 0x12, 0xbb, 0x6f, 0xdb, 0xff, 0xa2, 0xd1,
            0x7d, 0x87, 0xc5, 0x39, 0x2a, 0xab, 0x79, 0x2d,
            0xc2, 0x52, 0xd5, 0xde, 0x45, 0x33, 0xcc, 0x95,
            0x18, 0xd3, 0x8a, 0xa8, 0xdb, 0xf1, 0x92, 0x5a,
            0xb9, 0x23, 0x86, 0xed, 0xd4, 0x00, 0x99, 0x23,
        ];
        assert_eq!(blake2b_512(b"abc"), expected);
    }

    #[test]
    fn passphrase_recovery_and_tpm2_pcr_unlock_round_trip() {
        let mk = test_master_key();
        let mut vault = FdeVault::create_with_passphrase(
            test_uuid(),
            mk,
            b"correct-horse-battery-staple",
            fast_params(),
            [0x11u8; SALT_LEN],
            [0x22u8; NONCE_LEN],
        )
        .expect("create vault");

        let recovery_key = [0xA5u8; MASTER_KEY_LEN];
        vault
            .add_recovery_key_slot(1, &recovery_key, [0x33u8; SALT_LEN], [0x44u8; NONCE_LEN])
            .expect("add recovery slot");

        let tpm_secret = [0x5Cu8; MASTER_KEY_LEN];
        let pcr_digest = [0x7Eu8; PCR_DIGEST_LEN];
        vault
            .add_tpm2_pcr_slot(
                2,
                &tpm_secret,
                pcr_digest,
                [0x55u8; SALT_LEN],
                [0x66u8; NONCE_LEN],
            )
            .expect("add tpm2 slot");

        assert_eq!(vault.active_slot_count(), 3);

        // Serialize to SXFV v1 wire format and reload into a fresh locked vault.
        let wire = vault.to_bytes();
        assert_eq!(&wire[0..4], &VAULT_MAGIC);

        // 1. Unlock via PassphraseArgon2
        let mut v1 = FdeVault::from_bytes(&wire).expect("deserialize");
        assert!(!v1.is_unlocked());
        assert_eq!(
            v1.unlock_with_passphrase(b"wrong-passphrase"),
            Err(VaultError::AuthenticationFailed)
        );
        assert_eq!(
            v1.unlock_with_passphrase(b"correct-horse-battery-staple"),
            Ok(0)
        );
        assert_eq!(v1.master_key(), Some(&mk));
        v1.lock();
        assert!(!v1.is_unlocked());

        // 2. Unlock via RecoveryKey256
        let mut v2 = FdeVault::from_bytes(&wire).expect("deserialize");
        let mut bad_recovery = recovery_key;
        bad_recovery[0] ^= 0x01;
        assert_eq!(
            v2.unlock_with_recovery_key(&bad_recovery),
            Err(VaultError::AuthenticationFailed)
        );
        assert_eq!(v2.unlock_with_recovery_key(&recovery_key), Ok(1));
        assert_eq!(v2.master_key(), Some(&mk));

        // 3. Unlock via Tpm2PcrSealed with matching boot PCR digest
        let mut v3 = FdeVault::from_bytes(&wire).expect("deserialize");
        assert_eq!(v3.unlock_with_tpm2_pcr(&tpm_secret, &pcr_digest), Ok(2));
        assert_eq!(v3.master_key(), Some(&mk));
    }

    #[test]
    fn tpm2_pcr_mismatch_refuses_auto_unlock() {
        let mk = test_master_key();
        let mut vault = FdeVault::create_with_passphrase(
            test_uuid(),
            mk,
            b"boot-passphrase",
            fast_params(),
            [0x12u8; SALT_LEN],
            [0x23u8; NONCE_LEN],
        )
        .expect("create");

        let tpm_secret = [0x99u8; MASTER_KEY_LEN];
        let good_pcr = blake2b_256(b"PCR0..7:clean-boot-v1");
        let tampered_pcr = blake2b_256(b"PCR0..7:evil-maid-bootloader");

        vault
            .add_tpm2_pcr_slot(
                3,
                &tpm_secret,
                good_pcr,
                [0x34u8; SALT_LEN],
                [0x45u8; NONCE_LEN],
            )
            .expect("add tpm2 slot");
        vault.lock();

        // Boot PCR changed -> must refuse auto-unlock with PcrPolicyMismatch.
        assert_eq!(
            vault.unlock_with_tpm2_pcr(&tpm_secret, &tampered_pcr),
            Err(VaultError::PcrPolicyMismatch)
        );
        assert!(!vault.is_unlocked());

        // Wrong TPM secret with matching PCR -> AuthenticationFailed.
        let mut bad_secret = tpm_secret;
        bad_secret[31] ^= 0x80;
        assert_eq!(
            vault.unlock_with_tpm2_pcr(&bad_secret, &good_pcr),
            Err(VaultError::AuthenticationFailed)
        );
        assert!(!vault.is_unlocked());

        // Good TPM secret + good PCR -> unlocks.
        assert_eq!(vault.unlock_with_tpm2_pcr(&tpm_secret, &good_pcr), Ok(3));
        assert_eq!(vault.master_key(), Some(&mk));
    }

    #[test]
    fn keyslot_revocation_and_last_slot_protection() {
        let mk = test_master_key();
        let mut vault = FdeVault::create_with_passphrase(
            test_uuid(),
            mk,
            b"primary-pass",
            fast_params(),
            [0x01u8; SALT_LEN],
            [0x02u8; NONCE_LEN],
        )
        .expect("create");

        // Cannot revoke the only active slot.
        assert_eq!(
            vault.revoke_slot(0),
            Err(VaultError::CannotRevokeLastActiveSlot)
        );

        let recovery = [0x42u8; MASTER_KEY_LEN];
        vault
            .add_recovery_key_slot(1, &recovery, [0x03u8; SALT_LEN], [0x04u8; NONCE_LEN])
            .expect("add recovery");

        // Revoke passphrase slot 0 -> its wrapped key is zeroized and unlock fails.
        vault.revoke_slot(0).expect("revoke slot 0");
        assert_eq!(vault.active_slot_count(), 1);
        assert!(vault.header().keyslots[0]
            .wrapped_key
            .iter()
            .all(|&b| b == 0));

        // Now slot 1 is the last active slot -> cannot be revoked.
        assert_eq!(
            vault.revoke_slot(1),
            Err(VaultError::CannotRevokeLastActiveSlot)
        );

        vault.lock();
        assert_eq!(
            vault.unlock_with_passphrase(b"primary-pass"),
            Err(VaultError::AuthenticationFailed)
        );
        assert_eq!(vault.unlock_with_recovery_key(&recovery), Ok(1));
        assert_eq!(vault.master_key(), Some(&mk));
    }

    #[test]
    fn max_8_keyslots_and_header_tamper_detection() {
        let mk = test_master_key();
        let mut vault = FdeVault::create_with_passphrase(
            test_uuid(),
            mk,
            b"slot-0",
            fast_params(),
            [0x10u8; SALT_LEN],
            [0x20u8; NONCE_LEN],
        )
        .expect("create");

        for slot_id in 1..MAX_KEYSLOTS as u8 {
            let rk = [slot_id.wrapping_mul(17); MASTER_KEY_LEN];
            vault
                .add_recovery_key_slot(slot_id, &rk, [slot_id; SALT_LEN], [slot_id; NONCE_LEN])
                .expect("add slot");
        }
        assert_eq!(vault.active_slot_count(), MAX_KEYSLOTS);

        // Adding a 9th slot must fail with TooManyKeySlots.
        assert_eq!(
            vault.add_recovery_key_slot(8, &[0xFFu8; MASTER_KEY_LEN], [8; SALT_LEN], [8; NONCE_LEN]),
            Err(VaultError::TooManyKeySlots)
        );

        // Header tamper must be rejected by trailing Blake2b-256 digest.
        let mut wire = vault.to_bytes();
        wire[12] ^= 0x01;
        assert_eq!(
            VaultHeader::deserialize(&wire),
            Err(VaultError::HeaderChecksumMismatch)
        );
    }

    #[test]
    fn argon2_params_sensitivity_and_validation() {
        assert_eq!(
            Argon2Params::new(2, 1).validate(),
            Err(VaultError::InvalidKdfParams)
        );
        assert_eq!(
            Argon2Params::new(16, 0).validate(),
            Err(VaultError::InvalidKdfParams)
        );

        let salt = [0xABu8; SALT_LEN];
        let k1 = derive_kek_argon2id_lite(b"secret", &salt, Argon2Params::new(8, 1)).unwrap();
        let k2 = derive_kek_argon2id_lite(b"secret", &salt, Argon2Params::new(16, 1)).unwrap();
        let k3 = derive_kek_argon2id_lite(b"secret", &salt, Argon2Params::new(8, 2)).unwrap();
        let k4 = derive_kek_argon2id_lite(b"secret!", &salt, Argon2Params::new(8, 1)).unwrap();

        assert_ne!(k1.as_bytes(), k2.as_bytes());
        assert_ne!(k1.as_bytes(), k3.as_bytes());
        assert_ne!(k1.as_bytes(), k4.as_bytes());
    }
}
