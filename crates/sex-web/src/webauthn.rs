// SPDX-License-Identifier: GPL-3.0-only
//! W3C WebAuthn Level 2 / Passkeys core engine (`#![no_std]` + `alloc`):
//! - `PublicKeyCredentialCreationOptions` & `PublicKeyCredentialRequestOptions`
//! - RP ID origin validation (same-origin + registrable suffix rule, secure-context check)
//! - `clientDataJSON` builder & SHA-256 digest (via [`crate::downloads::Sha256Hasher`])
//! - `authenticatorData` binary encoder/parser (`UP`/`UV`/`BE`/`BS`/`AT`/`ED` flags,
//!   attested credential data, CBOR boundary scanning, and monotonic `signCount` rollback detection)
//! - Resident Passkey credential store ([`PasskeyVault`])

use alloc::string::String;
use alloc::vec::Vec;

use crate::downloads::Sha256Hasher;

/// Minimum length of binary `authenticatorData`: 32-byte `rpIdHash` + 1-byte `flags` + 4-byte `signCount`.
pub const AUTH_DATA_MIN_LEN: usize = 37;
/// Maximum allowed WebAuthn credential ID length in bytes (W3C WebAuthn L2 §6.5.1).
pub const MAX_CREDENTIAL_ID_LEN: usize = 1023;
/// Minimum recommended challenge length in bytes (W3C WebAuthn L2 §13.4.3).
pub const MIN_CHALLENGE_LEN: usize = 16;

/// `authenticatorData` flag bit 0: User Present (`UP`).
pub const FLAG_UP: u8 = 0x01;
/// `authenticatorData` flag bit 2: User Verified (`UV`).
pub const FLAG_UV: u8 = 0x04;
/// `authenticatorData` flag bit 3: Backup Eligibility (`BE`).
pub const FLAG_BE: u8 = 0x08;
/// `authenticatorData` flag bit 4: Backup State (`BS`).
pub const FLAG_BS: u8 = 0x10;
/// `authenticatorData` flag bit 6: Attested Credential Data included (`AT`).
pub const FLAG_AT: u8 = 0x40;
/// `authenticatorData` flag bit 7: Extension Data included (`ED`).
pub const FLAG_ED: u8 = 0x80;

/// Errors returned by WebAuthn validation, encoding/parsing, or Passkey vault operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebAuthnError {
    InvalidOrigin,
    InsecureOrigin,
    InvalidRpId,
    RpIdMismatch,
    InvalidChallenge,
    BufferTooShort,
    InvalidAuthenticatorData,
    InvalidFlags,
    InvalidCbor,
    SignCountRollback { stored: u32, received: u32 },
    CredentialAlreadyExists,
    CredentialNotFound,
    UserVerificationRequired,
}

/// COSE cryptographic algorithm identifiers (IANA COSE Algorithms registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoseAlgorithm {
    /// ECDSA w/ SHA-256 (P-256), COSE id `-7`.
    Es256,
    /// EdDSA (Ed25519), COSE id `-8`.
    EdDsa,
    /// RSASSA-PKCS1-v1_5 w/ SHA-256, COSE id `-257`.
    Rs256,
    Other(i32),
}

impl CoseAlgorithm {
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Es256 => -7,
            Self::EdDsa => -8,
            Self::Rs256 => -257,
            Self::Other(v) => v,
        }
    }

    pub const fn from_i32(v: i32) -> Self {
        match v {
            -7 => Self::Es256,
            -8 => Self::EdDsa,
            -257 => Self::Rs256,
            other => Self::Other(other),
        }
    }
}

/// Relying Party entity metadata (`PublicKeyCredentialRpEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyCredentialRpEntity {
    pub id: Option<String>,
    pub name: String,
}

/// User account metadata (`PublicKeyCredentialUserEntity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyCredentialUserEntity {
    pub id: Vec<u8>,
    pub name: String,
    pub display_name: String,
}

/// Requested public-key algorithm (`PublicKeyCredentialParameters`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKeyCredentialParameters {
    pub alg: CoseAlgorithm,
}

/// Credential descriptor (`PublicKeyCredentialDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyCredentialDescriptor {
    pub id: Vec<u8>,
    pub transports: Vec<String>,
}

/// User verification requirement policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserVerificationRequirement {
    Required,
    Preferred,
    Discouraged,
}

/// Discoverable / resident key requirement policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResidentKeyRequirement {
    Discouraged,
    Preferred,
    Required,
}

/// Authenticator selection criteria for credential registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthenticatorSelectionCriteria {
    pub resident_key: ResidentKeyRequirement,
    pub user_verification: UserVerificationRequirement,
}

impl Default for AuthenticatorSelectionCriteria {
    fn default() -> Self {
        Self {
            resident_key: ResidentKeyRequirement::Preferred,
            user_verification: UserVerificationRequirement::Preferred,
        }
    }
}

/// W3C WebAuthn `PublicKeyCredentialCreationOptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyCredentialCreationOptions {
    pub rp: PublicKeyCredentialRpEntity,
    pub user: PublicKeyCredentialUserEntity,
    pub challenge: Vec<u8>,
    pub pub_key_cred_params: Vec<PublicKeyCredentialParameters>,
    pub timeout_ms: Option<u32>,
    pub exclude_credentials: Vec<PublicKeyCredentialDescriptor>,
    pub authenticator_selection: AuthenticatorSelectionCriteria,
}

/// W3C WebAuthn `PublicKeyCredentialRequestOptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyCredentialRequestOptions {
    pub challenge: Vec<u8>,
    pub timeout_ms: Option<u32>,
    pub rp_id: Option<String>,
    pub allow_credentials: Vec<PublicKeyCredentialDescriptor>,
    pub user_verification: UserVerificationRequirement,
}

/// Computes SHA-256 of `data` using the crate's pure-Rust FIPS 180-4 hasher.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finish()
}

/// Computes `rpIdHash = SHA-256(lowercase_rp_id)`.
pub fn rp_id_hash(rp_id: &str) -> [u8; 32] {
    let lower = rp_id.to_ascii_lowercase();
    sha256(lower.as_bytes())
}

/// Encodes `bytes` as unpadded Base64URL (RFC 4648 §5) for WebAuthn `clientDataJSON`.
pub fn base64url_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4 + 2) / 3);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// Extracts `(scheme, lowercase_host)` from a serialized Web origin (`scheme://host[:port]`).
fn parse_origin(origin: &str) -> Result<(&str, String), WebAuthnError> {
    if origin.is_empty() || origin.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err(WebAuthnError::InvalidOrigin);
    }
    let (scheme, rest) = origin.split_once("://").ok_or(WebAuthnError::InvalidOrigin)?;
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return Err(WebAuthnError::InvalidOrigin);
    }
    // Reject IPv6 bracketed literals as invalid domain hosts for WebAuthn RP IDs.
    if rest.starts_with('[') {
        return Err(WebAuthnError::InvalidOrigin);
    }
    let host = match rest.rsplit_once(':') {
        Some((h, port_str)) => {
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return Err(WebAuthnError::InvalidOrigin);
            }
            h
        }
        None => rest,
    };
    if !is_valid_domain(host) {
        return Err(WebAuthnError::InvalidOrigin);
    }
    Ok((scheme, host.to_ascii_lowercase()))
}

fn is_valid_domain(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    let mut all_numeric_or_dots = true;
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        if !label.bytes().all(|b| b.is_ascii_digit()) {
            all_numeric_or_dots = false;
        }
    }
    // Reject IPv4 literals (all labels numeric, e.g. 127.0.0.1).
    !all_numeric_or_dots
}

/// Checks whether `domain` is a known public suffix / non-registrable TLD.
fn is_public_suffix(domain: &str) -> bool {
    // Single-label domains (except `localhost` when matched exact same-origin) are TLDs.
    if !domain.contains('.') {
        return true;
    }
    const MULTI_LABEL_PUBLIC_SUFFIXES: &[&str] = &[
        "co.uk", "org.uk", "gov.uk", "ac.uk", "net.uk",
        "com.au", "net.au", "org.au", "edu.au", "gov.au",
        "co.jp", "ne.jp", "or.jp", "ac.jp", "go.jp",
        "com.br", "net.br", "org.br",
        "co.nz", "co.in", "com.cn", "com.mx", "com.sg",
        "github.io", "pages.dev", "vercel.app", "netlify.app",
    ];
    MULTI_LABEL_PUBLIC_SUFFIXES.contains(&domain)
}

/// Validates a WebAuthn Relying Party ID (`rp_id`) against `origin` per W3C WebAuthn §5.1 / §7:
/// - Enforces secure context (`https://`, or `http://` only for `localhost` / `*.localhost`).
/// - Allows exact same-origin match (`rp_id == origin_host`).
/// - Allows registrable suffix match (`origin_host` is a subdomain of `rp_id`, and `rp_id` is
///   not a public suffix / bare TLD).
///
/// Returns the canonical lowercase `rp_id` on success.
pub fn validate_rp_id(origin: &str, rp_id: Option<&str>) -> Result<String, WebAuthnError> {
    let (scheme, origin_host) = parse_origin(origin)?;
    let is_localhost = origin_host == "localhost" || origin_host.ends_with(".localhost");
    if scheme.eq_ignore_ascii_case("https") {
        // Secure context.
    } else if scheme.eq_ignore_ascii_case("http") && is_localhost {
        // Localhost exception per Secure Contexts spec.
    } else {
        return Err(WebAuthnError::InsecureOrigin);
    }

    let effective_rp = match rp_id {
        Some(id) => {
            if !is_valid_domain(id) {
                return Err(WebAuthnError::InvalidRpId);
            }
            id.to_ascii_lowercase()
        }
        None => return Ok(origin_host),
    };

    if effective_rp == origin_host {
        return Ok(effective_rp);
    }

    // Registrable suffix rule: origin_host must end with ".<effective_rp>" and effective_rp
    // must not be a bare TLD or known public suffix.
    if !is_public_suffix(&effective_rp)
        && origin_host.len() > effective_rp.len() + 1
        && origin_host.ends_with(&effective_rp)
        && origin_host.as_bytes()[origin_host.len() - effective_rp.len() - 1] == b'.'
    {
        return Ok(effective_rp);
    }

    Err(WebAuthnError::RpIdMismatch)
}

/// Ceremony type for `CollectedClientData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientDataType {
    Create,
    Get,
}

impl ClientDataType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "webauthn.create",
            Self::Get => "webauthn.get",
        }
    }
}

/// W3C WebAuthn `CollectedClientData` builder & SHA-256 hasher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedClientData {
    pub typ: ClientDataType,
    pub challenge: Vec<u8>,
    pub origin: String,
    pub cross_origin: bool,
}

impl CollectedClientData {
    pub fn new(
        typ: ClientDataType,
        challenge: Vec<u8>,
        origin: impl Into<String>,
        cross_origin: bool,
    ) -> Self {
        Self {
            typ,
            challenge,
            origin: origin.into(),
            cross_origin,
        }
    }

    /// Serializes `clientDataJSON` in canonical W3C WebAuthn §5.8.1.1 field order.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\"type\":\"");
        out.push_str(self.typ.as_str());
        out.push_str("\",\"challenge\":\"");
        out.push_str(&base64url_encode(&self.challenge));
        out.push_str("\",\"origin\":\"");
        push_json_escaped(&mut out, &self.origin);
        out.push_str("\",\"crossOrigin\":");
        out.push_str(if self.cross_origin { "true" } else { "false" });
        out.push('}');
        out
    }

    /// Returns `SHA-256(clientDataJSON)`.
    pub fn sha256_hash(&self) -> [u8; 32] {
        let json = self.to_json();
        sha256(json.as_bytes())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let hex = b"0123456789abcdef";
                let v = c as u32;
                out.push_str("\\u00");
                out.push(hex[((v >> 4) & 0xf) as usize] as char);
                out.push(hex[(v & 0xf) as usize] as char);
            }
            c => out.push(c),
        }
    }
}

/// `authenticatorData` flags byte (W3C WebAuthn §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AuthenticatorFlags(pub u8);

impl AuthenticatorFlags {
    pub const fn new(raw: u8) -> Self {
        Self(raw)
    }

    pub const fn up(self) -> bool {
        (self.0 & FLAG_UP) != 0
    }

    pub const fn uv(self) -> bool {
        (self.0 & FLAG_UV) != 0
    }

    pub const fn be(self) -> bool {
        (self.0 & FLAG_BE) != 0
    }

    pub const fn bs(self) -> bool {
        (self.0 & FLAG_BS) != 0
    }

    pub const fn at(self) -> bool {
        (self.0 & FLAG_AT) != 0
    }

    pub const fn ed(self) -> bool {
        (self.0 & FLAG_ED) != 0
    }

    /// Validates Passkeys flag invariants: Backup State (`BS`) MUST NOT be set if
    /// Backup Eligibility (`BE`) is clear (W3C WebAuthn L3 §6.1).
    pub const fn validate(self) -> Result<(), WebAuthnError> {
        if self.bs() && !self.be() {
            return Err(WebAuthnError::InvalidFlags);
        }
        Ok(())
    }
}

/// Attested credential data section of `authenticatorData` (W3C WebAuthn §6.5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestedCredentialData {
    pub aaguid: [u8; 16],
    pub credential_id: Vec<u8>,
    pub credential_public_key_cbor: Vec<u8>,
}

/// Parsed or constructed binary `authenticatorData` (W3C WebAuthn §6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatorData {
    pub rp_id_hash: [u8; 32],
    pub flags: AuthenticatorFlags,
    pub sign_count: u32,
    pub attested_credential_data: Option<AttestedCredentialData>,
    pub extensions_cbor: Option<Vec<u8>>,
}

impl AuthenticatorData {
    /// Encodes `authenticatorData` into its binary WebAuthn representation.
    pub fn encode(&self) -> Result<Vec<u8>, WebAuthnError> {
        self.flags.validate()?;
        if self.flags.at() != self.attested_credential_data.is_some() {
            return Err(WebAuthnError::InvalidFlags);
        }
        if self.flags.ed() != self.extensions_cbor.is_some() {
            return Err(WebAuthnError::InvalidFlags);
        }

        let mut out = Vec::with_capacity(AUTH_DATA_MIN_LEN);
        out.extend_from_slice(&self.rp_id_hash);
        out.push(self.flags.0);
        out.extend_from_slice(&self.sign_count.to_be_bytes());

        if let Some(ref attested) = self.attested_credential_data {
            if attested.credential_id.len() > MAX_CREDENTIAL_ID_LEN
                || attested.credential_public_key_cbor.is_empty()
            {
                return Err(WebAuthnError::InvalidAuthenticatorData);
            }
            // Validate CBOR structure of the COSE key.
            let cbor_len = scan_cbor_item(&attested.credential_public_key_cbor, 0)?;
            if cbor_len != attested.credential_public_key_cbor.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            out.extend_from_slice(&attested.aaguid);
            out.extend_from_slice(&(attested.credential_id.len() as u16).to_be_bytes());
            out.extend_from_slice(&attested.credential_id);
            out.extend_from_slice(&attested.credential_public_key_cbor);
        }

        if let Some(ref ext) = self.extensions_cbor {
            if ext.is_empty() {
                return Err(WebAuthnError::InvalidAuthenticatorData);
            }
            let cbor_len = scan_cbor_item(ext, 0)?;
            if cbor_len != ext.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            out.extend_from_slice(ext);
        }

        Ok(out)
    }

    /// Parses binary `authenticatorData` with strict bounds and CBOR boundary validation.
    pub fn parse(bytes: &[u8]) -> Result<Self, WebAuthnError> {
        if bytes.len() < AUTH_DATA_MIN_LEN {
            return Err(WebAuthnError::BufferTooShort);
        }
        let mut rp_id_hash = [0u8; 32];
        rp_id_hash.copy_from_slice(&bytes[0..32]);
        let flags = AuthenticatorFlags(bytes[32]);
        flags.validate()?;
        let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);
        let mut offset = AUTH_DATA_MIN_LEN;

        let attested_credential_data = if flags.at() {
            if bytes.len() < offset + 18 {
                return Err(WebAuthnError::BufferTooShort);
            }
            let mut aaguid = [0u8; 16];
            aaguid.copy_from_slice(&bytes[offset..offset + 16]);
            offset += 16;
            let cred_len = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
            offset += 2;
            if cred_len > MAX_CREDENTIAL_ID_LEN || bytes.len() < offset + cred_len {
                return Err(WebAuthnError::InvalidAuthenticatorData);
            }
            let credential_id = bytes[offset..offset + cred_len].to_vec();
            offset += cred_len;
            if offset >= bytes.len() {
                return Err(WebAuthnError::BufferTooShort);
            }
            let cbor_end = scan_cbor_item(bytes, offset)?;
            let credential_public_key_cbor = bytes[offset..cbor_end].to_vec();
            offset = cbor_end;
            Some(AttestedCredentialData {
                aaguid,
                credential_id,
                credential_public_key_cbor,
            })
        } else {
            None
        };

        let extensions_cbor = if flags.ed() {
            if offset >= bytes.len() {
                return Err(WebAuthnError::BufferTooShort);
            }
            let ext_end = scan_cbor_item(bytes, offset)?;
            if ext_end != bytes.len() {
                return Err(WebAuthnError::InvalidAuthenticatorData);
            }
            let ext = bytes[offset..ext_end].to_vec();
            offset = ext_end;
            Some(ext)
        } else {
            None
        };

        if offset != bytes.len() {
            return Err(WebAuthnError::InvalidAuthenticatorData);
        }

        Ok(Self {
            rp_id_hash,
            flags,
            sign_count,
            attested_credential_data,
            extensions_cbor,
        })
    }
}

/// Minimal, bounds-checked RFC 8949 CBOR single-item length scanner (max depth 16)
/// used to safely locate the end of `credentialPublicKey` and `extensions` in `authenticatorData`.
fn scan_cbor_item(bytes: &[u8], start: usize) -> Result<usize, WebAuthnError> {
    scan_cbor_item_depth(bytes, start, 0)
}

fn scan_cbor_item_depth(bytes: &[u8], pos: usize, depth: usize) -> Result<usize, WebAuthnError> {
    if depth > 16 || pos >= bytes.len() {
        return Err(WebAuthnError::InvalidCbor);
    }
    let ib = bytes[pos];
    let major = ib >> 5;
    let ai = ib & 0x1f;
    let (val, mut next) = match ai {
        0..=23 => (ai as u64, pos + 1),
        24 => {
            if pos + 2 > bytes.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            (bytes[pos + 1] as u64, pos + 2)
        }
        25 => {
            if pos + 3 > bytes.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            (
                u16::from_be_bytes([bytes[pos + 1], bytes[pos + 2]]) as u64,
                pos + 3,
            )
        }
        26 => {
            if pos + 5 > bytes.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            (
                u32::from_be_bytes([
                    bytes[pos + 1],
                    bytes[pos + 2],
                    bytes[pos + 3],
                    bytes[pos + 4],
                ]) as u64,
                pos + 5,
            )
        }
        27 => {
            if pos + 9 > bytes.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            (
                u64::from_be_bytes([
                    bytes[pos + 1],
                    bytes[pos + 2],
                    bytes[pos + 3],
                    bytes[pos + 4],
                    bytes[pos + 5],
                    bytes[pos + 6],
                    bytes[pos + 7],
                    bytes[pos + 8],
                ]),
                pos + 9,
            )
        }
        _ => return Err(WebAuthnError::InvalidCbor), // Indefinite-length not allowed in CTAP2/WebAuthn
    };

    match major {
        0 | 1 | 7 => Ok(next),
        2 | 3 => {
            let len = usize::try_from(val).map_err(|_| WebAuthnError::InvalidCbor)?;
            let end = next.checked_add(len).ok_or(WebAuthnError::InvalidCbor)?;
            if end > bytes.len() {
                return Err(WebAuthnError::InvalidCbor);
            }
            Ok(end)
        }
        4 => {
            let count = usize::try_from(val).map_err(|_| WebAuthnError::InvalidCbor)?;
            for _ in 0..count {
                next = scan_cbor_item_depth(bytes, next, depth + 1)?;
            }
            Ok(next)
        }
        5 => {
            let pairs = usize::try_from(val).map_err(|_| WebAuthnError::InvalidCbor)?;
            for _ in 0..pairs {
                next = scan_cbor_item_depth(bytes, next, depth + 1)?;
                next = scan_cbor_item_depth(bytes, next, depth + 1)?;
            }
            Ok(next)
        }
        6 => scan_cbor_item_depth(bytes, next, depth + 1),
        _ => Err(WebAuthnError::InvalidCbor),
    }
}

/// Enforces monotonic `signCount` progression per W3C WebAuthn §7.2 step 21.
///
/// - If both `stored == 0` and `received == 0`, the authenticator does not implement
///   signature counters (common for synced Passkeys) and `Ok(0)` is returned.
/// - Otherwise `received` MUST be strictly greater than `stored`, or
///   [`WebAuthnError::SignCountRollback`] is returned (cloned-authenticator detection).
pub const fn verify_sign_count(stored: u32, received: u32) -> Result<u32, WebAuthnError> {
    if stored == 0 && received == 0 {
        return Ok(0);
    }
    if received <= stored {
        return Err(WebAuthnError::SignCountRollback { stored, received });
    }
    Ok(received)
}

/// A resident / discoverable Passkey stored in [`PasskeyVault`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    pub credential_id: Vec<u8>,
    pub rp_id: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    pub cose_alg: CoseAlgorithm,
    pub public_key_cbor: Vec<u8>,
    pub sign_count: u32,
    pub backup_eligible: bool,
    pub backup_state: bool,
    pub created_at_ms: u64,
    pub last_used_ms: u64,
}

/// Resident Passkey credential store supporting registration, discoverable authentication,
/// and monotonic `signCount` verification.
#[derive(Debug, Clone, Default)]
pub struct PasskeyVault {
    records: Vec<PasskeyRecord>,
}

impl PasskeyVault {
    pub const fn new() -> Self {
        Self {
            records: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Registers a new resident Passkey credential for `origin` and returns the generated
    /// `(CollectedClientData, AuthenticatorData)` pair.
    pub fn register(
        &mut self,
        origin: &str,
        opts: &PublicKeyCredentialCreationOptions,
        credential_id: Vec<u8>,
        public_key_cbor: Vec<u8>,
        aaguid: [u8; 16],
        user_verified: bool,
        now_ms: u64,
    ) -> Result<(CollectedClientData, AuthenticatorData), WebAuthnError> {
        if opts.challenge.len() < MIN_CHALLENGE_LEN {
            return Err(WebAuthnError::InvalidChallenge);
        }
        if credential_id.is_empty() || credential_id.len() > MAX_CREDENTIAL_ID_LEN {
            return Err(WebAuthnError::InvalidAuthenticatorData);
        }
        if opts.authenticator_selection.user_verification == UserVerificationRequirement::Required
            && !user_verified
        {
            return Err(WebAuthnError::UserVerificationRequired);
        }
        let rp_id = validate_rp_id(origin, opts.rp.id.as_deref())?;

        // Check excludeCredentials against existing vault records for this RP.
        for excl in &opts.exclude_credentials {
            if self
                .records
                .iter()
                .any(|r| r.rp_id == rp_id && r.credential_id == excl.id)
            {
                return Err(WebAuthnError::CredentialAlreadyExists);
            }
        }
        // Reject duplicate credential_id under the same RP.
        if self
            .records
            .iter()
            .any(|r| r.rp_id == rp_id && r.credential_id == credential_id)
        {
            return Err(WebAuthnError::CredentialAlreadyExists);
        }

        // Validate COSE key CBOR upfront.
        let cbor_len = scan_cbor_item(&public_key_cbor, 0)?;
        if cbor_len != public_key_cbor.len() {
            return Err(WebAuthnError::InvalidCbor);
        }

        let cose_alg = opts
            .pub_key_cred_params
            .first()
            .map(|p| p.alg)
            .unwrap_or(CoseAlgorithm::Es256);

        // Per WebAuthn L2 §6.3.2: overwrite any existing discoverable credential for the same (rp_id, user_id).
        self.records
            .retain(|r| !(r.rp_id == rp_id && r.user_id == opts.user.id));

        let record = PasskeyRecord {
            credential_id: credential_id.clone(),
            rp_id: rp_id.clone(),
            user_id: opts.user.id.clone(),
            user_name: opts.user.name.clone(),
            user_display_name: opts.user.display_name.clone(),
            cose_alg,
            public_key_cbor: public_key_cbor.clone(),
            sign_count: 0,
            backup_eligible: true,
            backup_state: true,
            created_at_ms: now_ms,
            last_used_ms: now_ms,
        };
        self.records.push(record);

        let mut raw_flags = FLAG_UP | FLAG_BE | FLAG_BS | FLAG_AT;
        if user_verified {
            raw_flags |= FLAG_UV;
        }
        let auth_data = AuthenticatorData {
            rp_id_hash: rp_id_hash(&rp_id),
            flags: AuthenticatorFlags(raw_flags),
            sign_count: 0,
            attested_credential_data: Some(AttestedCredentialData {
                aaguid,
                credential_id,
                credential_public_key_cbor: public_key_cbor,
            }),
            extensions_cbor: None,
        };
        let client_data =
            CollectedClientData::new(ClientDataType::Create, opts.challenge.clone(), origin, false);
        Ok((client_data, auth_data))
    }

    /// Generates an assertion for `origin` using either `allow_credentials` or discoverable lookup.
    /// Monotonically increments the credential's `sign_count`.
    pub fn authenticate(
        &mut self,
        origin: &str,
        opts: &PublicKeyCredentialRequestOptions,
        selected_cred_id: Option<&[u8]>,
        user_verified: bool,
        now_ms: u64,
    ) -> Result<(Vec<u8>, CollectedClientData, AuthenticatorData), WebAuthnError> {
        if opts.challenge.len() < MIN_CHALLENGE_LEN {
            return Err(WebAuthnError::InvalidChallenge);
        }
        if opts.user_verification == UserVerificationRequirement::Required && !user_verified {
            return Err(WebAuthnError::UserVerificationRequired);
        }
        let rp_id = validate_rp_id(origin, opts.rp_id.as_deref())?;

        let idx = self
            .records
            .iter()
            .position(|r| {
                if r.rp_id != rp_id {
                    return false;
                }
                if let Some(sel) = selected_cred_id {
                    if r.credential_id.as_slice() != sel {
                        return false;
                    }
                }
                if opts.allow_credentials.is_empty() {
                    true
                } else {
                    opts.allow_credentials
                        .iter()
                        .any(|d| d.id == r.credential_id)
                }
            })
            .ok_or(WebAuthnError::CredentialNotFound)?;

        let rec = &mut self.records[idx];
        rec.sign_count = rec.sign_count.saturating_add(1);
        rec.last_used_ms = now_ms;

        let mut raw_flags = FLAG_UP;
        if user_verified {
            raw_flags |= FLAG_UV;
        }
        if rec.backup_eligible {
            raw_flags |= FLAG_BE;
        }
        if rec.backup_state {
            raw_flags |= FLAG_BS;
        }
        let auth_data = AuthenticatorData {
            rp_id_hash: rp_id_hash(&rp_id),
            flags: AuthenticatorFlags(raw_flags),
            sign_count: rec.sign_count,
            attested_credential_data: None,
            extensions_cbor: None,
        };
        let cred_id = rec.credential_id.clone();
        let client_data =
            CollectedClientData::new(ClientDataType::Get, opts.challenge.clone(), origin, false);
        Ok((cred_id, client_data, auth_data))
    }

    /// Verifies an incoming assertion's `AuthenticatorData` (`rpIdHash`, `UP` flag, and monotonic
    /// `signCount` rollback protection) against the stored record and updates `sign_count` on success.
    pub fn verify_assertion_auth_data(
        &mut self,
        rp_id: &str,
        credential_id: &[u8],
        auth_data: &AuthenticatorData,
    ) -> Result<u32, WebAuthnError> {
        auth_data.flags.validate()?;
        if !auth_data.flags.up() {
            return Err(WebAuthnError::InvalidFlags);
        }
        let normalized_rp = rp_id.to_ascii_lowercase();
        if auth_data.rp_id_hash != rp_id_hash(&normalized_rp) {
            return Err(WebAuthnError::RpIdMismatch);
        }
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.rp_id == normalized_rp && r.credential_id.as_slice() == credential_id)
            .ok_or(WebAuthnError::CredentialNotFound)?;
        let new_count = verify_sign_count(rec.sign_count, auth_data.sign_count)?;
        rec.sign_count = new_count;
        Ok(new_count)
    }

    /// Returns all resident Passkeys registered for `rp_id`.
    pub fn discover_for_rp(&self, rp_id: &str) -> Vec<&PasskeyRecord> {
        let lower = rp_id.to_ascii_lowercase();
        self.records.iter().filter(|r| r.rp_id == lower).collect()
    }

    /// Looks up a Passkey by `(rp_id, credential_id)`.
    pub fn get(&self, rp_id: &str, credential_id: &[u8]) -> Option<&PasskeyRecord> {
        let lower = rp_id.to_ascii_lowercase();
        self.records
            .iter()
            .find(|r| r.rp_id == lower && r.credential_id.as_slice() == credential_id)
    }

    /// Removes a Passkey by `(rp_id, credential_id)`. Returns `true` if removed.
    pub fn remove(&mut self, rp_id: &str, credential_id: &[u8]) -> bool {
        let lower = rp_id.to_ascii_lowercase();
        let before = self.records.len();
        self.records
            .retain(|r| !(r.rp_id == lower && r.credential_id.as_slice() == credential_id));
        self.records.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal valid CBOR map `{1: 2, 3: -7}` (EC2 / ES256 COSE key header).
    fn sample_cose_key_cbor() -> Vec<u8> {
        // 0xA2 = map(2), 0x01 = 1, 0x02 = 2, 0x03 = 3, 0x26 = -7
        alloc::vec![0xA2, 0x01, 0x02, 0x03, 0x26]
    }

    /// Minimal valid CBOR map `{"credProps": {"rk": true}}` encoded compactly as `{1: true}` (`0xA1, 0x01, 0xF5`).
    fn sample_extensions_cbor() -> Vec<u8> {
        alloc::vec![0xA1, 0x01, 0xF5]
    }

    #[test]
    fn rp_id_origin_validation_rules() {
        // Same-origin HTTPS.
        assert_eq!(
            validate_rp_id("https://login.example.com", Some("login.example.com")),
            Ok("login.example.com".into())
        );
        // Registrable suffix match (subdomain -> parent registrable domain).
        assert_eq!(
            validate_rp_id("https://auth.sub.example.com:8443", Some("example.com")),
            Ok("example.com".into())
        );
        // Default RP ID when None.
        assert_eq!(
            validate_rp_id("https://Example.COM", None),
            Ok("example.com".into())
        );
        // Localhost HTTP exception.
        assert_eq!(
            validate_rp_id("http://localhost:3000", Some("localhost")),
            Ok("localhost".into())
        );
        // Non-localhost HTTP must be rejected.
        assert_eq!(
            validate_rp_id("http://example.com", Some("example.com")),
            Err(WebAuthnError::InsecureOrigin)
        );
        // Bare TLD / public suffix must be rejected for registrable suffix rule.
        assert_eq!(
            validate_rp_id("https://example.com", Some("com")),
            Err(WebAuthnError::RpIdMismatch)
        );
        assert_eq!(
            validate_rp_id("https://app.co.uk", Some("co.uk")),
            Err(WebAuthnError::RpIdMismatch)
        );
        // Unrelated domain or partial-label suffix attack ("badexample.com" vs "example.com").
        assert_eq!(
            validate_rp_id("https://badexample.com", Some("example.com")),
            Err(WebAuthnError::RpIdMismatch)
        );
        // IPv4 literal rejected.
        assert_eq!(
            validate_rp_id("https://127.0.0.1", Some("127.0.0.1")),
            Err(WebAuthnError::InvalidOrigin)
        );
    }

    #[test]
    fn client_data_json_and_sha256() {
        let cd = CollectedClientData::new(
            ClientDataType::Create,
            alloc::vec![0x01, 0x02, 0x03, 0x04],
            "https://example.com",
            false,
        );
        let json = cd.to_json();
        assert_eq!(
            json,
            "{\"type\":\"webauthn.create\",\"challenge\":\"AQIDBA\",\"origin\":\"https://example.com\",\"crossOrigin\":false}"
        );
        assert_eq!(cd.sha256_hash(), sha256(json.as_bytes()));
    }

    #[test]
    fn authenticator_data_binary_layout_and_roundtrip() {
        let auth_data = AuthenticatorData {
            rp_id_hash: rp_id_hash("example.com"),
            flags: AuthenticatorFlags(FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS | FLAG_AT | FLAG_ED),
            sign_count: 42,
            attested_credential_data: Some(AttestedCredentialData {
                aaguid: [0xAB; 16],
                credential_id: alloc::vec![1, 2, 3, 4, 5, 6, 7, 8],
                credential_public_key_cbor: sample_cose_key_cbor(),
            }),
            extensions_cbor: Some(sample_extensions_cbor()),
        };

        let encoded = auth_data.encode().expect("encode authenticatorData");
        // Verify exact binary layout:
        // [0..32] rpIdHash, [32] flags, [33..37] signCount (BE 42),
        // [37..53] aaguid, [53..55] cred_id len (8), [55..63] cred_id,
        // [63..68] cose key cbor (5 bytes), [68..71] extensions cbor (3 bytes)
        assert_eq!(encoded.len(), 71);
        assert_eq!(encoded[32], FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS | FLAG_AT | FLAG_ED);
        assert_eq!(&encoded[33..37], &42u32.to_be_bytes());
        assert_eq!(&encoded[53..55], &8u16.to_be_bytes());

        let parsed = AuthenticatorData::parse(&encoded).expect("parse authenticatorData");
        assert_eq!(parsed, auth_data);
        assert!(parsed.flags.up() && parsed.flags.uv() && parsed.flags.be() && parsed.flags.bs());
    }

    #[test]
    fn sign_count_monotonic_rollback_detection() {
        // Synced passkeys with 0 -> 0 allowed.
        assert_eq!(verify_sign_count(0, 0), Ok(0));
        // Normal monotonic increment.
        assert_eq!(verify_sign_count(0, 1), Ok(1));
        assert_eq!(verify_sign_count(5, 6), Ok(6));
        // Equal or regressed non-zero counter -> rollback detected!
        assert_eq!(
            verify_sign_count(5, 5),
            Err(WebAuthnError::SignCountRollback {
                stored: 5,
                received: 5
            })
        );
        assert_eq!(
            verify_sign_count(5, 3),
            Err(WebAuthnError::SignCountRollback {
                stored: 5,
                received: 3
            })
        );
        assert_eq!(
            verify_sign_count(1, 0),
            Err(WebAuthnError::SignCountRollback {
                stored: 1,
                received: 0
            })
        );
    }

    #[test]
    fn passkey_vault_register_authenticate_and_rollback_rejection() {
        let mut vault = PasskeyVault::new();
        let challenge = alloc::vec![0x55; 32];
        let create_opts = PublicKeyCredentialCreationOptions {
            rp: PublicKeyCredentialRpEntity {
                id: Some("example.com".into()),
                name: "Example".into(),
            },
            user: PublicKeyCredentialUserEntity {
                id: alloc::vec![10, 20, 30],
                name: "alice@example.com".into(),
                display_name: "Alice".into(),
            },
            challenge: challenge.clone(),
            pub_key_cred_params: alloc::vec![PublicKeyCredentialParameters {
                alg: CoseAlgorithm::Es256
            }],
            timeout_ms: Some(60_000),
            exclude_credentials: Vec::new(),
            authenticator_selection: AuthenticatorSelectionCriteria {
                resident_key: ResidentKeyRequirement::Required,
                user_verification: UserVerificationRequirement::Required,
            },
        };

        // UV required -> rejected when user_verified == false.
        assert_eq!(
            vault.register(
                "https://login.example.com",
                &create_opts,
                alloc::vec![0xAA; 16],
                sample_cose_key_cbor(),
                [0x11; 16],
                false,
                1000
            ),
            Err(WebAuthnError::UserVerificationRequired)
        );

        let (cd, reg_auth) = vault
            .register(
                "https://login.example.com",
                &create_opts,
                alloc::vec![0xAA; 16],
                sample_cose_key_cbor(),
                [0x11; 16],
                true,
                1000,
            )
            .expect("register passkey");
        assert_eq!(cd.typ, ClientDataType::Create);
        assert!(reg_auth.flags.at());
        assert_eq!(vault.discover_for_rp("example.com").len(), 1);

        // Authenticate via discoverable lookup.
        let req_opts = PublicKeyCredentialRequestOptions {
            challenge,
            timeout_ms: Some(60_000),
            rp_id: Some("example.com".into()),
            allow_credentials: Vec::new(),
            user_verification: UserVerificationRequirement::Required,
        };
        let (cred_id, get_cd, get_auth) = vault
            .authenticate("https://app.example.com", &req_opts, None, true, 2000)
            .expect("authenticate passkey");
        assert_eq!(cred_id, alloc::vec![0xAA; 16]);
        assert_eq!(get_cd.typ, ClientDataType::Get);
        assert_eq!(get_auth.sign_count, 1);

        // Replay / rollback of sign_count=1 against stored sign_count=1 must fail.
        assert_eq!(
            vault.verify_assertion_auth_data("example.com", &cred_id, &get_auth),
            Err(WebAuthnError::SignCountRollback {
                stored: 1,
                received: 1
            })
        );

        // Next assertion with sign_count=2 succeeds.
        let mut next_auth = get_auth.clone();
        next_auth.sign_count = 2;
        assert_eq!(
            vault.verify_assertion_auth_data("example.com", &cred_id, &next_auth),
            Ok(2)
        );
    }

    #[test]
    fn malformed_authenticator_data_rejected() {
        // Truncated buffer.
        assert_eq!(
            AuthenticatorData::parse(&[0u8; 20]),
            Err(WebAuthnError::BufferTooShort)
        );
        // Invalid BS without BE flag.
        let mut bad_flags = [0u8; AUTH_DATA_MIN_LEN];
        bad_flags[32] = FLAG_UP | FLAG_BS;
        assert_eq!(
            AuthenticatorData::parse(&bad_flags),
            Err(WebAuthnError::InvalidFlags)
        );
        // Trailing bytes when neither AT nor ED is set.
        let mut trailing = [0u8; AUTH_DATA_MIN_LEN + 2];
        trailing[32] = FLAG_UP;
        assert_eq!(
            AuthenticatorData::parse(&trailing),
            Err(WebAuthnError::InvalidAuthenticatorData)
        );
        // AT flag set with truncated attested credential data.
        let mut trunc_at = [0u8; AUTH_DATA_MIN_LEN + 10];
        trunc_at[32] = FLAG_UP | FLAG_AT;
        assert_eq!(
            AuthenticatorData::parse(&trunc_at),
            Err(WebAuthnError::BufferTooShort)
        );
    }
}
