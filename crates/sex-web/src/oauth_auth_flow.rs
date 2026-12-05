// SPDX-License-Identifier: GPL-3.0-only
//! OAuth 2.0 + PKCE (RFC 7636), OIDC CSRF/Nonce Guard, W3C FedCM & Credential
//! Management API (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Provides:
//! - **RFC 7636 PKCE** ([`PkceChallenge`], [`generate_pkce_s256`], [`verify_pkce_s256`]):
//!   built-in FIPS 180-4 SHA-256 + RFC 4648 Base64URL (no padding) computing
//!   `code_challenge = BASE64URL(SHA256(code_verifier))`, enforcing verifier length
//!   `43..=128` characters from the RFC 7636 unreserved alphabet, and constant-time
//!   verification.
//! - **OAuth 2.0 / OIDC Auth Session State Machine** ([`OAuthFlowManager`],
//!   [`OAuthRequest`], [`OAuthCallback`]): enforces HTTPS redirect URIs (or
//!   `http://127.0.0.1` loopback), binds one-shot cryptographic `state` and OIDC
//!   `nonce` tokens with TTL expiration, and rejects mismatched `state`, replayed
//!   callbacks, or expired sessions.
//! - **W3C FedCM (Federated Credential Management)** ([`FedCmBroker`],
//!   [`IdentityProviderConfig`], [`FedCmAccount`], [`FedCmConsent`]): browser-mediated
//!   account chooser requiring explicit user or Collar consent before releasing an ID
//!   token to a Relying Party (`rp_origin`), with `auto_reauthn` silent sign-in gating
//!   and explicit `prevent_silent_access()` logout mediation.
//! - **Credential Management API** ([`CredentialVault`], [`CredentialKind`]):
//!   strict HTTPS origin-bound storage (`Password`, `Federated`, `PublicKeyPasskey`),
//!   `Silent`/`Optional`/`Required` mediation modes, and zero-plaintext `Debug`
//!   redaction.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Minimum RFC 7636 `code_verifier` length in characters.
pub const PKCE_VERIFIER_MIN_LEN: usize = 43;

/// Maximum RFC 7636 `code_verifier` length in characters.
pub const PKCE_VERIFIER_MAX_LEN: usize = 128;

/// Minimum recommended entropy bytes when deriving a PKCE verifier from raw bytes.
pub const PKCE_MIN_ENTROPY_BYTES: usize = 32;

/// Minimum required length for OAuth `state` and OIDC `nonce` tokens.
pub const MIN_CSRF_TOKEN_LEN: usize = 16;

/// Default OAuth authorization session TTL in milliseconds (5 minutes).
pub const DEFAULT_SESSION_TTL_MS: u64 = 300_000;

/// Maximum permitted OAuth authorization session TTL in milliseconds (15 minutes).
pub const MAX_SESSION_TTL_MS: u64 = 900_000;

/// Maximum number of consumed `state` tokens retained for replay detection.
pub const MAX_CONSUMED_STATES: usize = 1024;

// ===========================================================================
// 0. Cryptographic Primitives (FIPS 180-4 SHA-256, Base64URL, Constant-Time)
// ===========================================================================

/// FIPS 180-4 SHA-256 initial hash values (`H0..H7`).
const SHA256_IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// FIPS 180-4 SHA-256 round constants (`K[0..64]`).
const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
    0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
    0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
    0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
    0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

/// Incremental FIPS 180-4 SHA-256 hasher.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    /// Creates a new SHA-256 hasher initialized with FIPS 180-4 IV.
    pub fn new() -> Self {
        Self {
            state: SHA256_IV,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    /// Feeds bytes into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.buffer_len > 0 {
            let needed = 64 - self.buffer_len;
            let to_copy = data.len().min(needed);
            self.buffer[self.buffer_len..self.buffer_len + to_copy]
                .copy_from_slice(&data[..to_copy]);
            self.buffer_len += to_copy;
            data = &data[to_copy..];

            if self.buffer_len == 64 {
                let block = self.buffer;
                Self::compress(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }

        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    /// Finalizes the hash and returns the 32-byte digest.
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);

        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            for b in &mut self.buffer[self.buffer_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            Self::compress(&mut self.state, &block);
            self.buffer = [0u8; 64];
            self.buffer_len = 0;
        } else {
            for b in &mut self.buffer[self.buffer_len..56] {
                *b = 0;
            }
        }

        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.buffer;
        Self::compress(&mut self.state, &final_block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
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

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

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

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encodes `input` using RFC 4648 §5 Base64URL without `=` padding.
pub fn base64url_encode_no_pad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;

    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16)
            | ((input[i + 1] as u32) << 8)
            | (input[i + 2] as u32);
        out.push(BASE64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }

    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(BASE64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(BASE64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(BASE64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
    }

    out
}

/// Constant-time byte slice equality comparison.
///
/// Always compares every byte up to `min(a.len(), b.len())` and folds length
/// differences into the accumulator without short-circuiting on content mismatch.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let len = a.len().min(b.len());
    for i in 0..len {
        diff |= (a[i] ^ b[i]) as usize;
    }
    diff == 0
}

// ===========================================================================
// 1. RFC 7636 PKCE (Proof Key for Code Exchange)
// ===========================================================================

/// Supported PKCE challenge transformation method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkceMethod {
    /// `BASE64URL(SHA256(ASCII(code_verifier)))` (RFC 7636 §4.2).
    S256,
}

impl PkceMethod {
    /// Wire value for the `code_challenge_method` query parameter.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S256 => "S256",
        }
    }
}

/// Errors produced by PKCE and OAuth 2.0 / OIDC flow operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthError {
    /// `code_verifier` length outside RFC 7636 bounds (`43..=128`).
    InvalidVerifierLength { len: usize },
    /// `code_verifier` contains a character outside RFC 7636 unreserved set.
    InvalidVerifierCharacter { byte: u8, index: usize },
    /// Entropy slice is too short to derive a compliant verifier.
    InsufficientEntropy { len: usize, min_required: usize },
    /// `client_id` is empty or contains invalid characters.
    InvalidClientId,
    /// `authorization_endpoint` is not a valid HTTPS URL.
    InsecureAuthorizationEndpoint,
    /// `redirect_uri` is not HTTPS (and not `http://127.0.0.1` loopback), or has a fragment.
    InvalidRedirectUri,
    /// `state` token is too short or invalid.
    InvalidStateToken,
    /// `state` token is already active or was previously consumed.
    StateAlreadyUsed,
    /// OIDC `"openid"` scope requires a non-empty `nonce` token.
    MissingOidcNonce,
    /// `nonce` token is too short or invalid.
    InvalidNonceToken,
    /// `code_challenge` does not match `code_verifier`.
    PkceChallengeMismatch,
    /// Session TTL is zero or exceeds [`MAX_SESSION_TTL_MS`].
    InvalidTtl,
    /// Callback `state` does not match any pending session.
    StateMismatch,
    /// Callback `state` was already consumed (replay attempt).
    StateReplayed,
    /// Pending session has exceeded its TTL expiration.
    SessionExpired,
    /// Callback `redirect_uri` does not match the original request.
    RedirectUriMismatch,
    /// Callback omitted authorization `code`.
    MissingAuthorizationCode,
    /// OIDC ID token `nonce` did not match the session `nonce`.
    NonceMismatch,
    /// Authorization server returned an error response.
    ProviderError {
        error: String,
        description: Option<String>,
    },
}

/// Returns `true` if `b` is in the RFC 7636 §4.1 unreserved character set:
/// `ALPHA / DIGIT / "-" / "." / "_" / "~"`.
pub const fn is_pkce_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Validates a PKCE `code_verifier` against RFC 7636 §4.1 rules.
pub fn validate_pkce_verifier(verifier: &str) -> Result<(), OAuthError> {
    let bytes = verifier.as_bytes();
    if bytes.len() < PKCE_VERIFIER_MIN_LEN || bytes.len() > PKCE_VERIFIER_MAX_LEN {
        return Err(OAuthError::InvalidVerifierLength { len: bytes.len() });
    }
    for (index, &byte) in bytes.iter().enumerate() {
        if !is_pkce_unreserved(byte) {
            return Err(OAuthError::InvalidVerifierCharacter { byte, index });
        }
    }
    Ok(())
}

/// RFC 7636 PKCE challenge pair (`S256`).
///
/// The `code_verifier` secret is redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    code_verifier: String,
    /// Derived `BASE64URL(SHA256(code_verifier))` challenge string.
    pub code_challenge: String,
    /// Challenge transformation method (`S256`).
    pub method: PkceMethod,
}

impl PkceChallenge {
    /// Returns the secret `code_verifier` for token-endpoint redemption.
    pub fn code_verifier(&self) -> &str {
        &self.code_verifier
    }
}

impl fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("code_verifier", &"[REDACTED]")
            .field("code_challenge", &self.code_challenge)
            .field("method", &self.method)
            .finish()
    }
}

/// Generates an RFC 7636 `S256` [`PkceChallenge`] from a validated `code_verifier`.
pub fn generate_pkce_s256(code_verifier: &str) -> Result<PkceChallenge, OAuthError> {
    validate_pkce_verifier(code_verifier)?;
    let digest = sha256(code_verifier.as_bytes());
    let code_challenge = base64url_encode_no_pad(&digest);
    Ok(PkceChallenge {
        code_verifier: code_verifier.to_string(),
        code_challenge,
        method: PkceMethod::S256,
    })
}

/// Derives an RFC 7636 `S256` [`PkceChallenge`] from CSPRNG entropy bytes.
///
/// Requires at least 32 bytes (producing a 43-character Base64URL verifier) and
/// at most 96 bytes (producing a 128-character verifier).
pub fn generate_pkce_s256_from_entropy(entropy: &[u8]) -> Result<PkceChallenge, OAuthError> {
    if entropy.len() < PKCE_MIN_ENTROPY_BYTES {
        return Err(OAuthError::InsufficientEntropy {
            len: entropy.len(),
            min_required: PKCE_MIN_ENTROPY_BYTES,
        });
    }
    let verifier = base64url_encode_no_pad(entropy);
    generate_pkce_s256(&verifier)
}

/// Verifies `code_verifier` against `expected_challenge` using RFC 7636 `S256`
/// and constant-time equality comparison.
pub fn verify_pkce_s256(code_verifier: &str, expected_challenge: &str) -> bool {
    if validate_pkce_verifier(code_verifier).is_err() {
        return false;
    }
    let digest = sha256(code_verifier.as_bytes());
    let computed = base64url_encode_no_pad(&digest);
    constant_time_eq(computed.as_bytes(), expected_challenge.as_bytes())
}

// ===========================================================================
// 2. Origin & URI Validation Helpers
// ===========================================================================

/// Normalized strict HTTPS origin (`https://<lowercase-host>[:<non-default-port>]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HttpsOrigin {
    normalized: String,
}

impl HttpsOrigin {
    /// Parses and normalizes a strict HTTPS origin string.
    ///
    /// Rejects non-HTTPS schemes, userinfo (`@`), paths/queries/fragments,
    /// empty hosts, whitespace, or invalid ports. Strips default port `:443`.
    pub fn parse(input: &str) -> Option<Self> {
        let rest = input.strip_prefix("https://")?;
        if rest.is_empty()
            || rest.contains('/')
            || rest.contains('?')
            || rest.contains('#')
            || rest.contains('@')
            || rest.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return None;
        }

        let (host_raw, port_opt) = split_host_port(rest)?;
        if !is_valid_host(host_raw) {
            return None;
        }

        let host_lower = host_raw.to_ascii_lowercase();
        let normalized = match port_opt {
            None | Some(443) => format!("https://{host_lower}"),
            Some(port) => format!("https://{host_lower}:{port}"),
        };
        Some(Self { normalized })
    }

    /// Returns the normalized origin string.
    pub fn as_str(&self) -> &str {
        &self.normalized
    }
}

fn split_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = &authority[..=close];
        let rem = &authority[close + 1..];
        if rem.is_empty() {
            Some((host, None))
        } else if let Some(port_str) = rem.strip_prefix(':') {
            let port = parse_port(port_str)?;
            Some((host, Some(port)))
        } else {
            None
        }
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        let port = parse_port(port_str)?;
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn parse_port(port_str: &str) -> Option<u16> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(port)
}

fn is_valid_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        let inner = &host[1..host.len() - 1];
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.');
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// Validates an OAuth 2.0 `authorization_endpoint` URL (strictly `https://`, no fragment).
pub fn is_valid_https_url(url: &str) -> bool {
    if url.contains('#')
        || url.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    match split_host_port(authority) {
        Some((host, _)) => is_valid_host(host),
        None => false,
    }
}

/// Validates an OAuth 2.0 `redirect_uri`:
/// - Must have no fragment (`#`) and no whitespace/control characters (RFC 6749 §3.1.2).
/// - Must use `https://` with a valid host, OR loopback `http://127.0.0.1` (optional `:port`
///   and path/query) per RFC 8252 §7.3.
pub fn is_valid_redirect_uri(uri: &str) -> bool {
    if uri.contains('#')
        || uri.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    if is_valid_https_url(uri) {
        return true;
    }
    if let Some(rest) = uri.strip_prefix("http://") {
        let authority = rest.split(['/', '?']).next().unwrap_or("");
        if authority.contains('@') {
            return false;
        }
        if let Some((host, _port)) = split_host_port(authority) {
            return host == "127.0.0.1";
        }
    }
    false
}

/// Percent-encodes a query parameter component per RFC 3986 unreserved characters.
fn percent_encode_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if is_pkce_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn is_valid_csrf_token(token: &str) -> bool {
    token.len() >= MIN_CSRF_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b.is_ascii_whitespace())
}

// ===========================================================================
// 3. OAuth 2.0 / OIDC Auth Session State Machine
// ===========================================================================

/// Outbound OAuth 2.0 / OIDC authorization code + PKCE request.
///
/// The `pkce_verifier` secret is redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthRequest {
    /// Registered OAuth 2.0 client identifier.
    pub client_id: String,
    /// Authorization server HTTPS endpoint URL.
    pub authorization_endpoint: String,
    /// Redirect URI (`https://...` or `http://127.0.0.1...` loopback).
    pub redirect_uri: String,
    /// Requested OAuth/OIDC scopes (e.g., `["openid", "profile", "email"]`).
    pub scopes: Vec<String>,
    /// Cryptographic one-shot CSRF `state` token.
    pub state: String,
    /// Optional OIDC replay-protection `nonce` (required when `"openid"` scope is requested).
    pub nonce: Option<String>,
    /// RFC 7636 `S256` challenge paired with `pkce_verifier`.
    pub pkce_challenge: String,
    pkce_verifier: String,
    /// Session TTL in milliseconds.
    pub ttl_ms: u64,
}

impl OAuthRequest {
    /// Constructs a new [`OAuthRequest`] bound to a [`PkceChallenge`].
    pub fn new(
        client_id: impl Into<String>,
        authorization_endpoint: impl Into<String>,
        redirect_uri: impl Into<String>,
        scopes: Vec<String>,
        state: impl Into<String>,
        nonce: Option<String>,
        pkce: &PkceChallenge,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            authorization_endpoint: authorization_endpoint.into(),
            redirect_uri: redirect_uri.into(),
            scopes,
            state: state.into(),
            nonce,
            pkce_challenge: pkce.code_challenge.clone(),
            pkce_verifier: pkce.code_verifier().to_string(),
            ttl_ms: DEFAULT_SESSION_TTL_MS,
        }
    }

    /// Overrides the default session TTL in milliseconds.
    pub fn with_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ttl_ms = ttl_ms;
        self
    }

    /// Returns the bound PKCE `code_verifier`.
    pub fn pkce_verifier(&self) -> &str {
        &self.pkce_verifier
    }
}

impl fmt::Debug for OAuthRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthRequest")
            .field("client_id", &self.client_id)
            .field("authorization_endpoint", &self.authorization_endpoint)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("state", &self.state)
            .field("nonce", &self.nonce)
            .field("pkce_challenge", &self.pkce_challenge)
            .field("pkce_verifier", &"[REDACTED]")
            .field("ttl_ms", &self.ttl_ms)
            .finish()
    }
}

/// Inbound OAuth 2.0 / OIDC authorization redirect callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallback {
    /// Returned `state` query parameter.
    pub state: String,
    /// Returned authorization `code`, if authorization succeeded.
    pub code: Option<String>,
    /// Returned OAuth error code, if authorization failed.
    pub error: Option<String>,
    /// Optional human-readable error description from the provider.
    pub error_description: Option<String>,
    /// Exact redirect URI on which this callback was received.
    pub redirect_uri: String,
    /// OIDC `nonce` claim of an ID token delivered on the redirect itself
    /// (hybrid or implicit flows). The authorization-code flow returns no ID
    /// token here, so this is `None`; the nonce is then checked after the token
    /// exchange with [`VerifiedOAuthSession::verify_id_token_nonce`].
    pub id_token_nonce: Option<String>,
}

/// Verified one-shot OAuth/OIDC authorization session ready for token exchange.
///
/// Both `authorization_code` and `pkce_verifier` are redacted in [`fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedOAuthSession {
    /// Client ID bound to the session.
    pub client_id: String,
    /// Verified redirect URI.
    pub redirect_uri: String,
    /// Granted scopes originally requested.
    pub scopes: Vec<String>,
    /// OIDC nonce the session was started with. The ID token returned by the
    /// token exchange must carry it: see [`Self::verify_id_token_nonce`].
    expected_nonce: Option<String>,
    authorization_code: String,
    pkce_verifier: String,
    /// Monotonic timestamp (ms) at which the callback completed.
    pub completed_at_ms: u64,
}

impl VerifiedOAuthSession {
    /// Returns the authorization code for back-channel token exchange.
    pub fn authorization_code(&self) -> &str {
        &self.authorization_code
    }

    /// Returns the PKCE `code_verifier` for back-channel token exchange.
    pub fn pkce_verifier(&self) -> &str {
        &self.pkce_verifier
    }

    /// The OIDC nonce the session was started with, if any.
    pub fn expected_nonce(&self) -> Option<&str> {
        self.expected_nonce.as_deref()
    }

    /// Checks the `nonce` claim of the ID token obtained from the token
    /// exchange against the session's nonce (constant-time). A session started
    /// without a nonce accepts any value.
    pub fn verify_id_token_nonce(&self, id_token_nonce: Option<&str>) -> Result<(), OAuthError> {
        match (&self.expected_nonce, id_token_nonce) {
            (None, _) => Ok(()),
            (Some(expected), Some(got)) if constant_time_eq(expected.as_bytes(), got.as_bytes()) => Ok(()),
            (Some(_), _) => Err(OAuthError::NonceMismatch),
        }
    }
}

impl fmt::Debug for VerifiedOAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedOAuthSession")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("scopes", &self.scopes)
            .field("expected_nonce", &self.expected_nonce)
            .field("authorization_code", &"[REDACTED]")
            .field("pkce_verifier", &"[REDACTED]")
            .field("completed_at_ms", &self.completed_at_ms)
            .finish()
    }
}

#[derive(Clone)]
struct PendingOAuthSession {
    client_id: String,
    redirect_uri: String,
    scopes: Vec<String>,
    nonce: Option<String>,
    pkce_verifier: String,
    expires_at_ms: u64,
}

/// OAuth 2.0 + PKCE / OIDC authorization session state machine.
///
/// Tracks pending authorization requests with TTL expiration and records consumed
/// `state` tokens to reject CSRF mismatches, expired flows, and callback replays.
#[derive(Default)]
pub struct OAuthFlowManager {
    pending: BTreeMap<String, PendingOAuthSession>,
    consumed_states: BTreeSet<String>,
    consumed_order: Vec<String>,
}

impl OAuthFlowManager {
    /// Creates an empty [`OAuthFlowManager`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently pending (unconsumed) authorization sessions.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Starts an OAuth 2.0 / OIDC authorization flow and returns the constructed
    /// authorization request URL.
    pub fn begin_flow(
        &mut self,
        request: OAuthRequest,
        now_ms: u64,
    ) -> Result<String, OAuthError> {
        if request.client_id.is_empty()
            || request
                .client_id
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(OAuthError::InvalidClientId);
        }
        if !is_valid_https_url(&request.authorization_endpoint) {
            return Err(OAuthError::InsecureAuthorizationEndpoint);
        }
        if !is_valid_redirect_uri(&request.redirect_uri) {
            return Err(OAuthError::InvalidRedirectUri);
        }
        if !is_valid_csrf_token(&request.state) {
            return Err(OAuthError::InvalidStateToken);
        }
        if self.pending.contains_key(&request.state)
            || self.consumed_states.contains(&request.state)
        {
            return Err(OAuthError::StateAlreadyUsed);
        }
        if request.ttl_ms == 0 || request.ttl_ms > MAX_SESSION_TTL_MS {
            return Err(OAuthError::InvalidTtl);
        }
        if !verify_pkce_s256(&request.pkce_verifier, &request.pkce_challenge) {
            return Err(OAuthError::PkceChallengeMismatch);
        }

        let requires_oidc_nonce = request.scopes.iter().any(|s| s == "openid");
        match &request.nonce {
            Some(nonce) => {
                if !is_valid_csrf_token(nonce) {
                    return Err(OAuthError::InvalidNonceToken);
                }
            }
            None if requires_oidc_nonce => return Err(OAuthError::MissingOidcNonce),
            None => {}
        }

        let sep = if request.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        let scope_joined = request.scopes.join(" ");
        let mut auth_url = format!(
            "{}{}response_type=code&client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method={}",
            request.authorization_endpoint,
            sep,
            percent_encode_component(&request.client_id),
            percent_encode_component(&request.redirect_uri),
            percent_encode_component(&request.state),
            percent_encode_component(&request.pkce_challenge),
            PkceMethod::S256.as_str(),
        );
        if !scope_joined.is_empty() {
            auth_url.push_str("&scope=");
            auth_url.push_str(&percent_encode_component(&scope_joined));
        }
        if let Some(ref nonce) = request.nonce {
            auth_url.push_str("&nonce=");
            auth_url.push_str(&percent_encode_component(nonce));
        }

        let expires_at_ms = now_ms.saturating_add(request.ttl_ms);
        self.pending.insert(
            request.state,
            PendingOAuthSession {
                client_id: request.client_id,
                redirect_uri: request.redirect_uri,
                scopes: request.scopes,
                nonce: request.nonce,
                pkce_verifier: request.pkce_verifier,
                expires_at_ms,
            },
        );

        Ok(auth_url)
    }

    /// Validates an incoming [`OAuthCallback`] against pending sessions.
    ///
    /// Enforces one-shot `state` consumption, TTL expiration, redirect URI binding,
    /// and constant-time OIDC `nonce` verification of an ID token delivered on the
    /// redirect. Without one (the code flow), call
    /// [`VerifiedOAuthSession::verify_id_token_nonce`] after the token exchange.
    pub fn complete_callback(
        &mut self,
        callback: &OAuthCallback,
        now_ms: u64,
    ) -> Result<VerifiedOAuthSession, OAuthError> {
        if self.consumed_states.contains(&callback.state) {
            return Err(OAuthError::StateReplayed);
        }

        // Locate pending session using constant-time state comparison.
        let matched_key = self
            .pending
            .keys()
            .find(|k| constant_time_eq(k.as_bytes(), callback.state.as_bytes()))
            .cloned();

        let Some(state_key) = matched_key else {
            return Err(OAuthError::StateMismatch);
        };

        let Some(session) = self.pending.remove(&state_key) else {
            return Err(OAuthError::StateMismatch);
        };

        if now_ms > session.expires_at_ms {
            self.record_consumed(state_key);
            return Err(OAuthError::SessionExpired);
        }

        if callback.redirect_uri != session.redirect_uri {
            // Re-insert? No: fail closed and consume the state to prevent probing.
            self.record_consumed(state_key);
            return Err(OAuthError::RedirectUriMismatch);
        }

        self.record_consumed(state_key);

        if let Some(ref error) = callback.error {
            return Err(OAuthError::ProviderError {
                error: error.clone(),
                description: callback.error_description.clone(),
            });
        }

        let Some(ref code) = callback.code else {
            return Err(OAuthError::MissingAuthorizationCode);
        };
        if code.is_empty() {
            return Err(OAuthError::MissingAuthorizationCode);
        }

        // An ID token on the redirect (hybrid/implicit) is checked now. In the
        // code flow there is none yet: the expected nonce travels in the
        // verified session and is checked after the token exchange.
        if let Some(ref got) = callback.id_token_nonce {
            match session.nonce {
                Some(ref expected) if constant_time_eq(expected.as_bytes(), got.as_bytes()) => {}
                _ => return Err(OAuthError::NonceMismatch),
            }
        }

        Ok(VerifiedOAuthSession {
            client_id: session.client_id,
            redirect_uri: session.redirect_uri,
            scopes: session.scopes,
            expected_nonce: session.nonce,
            authorization_code: code.clone(),
            pkce_verifier: session.pkce_verifier,
            completed_at_ms: now_ms,
        })
    }

    /// Removes all pending sessions whose TTL has elapsed at `now_ms`.
    pub fn prune_expired(&mut self, now_ms: u64) -> usize {
        let expired_keys: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, s)| now_ms > s.expires_at_ms)
            .map(|(k, _)| k.clone())
            .collect();
        let count = expired_keys.len();
        for key in expired_keys {
            self.pending.remove(&key);
            self.record_consumed(key);
        }
        count
    }

    fn record_consumed(&mut self, state: String) {
        if self.consumed_states.insert(state.clone()) {
            self.consumed_order.push(state);
            if self.consumed_order.len() > MAX_CONSUMED_STATES {
                let oldest = self.consumed_order.remove(0);
                self.consumed_states.remove(&oldest);
            }
        }
    }
}

// ===========================================================================
// 4. Shared Credential Mediation Mode
// ===========================================================================

/// W3C Credential Management / FedCM mediation requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialMediation {
    /// Never prompt the user; succeed only when silent access is permitted and unambiguous.
    Silent,
    /// Allow silent access when permitted, otherwise require explicit user consent.
    #[default]
    Optional,
    /// Always require explicit user or Collar consent, ignoring silent re-authentication.
    Required,
}

// ===========================================================================
// 5. W3C FedCM (Federated Credential Management)
// ===========================================================================

/// Errors returned by [`FedCmBroker`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FedCmError {
    /// Relying Party origin is not a valid HTTPS origin.
    InvalidRpOrigin,
    /// Identity Provider origin is not a valid HTTPS origin.
    InvalidIdpOrigin,
    /// IdP `config_url` is not HTTPS or does not match `idp_origin`.
    InvalidConfigUrl,
    /// `client_id` is empty.
    InvalidClientId,
    /// No accounts are registered for the requested IdP (or none match `login_hint`).
    NoMatchingAccounts,
    /// Explicit user or Collar consent is required before releasing an ID token.
    ConsentRequired,
    /// Silent auto-reauthentication was blocked by `prevent_silent_access()`.
    SilentAccessPrevented,
    /// User or Collar explicitly denied the FedCM request.
    UserDenied,
    /// Consented `account_id` was not found in the IdP's account list.
    UnknownAccount,
}

/// W3C FedCM Identity Provider configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityProviderConfig {
    /// Strict HTTPS origin of the Identity Provider.
    pub idp_origin: String,
    /// Same-origin HTTPS URL of the IdP's `fedcm.json` config endpoint.
    pub config_url: String,
    /// Relying Party's client identifier registered with the IdP.
    pub client_id: String,
    /// Optional OIDC nonce bound into the issued ID token.
    pub nonce: Option<String>,
    /// Optional hint to filter candidate accounts (e.g., email or account ID).
    pub login_hint: Option<String>,
}

/// Account entry returned by a FedCM IdP accounts endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FedCmAccount {
    /// Stable IdP-assigned account identifier.
    pub account_id: String,
    /// Account email address.
    pub email: String,
    /// Display name.
    pub name: String,
    /// Optional given name.
    pub given_name: Option<String>,
    /// Optional avatar picture URL.
    pub picture_url: Option<String>,
    /// Relying Party `client_id`s for which this account is a returning user.
    pub approved_clients: Vec<String>,
}

/// Explicit user or Collar consent decision for a FedCM account-chooser prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FedCmConsent {
    /// User or Collar dismissed/denied the chooser.
    Denied,
    /// User interactively selected `account_id` in the browser chooser.
    UserApproved { account_id: String },
    /// Collar security gate approved releasing `account_id` under `policy_id`.
    CollarApproved {
        account_id: String,
        policy_id: String,
    },
}

/// FedCM token request from a Relying Party (`rp_origin`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FedCmRequest {
    /// Relying Party strict HTTPS origin.
    pub rp_origin: String,
    /// Identity Provider configuration.
    pub provider: IdentityProviderConfig,
    /// Mediation requirement (`Silent`, `Optional`, `Required`).
    pub mediation: CredentialMediation,
    /// Whether the RP requests silent auto-reauthentication for returning users.
    pub auto_reauthn: bool,
}

/// FedCM ID token assertion released to a Relying Party.
///
/// The `id_token` secret is redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct FedCmTokenAssertion {
    /// Normalized Relying Party HTTPS origin.
    pub rp_origin: String,
    /// Normalized Identity Provider HTTPS origin.
    pub idp_origin: String,
    /// Selected account identifier.
    pub account_id: String,
    id_token: String,
    /// `true` if released via `auto_reauthn` without an interactive prompt.
    pub was_auto_reauthn: bool,
}

impl FedCmTokenAssertion {
    /// Returns the issued ID token string.
    pub fn id_token(&self) -> &str {
        &self.id_token
    }
}

impl fmt::Debug for FedCmTokenAssertion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FedCmTokenAssertion")
            .field("rp_origin", &self.rp_origin)
            .field("idp_origin", &self.idp_origin)
            .field("account_id", &self.account_id)
            .field("id_token", &"[REDACTED]")
            .field("was_auto_reauthn", &self.was_auto_reauthn)
            .finish()
    }
}

/// Browser-mediated W3C FedCM broker.
///
/// Mediates account discovery, enforces explicit user/Collar consent before
/// releasing an ID token to `rp_origin`, gates `auto_reauthn` silent sign-in,
/// and honors `prevent_silent_access()` logout mediation.
#[derive(Default)]
pub struct FedCmBroker {
    /// Normalized `idp_origin` -> IdP accounts.
    idp_accounts: BTreeMap<String, Vec<FedCmAccount>>,
    /// `(rp_origin, idp_origin)` -> last signed-in `account_id` (returning user state).
    returning_sessions: BTreeMap<(String, String), String>,
    /// Normalized `rp_origin`s for which `prevent_silent_access()` is active.
    silent_access_prevented: BTreeSet<String>,
}

impl FedCmBroker {
    /// Creates a new empty [`FedCmBroker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces the account list for an Identity Provider origin.
    pub fn register_provider_accounts(
        &mut self,
        idp_origin: &str,
        accounts: Vec<FedCmAccount>,
    ) -> Result<(), FedCmError> {
        let origin = HttpsOrigin::parse(idp_origin).ok_or(FedCmError::InvalidIdpOrigin)?;
        self.idp_accounts.insert(origin.as_str().to_string(), accounts);
        Ok(())
    }

    /// Activates logout mediation (`navigator.credentials.preventSilentAccess()`)
    /// for `rp_origin`, blocking subsequent `auto_reauthn` silent sign-in until
    /// an explicit interactive user/Collar consent succeeds.
    pub fn prevent_silent_access(&mut self, rp_origin: &str) -> Result<(), FedCmError> {
        let origin = HttpsOrigin::parse(rp_origin).ok_or(FedCmError::InvalidRpOrigin)?;
        self.silent_access_prevented.insert(origin.as_str().to_string());
        Ok(())
    }

    /// Returns `true` if silent access is currently prevented for `rp_origin`.
    pub fn is_silent_access_prevented(&self, rp_origin: &str) -> bool {
        HttpsOrigin::parse(rp_origin)
            .map(|o| self.silent_access_prevented.contains(o.as_str()))
            .unwrap_or(true)
    }

    /// Lists candidate accounts for `req` (filtered by `login_hint` if provided)
    /// so the browser/Collar UI can render the account chooser.
    pub fn candidate_accounts<'a>(
        &'a self,
        req: &FedCmRequest,
    ) -> Result<Vec<&'a FedCmAccount>, FedCmError> {
        let (_, idp_origin) = Self::validate_request(req)?;
        let accounts = self
            .idp_accounts
            .get(idp_origin.as_str())
            .ok_or(FedCmError::NoMatchingAccounts)?;

        let filtered: Vec<&FedCmAccount> = accounts
            .iter()
            .filter(|acct| match &req.provider.login_hint {
                Some(hint) => acct.email == *hint || acct.account_id == *hint,
                None => true,
            })
            .collect();

        if filtered.is_empty() {
            return Err(FedCmError::NoMatchingAccounts);
        }
        Ok(filtered)
    }

    /// Executes a FedCM token request with optional explicit user/Collar consent.
    ///
    /// - When `consent` is `Some(FedCmConsent::Denied)`, fails with [`FedCmError::UserDenied`].
    /// - When `consent` is `Some(UserApproved | CollarApproved)`, verifies the chosen
    ///   account belongs to `idp_origin`, clears `prevent_silent_access` for `rp_origin`,
    ///   records the returning-user session, and releases an ID token assertion.
    /// - When `consent` is `None`, succeeds ONLY via `auto_reauthn` when:
    ///   1. `req.auto_reauthn` is `true`,
    ///   2. `req.mediation != CredentialMediation::Required`,
    ///   3. `prevent_silent_access` is NOT active for `rp_origin`, and
    ///   4. A returning account for `(rp_origin, idp_origin)` exists among the
    ///      candidate accounts and lists `req.provider.client_id` in `approved_clients`.
    pub fn request_token(
        &mut self,
        req: &FedCmRequest,
        consent: Option<&FedCmConsent>,
    ) -> Result<FedCmTokenAssertion, FedCmError> {
        let (rp_origin, idp_origin) = Self::validate_request(req)?;
        let rp_key = rp_origin.as_str().to_string();
        let idp_key = idp_origin.as_str().to_string();

        let accounts = self
            .idp_accounts
            .get(&idp_key)
            .ok_or(FedCmError::NoMatchingAccounts)?;

        let candidates: Vec<FedCmAccount> = accounts
            .iter()
            .filter(|acct| match &req.provider.login_hint {
                Some(hint) => acct.email == *hint || acct.account_id == *hint,
                None => true,
            })
            .cloned()
            .collect();

        if candidates.is_empty() {
            return Err(FedCmError::NoMatchingAccounts);
        }

        match consent {
            Some(FedCmConsent::Denied) => Err(FedCmError::UserDenied),
            Some(
                FedCmConsent::UserApproved { account_id }
                | FedCmConsent::CollarApproved { account_id, .. },
            ) => {
                let selected = candidates
                    .iter()
                    .find(|a| a.account_id == *account_id)
                    .ok_or(FedCmError::UnknownAccount)?;

                self.silent_access_prevented.remove(&rp_key);
                self.returning_sessions
                    .insert((rp_key.clone(), idp_key.clone()), selected.account_id.clone());

                let id_token = Self::mint_bound_assertion(
                    &rp_key,
                    &idp_key,
                    &req.provider.client_id,
                    &selected.account_id,
                    req.provider.nonce.as_deref(),
                );
                Ok(FedCmTokenAssertion {
                    rp_origin: rp_key,
                    idp_origin: idp_key,
                    account_id: selected.account_id.clone(),
                    id_token,
                    was_auto_reauthn: false,
                })
            }
            None => {
                if !req.auto_reauthn || req.mediation == CredentialMediation::Required {
                    return Err(FedCmError::ConsentRequired);
                }
                if self.silent_access_prevented.contains(&rp_key) {
                    return Err(FedCmError::SilentAccessPrevented);
                }

                let returning_id = self
                    .returning_sessions
                    .get(&(rp_key.clone(), idp_key.clone()))
                    .ok_or(FedCmError::ConsentRequired)?;

                let returning_acct = candidates
                    .iter()
                    .find(|a| {
                        a.account_id == *returning_id
                            && a.approved_clients
                                .iter()
                                .any(|c| c == &req.provider.client_id)
                    })
                    .ok_or(FedCmError::ConsentRequired)?;

                let id_token = Self::mint_bound_assertion(
                    &rp_key,
                    &idp_key,
                    &req.provider.client_id,
                    &returning_acct.account_id,
                    req.provider.nonce.as_deref(),
                );
                Ok(FedCmTokenAssertion {
                    rp_origin: rp_key,
                    idp_origin: idp_key,
                    account_id: returning_acct.account_id.clone(),
                    id_token,
                    was_auto_reauthn: true,
                })
            }
        }
    }

    fn validate_request(req: &FedCmRequest) -> Result<(HttpsOrigin, HttpsOrigin), FedCmError> {
        let rp_origin = HttpsOrigin::parse(&req.rp_origin).ok_or(FedCmError::InvalidRpOrigin)?;
        let idp_origin =
            HttpsOrigin::parse(&req.provider.idp_origin).ok_or(FedCmError::InvalidIdpOrigin)?;

        if !is_valid_https_url(&req.provider.config_url) {
            return Err(FedCmError::InvalidConfigUrl);
        }
        // Verify config_url shares the exact normalized IdP origin.
        let config_authority = req
            .provider
            .config_url
            .strip_prefix("https://")
            .and_then(|rest| rest.split(['/', '?']).next())
            .unwrap_or("");
        let config_origin = HttpsOrigin::parse(&format!("https://{config_authority}"))
            .ok_or(FedCmError::InvalidConfigUrl)?;
        if config_origin != idp_origin {
            return Err(FedCmError::InvalidConfigUrl);
        }

        if req.provider.client_id.is_empty() {
            return Err(FedCmError::InvalidClientId);
        }

        Ok((rp_origin, idp_origin))
    }

    fn mint_bound_assertion(
        rp_origin: &str,
        idp_origin: &str,
        client_id: &str,
        account_id: &str,
        nonce: Option<&str>,
    ) -> String {
        let payload = format!(
            "iss={idp_origin};aud={client_id};rp={rp_origin};sub={account_id};nonce={}",
            nonce.unwrap_or("")
        );
        let tag = base64url_encode_no_pad(&sha256(payload.as_bytes()));
        format!("fedcm.v1.{tag}")
    }
}

// ===========================================================================
// 6. Credential Management API (`CredentialVault`, `CredentialKind`)
// ===========================================================================

/// Errors returned by [`CredentialVault`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialError {
    /// Origin is not a strict HTTPS origin.
    InvalidOrigin,
    /// Credential `id` is empty.
    InvalidCredentialId,
    /// Federated provider origin is not a strict HTTPS origin.
    InvalidProviderOrigin,
    /// Silent access was blocked by `prevent_silent_access()`.
    SilentAccessPrevented,
    /// Explicit user interaction / approval is required by mediation rules.
    UserInteractionRequired,
}

/// Credential payload variants for the Credential Management API.
///
/// All secret material (`password`, `id_token_hint`, `credential_id`, `user_handle`)
/// is redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub enum CredentialKind {
    /// Classic username + password credential.
    Password {
        username: String,
        password: String,
    },
    /// Federated identity credential (e.g., OIDC / FedCM).
    Federated {
        provider_origin: String,
        account_id: String,
        id_token_hint: Option<String>,
    },
    /// WebAuthn / FIDO2 public-key passkey metadata.
    PublicKeyPasskey {
        rp_id: String,
        credential_id: Vec<u8>,
        user_handle: Vec<u8>,
    },
}

impl fmt::Debug for CredentialKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password { username, .. } => f
                .debug_struct("Password")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Federated {
                provider_origin,
                account_id,
                id_token_hint,
            } => f
                .debug_struct("Federated")
                .field("provider_origin", provider_origin)
                .field("account_id", account_id)
                .field(
                    "id_token_hint",
                    &id_token_hint.as_ref().map(|_| "[REDACTED]"),
                )
                .finish(),
            Self::PublicKeyPasskey { rp_id, .. } => f
                .debug_struct("PublicKeyPasskey")
                .field("rp_id", rp_id)
                .field("credential_id", &"[REDACTED]")
                .field("user_handle", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Origin-bound credential record stored in [`CredentialVault`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCredential {
    /// Stable credential identifier within its owning origin.
    pub id: String,
    /// Normalized strict HTTPS origin that owns this credential.
    pub origin: String,
    /// Credential payload (redacted in `Debug`).
    pub kind: CredentialKind,
    /// Timestamp (ms) when stored or last updated.
    pub updated_at_ms: u64,
}

/// Strict HTTPS origin-bound Credential Management API vault.
///
/// Guarantees credentials stored for `https://a.com` are never visible to
/// `https://b.com`, enforces `Silent` / `Optional` / `Required` mediation modes,
/// and supports `prevent_silent_access()`.
#[derive(Default)]
pub struct CredentialVault {
    entries: BTreeMap<String, Vec<StoredCredential>>,
    silent_access_prevented: BTreeSet<String>,
}

impl CredentialVault {
    /// Creates an empty [`CredentialVault`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores or updates a credential strictly bound to `origin` (must be HTTPS).
    pub fn store(
        &mut self,
        origin: &str,
        id: impl Into<String>,
        kind: CredentialKind,
        now_ms: u64,
    ) -> Result<(), CredentialError> {
        let parsed_origin = HttpsOrigin::parse(origin).ok_or(CredentialError::InvalidOrigin)?;
        let id = id.into();
        if id.is_empty() {
            return Err(CredentialError::InvalidCredentialId);
        }

        let normalized_kind = match kind {
            CredentialKind::Federated {
                provider_origin,
                account_id,
                id_token_hint,
            } => {
                let parsed_provider = HttpsOrigin::parse(&provider_origin)
                    .ok_or(CredentialError::InvalidProviderOrigin)?;
                CredentialKind::Federated {
                    provider_origin: parsed_provider.as_str().to_string(),
                    account_id,
                    id_token_hint,
                }
            }
            other => other,
        };

        let origin_key = parsed_origin.as_str().to_string();
        let list = self.entries.entry(origin_key.clone()).or_default();
        let record = StoredCredential {
            id: id.clone(),
            origin: origin_key,
            kind: normalized_kind,
            updated_at_ms: now_ms,
        };

        if let Some(existing) = list.iter_mut().find(|c| c.id == id) {
            *existing = record;
        } else {
            list.push(record);
        }
        Ok(())
    }

    /// Retrieves credentials belonging strictly to `origin`, enforcing `mediation`.
    ///
    /// - `Silent`: fails if `prevent_silent_access` is active for `origin`, or if
    ///   multiple credentials exist without user disambiguation.
    /// - `Optional`: allows silent return of a single credential when not prevented;
    ///   otherwise requires `user_approved == true`.
    /// - `Required`: always requires `user_approved == true`.
    pub fn get(
        &self,
        origin: &str,
        mediation: CredentialMediation,
        user_approved: bool,
    ) -> Result<Vec<&StoredCredential>, CredentialError> {
        let parsed_origin = HttpsOrigin::parse(origin).ok_or(CredentialError::InvalidOrigin)?;
        let origin_key = parsed_origin.as_str();
        let prevented = self.silent_access_prevented.contains(origin_key);

        let list = match self.entries.get(origin_key) {
            Some(v) if !v.is_empty() => v,
            _ => return Ok(Vec::new()),
        };

        match mediation {
            CredentialMediation::Silent => {
                if prevented {
                    return Err(CredentialError::SilentAccessPrevented);
                }
                if list.len() > 1 {
                    return Err(CredentialError::UserInteractionRequired);
                }
                Ok(list.iter().collect())
            }
            CredentialMediation::Optional => {
                if !user_approved && (prevented || list.len() > 1) {
                    return Err(CredentialError::UserInteractionRequired);
                }
                Ok(list.iter().collect())
            }
            CredentialMediation::Required => {
                if !user_approved {
                    return Err(CredentialError::UserInteractionRequired);
                }
                Ok(list.iter().collect())
            }
        }
    }

    /// Removes a credential by `id` from `origin`. Returns `true` if removed.
    pub fn remove(&mut self, origin: &str, id: &str) -> Result<bool, CredentialError> {
        let parsed_origin = HttpsOrigin::parse(origin).ok_or(CredentialError::InvalidOrigin)?;
        let Some(list) = self.entries.get_mut(parsed_origin.as_str()) else {
            return Ok(false);
        };
        let before = list.len();
        list.retain(|c| c.id != id);
        let removed = list.len() != before;
        if list.is_empty() {
            self.entries.remove(parsed_origin.as_str());
        }
        Ok(removed)
    }

    /// Marks `origin` as having silent credential access prevented (logout mediation).
    pub fn prevent_silent_access(&mut self, origin: &str) -> Result<(), CredentialError> {
        let parsed_origin = HttpsOrigin::parse(origin).ok_or(CredentialError::InvalidOrigin)?;
        self.silent_access_prevented
            .insert(parsed_origin.as_str().to_string());
        Ok(())
    }

    /// Clears `prevent_silent_access()` for `origin` (e.g., after an explicit sign-in).
    pub fn clear_silent_access_prevention(&mut self, origin: &str) -> Result<(), CredentialError> {
        let parsed_origin = HttpsOrigin::parse(origin).ok_or(CredentialError::InvalidOrigin)?;
        self.silent_access_prevented.remove(parsed_origin.as_str());
        Ok(())
    }
}

// ===========================================================================
// 7. Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const RFC7636_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const RFC7636_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    fn mk_cb(state: &str, code: Option<&str>, uri: &str, nonce: Option<&str>) -> OAuthCallback {
        OAuthCallback {
            state: state.into(),
            code: code.map(Into::into),
            error: None,
            error_description: None,
            redirect_uri: uri.into(),
            id_token_nonce: nonce.map(Into::into),
        }
    }

    #[test]
    fn pkce_rfc7636_appendix_b_official_s256_vector() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).expect("RFC 7636 vector must succeed");
        assert_eq!(pkce.method, PkceMethod::S256);
        assert_eq!(pkce.code_verifier(), RFC7636_VERIFIER);
        assert_eq!(pkce.code_challenge, RFC7636_CHALLENGE);
        assert!(verify_pkce_s256(RFC7636_VERIFIER, RFC7636_CHALLENGE));
        assert!(!verify_pkce_s256(
            RFC7636_VERIFIER,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cN"
        ));
    }

    #[test]
    fn pkce_verifier_length_and_alphabet_validation() {
        assert_eq!(generate_pkce_s256(&"a".repeat(42)), Err(OAuthError::InvalidVerifierLength { len: 42 }));
        assert_eq!(generate_pkce_s256(&"a".repeat(129)), Err(OAuthError::InvalidVerifierLength { len: 129 }));

        let min_ok = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~abc";
        assert_eq!(min_ok.len(), 43);
        assert!(generate_pkce_s256(min_ok).is_ok());
        assert!(generate_pkce_s256(&"z".repeat(128)).is_ok());

        let bad_char = "dBjftJeZ4CVP+mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            generate_pkce_s256(bad_char),
            Err(OAuthError::InvalidVerifierCharacter { byte: b'+', index: 12 })
        );
        assert!(!verify_pkce_s256(bad_char, RFC7636_CHALLENGE));

        assert_eq!(
            generate_pkce_s256_from_entropy(&[0x42u8; 16]),
            Err(OAuthError::InsufficientEntropy { len: 16, min_required: 32 })
        );
        let from_entropy = generate_pkce_s256_from_entropy(&[0xABu8; 32]).unwrap();
        assert_eq!(from_entropy.code_verifier().len(), 43);
        assert!(verify_pkce_s256(from_entropy.code_verifier(), &from_entropy.code_challenge));
    }

    #[test]
    fn oauth_redirect_uri_https_and_loopback_enforcement() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let mut mgr = OAuthFlowManager::new();

        let insecure_req = OAuthRequest::new(
            "client-1", "https://idp.example.com/authorize", "http://app.example.com/callback",
            vec!["read".into()], "state-token-0123456789", None, &pkce,
        );
        assert_eq!(mgr.begin_flow(insecure_req, 1_000), Err(OAuthError::InvalidRedirectUri));

        let frag_req = OAuthRequest::new(
            "client-1", "https://idp.example.com/authorize", "https://app.example.com/callback#frag",
            vec!["read".into()], "state-token-0123456789", None, &pkce,
        );
        assert_eq!(mgr.begin_flow(frag_req, 1_000), Err(OAuthError::InvalidRedirectUri));

        let loopback_req = OAuthRequest::new(
            "client-1", "https://idp.example.com/authorize", "http://127.0.0.1:8443/cb",
            vec!["read".into()], "state-loopback-0123456", None, &pkce,
        );
        let url = mgr.begin_flow(loopback_req, 1_000).unwrap();
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(RFC7636_CHALLENGE));
    }

    #[test]
    fn oauth_state_mismatch_and_replay_rejection() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let mut mgr = OAuthFlowManager::new();

        let req = OAuthRequest::new(
            "client-web", "https://accounts.example.com/oauth/authorize",
            "https://app.example.com/oauth/cb", vec!["openid".into(), "profile".into()],
            "csrf-state-abcdef123456", Some("oidc-nonce-9876543210".into()), &pkce,
        );
        let auth_url = mgr.begin_flow(req, 10_000).unwrap();
        assert!(auth_url.contains("nonce=oidc-nonce-9876543210"));

        let wrong_state_cb = mk_cb(
            "csrf-state-WRONG0000000", Some("auth-code-1"),
            "https://app.example.com/oauth/cb", Some("oidc-nonce-9876543210"),
        );
        assert_eq!(mgr.complete_callback(&wrong_state_cb, 11_000), Err(OAuthError::StateMismatch));
        assert_eq!(mgr.pending_count(), 1);

        let ok_cb = mk_cb(
            "csrf-state-abcdef123456", Some("auth-code-xyz"),
            "https://app.example.com/oauth/cb", Some("oidc-nonce-9876543210"),
        );
        let verified = mgr.complete_callback(&ok_cb, 12_000).unwrap();
        assert_eq!(verified.authorization_code(), "auth-code-xyz");
        assert_eq!(verified.pkce_verifier(), pkce.code_verifier());
        assert_eq!(mgr.pending_count(), 0);

        assert_eq!(mgr.complete_callback(&ok_cb, 12_500), Err(OAuthError::StateReplayed));
    }

    #[test]
    fn oauth_session_ttl_expiry_and_pruning() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let mut mgr = OAuthFlowManager::new();

        let req = OAuthRequest::new(
            "client-ttl", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["email".into()], "state-ttl-test-12345678", None, &pkce,
        ).with_ttl_ms(60_000);
        mgr.begin_flow(req, 5_000).unwrap();

        let expired_cb = mk_cb("state-ttl-test-12345678", Some("late-code"), "https://app.example.com/cb", None);
        assert_eq!(mgr.complete_callback(&expired_cb, 65_001), Err(OAuthError::SessionExpired));

        let req2 = OAuthRequest::new(
            "client-ttl", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["email".into()], "state-ttl-prune-1234567", None, &pkce,
        ).with_ttl_ms(10_000);
        mgr.begin_flow(req2, 100_000).unwrap();
        assert_eq!(mgr.prune_expired(105_000), 0);
        assert_eq!(mgr.prune_expired(110_001), 1);
        assert_eq!(mgr.pending_count(), 0);
    }

    #[test]
    fn oauth_oidc_nonce_required_and_verified() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let mut mgr = OAuthFlowManager::new();

        let no_nonce = OAuthRequest::new(
            "oidc-client", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["openid".into()], "state-oidc-000000000001", None, &pkce,
        );
        assert_eq!(mgr.begin_flow(no_nonce, 1_000), Err(OAuthError::MissingOidcNonce));

        let with_nonce = OAuthRequest::new(
            "oidc-client", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["openid".into()], "state-oidc-000000000002", Some("expected-nonce-12345678".into()), &pkce,
        );
        mgr.begin_flow(with_nonce, 1_000).unwrap();

        let bad_nonce_cb = mk_cb(
            "state-oidc-000000000002", Some("code-ok"),
            "https://app.example.com/cb", Some("tampered-nonce-12345678"),
        );
        assert_eq!(mgr.complete_callback(&bad_nonce_cb, 2_000), Err(OAuthError::NonceMismatch));
    }

    #[test]
    fn oidc_code_flow_callback_without_id_token_checks_nonce_after_exchange() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let mut mgr = OAuthFlowManager::new();
        let req = OAuthRequest::new(
            "oidc-client", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["openid".into()], "state-code-flow-00000001", Some("expected-nonce-12345678".into()), &pkce,
        );
        mgr.begin_flow(req, 1_000).unwrap();

        // Code-flow redirect: code and state, no ID token yet.
        let cb = mk_cb("state-code-flow-00000001", Some("code-ok"), "https://app.example.com/cb", None);
        let verified = mgr.complete_callback(&cb, 2_000).expect("code-flow callback accepted");
        assert_eq!(verified.authorization_code(), "code-ok");
        assert_eq!(verified.expected_nonce(), Some("expected-nonce-12345678"));

        // After the token exchange: the ID token's nonce is checked.
        assert_eq!(verified.verify_id_token_nonce(Some("expected-nonce-12345678")), Ok(()));
        assert_eq!(
            verified.verify_id_token_nonce(Some("tampered-nonce-12345678")),
            Err(OAuthError::NonceMismatch)
        );
        assert_eq!(verified.verify_id_token_nonce(None), Err(OAuthError::NonceMismatch));
    }

    fn sample_fedcm_broker() -> (FedCmBroker, FedCmRequest) {
        let mut broker = FedCmBroker::new();
        broker.register_provider_accounts(
            "https://idp.example.com",
            vec![FedCmAccount {
                account_id: "acct-42".into(),
                email: "alice@example.com".into(),
                name: "Alice Example".into(),
                given_name: Some("Alice".into()),
                picture_url: None,
                approved_clients: vec!["rp-client-1".into()],
            }],
        ).unwrap();

        let req = FedCmRequest {
            rp_origin: "https://rp.example.org".into(),
            provider: IdentityProviderConfig {
                idp_origin: "https://idp.example.com".into(),
                config_url: "https://idp.example.com/fedcm.json".into(),
                client_id: "rp-client-1".into(),
                nonce: Some("fedcm-nonce-01234567".into()),
                login_hint: None,
            },
            mediation: CredentialMediation::Optional,
            auto_reauthn: true,
        };
        (broker, req)
    }

    #[test]
    fn fedcm_collar_consent_gating_and_auto_reauthn() {
        let (mut broker, req) = sample_fedcm_broker();
        assert_eq!(broker.request_token(&req, None), Err(FedCmError::ConsentRequired));
        assert_eq!(broker.request_token(&req, Some(&FedCmConsent::Denied)), Err(FedCmError::UserDenied));

        let consent = FedCmConsent::CollarApproved {
            account_id: "acct-42".into(),
            policy_id: "collar.fedcm.allow".into(),
        };
        let assertion = broker.request_token(&req, Some(&consent)).unwrap();
        assert_eq!(assertion.rp_origin, "https://rp.example.org");
        assert_eq!(assertion.idp_origin, "https://idp.example.com");
        assert_eq!(assertion.account_id, "acct-42");
        assert!(!assertion.was_auto_reauthn);
        assert!(assertion.id_token().starts_with("fedcm.v1."));

        let silent = broker.request_token(&req, None).unwrap();
        assert!(silent.was_auto_reauthn);
        assert_eq!(silent.account_id, "acct-42");

        let mut required_req = req.clone();
        required_req.mediation = CredentialMediation::Required;
        assert_eq!(broker.request_token(&required_req, None), Err(FedCmError::ConsentRequired));
    }

    #[test]
    fn fedcm_prevent_silent_access_logout_mediation() {
        let (mut broker, req) = sample_fedcm_broker();
        let consent = FedCmConsent::UserApproved { account_id: "acct-42".into() };
        broker.request_token(&req, Some(&consent)).unwrap();
        assert!(broker.request_token(&req, None).is_ok());

        broker.prevent_silent_access("https://rp.example.org").unwrap();
        assert!(broker.is_silent_access_prevented("https://rp.example.org"));
        assert_eq!(broker.request_token(&req, None), Err(FedCmError::SilentAccessPrevented));

        let re_signed = broker.request_token(&req, Some(&consent)).unwrap();
        assert!(!re_signed.was_auto_reauthn);
        assert!(!broker.is_silent_access_prevented("https://rp.example.org"));
    }

    #[test]
    fn credential_vault_strict_origin_isolation_and_https_only() {
        let mut vault = CredentialVault::new();
        assert_eq!(
            vault.store("http://a.com", "cred-1", CredentialKind::Password {
                username: "alice".into(), password: "s3cr3t-password".into(),
            }, 100),
            Err(CredentialError::InvalidOrigin)
        );

        vault.store("https://A.COM:443", "cred-a", CredentialKind::Password {
            username: "alice".into(), password: "alpha-secret-password".into(),
        }, 100).unwrap();

        let a_creds = vault.get("https://a.com", CredentialMediation::Silent, false).unwrap();
        assert_eq!(a_creds.len(), 1);
        assert_eq!(a_creds[0].id, "cred-a");
        assert!(vault.get("https://b.com", CredentialMediation::Required, true).unwrap().is_empty());
        assert!(vault.get("https://sub.a.com", CredentialMediation::Required, true).unwrap().is_empty());
        assert!(vault.get("https://a.com:8443", CredentialMediation::Required, true).unwrap().is_empty());
    }

    #[test]
    fn credential_vault_mediation_modes_and_prevent_silent_access() {
        let mut vault = CredentialVault::new();
        vault.store("https://shop.example.com", "passkey-1", CredentialKind::PublicKeyPasskey {
            rp_id: "shop.example.com".into(),
            credential_id: vec![0xDE, 0xAD, 0xBE, 0xEF],
            user_handle: vec![0x01, 0x02, 0x03],
        }, 200).unwrap();

        assert_eq!(
            vault.get("https://shop.example.com", CredentialMediation::Required, false),
            Err(CredentialError::UserInteractionRequired)
        );
        assert_eq!(vault.get("https://shop.example.com", CredentialMediation::Required, true).unwrap().len(), 1);

        vault.prevent_silent_access("https://shop.example.com").unwrap();
        assert_eq!(
            vault.get("https://shop.example.com", CredentialMediation::Silent, false),
            Err(CredentialError::SilentAccessPrevented)
        );
        assert_eq!(
            vault.get("https://shop.example.com", CredentialMediation::Optional, false),
            Err(CredentialError::UserInteractionRequired)
        );
        assert_eq!(vault.get("https://shop.example.com", CredentialMediation::Optional, true).unwrap().len(), 1);
    }

    #[test]
    fn zero_plaintext_debug_redaction_across_all_secret_types() {
        let pkce = generate_pkce_s256(RFC7636_VERIFIER).unwrap();
        let pkce_dbg = format!("{pkce:?}");
        assert!(!pkce_dbg.contains(RFC7636_VERIFIER) && pkce_dbg.contains("[REDACTED]"));

        let req = OAuthRequest::new(
            "client-1", "https://idp.example.com/auth", "https://app.example.com/cb",
            vec!["read".into()], "state-debug-0123456789", None, &pkce,
        );
        let req_dbg = format!("{req:?}");
        assert!(!req_dbg.contains(RFC7636_VERIFIER) && req_dbg.contains("[REDACTED]"));

        let pwd_dbg = format!("{:?}", CredentialKind::Password {
            username: "bob".into(), password: "UltraSecretPassword!99".into(),
        });
        assert!(!pwd_dbg.contains("UltraSecretPassword!99") && pwd_dbg.contains("bob") && pwd_dbg.contains("[REDACTED]"));

        let fed_dbg = format!("{:?}", CredentialKind::Federated {
            provider_origin: "https://idp.example.com".into(),
            account_id: "acct-9".into(),
            id_token_hint: Some("eyJhbGciOiJSUzI1NiJ9.secret".into()),
        });
        assert!(!fed_dbg.contains("eyJhbGciOiJSUzI1NiJ9.secret") && fed_dbg.contains("[REDACTED]"));

        let pk_dbg = format!("{:?}", CredentialKind::PublicKeyPasskey {
            rp_id: "example.com".into(),
            credential_id: vec![0xAA, 0xBB, 0xCC],
            user_handle: vec![0x11, 0x22],
        });
        assert!(!pk_dbg.contains("170") && pk_dbg.contains("[REDACTED]"));

        let (mut broker, fedcm_req) = sample_fedcm_broker();
        let consent = FedCmConsent::UserApproved { account_id: "acct-42".into() };
        let assertion = broker.request_token(&fedcm_req, Some(&consent)).unwrap();
        let assertion_dbg = format!("{assertion:?}");
        assert!(!assertion_dbg.contains(assertion.id_token()) && assertion_dbg.contains("[REDACTED]"));
    }

    #[test]
    fn fedcm_rejects_cross_origin_config_url_and_http_rp() {
        let mut broker = FedCmBroker::new();
        broker.register_provider_accounts("https://idp.example.com", vec![]).unwrap();

        let bad_rp = FedCmRequest {
            rp_origin: "http://rp.example.org".into(),
            provider: IdentityProviderConfig {
                idp_origin: "https://idp.example.com".into(),
                config_url: "https://idp.example.com/fedcm.json".into(),
                client_id: "c1".into(), nonce: None, login_hint: None,
            },
            mediation: CredentialMediation::Optional,
            auto_reauthn: false,
        };
        assert_eq!(broker.request_token(&bad_rp, None), Err(FedCmError::InvalidRpOrigin));

        let cross_origin_cfg = FedCmRequest {
            rp_origin: "https://rp.example.org".into(),
            provider: IdentityProviderConfig {
                idp_origin: "https://idp.example.com".into(),
                config_url: "https://evil.example.net/fedcm.json".into(),
                client_id: "c1".into(), nonce: None, login_hint: None,
            },
            mediation: CredentialMediation::Optional,
            auto_reauthn: false,
        };
        assert_eq!(broker.request_token(&cross_origin_cfg, None), Err(FedCmError::InvalidConfigUrl));
    }
}
