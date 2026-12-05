// SPDX-License-Identifier: GPL-3.0-only
//! TLS 1.3 Handshake State Machine, ALPN, X.509 SAN/OCSP/CT Trust Policy
//! & HSTS Preload Store (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Zero external crate dependencies. Implements four cohesive transport-security
//! subsystems for `sex-http`:
//!
//! 1. **FIPS 180-4 SHA-256, RFC 2104 HMAC-SHA256 & RFC 8446 `HKDF-Expand-Label`**
//!    ([`Sha256`], [`hmac_sha256`], [`hkdf_extract`], [`hkdf_expand`],
//!    [`tls13_expand_label`]):
//!    - Pure-Rust SHA-256 and HMAC-SHA256 primitives for transcript hashing and
//!      TLS 1.3 key schedule derivation.
//!    - RFC 8446 §7.1 `HKDF-Expand-Label` (`"tls13 "` prefix + label + context).
//!
//! 2. **TLS 1.3 Handshake State Machine** ([`Tls13Client`], [`Tls13State`],
//!    [`CipherSuite`], [`AlpnProtocol`]):
//!    - Strict RFC 8446 message order enforcement:
//!      `Start -> WaitServerHello -> WaitEncryptedExtensions -> WaitCertOrCertReq
//!      -> WaitCertVerify -> WaitFinished -> Connected`.
//!    - RFC 8446 §4.1.3 TLS 1.2 (`DOWNGRD\x01`) and TLS 1.1 (`DOWNGRD\x00`)
//!      downgrade sentinel detection.
//!    - ALPN negotiation (`h2`, `http/1.1`, `h3`) validated against offered list.
//!    - 0-RTT early-data anti-replay guard (RFC 8446 §4.2.10 / RFC 8470): only
//!      idempotent `GET` and `HEAD` methods are permitted in early data.
//!
//! 3. **X.509 Hostname SAN Matcher, Chain Policy, OCSP Stapling & CT SCTs**
//!    (policy only: this module does no signature cryptography; the
//!    `signature_valid` flags on certificates, OCSP responses and SCTs are
//!    results the caller supplies)
//!    ([`CertInfo`], [`RootCaStore`], [`verify_cert_chain`], [`OcspResponse`],
//!    [`SctRecord`], [`verify_ocsp_and_ct`]):
//!    - RFC 6125 / CA/B Forum SAN DNS wildcard matching (`*.example.com` matches
//!      `api.example.com`, rejects `example.com`, `a.b.example.com`, bare `*`,
//!      TLD wildcards like `*.com`, and partial wildcards like `f*.example.com`).
//!    - Validity window (`not_before <= now <= not_after`), BasicConstraints
//!      `is_ca` and `path_len_constraint`, and chain-to-trusted-root verification.
//!    - OCSP stapling freshness (`this_update <= now <= next_update`) and
//!      `Revoked`/`Unknown` rejection.
//!    - RFC 6962 Certificate Transparency SCT verification requiring `>= 2` valid
//!      SCTs from distinct CT logs.
//!
//! 4. **HSTS Preload & Dynamic Store** ([`HstsStore`], [`parse_hsts_header`]):
//!    - RFC 6797 `Strict-Transport-Security` header parser (`max-age`,
//!      `includeSubDomains`, `preload`).
//!    - Built-in immutable preload list for major web origins.
//!    - Automatic `http://` -> `https://` URL upgrading and `max-age=0` removal
//!      of dynamic entries while preserving immutable preload entries.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// ============================================================================
// Part 1: FIPS 180-4 SHA-256, RFC 2104 HMAC-SHA256 & RFC 8446 HKDF-Expand-Label
// ============================================================================

/// SHA-256 digest length in bytes.
pub const SHA256_LEN: usize = 32;

/// SHA-256 internal block size in bytes.
const SHA256_BLOCK_LEN: usize = 64;

/// FIPS 180-4 initial hash values H0..H7.
const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// FIPS 180-4 64 round constants K[0..64].
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; SHA256_BLOCK_LEN],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    /// Creates a new SHA-256 hasher initialized to the FIPS 180-4 IV.
    #[inline]
    pub fn new() -> Self {
        Self {
            state: SHA256_IV,
            buffer: [0u8; SHA256_BLOCK_LEN],
            buf_len: 0,
            total_bits: 0,
        }
    }

    /// Feeds bytes into the running hash state.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64).wrapping_mul(8));

        if self.buf_len > 0 {
            let need = SHA256_BLOCK_LEN - self.buf_len;
            if data.len() < need {
                self.buffer[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buffer[self.buf_len..SHA256_BLOCK_LEN].copy_from_slice(&data[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buf_len = 0;
            data = &data[need..];
        }

        while data.len() >= SHA256_BLOCK_LEN {
            let mut block = [0u8; SHA256_BLOCK_LEN];
            block.copy_from_slice(&data[..SHA256_BLOCK_LEN]);
            self.compress(&block);
            data = &data[SHA256_BLOCK_LEN..];
        }

        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Returns the digest of all bytes fed so far without consuming the hasher
    /// (useful for intermediate TLS 1.3 transcript hashes).
    pub fn current_digest(&self) -> [u8; SHA256_LEN] {
        self.clone().finalize()
    }

    /// Finalizes the hash and returns the 32-byte digest.
    pub fn finalize(mut self) -> [u8; SHA256_LEN] {
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            for b in &mut self.buffer[self.buf_len..SHA256_BLOCK_LEN] {
                *b = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer = [0u8; SHA256_BLOCK_LEN];
            self.buf_len = 0;
        } else {
            for b in &mut self.buffer[self.buf_len..56] {
                *b = 0;
            }
        }

        let len_bytes = self.total_bits.to_be_bytes();
        self.buffer[56..64].copy_from_slice(&len_bytes);
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; SHA256_LEN];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; SHA256_BLOCK_LEN]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

/// Computes RFC 2104 HMAC-SHA256 over `data` using `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; SHA256_LEN] {
    let mut key_block = [0u8; SHA256_BLOCK_LEN];
    if key.len() > SHA256_BLOCK_LEN {
        let hashed = sha256(key);
        key_block[..SHA256_LEN].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; SHA256_BLOCK_LEN];
    let mut opad = [0x5cu8; SHA256_BLOCK_LEN];
    for i in 0..SHA256_BLOCK_LEN {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_digest);
    outer.finalize()
}

/// Constant-time byte-slice equality check (prevents timing side-channels on MACs).
#[inline]
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// RFC 5869 `HKDF-Extract(salt, IKM)` using HMAC-SHA256.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; SHA256_LEN] {
    if salt.is_empty() {
        hmac_sha256(&[0u8; SHA256_LEN], ikm)
    } else {
        hmac_sha256(salt, ikm)
    }
}

/// RFC 5869 `HKDF-Expand(PRK, info, L)` using HMAC-SHA256.
pub fn hkdf_expand(prk: &[u8; SHA256_LEN], info: &[u8], length: usize) -> Result<Vec<u8>, TlsError> {
    if length > 255 * SHA256_LEN {
        return Err(TlsError::KeyScheduleError);
    }
    let mut okm = Vec::with_capacity(length);
    let mut prev: Vec<u8> = Vec::new();
    let mut counter: u8 = 1;

    while okm.len() < length {
        let mut msg = Vec::with_capacity(prev.len() + info.len() + 1);
        msg.extend_from_slice(&prev);
        msg.extend_from_slice(info);
        msg.push(counter);
        let block = hmac_sha256(prk, &msg);
        prev.clear();
        prev.extend_from_slice(&block);

        let remaining = length - okm.len();
        let take = remaining.min(SHA256_LEN);
        okm.extend_from_slice(&block[..take]);

        if okm.len() < length {
            counter = counter.checked_add(1).ok_or(TlsError::KeyScheduleError)?;
        }
    }

    Ok(okm)
}

/// RFC 8446 §7.1 `HKDF-Expand-Label(Secret, Label, Context, Length)`.
///
/// Constructs the wire `HkdfLabel`:
/// ```text
/// struct {
///     uint16 length = Length;
///     opaque label<7..255> = "tls13 " + Label;
///     opaque context<0..255> = Context;
/// } HkdfLabel;
/// ```
pub fn tls13_expand_label(
    secret: &[u8; SHA256_LEN],
    label: &[u8],
    context: &[u8],
    length: u16,
) -> Result<Vec<u8>, TlsError> {
    const PREFIX: &[u8] = b"tls13 ";
    let full_label_len = PREFIX.len().saturating_add(label.len());
    if full_label_len > 255 || context.len() > 255 {
        return Err(TlsError::KeyScheduleError);
    }

    let mut hkdf_label = Vec::with_capacity(2 + 1 + full_label_len + 1 + context.len());
    hkdf_label.extend_from_slice(&length.to_be_bytes());
    hkdf_label.push(full_label_len as u8);
    hkdf_label.extend_from_slice(PREFIX);
    hkdf_label.extend_from_slice(label);
    hkdf_label.push(context.len() as u8);
    hkdf_label.extend_from_slice(context);

    hkdf_expand(secret, &hkdf_label, length as usize)
}

/// RFC 8446 §7.1 `Derive-Secret(Secret, Label, Messages)` given an already-computed
/// SHA-256 transcript hash.
pub fn tls13_derive_secret(
    secret: &[u8; SHA256_LEN],
    label: &[u8],
    transcript_hash: &[u8; SHA256_LEN],
) -> Result<[u8; SHA256_LEN], TlsError> {
    let raw = tls13_expand_label(secret, label, transcript_hash, SHA256_LEN as u16)?;
    let mut out = [0u8; SHA256_LEN];
    out.copy_from_slice(&raw);
    Ok(out)
}

// ============================================================================
// Part 2: TLS 1.3 Handshake State Machine, ALPN & 0-RTT Anti-Replay Guard
// ============================================================================

/// TLS 1.3 protocol version wire value (`0x0304`, RFC 8446 §4.2.1).
pub const TLS_VERSION_1_3: u16 = 0x0304;

/// RFC 8446 §4.1.3 downgrade sentinel placed in the last 8 bytes of
/// `ServerHello.random` when a TLS 1.3 server negotiates TLS 1.2.
pub const TLS12_DOWNGRADE_SENTINEL: [u8; 8] = *b"DOWNGRD\x01";

/// RFC 8446 §4.1.3 downgrade sentinel placed in the last 8 bytes of
/// `ServerHello.random` when a TLS 1.3 server negotiates TLS 1.1 or below.
pub const TLS11_DOWNGRADE_SENTINEL: [u8; 8] = *b"DOWNGRD\x00";

/// RFC 8446 §4.1.3 special `ServerHello.random` value indicating HelloRetryRequest
/// (`SHA-256("HelloRetryRequest")`).
pub const HELLO_RETRY_REQUEST_RANDOM: [u8; 32] = [
    0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11,
    0xBE, 0x1D, 0x8C, 0x02, 0x1E, 0x65, 0xB8, 0x91,
    0xC2, 0xA2, 0x11, 0x16, 0x7A, 0xBB, 0x8C, 0x5E,
    0x07, 0x9E, 0x09, 0xE2, 0xC8, 0xA8, 0x33, 0x9C,
];

/// Supported TLS 1.3 cipher suites (RFC 8446 Appendix B.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CipherSuite {
    /// `TLS_AES_128_GCM_SHA256` (`0x1301`).
    TlsAes128GcmSha256,
    /// `TLS_AES_256_GCM_SHA384` (`0x1302`).
    TlsAes256GcmSha384,
    /// `TLS_CHACHA20_POLY1305_SHA256` (`0x1303`).
    TlsChacha20Poly1305Sha256,
}

impl CipherSuite {
    /// Returns the 2-byte IANA cipher suite code point.
    #[inline]
    pub const fn code(self) -> u16 {
        match self {
            Self::TlsAes128GcmSha256 => 0x1301,
            Self::TlsAes256GcmSha384 => 0x1302,
            Self::TlsChacha20Poly1305Sha256 => 0x1303,
        }
    }

    /// Parses a 2-byte IANA cipher suite code point.
    #[inline]
    pub const fn from_code(code: u16) -> Option<Self> {
        match code {
            0x1301 => Some(Self::TlsAes128GcmSha256),
            0x1302 => Some(Self::TlsAes256GcmSha384),
            0x1303 => Some(Self::TlsChacha20Poly1305Sha256),
            _ => None,
        }
    }
}

/// Application-Layer Protocol Negotiation (ALPN, RFC 7301) protocol identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlpnProtocol {
    /// HTTP/2 over TLS (`"h2"`).
    H2,
    /// HTTP/1.1 (`"http/1.1"`).
    Http11,
    /// HTTP/3 over QUIC (`"h3"`).
    H3,
}

impl AlpnProtocol {
    /// Returns the wire-format ALPN protocol identifier bytes.
    #[inline]
    pub const fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::H2 => b"h2",
            Self::Http11 => b"http/1.1",
            Self::H3 => b"h3",
        }
    }

    /// Parses a wire-format ALPN protocol identifier.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes {
            b"h2" => Some(Self::H2),
            b"http/1.1" => Some(Self::Http11),
            b"h3" => Some(Self::H3),
            _ => None,
        }
    }
}

/// TLS 1.3 signature schemes permitted in `CertificateVerify` (RFC 8446 §4.2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureScheme {
    /// `ecdsa_secp256r1_sha256` (`0x0403`).
    EcdsaSecp256r1Sha256,
    /// `ecdsa_secp384r1_sha384` (`0x0503`).
    EcdsaSecp384r1Sha384,
    /// `rsa_pss_rsae_sha256` (`0x0804`).
    RsaPssRsaeSha256,
    /// `rsa_pss_rsae_sha384` (`0x0805`).
    RsaPssRsaeSha384,
    /// `ed25519` (`0x0807`).
    Ed25519,
}

impl SignatureScheme {
    /// Returns the 2-byte IANA signature scheme code point.
    #[inline]
    pub const fn code(self) -> u16 {
        match self {
            Self::EcdsaSecp256r1Sha256 => 0x0403,
            Self::EcdsaSecp384r1Sha384 => 0x0503,
            Self::RsaPssRsaeSha256 => 0x0804,
            Self::RsaPssRsaeSha384 => 0x0805,
            Self::Ed25519 => 0x0807,
        }
    }
}

/// Strict RFC 8446 §A.1 TLS 1.3 client handshake state machine states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tls13State {
    /// Initial state before `ClientHello` is emitted.
    Start,
    /// `ClientHello` sent; awaiting `ServerHello`.
    WaitServerHello,
    /// `ServerHello` processed; awaiting `EncryptedExtensions`.
    WaitEncryptedExtensions,
    /// `EncryptedExtensions` processed; awaiting optional `CertificateRequest`
    /// followed by `Certificate`.
    WaitCertOrCertReq,
    /// `Certificate` processed; awaiting `CertificateVerify`.
    WaitCertVerify,
    /// `CertificateVerify` processed; awaiting server `Finished`.
    WaitFinished,
    /// Handshake complete; application traffic secrets active.
    Connected,
    /// Fatal alert/error encountered; connection is permanently closed.
    Failed,
}

/// Errors produced by the TLS 1.3 handshake state machine and key schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsError {
    /// Received a handshake message invalid for the current [`Tls13State`].
    UnexpectedMessage {
        expected: Tls13State,
        got: &'static str,
    },
    /// Detected an RFC 8446 §4.1.3 downgrade sentinel (`DOWNGRD\x01` or `DOWNGRD\x00`).
    DowngradeDetected,
    /// Server negotiated a protocol version other than TLS 1.3 (`0x0304`).
    UnsupportedVersion(u16),
    /// Server selected a cipher suite not offered by the client.
    UnsupportedCipherSuite(u16),
    /// Server selected an ALPN protocol not offered by the client.
    UnsupportedAlpn,
    /// Duplicate `HelloRetryRequest` or duplicate `CertificateRequest`.
    DuplicateHandshakeMessage(&'static str),
    /// Server sent an empty certificate chain or empty `CertificateVerify` signature.
    InvalidCertificateMessage,
    /// Server `Finished.verify_data` did not match the derived HMAC-SHA256 value.
    FinishedVerifyFailed,
    /// 0-RTT early data was attempted with a non-idempotent HTTP method (only `GET`/`HEAD` allowed).
    EarlyDataMethodNotAllowed,
    /// 0-RTT early data is not enabled or not permitted in the current handshake state.
    EarlyDataNotAvailable,
    /// 0-RTT early data exceeded the negotiated `max_early_data_size` limit.
    EarlyDataLimitExceeded,
    /// HKDF / key-schedule parameter error.
    KeyScheduleError,
    /// Certificate, OCSP, or CT trust verification failed during handshake.
    TrustVerificationFailed(TrustError),
}

/// Derived TLS 1.3 traffic secrets (RFC 8446 §7.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tls13Secrets {
    pub early_secret: [u8; SHA256_LEN],
    pub handshake_secret: [u8; SHA256_LEN],
    pub client_handshake_traffic_secret: [u8; SHA256_LEN],
    pub server_handshake_traffic_secret: [u8; SHA256_LEN],
    pub master_secret: [u8; SHA256_LEN],
    pub client_application_traffic_secret: [u8; SHA256_LEN],
    pub server_application_traffic_secret: [u8; SHA256_LEN],
}

/// Server `ServerHello` handshake message fields.
#[derive(Clone, Debug)]
pub struct ServerHelloMsg {
    /// Negotiated `supported_versions` extension value (must be `0x0304`).
    pub negotiated_version: u16,
    /// 32-byte server random (last 8 bytes checked for downgrade sentinels).
    pub random: [u8; 32],
    /// Selected cipher suite.
    pub cipher_suite: CipherSuite,
    /// Server ephemeral key-share public bytes (used as ECDHE shared secret input).
    pub key_share: Vec<u8>,
}

/// Server `EncryptedExtensions` handshake message fields.
#[derive(Clone, Debug)]
pub struct EncryptedExtensionsMsg {
    /// Negotiated ALPN protocol, if any.
    pub alpn: Option<AlpnProtocol>,
    /// Whether the server accepted 0-RTT early data.
    pub early_data_accepted: bool,
}

/// Server `CertificateRequest` handshake message fields.
#[derive(Clone, Debug)]
pub struct CertificateRequestMsg {
    /// Opaque request context echoed back by client if sending a client cert.
    pub context: Vec<u8>,
}

/// Server `Certificate` handshake message fields.
#[derive(Clone, Debug)]
pub struct CertificateMsg {
    /// Certificate chain ordered leaf-first (`chain[0]` is end-entity).
    pub chain: Vec<CertInfo>,
    /// Optional stapled OCSP response for the leaf certificate.
    pub ocsp_response: Option<OcspResponse>,
    /// Embedded or TLS-extension Certificate Transparency SCT records.
    pub scts: Vec<SctRecord>,
}

/// Server `CertificateVerify` handshake message fields.
#[derive(Clone, Debug)]
pub struct CertificateVerifyMsg {
    /// Signature algorithm used over the transcript hash.
    pub scheme: SignatureScheme,
    /// Raw signature bytes (must be non-empty).
    pub signature: Vec<u8>,
}

/// Server `Finished` handshake message fields.
#[derive(Clone, Debug)]
pub struct FinishedMsg {
    /// 32-byte HMAC-SHA256 `verify_data`.
    pub verify_data: [u8; SHA256_LEN],
}

/// Server handshake messages processed by [`Tls13Client::process_server_message`].
#[derive(Clone, Debug)]
pub enum ServerHandshakeMessage {
    ServerHello(ServerHelloMsg),
    EncryptedExtensions(EncryptedExtensionsMsg),
    CertificateRequest(CertificateRequestMsg),
    Certificate(CertificateMsg),
    CertificateVerify(CertificateVerifyMsg),
    Finished(FinishedMsg),
}

impl ServerHandshakeMessage {
    fn kind_name(&self) -> &'static str {
        match self {
            Self::ServerHello(_) => "ServerHello",
            Self::EncryptedExtensions(_) => "EncryptedExtensions",
            Self::CertificateRequest(_) => "CertificateRequest",
            Self::Certificate(_) => "Certificate",
            Self::CertificateVerify(_) => "CertificateVerify",
            Self::Finished(_) => "Finished",
        }
    }
}

/// Action returned by [`Tls13Client::process_server_message`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeStep {
    /// Handshake still in progress; continue feeding server messages.
    Continue(Tls13State),
    /// Handshake completed; includes the client's `Finished.verify_data` MAC.
    Connected {
        client_finished_verify_data: [u8; SHA256_LEN],
        alpn: Option<AlpnProtocol>,
        cipher_suite: CipherSuite,
    },
}

/// Sans-I/O RFC 8446 TLS 1.3 client handshake state machine.
#[derive(Clone, Debug)]
pub struct Tls13Client {
    server_name: String,
    state: Tls13State,
    offered_ciphers: Vec<CipherSuite>,
    offered_alpn: Vec<AlpnProtocol>,
    selected_cipher: Option<CipherSuite>,
    negotiated_alpn: Option<AlpnProtocol>,
    transcript: Sha256,
    client_random: [u8; 32],
    cert_requested: bool,
    hrr_received: bool,
    // Key schedule state
    early_secret: [u8; SHA256_LEN],
    handshake_secret: [u8; SHA256_LEN],
    client_hs_traffic_secret: [u8; SHA256_LEN],
    server_hs_traffic_secret: [u8; SHA256_LEN],
    master_secret: [u8; SHA256_LEN],
    client_app_traffic_secret: [u8; SHA256_LEN],
    server_app_traffic_secret: [u8; SHA256_LEN],
    // 0-RTT early data state
    early_data_enabled: bool,
    early_data_accepted: bool,
    max_early_data_size: u32,
    early_data_bytes_sent: u32,
    early_data_psk: Option<[u8; SHA256_LEN]>,
    // Peer certificates received during handshake
    peer_chain: Vec<CertInfo>,
}

impl Tls13Client {
    /// Creates a new TLS 1.3 client in [`Tls13State::Start`].
    pub fn new(
        server_name: impl Into<String>,
        offered_ciphers: Vec<CipherSuite>,
        offered_alpn: Vec<AlpnProtocol>,
        client_random: [u8; 32],
    ) -> Self {
        let ciphers = if offered_ciphers.is_empty() {
            vec![
                CipherSuite::TlsAes128GcmSha256,
                CipherSuite::TlsChacha20Poly1305Sha256,
                CipherSuite::TlsAes256GcmSha384,
            ]
        } else {
            offered_ciphers
        };
        Self {
            server_name: server_name.into(),
            state: Tls13State::Start,
            offered_ciphers: ciphers,
            offered_alpn,
            selected_cipher: None,
            negotiated_alpn: None,
            transcript: Sha256::new(),
            client_random,
            cert_requested: false,
            hrr_received: false,
            early_secret: [0u8; SHA256_LEN],
            handshake_secret: [0u8; SHA256_LEN],
            client_hs_traffic_secret: [0u8; SHA256_LEN],
            server_hs_traffic_secret: [0u8; SHA256_LEN],
            master_secret: [0u8; SHA256_LEN],
            client_app_traffic_secret: [0u8; SHA256_LEN],
            server_app_traffic_secret: [0u8; SHA256_LEN],
            early_data_enabled: false,
            early_data_accepted: false,
            max_early_data_size: 0,
            early_data_bytes_sent: 0,
            early_data_psk: None,
            peer_chain: Vec::new(),
        }
    }

    /// Configures 0-RTT early data using a resumption PSK and ticket size budget.
    /// Must be called before [`start_handshake`](Self::start_handshake).
    pub fn enable_early_data(
        &mut self,
        resumption_psk: [u8; SHA256_LEN],
        max_early_data_size: u32,
    ) -> Result<(), TlsError> {
        if self.state != Tls13State::Start {
            return Err(TlsError::EarlyDataNotAvailable);
        }
        self.early_data_enabled = true;
        self.max_early_data_size = max_early_data_size;
        self.early_data_psk = Some(resumption_psk);
        Ok(())
    }

    /// Returns the current handshake state.
    #[inline]
    pub fn state(&self) -> Tls13State {
        self.state
    }

    /// Returns the negotiated ALPN protocol, if any.
    #[inline]
    pub fn negotiated_alpn(&self) -> Option<AlpnProtocol> {
        self.negotiated_alpn
    }

    /// Returns the negotiated cipher suite, if any.
    #[inline]
    pub fn selected_cipher(&self) -> Option<CipherSuite> {
        self.selected_cipher
    }

    /// Returns whether the server accepted 0-RTT early data.
    #[inline]
    pub fn early_data_accepted(&self) -> bool {
        self.early_data_accepted
    }

    /// Returns whether the server sent a `CertificateRequest`.
    #[inline]
    pub fn cert_requested(&self) -> bool {
        self.cert_requested
    }

    /// Returns the peer certificate chain received during the handshake.
    #[inline]
    pub fn peer_chain(&self) -> &[CertInfo] {
        &self.peer_chain
    }

    /// Returns the current SHA-256 transcript hash.
    #[inline]
    pub fn transcript_hash(&self) -> [u8; SHA256_LEN] {
        self.transcript.current_digest()
    }

    /// Returns the derived TLS 1.3 traffic secrets (valid once [`Tls13State::Connected`]).
    pub fn secrets(&self) -> Tls13Secrets {
        Tls13Secrets {
            early_secret: self.early_secret,
            handshake_secret: self.handshake_secret,
            client_handshake_traffic_secret: self.client_hs_traffic_secret,
            server_handshake_traffic_secret: self.server_hs_traffic_secret,
            master_secret: self.master_secret,
            client_application_traffic_secret: self.client_app_traffic_secret,
            server_application_traffic_secret: self.server_app_traffic_secret,
        }
    }

    /// Computes the expected server `Finished.verify_data` for the current transcript
    /// state (useful for test harnesses and peer verification).
    pub fn compute_server_finished_verify_data(&self) -> Result<[u8; SHA256_LEN], TlsError> {
        let finished_key = tls13_expand_label(
            &self.server_hs_traffic_secret,
            b"finished",
            &[],
            SHA256_LEN as u16,
        )?;
        let th = self.transcript.current_digest();
        Ok(hmac_sha256(&finished_key, &th))
    }

    /// Initiates the handshake, returning the serialized `ClientHello` handshake
    /// message bytes and transitioning `Start -> WaitServerHello`.
    pub fn start_handshake(&mut self, client_key_share: &[u8]) -> Result<Vec<u8>, TlsError> {
        if self.state != Tls13State::Start {
            return Err(TlsError::UnexpectedMessage {
                expected: Tls13State::Start,
                got: "ClientHello",
            });
        }

        // Initialize RFC 8446 §7.1 Early Secret: HKDF-Extract(0, PSK or 0)
        let psk = self.early_data_psk.unwrap_or([0u8; SHA256_LEN]);
        self.early_secret = hkdf_extract(&[0u8; SHA256_LEN], &psk);

        // Build deterministic ClientHello transcript framing
        let mut ch = Vec::with_capacity(64 + self.server_name.len() + client_key_share.len());
        ch.push(0x01); // HandshakeType::client_hello
        ch.extend_from_slice(&TLS_VERSION_1_3.to_be_bytes());
        ch.extend_from_slice(&self.client_random);
        ch.extend_from_slice(&(self.server_name.len() as u16).to_be_bytes());
        ch.extend_from_slice(self.server_name.as_bytes());
        ch.push(self.offered_ciphers.len() as u8);
        for c in &self.offered_ciphers {
            ch.extend_from_slice(&c.code().to_be_bytes());
        }
        ch.push(self.offered_alpn.len() as u8);
        for alpn in &self.offered_alpn {
            let b = alpn.as_bytes();
            ch.push(b.len() as u8);
            ch.extend_from_slice(b);
        }
        ch.extend_from_slice(&(client_key_share.len() as u16).to_be_bytes());
        ch.extend_from_slice(client_key_share);

        self.transcript.update(&ch);
        self.state = Tls13State::WaitServerHello;
        Ok(ch)
    }

    /// 0-RTT anti-replay guard (RFC 8446 §4.2.10 / RFC 8470).
    ///
    /// Permits early data ONLY while waiting for `ServerHello`, when 0-RTT is
    /// enabled, within `max_early_data_size`, and strictly for idempotent
    /// `GET` or `HEAD` HTTP methods. Rejects `POST`, `PUT`, `DELETE`, `PATCH`,
    /// and any other non-idempotent method with [`TlsError::EarlyDataMethodNotAllowed`].
    pub fn send_early_data(
        &mut self,
        http_method: &str,
        payload: &[u8],
    ) -> Result<Vec<u8>, TlsError> {
        if !self.early_data_enabled || self.state != Tls13State::WaitServerHello {
            return Err(TlsError::EarlyDataNotAvailable);
        }
        if http_method != "GET" && http_method != "HEAD" {
            return Err(TlsError::EarlyDataMethodNotAllowed);
        }
        let add_len = u32::try_from(payload.len()).map_err(|_| TlsError::EarlyDataLimitExceeded)?;
        let new_total = self
            .early_data_bytes_sent
            .checked_add(add_len)
            .ok_or(TlsError::EarlyDataLimitExceeded)?;
        if new_total > self.max_early_data_size {
            return Err(TlsError::EarlyDataLimitExceeded);
        }
        self.early_data_bytes_sent = new_total;
        Ok(payload.to_vec())
    }

    /// Processes the next server handshake message, enforcing strict RFC 8446
    /// message ordering, downgrade protection, and `Finished` MAC verification.
    pub fn process_server_message(
        &mut self,
        msg: ServerHandshakeMessage,
    ) -> Result<HandshakeStep, TlsError> {
        self.process_server_message_with_trust(msg, None, 0)
    }

    /// Processes the next server handshake message and, when `trust_roots` is
    /// `Some`, additionally verifies the server certificate chain, OCSP staple
    /// (if present), and CT SCTs upon receiving `Certificate`.
    pub fn process_server_message_with_trust(
        &mut self,
        msg: ServerHandshakeMessage,
        trust_roots: Option<&RootCaStore>,
        now: u64,
    ) -> Result<HandshakeStep, TlsError> {
        let res = self.step_inner(msg, trust_roots, now);
        if res.is_err() {
            self.state = Tls13State::Failed;
        }
        res
    }

    fn step_inner(
        &mut self,
        msg: ServerHandshakeMessage,
        trust_roots: Option<&RootCaStore>,
        now: u64,
    ) -> Result<HandshakeStep, TlsError> {
        match (self.state, msg) {
            (Tls13State::WaitServerHello, ServerHandshakeMessage::ServerHello(sh)) => {
                // RFC 8446 §4.1.3 downgrade sentinel check MUST run before version check
                let tail = &sh.random[24..32];
                if tail == TLS12_DOWNGRADE_SENTINEL || tail == TLS11_DOWNGRADE_SENTINEL {
                    return Err(TlsError::DowngradeDetected);
                }

                // Reject duplicate HelloRetryRequest
                if sh.random == HELLO_RETRY_REQUEST_RANDOM {
                    if self.hrr_received {
                        return Err(TlsError::DuplicateHandshakeMessage("HelloRetryRequest"));
                    }
                    self.hrr_received = true;
                    // Remain in WaitServerHello after synthetic HRR transcript fold
                    let ch1_hash = self.transcript.current_digest();
                    let mut new_transcript = Sha256::new();
                    new_transcript.update(&[254, 0, 0, SHA256_LEN as u8]);
                    new_transcript.update(&ch1_hash);
                    self.transcript = new_transcript;
                    return Ok(HandshakeStep::Continue(self.state));
                }

                if sh.negotiated_version != TLS_VERSION_1_3 {
                    return Err(TlsError::UnsupportedVersion(sh.negotiated_version));
                }

                if !self.offered_ciphers.contains(&sh.cipher_suite) {
                    return Err(TlsError::UnsupportedCipherSuite(sh.cipher_suite.code()));
                }

                // Update transcript with ServerHello framing
                let mut sh_wire = Vec::with_capacity(40 + sh.key_share.len());
                sh_wire.push(0x02); // HandshakeType::server_hello
                sh_wire.extend_from_slice(&sh.negotiated_version.to_be_bytes());
                sh_wire.extend_from_slice(&sh.random);
                sh_wire.extend_from_slice(&sh.cipher_suite.code().to_be_bytes());
                sh_wire.extend_from_slice(&(sh.key_share.len() as u16).to_be_bytes());
                sh_wire.extend_from_slice(&sh.key_share);
                self.transcript.update(&sh_wire);

                // RFC 8446 §7.1 Handshake Secret derivation
                let empty_hash = sha256(&[]);
                let derived = tls13_derive_secret(&self.early_secret, b"derived", &empty_hash)?;
                let shared_secret = sha256(&sh.key_share);
                self.handshake_secret = hkdf_extract(&derived, &shared_secret);

                let th = self.transcript.current_digest();
                self.client_hs_traffic_secret =
                    tls13_derive_secret(&self.handshake_secret, b"c hs traffic", &th)?;
                self.server_hs_traffic_secret =
                    tls13_derive_secret(&self.handshake_secret, b"s hs traffic", &th)?;

                self.selected_cipher = Some(sh.cipher_suite);
                self.state = Tls13State::WaitEncryptedExtensions;
                Ok(HandshakeStep::Continue(self.state))
            }

            (
                Tls13State::WaitEncryptedExtensions,
                ServerHandshakeMessage::EncryptedExtensions(ee),
            ) => {
                if let Some(alpn) = ee.alpn {
                    if !self.offered_alpn.contains(&alpn) {
                        return Err(TlsError::UnsupportedAlpn);
                    }
                    self.negotiated_alpn = Some(alpn);
                }
                if ee.early_data_accepted && !self.early_data_enabled {
                    return Err(TlsError::EarlyDataNotAvailable);
                }
                self.early_data_accepted = ee.early_data_accepted;

                let mut ee_wire = Vec::with_capacity(16);
                ee_wire.push(0x08); // HandshakeType::encrypted_extensions
                if let Some(alpn) = ee.alpn {
                    ee_wire.extend_from_slice(alpn.as_bytes());
                }
                ee_wire.push(u8::from(ee.early_data_accepted));
                self.transcript.update(&ee_wire);

                self.state = Tls13State::WaitCertOrCertReq;
                Ok(HandshakeStep::Continue(self.state))
            }

            (Tls13State::WaitCertOrCertReq, ServerHandshakeMessage::CertificateRequest(cr)) => {
                if self.cert_requested {
                    return Err(TlsError::DuplicateHandshakeMessage("CertificateRequest"));
                }
                self.cert_requested = true;
                let mut cr_wire = Vec::with_capacity(4 + cr.context.len());
                cr_wire.push(0x0d); // HandshakeType::certificate_request
                cr_wire.extend_from_slice(&(cr.context.len() as u16).to_be_bytes());
                cr_wire.extend_from_slice(&cr.context);
                self.transcript.update(&cr_wire);
                // Remain in WaitCertOrCertReq awaiting Certificate
                Ok(HandshakeStep::Continue(self.state))
            }

            (Tls13State::WaitCertOrCertReq, ServerHandshakeMessage::Certificate(cert_msg)) => {
                if cert_msg.chain.is_empty() {
                    return Err(TlsError::InvalidCertificateMessage);
                }

                if let Some(roots) = trust_roots {
                    verify_cert_chain(&cert_msg.chain, &self.server_name, now, roots)
                        .map_err(TlsError::TrustVerificationFailed)?;
                    if let Some(ocsp) = &cert_msg.ocsp_response {
                        verify_ocsp_and_ct(&cert_msg.chain[0], ocsp, &cert_msg.scts, now)
                            .map_err(TlsError::TrustVerificationFailed)?;
                    }
                }

                let mut cert_wire = Vec::with_capacity(64 * cert_msg.chain.len());
                cert_wire.push(0x0b); // HandshakeType::certificate
                for c in &cert_msg.chain {
                    cert_wire.extend_from_slice(&c.key_id);
                    cert_wire.extend_from_slice(c.subject.as_bytes());
                }
                self.transcript.update(&cert_wire);

                self.peer_chain = cert_msg.chain;
                self.state = Tls13State::WaitCertVerify;
                Ok(HandshakeStep::Continue(self.state))
            }

            (Tls13State::WaitCertVerify, ServerHandshakeMessage::CertificateVerify(cv)) => {
                if cv.signature.is_empty() {
                    return Err(TlsError::InvalidCertificateMessage);
                }
                let mut cv_wire = Vec::with_capacity(5 + cv.signature.len());
                cv_wire.push(0x0f); // HandshakeType::certificate_verify
                cv_wire.extend_from_slice(&cv.scheme.code().to_be_bytes());
                cv_wire.extend_from_slice(&(cv.signature.len() as u16).to_be_bytes());
                cv_wire.extend_from_slice(&cv.signature);
                self.transcript.update(&cv_wire);

                self.state = Tls13State::WaitFinished;
                Ok(HandshakeStep::Continue(self.state))
            }

            (Tls13State::WaitFinished, ServerHandshakeMessage::Finished(fin)) => {
                let expected = self.compute_server_finished_verify_data()?;
                if !ct_eq(&expected, &fin.verify_data) {
                    return Err(TlsError::FinishedVerifyFailed);
                }

                // Update transcript with server Finished
                let mut fin_wire = [0u8; 1 + SHA256_LEN];
                fin_wire[0] = 0x14; // HandshakeType::finished
                fin_wire[1..].copy_from_slice(&fin.verify_data);
                self.transcript.update(&fin_wire);

                // Derive Master Secret & Application Traffic Secrets (RFC 8446 §7.1)
                let empty_hash = sha256(&[]);
                let derived =
                    tls13_derive_secret(&self.handshake_secret, b"derived", &empty_hash)?;
                self.master_secret = hkdf_extract(&derived, &[0u8; SHA256_LEN]);

                let th_sf = self.transcript.current_digest();
                self.client_app_traffic_secret =
                    tls13_derive_secret(&self.master_secret, b"c ap traffic", &th_sf)?;
                self.server_app_traffic_secret =
                    tls13_derive_secret(&self.master_secret, b"s ap traffic", &th_sf)?;

                // Compute client Finished.verify_data
                let client_finished_key = tls13_expand_label(
                    &self.client_hs_traffic_secret,
                    b"finished",
                    &[],
                    SHA256_LEN as u16,
                )?;
                let client_verify_data = hmac_sha256(&client_finished_key, &th_sf);

                self.state = Tls13State::Connected;
                Ok(HandshakeStep::Connected {
                    client_finished_verify_data: client_verify_data,
                    alpn: self.negotiated_alpn,
                    cipher_suite: self
                        .selected_cipher
                        .unwrap_or(CipherSuite::TlsAes128GcmSha256),
                })
            }

            (state, msg) => Err(TlsError::UnexpectedMessage {
                expected: state,
                got: msg.kind_name(),
            }),
        }
    }
}

// ============================================================================
// Part 3: X.509 Hostname SAN Matcher, Chain Verifier, OCSP Stapling & CT SCTs
// ============================================================================

/// Maximum permitted X.509 certificate chain length (leaf + intermediates + root).
pub const MAX_CERT_CHAIN_LEN: usize = 10;

/// Minimum number of valid SCTs from distinct CT logs required for public web certs.
pub const MIN_DISTINCT_CT_LOGS: usize = 2;

/// Parsed X.509 certificate metadata used for chain and hostname verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertInfo {
    /// Subject distinguished name (e.g. `"CN=api.example.com"`).
    pub subject: String,
    /// Issuer distinguished name (must match parent's `subject`).
    pub issuer: String,
    /// Subject Alternative Name (SAN) DNS entries (RFC 5280 §4.2.1.6).
    pub san_dns_names: Vec<String>,
    /// Validity start (inclusive), Unix epoch seconds.
    pub not_before: u64,
    /// Validity end (inclusive), Unix epoch seconds.
    pub not_after: u64,
    /// BasicConstraints `cA` boolean flag (RFC 5280 §4.2.1.9).
    pub is_ca: bool,
    /// Optional BasicConstraints `pathLenConstraint`.
    pub path_len_constraint: Option<u8>,
    /// Subject Key Identifier / SHA-256 certificate key fingerprint.
    pub key_id: [u8; SHA256_LEN],
    /// Authority Key Identifier matching the issuing CA's `key_id`.
    pub authority_key_id: [u8; SHA256_LEN],
    /// Whether the certificate's cryptographic signature by its issuer verified.
    pub signature_valid: bool,
}

impl CertInfo {
    /// Returns `true` if `not_before <= now <= not_after`.
    #[inline]
    pub fn is_valid_at(&self, now: u64) -> bool {
        self.not_before <= self.not_after && now >= self.not_before && now <= self.not_after
    }

    /// Returns `true` if this certificate is self-issued (`subject == issuer`
    /// and `key_id == authority_key_id`).
    #[inline]
    pub fn is_self_issued(&self) -> bool {
        self.subject == self.issuer && self.key_id == self.authority_key_id
    }
}

/// Trust store holding trusted Root CA certificates.
#[derive(Clone, Debug, Default)]
pub struct RootCaStore {
    roots: Vec<CertInfo>,
}

impl RootCaStore {
    /// Creates an empty root CA store.
    pub fn new() -> Self {
        Self { roots: Vec::new() }
    }

    /// Adds a trusted Root CA certificate to the store.
    pub fn add_root(&mut self, root: CertInfo) {
        self.roots.push(root);
    }

    /// Returns the number of trusted roots in the store.
    #[inline]
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// Returns `true` if the store has no trusted roots.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// Finds a trusted root matching `subject` and `key_id`.
    pub fn find_root(&self, subject: &str, key_id: &[u8; SHA256_LEN]) -> Option<&CertInfo> {
        self.roots
            .iter()
            .find(|r| r.subject == subject && &r.key_id == key_id)
    }
}

/// Errors produced by X.509 chain, SAN, OCSP, and CT verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustError {
    /// Certificate chain was empty.
    EmptyChain,
    /// Certificate chain exceeded [`MAX_CERT_CHAIN_LEN`].
    ChainTooLong,
    /// Certificate is expired or not yet valid (`not_before <= now <= not_after` failed).
    CertificateExpiredOrNotYetValid,
    /// Leaf certificate has `is_ca == true` (not allowed for TLS server end-entity).
    LeafIsCa,
    /// An intermediate or root CA certificate lacks `BasicConstraints.is_ca == true`.
    IssuerNotCa,
    /// Intermediate CA count exceeded an ancestor CA's `pathLenConstraint`.
    PathLenConstraintExceeded,
    /// Certificate `issuer`/`authority_key_id` did not link to the next certificate.
    BrokenChainLink,
    /// Certificate signature did not verify.
    InvalidSignature,
    /// Leaf certificate SAN DNS names did not match the requested hostname.
    HostnameMismatch,
    /// Certificate chain did not terminate at a trusted root in [`RootCaStore`].
    UntrustedRoot,
    /// OCSP response signature was invalid.
    OcspInvalidSignature,
    /// OCSP response did not match the leaf certificate or its issuer.
    OcspCertMismatch,
    /// OCSP response reported the certificate as `Revoked`.
    CertificateRevoked,
    /// OCSP response reported `Unknown` status.
    OcspStatusUnknown,
    /// OCSP response failed freshness check (`this_update <= now <= next_update`).
    OcspExpiredOrNotYetValid,
    /// Fewer than [`MIN_DISTINCT_CT_LOGS`] valid SCTs from distinct CT logs were present.
    InsufficientCtLogs { found: usize, required: usize },
}

/// Normalizes a DNS name to lowercase ASCII, stripping a single trailing dot if
/// present, and validates RFC 1035 label syntax (non-empty labels, `<= 63` bytes
/// per label, `<= 253` bytes total).
fn normalize_dns_name(raw: &str) -> Option<String> {
    let trimmed = raw.strip_suffix('.').unwrap_or(raw);
    if trimmed.is_empty() || trimmed.len() > 253 {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len());
    for (idx, label) in trimmed.split('.').enumerate() {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if idx > 0 {
            out.push('.');
        }
        for b in label.bytes() {
            if !b.is_ascii() || b.is_ascii_control() || b == b' ' {
                return None;
            }
            out.push(b.to_ascii_lowercase() as char);
        }
    }
    Some(out)
}

/// Returns `true` if `host` looks like an IPv4 or IPv6 literal.
fn is_ip_literal(host: &str) -> bool {
    if host.contains(':') || (host.starts_with('[') && host.ends_with(']')) {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return parts.iter().all(|p| p.parse::<u8>().is_ok());
    }
    false
}

/// Exact RFC 6125 §6.4.3 / CA/B Forum SAN DNS hostname matcher.
///
/// Rules enforced:
/// - Case-insensitive ASCII comparison.
/// - Exact match when `pattern` contains no `*`.
/// - Wildcard `*` is permitted **only** as the complete leftmost label (`*.rest`),
///   never as a bare `*`, never in non-leftmost labels (`a.*.example.com`), never
///   as a partial label wildcard (`f*.example.com`), and never matching an IP literal.
/// - The suffix after `*.` MUST contain at least 2 labels (rejects TLD wildcards
///   such as `*.com`).
/// - `*.example.com` matches `api.example.com` (1 leftmost label), and **MUST NOT**
///   match `example.com` (0 labels) or `a.b.example.com` (2 labels).
pub fn match_san_dns(pattern: &str, hostname: &str) -> bool {
    let Some(pat) = normalize_dns_name(pattern) else {
        return false;
    };
    let Some(host) = normalize_dns_name(hostname) else {
        return false;
    };

    if !pat.contains('*') {
        return pat == host;
    }

    // Wildcard patterns must never match IP literals.
    if is_ip_literal(&host) {
        return false;
    }

    // Must start with "*." and contain no other '*' anywhere.
    let Some(suffix) = pat.strip_prefix("*.") else {
        return false;
    };
    if suffix.contains('*') {
        return false;
    }

    // Suffix must contain at least 2 labels (e.g., "example.com", NOT "com").
    if !suffix.contains('.') {
        return false;
    }

    // Hostname must be "<single-label>.<suffix>".
    let Some(prefix) = host.strip_suffix(suffix) else {
        return false;
    };
    let Some(left_label) = prefix.strip_suffix('.') else {
        return false;
    };

    // Leftmost label must be non-empty and a SINGLE label (no dots).
    !left_label.is_empty() && !left_label.contains('.')
}

/// Verifies an X.509 certificate chain (`chain[0]` = leaf) against `hostname`,
/// timestamp `now`, and trusted roots `roots`.
pub fn verify_cert_chain(
    chain: &[CertInfo],
    hostname: &str,
    now: u64,
    roots: &RootCaStore,
) -> Result<(), TrustError> {
    if chain.is_empty() {
        return Err(TrustError::EmptyChain);
    }
    if chain.len() > MAX_CERT_CHAIN_LEN {
        return Err(TrustError::ChainTooLong);
    }

    let leaf = &chain[0];
    if !leaf.is_valid_at(now) {
        return Err(TrustError::CertificateExpiredOrNotYetValid);
    }
    if leaf.is_ca {
        return Err(TrustError::LeafIsCa);
    }
    if !leaf.signature_valid {
        return Err(TrustError::InvalidSignature);
    }
    if !leaf
        .san_dns_names
        .iter()
        .any(|san| match_san_dns(san, hostname))
    {
        return Err(TrustError::HostnameMismatch);
    }

    // Verify intermediate links: chain[i-1] issued by chain[i]
    for i in 1..chain.len() {
        let child = &chain[i - 1];
        let issuer = &chain[i];

        if !issuer.is_valid_at(now) {
            return Err(TrustError::CertificateExpiredOrNotYetValid);
        }
        if !issuer.is_ca {
            return Err(TrustError::IssuerNotCa);
        }
        if !issuer.signature_valid {
            return Err(TrustError::InvalidSignature);
        }
        if child.issuer != issuer.subject || child.authority_key_id != issuer.key_id {
            return Err(TrustError::BrokenChainLink);
        }

        // Number of intermediate CA certificates below `issuer` (excluding leaf)
        let intermediate_cas_below = i - 1;
        if let Some(max_path_len) = issuer.path_len_constraint {
            if intermediate_cas_below > max_path_len as usize {
                return Err(TrustError::PathLenConstraintExceeded);
            }
        }
    }

    // Anchor check: either the top certificate is itself in `roots`, or its issuer is.
    let top = &chain[chain.len() - 1];
    if let Some(trusted_root) = roots.find_root(&top.subject, &top.key_id) {
        if !trusted_root.is_ca {
            return Err(TrustError::IssuerNotCa);
        }
        if !trusted_root.is_valid_at(now) {
            return Err(TrustError::CertificateExpiredOrNotYetValid);
        }
        return Ok(());
    }

    if let Some(trusted_root) = roots.find_root(&top.issuer, &top.authority_key_id) {
        if !trusted_root.is_ca {
            return Err(TrustError::IssuerNotCa);
        }
        if !trusted_root.is_valid_at(now) {
            return Err(TrustError::CertificateExpiredOrNotYetValid);
        }
        // Number of intermediate CAs below the root is `chain.len() - 1`
        let intermediate_cas_below = chain.len() - 1;
        if let Some(max_path_len) = trusted_root.path_len_constraint {
            if intermediate_cas_below > max_path_len as usize {
                return Err(TrustError::PathLenConstraintExceeded);
            }
        }
        return Ok(());
    }

    Err(TrustError::UntrustedRoot)
}

/// OCSP certificate status (RFC 6960 §4.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcspCertStatus {
    /// Certificate is not revoked.
    Good,
    /// Certificate has been revoked.
    Revoked {
        revoked_at: u64,
        reason: Option<u8>,
    },
    /// Responder has no information about the certificate.
    Unknown,
}

/// Stapled OCSP response (RFC 6960 / RFC 6066).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcspResponse {
    /// Key ID of the leaf certificate covered by this OCSP response.
    pub cert_key_id: [u8; SHA256_LEN],
    /// Key ID of the issuing CA.
    pub issuer_key_id: [u8; SHA256_LEN],
    /// Revocation status.
    pub status: OcspCertStatus,
    /// Freshness window start (Unix epoch seconds).
    pub this_update: u64,
    /// Freshness window end (Unix epoch seconds).
    pub next_update: u64,
    /// Whether the OCSP responder signature verified.
    pub signature_valid: bool,
}

/// RFC 6962 Certificate Transparency Signed Certificate Timestamp (SCT).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SctRecord {
    /// SCT format version (`0` for RFC 6962 v1).
    pub version: u8,
    /// 32-byte CT Log ID (SHA-256 of the log's public key).
    pub log_id: [u8; SHA256_LEN],
    /// Issuance timestamp in Unix epoch seconds.
    pub timestamp: u64,
    /// Key ID of the leaf certificate bound to this SCT.
    pub cert_key_id: [u8; SHA256_LEN],
    /// Whether the CT log signature over the SCT verified.
    pub signature_valid: bool,
}

/// Verifies a stapled [`OcspResponse`] and Certificate Transparency [`SctRecord`]s
/// for `leaf` at Unix timestamp `now`.
///
/// Enforces:
/// - OCSP signature validity, leaf/issuer key-ID binding, non-`Revoked` / non-`Unknown`
///   status, and freshness (`this_update <= now <= next_update`).
/// - At least `2` ([`MIN_DISTINCT_CT_LOGS`]) valid v1 SCTs bound to `leaf.key_id`
///   with `timestamp <= now` originating from **distinct** CT logs (`log_id`).
pub fn verify_ocsp_and_ct(
    leaf: &CertInfo,
    ocsp: &OcspResponse,
    scts: &[SctRecord],
    now: u64,
) -> Result<(), TrustError> {
    if !ocsp.signature_valid {
        return Err(TrustError::OcspInvalidSignature);
    }
    if ocsp.cert_key_id != leaf.key_id || ocsp.issuer_key_id != leaf.authority_key_id {
        return Err(TrustError::OcspCertMismatch);
    }
    match ocsp.status {
        OcspCertStatus::Good => {}
        OcspCertStatus::Revoked { .. } => return Err(TrustError::CertificateRevoked),
        OcspCertStatus::Unknown => return Err(TrustError::OcspStatusUnknown),
    }
    if ocsp.this_update > ocsp.next_update || now < ocsp.this_update || now > ocsp.next_update {
        return Err(TrustError::OcspExpiredOrNotYetValid);
    }

    let mut distinct_logs: Vec<[u8; SHA256_LEN]> = Vec::new();
    for sct in scts {
        if sct.version != 0 {
            continue;
        }
        if !sct.signature_valid {
            continue;
        }
        if sct.cert_key_id != leaf.key_id {
            continue;
        }
        if sct.timestamp > now {
            continue;
        }
        if !distinct_logs.contains(&sct.log_id) {
            distinct_logs.push(sct.log_id);
        }
    }

    if distinct_logs.len() < MIN_DISTINCT_CT_LOGS {
        return Err(TrustError::InsufficientCtLogs {
            found: distinct_logs.len(),
            required: MIN_DISTINCT_CT_LOGS,
        });
    }

    Ok(())
}

// ============================================================================
// Part 4: HSTS Preload & Dynamic Store (RFC 6797)
// ============================================================================

/// Built-in immutable HSTS preload origins (all enforce `includeSubDomains`).
pub const BUILTIN_HSTS_PRELOAD_HOSTS: &[&str] = &[
    "google.com",
    "github.com",
    "cloudflare.com",
    "mozilla.org",
    "wikipedia.org",
    "paypal.com",
    "stripe.com",
    "apple.com",
    "duckduckgo.com",
    "eff.org",
];

/// Parsed `Strict-Transport-Security` header policy (RFC 6797 §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HstsPolicy {
    /// Lifetime in seconds (`0` signals removal of dynamic HSTS state).
    pub max_age: u64,
    /// Whether policy applies to all subdomains.
    pub include_subdomains: bool,
    /// Whether the origin opted into browser HSTS preload lists.
    pub preload: bool,
}

/// Errors returned when parsing or applying an HSTS header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HstsError {
    /// Header was received over an insecure (`http://`) transport (RFC 6797 §8.1).
    InsecureTransport,
    /// Host was empty, invalid DNS, or an IP address literal (RFC 6797 §8.1.1).
    InvalidHost,
    /// Header syntax was malformed or missing the required `max-age` directive.
    MalformedHeader,
    /// A known directive appeared more than once (RFC 6797 §6.1).
    DuplicateDirective,
}

/// Parses an RFC 6797 `Strict-Transport-Security` header value.
///
/// Supports `max-age=<delta-seconds>` (unquoted or double-quoted),
/// `includeSubDomains`, `preload`, and ignores unknown extension directives.
pub fn parse_hsts_header(header: &str) -> Result<HstsPolicy, HstsError> {
    let mut max_age: Option<u64> = None;
    let mut include_subdomains = false;
    let mut preload = false;

    for raw_part in header.split(';') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, value) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (part, None),
        };

        if name.eq_ignore_ascii_case("max-age") {
            if max_age.is_some() {
                return Err(HstsError::DuplicateDirective);
            }
            let raw_val = value.ok_or(HstsError::MalformedHeader)?;
            let unquoted = if raw_val.len() >= 2
                && raw_val.starts_with('"')
                && raw_val.ends_with('"')
            {
                &raw_val[1..raw_val.len() - 1]
            } else {
                raw_val
            };
            if unquoted.is_empty() || !unquoted.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HstsError::MalformedHeader);
            }
            let parsed = unquoted
                .parse::<u64>()
                .map_err(|_| HstsError::MalformedHeader)?;
            max_age = Some(parsed);
        } else if name.eq_ignore_ascii_case("includesubdomains") {
            if include_subdomains {
                return Err(HstsError::DuplicateDirective);
            }
            if value.is_some() {
                return Err(HstsError::MalformedHeader);
            }
            include_subdomains = true;
        } else if name.eq_ignore_ascii_case("preload") {
            if preload {
                return Err(HstsError::DuplicateDirective);
            }
            if value.is_some() {
                return Err(HstsError::MalformedHeader);
            }
            preload = true;
        }
        // Unknown extension directives are ignored per RFC 6797 §6.1.
    }

    let max_age = max_age.ok_or(HstsError::MalformedHeader)?;
    Ok(HstsPolicy {
        max_age,
        include_subdomains,
        preload,
    })
}

/// Stored HSTS entry (preloaded or dynamically learned).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HstsEntry {
    /// Expiration Unix timestamp (`u64::MAX` for immutable preload entries).
    pub expires_at: u64,
    /// Whether this policy covers all subdomains.
    pub include_subdomains: bool,
    /// Whether the `preload` directive was present.
    pub preload_directive: bool,
    /// `true` for immutable built-in preload entries that cannot be removed by `max-age=0`.
    pub is_preloaded: bool,
}

/// RFC 6797 HSTS Preload & Dynamic Policy Store.
#[derive(Clone, Debug)]
pub struct HstsStore {
    entries: BTreeMap<String, HstsEntry>,
}

impl HstsStore {
    /// Creates an [`HstsStore`] pre-populated with [`BUILTIN_HSTS_PRELOAD_HOSTS`].
    pub fn new() -> Self {
        let mut store = Self::empty();
        for &host in BUILTIN_HSTS_PRELOAD_HOSTS {
            store.entries.insert(
                host.to_string(),
                HstsEntry {
                    expires_at: u64::MAX,
                    include_subdomains: true,
                    preload_directive: true,
                    is_preloaded: true,
                },
            );
        }
        store
    }

    /// Creates an empty [`HstsStore`] without built-in preload entries.
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Returns the number of entries currently in the store.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the store has no entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks up the exact entry for `host` (normalized).
    pub fn get(&self, host: &str) -> Option<&HstsEntry> {
        let norm = normalize_dns_name(host)?;
        self.entries.get(&norm)
    }

    /// Parses and applies a `Strict-Transport-Security` response header for `host`.
    ///
    /// Enforces RFC 6797 §8.1:
    /// - Rejects headers received over non-HTTPS transport (`!is_secure_transport`).
    /// - Rejects IP address literals.
    /// - Honors `max-age=0` removal for dynamic entries while preserving immutable
    ///   preloaded entries.
    pub fn apply_header(
        &mut self,
        host: &str,
        header_value: &str,
        is_secure_transport: bool,
        now: u64,
    ) -> Result<(), HstsError> {
        if !is_secure_transport {
            return Err(HstsError::InsecureTransport);
        }
        let norm = normalize_dns_name(host).ok_or(HstsError::InvalidHost)?;
        if is_ip_literal(&norm) {
            return Err(HstsError::InvalidHost);
        }

        let policy = parse_hsts_header(header_value)?;

        if policy.max_age == 0 {
            if let Some(existing) = self.entries.get(&norm) {
                if existing.is_preloaded {
                    // Immutable preload entries cannot be cleared by max-age=0.
                    return Ok(());
                }
            }
            self.entries.remove(&norm);
            return Ok(());
        }

        // Preserve immutability if already a preloaded host.
        if let Some(existing) = self.entries.get(&norm) {
            if existing.is_preloaded {
                return Ok(());
            }
        }

        self.entries.insert(
            norm,
            HstsEntry {
                expires_at: now.saturating_add(policy.max_age),
                include_subdomains: policy.include_subdomains,
                preload_directive: policy.preload,
                is_preloaded: false,
            },
        );
        Ok(())
    }

    /// Returns `true` if `host` is covered by an active HSTS policy at `now`
    /// (either via an exact match or an ancestor domain with `includeSubDomains`).
    pub fn is_hsts_host(&self, host: &str, now: u64) -> bool {
        let Some(norm) = normalize_dns_name(host) else {
            return false;
        };
        if is_ip_literal(&norm) {
            return false;
        }

        // Exact match check
        if let Some(entry) = self.entries.get(&norm) {
            if entry.is_preloaded || now < entry.expires_at {
                return true;
            }
        }

        // Superdomain walk checking `include_subdomains`
        let mut remainder = norm.as_str();
        while let Some((_, parent)) = remainder.split_once('.') {
            if let Some(entry) = self.entries.get(parent) {
                if entry.include_subdomains && (entry.is_preloaded || now < entry.expires_at) {
                    return true;
                }
            }
            remainder = parent;
        }

        false
    }

    /// Automatically upgrades an `http://` URL to `https://` if its host is
    /// protected by HSTS at `now` (stripping explicit `:80` default HTTP port).
    /// Returns the original URL unchanged if already `https://` or not HSTS-protected.
    pub fn upgrade_url(&self, url: &str, now: u64) -> String {
        if url.len() < 7 || !url.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
            return url.to_string();
        }
        let rest = &url[7..];
        let auth_end = rest
            .find(|c| c == '/' || c == '?' || c == '#')
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        let tail = &rest[auth_end..];

        // Strip optional userinfo@ if present
        let (userinfo_prefix, hostport) = match authority.rfind('@') {
            Some(idx) => (&authority[..=idx], &authority[idx + 1..]),
            None => ("", authority),
        };

        // Split host and optional :port (skip IPv6 bracketed hosts since HSTS ignores IPs)
        if hostport.starts_with('[') {
            return url.to_string();
        }
        let (host, port_opt) = match hostport.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        };

        if !self.is_hsts_host(host, now) {
            return url.to_string();
        }

        let mut upgraded = String::with_capacity(url.len() + 1);
        upgraded.push_str("https://");
        upgraded.push_str(userinfo_prefix);
        upgraded.push_str(host);
        if let Some(port) = port_opt {
            if port != "80" {
                upgraded.push(':');
                upgraded.push_str(port);
            }
        }
        upgraded.push_str(tail);
        upgraded
    }

    /// Removes all expired dynamic entries while keeping immutable preload entries.
    pub fn purge_expired(&mut self, now: u64) {
        self.entries
            .retain(|_, entry| entry.is_preloaded || now < entry.expires_at);
    }
}

impl Default for HstsStore {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn key_id(seed: u8) -> [u8; SHA256_LEN] {
        sha256(&[seed; 16])
    }

    fn make_root_cert() -> CertInfo {
        let kid = key_id(1);
        CertInfo {
            subject: "CN=SexOS Root CA".to_string(),
            issuer: "CN=SexOS Root CA".to_string(),
            san_dns_names: Vec::new(),
            not_before: 1_000,
            not_after: 100_000,
            is_ca: true,
            path_len_constraint: Some(1),
            key_id: kid,
            authority_key_id: kid,
            signature_valid: true,
        }
    }

    fn make_intermediate_cert(root: &CertInfo) -> CertInfo {
        CertInfo {
            subject: "CN=SexOS Intermediate CA".to_string(),
            issuer: root.subject.clone(),
            san_dns_names: Vec::new(),
            not_before: 1_000,
            not_after: 50_000,
            is_ca: true,
            path_len_constraint: Some(0),
            key_id: key_id(2),
            authority_key_id: root.key_id,
            signature_valid: true,
        }
    }

    fn make_leaf_cert(issuer: &CertInfo, sans: &[&str]) -> CertInfo {
        CertInfo {
            subject: "CN=api.example.com".to_string(),
            issuer: issuer.subject.clone(),
            san_dns_names: sans.iter().map(|s| (*s).to_string()).collect(),
            not_before: 2_000,
            not_after: 20_000,
            is_ca: false,
            path_len_constraint: None,
            key_id: key_id(3),
            authority_key_id: issuer.key_id,
            signature_valid: true,
        }
    }

    fn make_valid_ocsp(leaf: &CertInfo, now: u64) -> OcspResponse {
        OcspResponse {
            cert_key_id: leaf.key_id,
            issuer_key_id: leaf.authority_key_id,
            status: OcspCertStatus::Good,
            this_update: now - 100,
            next_update: now + 3_600,
            signature_valid: true,
        }
    }

    fn make_sct(leaf: &CertInfo, log_seed: u8, ts: u64) -> SctRecord {
        SctRecord {
            version: 0,
            log_id: key_id(log_seed),
            timestamp: ts,
            cert_key_id: leaf.key_id,
            signature_valid: true,
        }
    }

    #[test]
    fn test_sha256_and_tls13_expand_label() {
        // FIPS 180-4 known test vector: SHA-256("abc")
        let digest = sha256(b"abc");
        let expected: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
            0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
            0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
            0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected);

        // RFC 8446 §7.1 HKDF-Expand-Label deterministic derivation & domain separation
        let secret = sha256(b"handshake-secret");
        let th = sha256(b"transcript");
        let k1 = tls13_expand_label(&secret, b"key", &th, 16).unwrap();
        let k2 = tls13_expand_label(&secret, b"key", &th, 16).unwrap();
        let iv = tls13_expand_label(&secret, b"iv", &th, 12).unwrap();
        assert_eq!(k1.len(), 16);
        assert_eq!(k1, k2);
        assert_eq!(iv.len(), 12);
        assert_ne!(&k1[..12], &iv[..]);
    }

    #[test]
    fn test_tls13_happy_path_handshake_and_alpn_h2() {
        let root = make_root_cert();
        let inter = make_intermediate_cert(&root);
        let leaf = make_leaf_cert(&inter, &["*.example.com"]);
        let mut roots = RootCaStore::new();
        roots.add_root(root);

        let now = 10_000;
        let ocsp = make_valid_ocsp(&leaf, now);
        let scts = vec![make_sct(&leaf, 10, now - 50), make_sct(&leaf, 11, now - 40)];

        let mut client = Tls13Client::new(
            "api.example.com",
            vec![CipherSuite::TlsAes128GcmSha256, CipherSuite::TlsChacha20Poly1305Sha256],
            vec![AlpnProtocol::H2, AlpnProtocol::Http11],
            [0x11u8; 32],
        );
        assert_eq!(client.state(), Tls13State::Start);

        let ch = client.start_handshake(&[0xAA; 32]).unwrap();
        assert!(!ch.is_empty());
        assert_eq!(client.state(), Tls13State::WaitServerHello);

        // 1. ServerHello
        let step = client
            .process_server_message(ServerHandshakeMessage::ServerHello(ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: [0x22u8; 32],
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0xBB; 32],
            }))
            .unwrap();
        assert_eq!(step, HandshakeStep::Continue(Tls13State::WaitEncryptedExtensions));

        // 2. EncryptedExtensions negotiating ALPN h2
        let step = client
            .process_server_message(ServerHandshakeMessage::EncryptedExtensions(
                EncryptedExtensionsMsg {
                    alpn: Some(AlpnProtocol::H2),
                    early_data_accepted: false,
                },
            ))
            .unwrap();
        assert_eq!(step, HandshakeStep::Continue(Tls13State::WaitCertOrCertReq));
        assert_eq!(client.negotiated_alpn(), Some(AlpnProtocol::H2));

        // 3. Certificate (with full X.509 + OCSP + CT trust verification)
        let step = client
            .process_server_message_with_trust(
                ServerHandshakeMessage::Certificate(CertificateMsg {
                    chain: vec![leaf, inter],
                    ocsp_response: Some(ocsp),
                    scts,
                }),
                Some(&roots),
                now,
            )
            .unwrap();
        assert_eq!(step, HandshakeStep::Continue(Tls13State::WaitCertVerify));

        // 4. CertificateVerify
        let step = client
            .process_server_message(ServerHandshakeMessage::CertificateVerify(
                CertificateVerifyMsg {
                    scheme: SignatureScheme::EcdsaSecp256r1Sha256,
                    signature: vec![0x30, 0x44, 0x02, 0x20],
                },
            ))
            .unwrap();
        assert_eq!(step, HandshakeStep::Continue(Tls13State::WaitFinished));

        // 5. Server Finished
        let verify_data = client.compute_server_finished_verify_data().unwrap();
        let step = client
            .process_server_message(ServerHandshakeMessage::Finished(FinishedMsg { verify_data }))
            .unwrap();
        match step {
            HandshakeStep::Connected {
                client_finished_verify_data,
                alpn,
                cipher_suite,
            } => {
                assert_ne!(client_finished_verify_data, [0u8; 32]);
                assert_eq!(alpn, Some(AlpnProtocol::H2));
                assert_eq!(cipher_suite, CipherSuite::TlsAes128GcmSha256);
            }
            other => panic!("expected Connected, got {:?}", other),
        }
        assert_eq!(client.state(), Tls13State::Connected);
        assert_ne!(client.secrets().client_application_traffic_secret, [0u8; 32]);
    }

    #[test]
    fn test_tls13_downgrade_sentinel_rejected() {
        let mut client = Tls13Client::new(
            "example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x01u8; 32],
        );
        client.start_handshake(&[0x55; 32]).unwrap();

        // Inject RFC 8446 §4.1.3 TLS 1.2 downgrade sentinel `DOWNGRD\x01` in last 8 bytes
        let mut downgraded_random = [0x44u8; 32];
        downgraded_random[24..32].copy_from_slice(&TLS12_DOWNGRADE_SENTINEL);

        let err = client
            .process_server_message(ServerHandshakeMessage::ServerHello(ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: downgraded_random,
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0x66; 32],
            }))
            .unwrap_err();
        assert_eq!(err, TlsError::DowngradeDetected);
        assert_eq!(client.state(), Tls13State::Failed);
    }

    #[test]
    fn test_tls13_out_of_order_state_refusal() {
        let mut client = Tls13Client::new(
            "example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x02u8; 32],
        );
        client.start_handshake(&[0x55; 32]).unwrap();

        // Sending EncryptedExtensions before ServerHello MUST be refused
        let err = client
            .process_server_message(ServerHandshakeMessage::EncryptedExtensions(
                EncryptedExtensionsMsg {
                    alpn: Some(AlpnProtocol::H2),
                    early_data_accepted: false,
                },
            ))
            .unwrap_err();
        assert_eq!(
            err,
            TlsError::UnexpectedMessage {
                expected: Tls13State::WaitServerHello,
                got: "EncryptedExtensions",
            }
        );
        assert_eq!(client.state(), Tls13State::Failed);

        // Also test skipping CertificateVerify (jumping from WaitCertVerify -> Finished)
        let root = make_root_cert();
        let leaf = make_leaf_cert(&root, &["example.com"]);
        let mut client2 = Tls13Client::new(
            "example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x03u8; 32],
        );
        client2.start_handshake(&[0x55; 32]).unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::ServerHello(ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: [0x33u8; 32],
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0x77; 32],
            }))
            .unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::EncryptedExtensions(
                EncryptedExtensionsMsg {
                    alpn: Some(AlpnProtocol::H2),
                    early_data_accepted: false,
                },
            ))
            .unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::Certificate(CertificateMsg {
                chain: vec![leaf],
                ocsp_response: None,
                scts: Vec::new(),
            }))
            .unwrap();
        let err2 = client2
            .process_server_message(ServerHandshakeMessage::Finished(FinishedMsg {
                verify_data: [0u8; 32],
            }))
            .unwrap_err();
        assert_eq!(
            err2,
            TlsError::UnexpectedMessage {
                expected: Tls13State::WaitCertVerify,
                got: "Finished",
            }
        );
        assert_eq!(client2.state(), Tls13State::Failed);
    }

    #[test]
    fn test_tls13_0rtt_anti_replay_post_rejection() {
        let mut client = Tls13Client::new(
            "api.example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x09u8; 32],
        );
        client.enable_early_data([0xAB; 32], 1024).unwrap();
        client.start_handshake(&[0xCD; 32]).unwrap();

        // Idempotent GET and HEAD are allowed in 0-RTT early data
        assert!(client.send_early_data("GET", b"GET /status HTTP/1.1\r\n\r\n").is_ok());
        assert!(client.send_early_data("HEAD", b"HEAD /status HTTP/1.1\r\n\r\n").is_ok());

        // Non-idempotent POST / PUT / DELETE MUST be rejected
        assert_eq!(
            client.send_early_data("POST", b"POST /charge HTTP/1.1\r\n\r\n"),
            Err(TlsError::EarlyDataMethodNotAllowed)
        );
        assert_eq!(
            client.send_early_data("PUT", b"PUT /item HTTP/1.1\r\n\r\n"),
            Err(TlsError::EarlyDataMethodNotAllowed)
        );
        assert_eq!(
            client.send_early_data("DELETE", b"DELETE /item HTTP/1.1\r\n\r\n"),
            Err(TlsError::EarlyDataMethodNotAllowed)
        );
    }

    #[test]
    fn test_rfc6125_wildcard_san_matching() {
        // Valid single-label wildcard matches (case-insensitive)
        assert!(match_san_dns("*.example.com", "api.example.com"));
        assert!(match_san_dns("*.Example.COM", "API.example.com"));
        assert!(match_san_dns("exact.example.com", "exact.example.com"));

        // MUST NOT match apex domain (0 labels before suffix)
        assert!(!match_san_dns("*.example.com", "example.com"));
        // MUST NOT match multi-label subdomain
        assert!(!match_san_dns("*.example.com", "a.b.example.com"));
        // MUST NOT match bare wildcard or TLD wildcard
        assert!(!match_san_dns("*", "example.com"));
        assert!(!match_san_dns("*.com", "example.com"));
        // MUST NOT match partial label wildcards or non-leftmost wildcards
        assert!(!match_san_dns("f*.example.com", "foo.example.com"));
        assert!(!match_san_dns("a.*.example.com", "a.b.example.com"));
        // MUST NOT match empty leftmost label or IP literals
        assert!(!match_san_dns("*.example.com", ".example.com"));
        assert!(!match_san_dns("*.168.1.1", "192.168.1.1"));
    }

    #[test]
    fn test_x509_chain_verification_constraints() {
        let root = make_root_cert();
        let inter = make_intermediate_cert(&root);
        let leaf = make_leaf_cert(&inter, &["*.example.com"]);
        let mut roots = RootCaStore::new();
        roots.add_root(root.clone());

        // Valid chain passes
        assert_eq!(
            verify_cert_chain(&[leaf.clone(), inter.clone()], "api.example.com", 10_000, &roots),
            Ok(())
        );

        // Expired leaf rejected
        assert_eq!(
            verify_cert_chain(&[leaf.clone(), inter.clone()], "api.example.com", 25_000, &roots),
            Err(TrustError::CertificateExpiredOrNotYetValid)
        );

        // Intermediate without BasicConstraints is_ca=true rejected
        let mut bad_inter = inter.clone();
        bad_inter.is_ca = false;
        assert_eq!(
            verify_cert_chain(&[leaf.clone(), bad_inter], "api.example.com", 10_000, &roots),
            Err(TrustError::IssuerNotCa)
        );

        // Untrusted root rejected
        let empty_roots = RootCaStore::new();
        assert_eq!(
            verify_cert_chain(&[leaf, inter], "api.example.com", 10_000, &empty_roots),
            Err(TrustError::UntrustedRoot)
        );
    }

    #[test]
    fn test_ocsp_revoked_and_expired_rejection() {
        let root = make_root_cert();
        let leaf = make_leaf_cert(&root, &["api.example.com"]);
        let now = 10_000;
        let scts = vec![make_sct(&leaf, 20, now - 10), make_sct(&leaf, 21, now - 5)];

        // Valid Good OCSP + 2 distinct SCTs passes
        let good_ocsp = make_valid_ocsp(&leaf, now);
        assert_eq!(verify_ocsp_and_ct(&leaf, &good_ocsp, &scts, now), Ok(()));

        // Revoked OCSP rejected
        let mut revoked_ocsp = good_ocsp.clone();
        revoked_ocsp.status = OcspCertStatus::Revoked {
            revoked_at: now - 500,
            reason: Some(1),
        };
        assert_eq!(
            verify_ocsp_and_ct(&leaf, &revoked_ocsp, &scts, now),
            Err(TrustError::CertificateRevoked)
        );

        // Expired OCSP (now > next_update) rejected
        let mut expired_ocsp = good_ocsp.clone();
        expired_ocsp.next_update = now - 1;
        assert_eq!(
            verify_ocsp_and_ct(&leaf, &expired_ocsp, &scts, now),
            Err(TrustError::OcspExpiredOrNotYetValid)
        );

        // Not-yet-valid OCSP (now < this_update) rejected
        let mut future_ocsp = good_ocsp;
        future_ocsp.this_update = now + 10;
        future_ocsp.next_update = now + 100;
        assert_eq!(
            verify_ocsp_and_ct(&leaf, &future_ocsp, &scts, now),
            Err(TrustError::OcspExpiredOrNotYetValid)
        );
    }

    #[test]
    fn test_ct_requires_at_least_two_distinct_logs() {
        let root = make_root_cert();
        let leaf = make_leaf_cert(&root, &["api.example.com"]);
        let now = 10_000;
        let ocsp = make_valid_ocsp(&leaf, now);

        // Only 1 SCT -> rejected
        let one_sct = vec![make_sct(&leaf, 30, now - 10)];
        assert_eq!(
            verify_ocsp_and_ct(&leaf, &ocsp, &one_sct, now),
            Err(TrustError::InsufficientCtLogs {
                found: 1,
                required: 2,
            })
        );

        // 2 SCTs from the SAME CT log -> still only 1 distinct log -> rejected!
        let dup_log_scts = vec![
            make_sct(&leaf, 30, now - 20),
            make_sct(&leaf, 30, now - 10),
        ];
        assert_eq!(
            verify_ocsp_and_ct(&leaf, &ocsp, &dup_log_scts, now),
            Err(TrustError::InsufficientCtLogs {
                found: 1,
                required: 2,
            })
        );

        // 2 SCTs from distinct logs -> accepted
        let two_distinct = vec![
            make_sct(&leaf, 30, now - 20),
            make_sct(&leaf, 31, now - 10),
        ];
        assert_eq!(verify_ocsp_and_ct(&leaf, &ocsp, &two_distinct, now), Ok(()));
    }

    #[test]
    fn test_hsts_include_subdomains_and_http_to_https_upgrade() {
        let mut store = HstsStore::new();
        let now = 1_000_000;

        // Built-in preload upgrades both apex and subdomains automatically
        assert!(store.is_hsts_host("github.com", now));
        assert!(store.is_hsts_host("api.github.com", now));
        assert_eq!(
            store.upgrade_url("http://api.github.com/repos", now),
            "https://api.github.com/repos"
        );
        assert_eq!(
            store.upgrade_url("http://github.com:80/login?next=/", now),
            "https://github.com/login?next=/"
        );

        // Dynamic HSTS with includeSubDomains
        store
            .apply_header(
                "bank.example.org",
                "max-age=31536000; includeSubDomains; preload",
                true,
                now,
            )
            .unwrap();
        assert_eq!(
            store.upgrade_url("http://pay.bank.example.org/transfer", now + 100),
            "https://pay.bank.example.org/transfer"
        );
        // Unrelated host is NOT upgraded
        assert_eq!(
            store.upgrade_url("http://plain.example.net/index.html", now + 100),
            "http://plain.example.net/index.html"
        );
    }

    #[test]
    fn test_hsts_max_age_zero_and_preload_immutability() {
        let mut store = HstsStore::new();
        let now = 1_000_000;

        // Insecure transport header MUST be ignored
        assert_eq!(
            store.apply_header("dyn.example.com", "max-age=3600", false, now),
            Err(HstsError::InsecureTransport)
        );

        // Add dynamic entry, then remove with max-age=0
        store
            .apply_header("dyn.example.com", "max-age=3600; includeSubDomains", true, now)
            .unwrap();
        assert!(store.is_hsts_host("sub.dyn.example.com", now + 10));

        store
            .apply_header("dyn.example.com", "max-age=0", true, now + 20)
            .unwrap();
        assert!(!store.is_hsts_host("dyn.example.com", now + 20));
        assert!(!store.is_hsts_host("sub.dyn.example.com", now + 20));

        // Immutable preload entry MUST survive max-age=0
        store
            .apply_header("google.com", "max-age=0", true, now + 20)
            .unwrap();
        assert!(store.is_hsts_host("google.com", now + 20));
        assert!(store.is_hsts_host("mail.google.com", now + 20));
    }

    #[test]
    fn test_tls13_finished_tamper_and_unsupported_alpn_rejected() {
        // Unsupported ALPN rejected
        let mut client = Tls13Client::new(
            "example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::Http11],
            [0x05u8; 32],
        );
        client.start_handshake(&[0x12; 32]).unwrap();
        client
            .process_server_message(ServerHandshakeMessage::ServerHello(ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: [0x23u8; 32],
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0x34; 32],
            }))
            .unwrap();
        let err = client
            .process_server_message(ServerHandshakeMessage::EncryptedExtensions(
                EncryptedExtensionsMsg {
                    alpn: Some(AlpnProtocol::H3),
                    early_data_accepted: false,
                },
            ))
            .unwrap_err();
        assert_eq!(err, TlsError::UnsupportedAlpn);

        // Tampered server Finished MAC rejected
        let root = make_root_cert();
        let leaf = make_leaf_cert(&root, &["example.com"]);
        let mut client2 = Tls13Client::new(
            "example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x06u8; 32],
        );
        client2.start_handshake(&[0x12; 32]).unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::ServerHello(ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: [0x24u8; 32],
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0x35; 32],
            }))
            .unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::EncryptedExtensions(
                EncryptedExtensionsMsg {
                    alpn: Some(AlpnProtocol::H2),
                    early_data_accepted: false,
                },
            ))
            .unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::Certificate(CertificateMsg {
                chain: vec![leaf],
                ocsp_response: None,
                scts: Vec::new(),
            }))
            .unwrap();
        client2
            .process_server_message(ServerHandshakeMessage::CertificateVerify(
                CertificateVerifyMsg {
                    scheme: SignatureScheme::Ed25519,
                    signature: vec![0x99; 64],
                },
            ))
            .unwrap();
        let mut bad_verify = client2.compute_server_finished_verify_data().unwrap();
        bad_verify[0] ^= 0xFF;
        let err2 = client2
            .process_server_message(ServerHandshakeMessage::Finished(FinishedMsg {
                verify_data: bad_verify,
            }))
            .unwrap_err();
        assert_eq!(err2, TlsError::FinishedVerifyFailed);
        assert_eq!(client2.state(), Tls13State::Failed);
    }

    #[test]
    fn test_upgrade_url_with_multibyte_scheme_prefix_does_not_panic() {
        // Found by fuzz_http_cache_cors_csp_tls: `url[..7]` cut a multi-byte character.
        let store = HstsStore::new();
        assert_eq!(store.upgrade_url("http\u{e9}//x", 0), "http\u{e9}//x");
        assert_eq!(store.upgrade_url("\u{20ac}\u{20ac}\u{20ac}", 0), "\u{20ac}\u{20ac}\u{20ac}");
    }
}
