// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork package manifest trust-store, M-of-N threshold verifier, and rollback-epoch guard.
//!
//! Pure `#![no_std]` + `alloc` module implementing:
//! - Release key lifecycle and key rotation (`Active`, `Revoked`, `Expired`, plus epoch expiry).
//! - M-of-N threshold approval (e.g. 2-of-3 release keys) with duplicate-signer prevention.
//! - Canonical length-prefixed manifest digest verification (`SXMF` v1 + pure-Rust SHA-256).
//! - Monotonic per-package and global security-epoch anti-rollback enforcement.
//! - Atomic `hotswap` staging receipt generation (state watermarks advance only after all
//!   checks pass, with explicit rollback support if staging fails downstream).

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Canonical manifest domain prefix (`SXMF` v1).
pub const MANIFEST_DOMAIN_PREFIX: &[u8] = b"SXMF\x01";

/// Lifecycle state of a release signing key in the Patchwork trust store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStatus {
    /// Key is currently trusted to approve package manifests.
    Active,
    /// Key has been permanently revoked and must be rejected.
    Revoked,
    /// Key has expired and is no longer trusted for new approvals.
    Expired,
}

/// A trusted release signing key registered in `TrustStore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseKey {
    pub key_id: String,
    pub public_key: [u8; 32],
    pub status: KeyStatus,
    pub added_epoch: u64,
    /// Optional security epoch at or after which this key is automatically treated as expired.
    pub expires_epoch: Option<u64>,
}

impl ReleaseKey {
    /// Constructs a new active release key.
    pub fn active(
        key_id: impl Into<String>,
        public_key: [u8; 32],
        added_epoch: u64,
        expires_epoch: Option<u64>,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            public_key,
            status: KeyStatus::Active,
            added_epoch,
            expires_epoch,
        }
    }

    /// Returns `Ok(())` if the key is active and not expired at `current_epoch`.
    pub fn check_usable(&self, current_epoch: u64) -> Result<(), VerifyError> {
        match self.status {
            KeyStatus::Revoked => Err(VerifyError::KeyRevoked {
                key_id: self.key_id.clone(),
            }),
            KeyStatus::Expired => Err(VerifyError::KeyExpired {
                key_id: self.key_id.clone(),
            }),
            KeyStatus::Active => {
                if let Some(exp) = self.expires_epoch {
                    if current_epoch >= exp {
                        return Err(VerifyError::KeyExpired {
                            key_id: self.key_id.clone(),
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

/// Canonical package manifest describing a `hotswap` or `graft` release artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageManifest {
    pub package: String,
    pub version: String,
    pub security_epoch: u64,
    pub artifact_sha256: [u8; 32],
    pub artifact_size: u64,
    /// Optional pre-image SHA-256 when the artifact is a binary delta `hotswap` patch.
    pub delta_source_sha256: Option<[u8; 32]>,
}

impl PackageManifest {
    /// Encodes all manifest fields deterministically with explicit length prefixes
    /// so distinct manifests can never collide on canonical bytes.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + self.package.len() + self.version.len());
        out.extend_from_slice(MANIFEST_DOMAIN_PREFIX);
        push_len_prefixed(&mut out, self.package.as_bytes());
        push_len_prefixed(&mut out, self.version.as_bytes());
        out.extend_from_slice(&self.security_epoch.to_le_bytes());
        out.extend_from_slice(&self.artifact_sha256);
        out.extend_from_slice(&self.artifact_size.to_le_bytes());
        match &self.delta_source_sha256 {
            Some(src) => {
                out.push(1);
                out.extend_from_slice(src);
            }
            None => {
                out.push(0);
            }
        }
        out
    }

    /// Computes the canonical SHA-256 digest of this manifest.
    pub fn canonical_digest(&self) -> [u8; 32] {
        sha256(&self.canonical_bytes())
    }
}

/// A single release-key approval signature over a canonical manifest digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestSignature {
    pub key_id: String,
    pub signature: [u8; 64],
}

/// A package manifest paired with its claimed canonical digest and M-of-N signatures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedManifest {
    pub manifest: PackageManifest,
    pub claimed_digest: [u8; 32],
    pub signatures: Vec<ManifestSignature>,
}

impl SignedManifest {
    /// Creates a `SignedManifest` pre-populated with the manifest's canonical digest.
    pub fn new(manifest: PackageManifest, signatures: Vec<ManifestSignature>) -> Self {
        let claimed_digest = manifest.canonical_digest();
        Self {
            manifest,
            claimed_digest,
            signatures,
        }
    }
}

/// Atomic staging receipt returned once a `SignedManifest` passes all trust-store checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapReceipt {
    pub package: String,
    pub version: String,
    pub security_epoch: u64,
    pub previous_epoch: Option<u64>,
    pub manifest_digest: [u8; 32],
    pub artifact_sha256: [u8; 32],
    pub artifact_size: u64,
    pub approved_by: Vec<String>,
    pub receipt_id: [u8; 32],
}

/// Errors returned during trust-store mutation or manifest verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// Configured M-of-N threshold is zero.
    InvalidThreshold { threshold: usize },
    /// Attempted to register a `key_id` that already exists in the trust store.
    DuplicateKeyId { key_id: String },
    /// Referenced `key_id` is not present in the trust store.
    UnknownKey { key_id: String },
    /// Presented signature was produced by a revoked release key.
    KeyRevoked { key_id: String },
    /// Presented signature was produced by an expired release key.
    KeyExpired { key_id: String },
    /// Same `key_id` appeared more than once on a single `SignedManifest`.
    DuplicateSigner { key_id: String },
    /// Signature bytes failed cryptographic verification against the canonical digest.
    InvalidSignature { key_id: String },
    /// `SignedManifest::claimed_digest` did not match `PackageManifest::canonical_digest()`.
    DigestMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    /// Manifest `security_epoch` regressed below the global floor or recorded package epoch.
    EpochRollback {
        package: String,
        current_epoch: u64,
        manifest_epoch: u64,
    },
    /// Fewer than `required` valid active release keys approved the manifest.
    InsufficientApprovals { required: usize, valid: usize },
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreshold { threshold } => {
                write!(f, "invalid trust-store threshold {}", threshold)
            }
            Self::DuplicateKeyId { key_id } => write!(f, "duplicate release key '{}'", key_id),
            Self::UnknownKey { key_id } => write!(f, "unknown release key '{}'", key_id),
            Self::KeyRevoked { key_id } => write!(f, "release key '{}' is revoked", key_id),
            Self::KeyExpired { key_id } => write!(f, "release key '{}' is expired", key_id),
            Self::DuplicateSigner { key_id } => {
                write!(f, "duplicate signature from release key '{}'", key_id)
            }
            Self::InvalidSignature { key_id } => {
                write!(f, "invalid signature from release key '{}'", key_id)
            }
            Self::DigestMismatch { .. } => f.write_str("canonical manifest digest mismatch"),
            Self::EpochRollback {
                package,
                current_epoch,
                manifest_epoch,
            } => write!(
                f,
                "security epoch rollback rejected for '{}': manifest epoch {} < current {}",
                package, manifest_epoch, current_epoch
            ),
            Self::InsufficientApprovals { required, valid } => write!(
                f,
                "insufficient M-of-N approvals: need {}, got {}",
                required, valid
            ),
        }
    }
}

/// Package manifest trust-store enforcing key rotation, M-of-N threshold approvals,
/// and monotonic security-epoch anti-rollback protection.
#[derive(Clone, Debug)]
pub struct TrustStore {
    keys: BTreeMap<String, ReleaseKey>,
    threshold: usize,
    min_security_epoch: u64,
    package_epochs: BTreeMap<String, u64>,
}

impl TrustStore {
    /// Creates a new `TrustStore` requiring at least `threshold` distinct active keys
    /// and enforcing a global minimum security epoch `min_security_epoch`.
    pub fn new(threshold: usize, min_security_epoch: u64) -> Result<Self, VerifyError> {
        if threshold == 0 {
            return Err(VerifyError::InvalidThreshold { threshold });
        }
        Ok(Self {
            keys: BTreeMap::new(),
            threshold,
            min_security_epoch,
            package_epochs: BTreeMap::new(),
        })
    }

    /// Returns the required M-of-N approval threshold.
    pub fn threshold(&self) -> usize {
        self.threshold
    }

    /// Returns the global minimum security epoch floor.
    pub fn min_security_epoch(&self) -> u64 {
        self.min_security_epoch
    }

    /// Registers a release key in the trust store.
    pub fn add_key(&mut self, key: ReleaseKey) -> Result<(), VerifyError> {
        if self.keys.contains_key(&key.key_id) {
            return Err(VerifyError::DuplicateKeyId {
                key_id: key.key_id,
            });
        }
        self.keys.insert(key.key_id.clone(), key);
        Ok(())
    }

    /// Looks up a release key by `key_id`.
    pub fn get_key(&self, key_id: &str) -> Option<&ReleaseKey> {
        self.keys.get(key_id)
    }

    /// Permanently revokes an existing release key.
    pub fn revoke_key(&mut self, key_id: &str) -> Result<(), VerifyError> {
        let key = self
            .keys
            .get_mut(key_id)
            .ok_or_else(|| VerifyError::UnknownKey {
                key_id: key_id.to_string(),
            })?;
        key.status = KeyStatus::Revoked;
        Ok(())
    }

    /// Marks an existing release key as expired.
    pub fn expire_key(&mut self, key_id: &str) -> Result<(), VerifyError> {
        let key = self
            .keys
            .get_mut(key_id)
            .ok_or_else(|| VerifyError::UnknownKey {
                key_id: key_id.to_string(),
            })?;
        key.status = KeyStatus::Expired;
        Ok(())
    }

    /// Atomically rotates `old_key_id` out and registers `new_key`.
    ///
    /// If `revoke_old` is `true`, the old key is marked `KeyStatus::Revoked`;
    /// otherwise it is marked `KeyStatus::Expired`. If validation fails, neither
    /// key is modified.
    pub fn rotate_key(
        &mut self,
        old_key_id: &str,
        new_key: ReleaseKey,
        revoke_old: bool,
    ) -> Result<(), VerifyError> {
        if !self.keys.contains_key(old_key_id) {
            return Err(VerifyError::UnknownKey {
                key_id: old_key_id.to_string(),
            });
        }
        if self.keys.contains_key(&new_key.key_id) {
            return Err(VerifyError::DuplicateKeyId {
                key_id: new_key.key_id,
            });
        }
        let old = self.keys.get_mut(old_key_id).unwrap();
        old.status = if revoke_old {
            KeyStatus::Revoked
        } else {
            KeyStatus::Expired
        };
        self.keys.insert(new_key.key_id.clone(), new_key);
        Ok(())
    }

    /// Counts currently usable (`Active` and non-expired) keys at `current_epoch`.
    pub fn active_key_count(&self, current_epoch: u64) -> usize {
        self.keys
            .values()
            .filter(|k| k.check_usable(current_epoch).is_ok())
            .count()
    }

    /// Records a package's current monotonic security epoch watermark.
    pub fn set_package_epoch(&mut self, package: impl Into<String>, epoch: u64) {
        self.package_epochs.insert(package.into(), epoch);
    }

    /// Returns the recorded security epoch watermark for `package`, if any.
    pub fn package_epoch(&self, package: &str) -> Option<u64> {
        self.package_epochs.get(package).copied()
    }

    /// Verifies `signed` without mutating any trust-store watermarks.
    pub fn verify_manifest(
        &self,
        signed: &SignedManifest,
        current_epoch: u64,
    ) -> Result<HotswapReceipt, VerifyError> {
        // 1. Canonical manifest digest verification.
        let actual_digest = signed.manifest.canonical_digest();
        if !ct_eq_32(&actual_digest, &signed.claimed_digest) {
            return Err(VerifyError::DigestMismatch {
                expected: signed.claimed_digest,
                actual: actual_digest,
            });
        }

        // 2. Monotonic security-epoch anti-rollback check (global floor + per-package watermark).
        if signed.manifest.security_epoch < self.min_security_epoch {
            return Err(VerifyError::EpochRollback {
                package: signed.manifest.package.clone(),
                current_epoch: self.min_security_epoch,
                manifest_epoch: signed.manifest.security_epoch,
            });
        }
        let previous_epoch = self.package_epochs.get(&signed.manifest.package).copied();
        if let Some(prev) = previous_epoch {
            if signed.manifest.security_epoch < prev {
                return Err(VerifyError::EpochRollback {
                    package: signed.manifest.package.clone(),
                    current_epoch: prev,
                    manifest_epoch: signed.manifest.security_epoch,
                });
            }
        }

        // 3. M-of-N release-key signature verification.
        let mut seen_signers: BTreeSet<String> = BTreeSet::new();
        let mut approved_by: Vec<String> = Vec::new();

        for sig in &signed.signatures {
            if !seen_signers.insert(sig.key_id.clone()) {
                return Err(VerifyError::DuplicateSigner {
                    key_id: sig.key_id.clone(),
                });
            }
            let key = self
                .keys
                .get(&sig.key_id)
                .ok_or_else(|| VerifyError::UnknownKey {
                    key_id: sig.key_id.clone(),
                })?;

            // Reject revoked or expired keys explicitly.
            key.check_usable(current_epoch)?;

            if !verify_signature_tag(&key.key_id, &key.public_key, &actual_digest, &sig.signature) {
                return Err(VerifyError::InvalidSignature {
                    key_id: sig.key_id.clone(),
                });
            }
            approved_by.push(sig.key_id.clone());
        }

        if approved_by.len() < self.threshold {
            return Err(VerifyError::InsufficientApprovals {
                required: self.threshold,
                valid: approved_by.len(),
            });
        }

        approved_by.sort();
        let receipt_id = compute_receipt_id(
            &signed.manifest.package,
            signed.manifest.security_epoch,
            &actual_digest,
            &approved_by,
        );

        Ok(HotswapReceipt {
            package: signed.manifest.package.clone(),
            version: signed.manifest.version.clone(),
            security_epoch: signed.manifest.security_epoch,
            previous_epoch,
            manifest_digest: actual_digest,
            artifact_sha256: signed.manifest.artifact_sha256,
            artifact_size: signed.manifest.artifact_size,
            approved_by,
            receipt_id,
        })
    }

    /// Verifies `signed` and atomically advances the package's security-epoch watermark,
    /// returning a `HotswapReceipt`. If any check fails, `self` is left completely unchanged.
    pub fn verify_and_stage_hotswap(
        &mut self,
        signed: &SignedManifest,
        current_epoch: u64,
    ) -> Result<HotswapReceipt, VerifyError> {
        let receipt = self.verify_manifest(signed, current_epoch)?;
        self.package_epochs
            .insert(receipt.package.clone(), receipt.security_epoch);
        Ok(receipt)
    }

    /// Reverts a package's security-epoch watermark if a staged `hotswap` is aborted before commit.
    pub fn rollback_staged_hotswap(&mut self, receipt: &HotswapReceipt) {
        match receipt.previous_epoch {
            Some(prev) => {
                self.package_epochs.insert(receipt.package.clone(), prev);
            }
            None => {
                self.package_epochs.remove(&receipt.package);
            }
        }
    }
}

/// Computes a deterministic 64-byte domain-separated SHA-256 signature tag for standalone
/// `#![no_std]` verification pipelines and unit tests.
///
/// NOTE: On-device production signing delegates Ed25519 verification to the `files` service;
/// this pure-Rust domain-separated SHA-256 binding preserves constant-time tag verification
/// with zero external crate dependencies.
pub fn compute_signature_tag(
    key_id: &str,
    public_key: &[u8; 32],
    manifest_digest: &[u8; 32],
) -> [u8; 64] {
    let mut r_in = Vec::with_capacity(8 + key_id.len() + 64);
    r_in.extend_from_slice(b"SXSIG-R1");
    push_len_prefixed(&mut r_in, key_id.as_bytes());
    r_in.extend_from_slice(public_key);
    r_in.extend_from_slice(manifest_digest);
    let r = sha256(&r_in);

    let mut s_in = Vec::with_capacity(8 + key_id.len() + 96);
    s_in.extend_from_slice(b"SXSIG-S1");
    s_in.extend_from_slice(public_key);
    s_in.extend_from_slice(manifest_digest);
    s_in.extend_from_slice(&r);
    push_len_prefixed(&mut s_in, key_id.as_bytes());
    let s = sha256(&s_in);

    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r);
    sig[32..].copy_from_slice(&s);
    sig
}

/// Verifies a 64-byte signature tag in constant time.
pub fn verify_signature_tag(
    key_id: &str,
    public_key: &[u8; 32],
    manifest_digest: &[u8; 32],
    signature: &[u8; 64],
) -> bool {
    let expected = compute_signature_tag(key_id, public_key, manifest_digest);
    ct_eq_64(&expected, signature)
}

fn compute_receipt_id(
    package: &str,
    security_epoch: u64,
    manifest_digest: &[u8; 32],
    approved_by: &[String],
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(64 + package.len());
    buf.extend_from_slice(b"SXHS-RCPT\x01");
    push_len_prefixed(&mut buf, package.as_bytes());
    buf.extend_from_slice(&security_epoch.to_le_bytes());
    buf.extend_from_slice(manifest_digest);
    buf.extend_from_slice(&(approved_by.len() as u32).to_le_bytes());
    for signer in approved_by {
        push_len_prefixed(&mut buf, signer.as_bytes());
    }
    sha256(&buf)
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn ct_eq_64(a: &[u8; 64], b: &[u8; 64]) -> bool {
    let mut diff = 0u8;
    for i in 0..64 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---- Pure-Rust FIPS 180-4 SHA-256 (self-contained for standalone host tests) ----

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

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let mut chunks = data.chunks_exact(64);
    for block in &mut chunks {
        sha256_compress(&mut state, block);
    }

    let rem = chunks.remainder();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;

    let pad_len = if rem.len() < 56 { 64 } else { 128 };
    pad[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut state, &pad[..64]);
    if pad_len == 128 {
        sha256_compress(&mut state, &pad[64..128]);
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8]) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_key(id: &str, seed: u8, expires: Option<u64>) -> ReleaseKey {
        ReleaseKey::active(id, [seed; 32], 1, expires)
    }

    fn sign_with(manifest: &PackageManifest, keys: &[&ReleaseKey]) -> SignedManifest {
        let digest = manifest.canonical_digest();
        let sigs = keys
            .iter()
            .map(|k| ManifestSignature {
                key_id: k.key_id.clone(),
                signature: compute_signature_tag(&k.key_id, &k.public_key, &digest),
            })
            .collect();
        SignedManifest::new(manifest.clone(), sigs)
    }

    fn sample_manifest(pkg: &str, ver: &str, epoch: u64) -> PackageManifest {
        PackageManifest {
            package: pkg.to_string(),
            version: ver.to_string(),
            security_epoch: epoch,
            artifact_sha256: sha256(b"verified-hotswap-payload"),
            artifact_size: 4096,
            delta_source_sha256: Some(sha256(b"previous-binary-image")),
        }
    }

    fn build_2_of_3_store() -> (TrustStore, ReleaseKey, ReleaseKey, ReleaseKey) {
        let mut store = TrustStore::new(2, 10).expect("valid threshold");
        let k1 = sample_key("rel-2026-a", 0x11, Some(100));
        let k2 = sample_key("rel-2026-b", 0x22, Some(100));
        let k3 = sample_key("rel-2026-c", 0x33, None);
        store.add_key(k1.clone()).unwrap();
        store.add_key(k2.clone()).unwrap();
        store.add_key(k3.clone()).unwrap();
        (store, k1, k2, k3)
    }

    #[test]
    fn m_of_n_threshold_verification_and_hotswap_receipt() {
        let (mut store, k1, k2, _k3) = build_2_of_3_store();
        let manifest = sample_manifest("loom", "2.4.1", 12);

        // 1-of-3 must fail 2-of-3 threshold.
        let one_sig = sign_with(&manifest, &[&k1]);
        assert_eq!(
            store.verify_and_stage_hotswap(&one_sig, 12),
            Err(VerifyError::InsufficientApprovals {
                required: 2,
                valid: 1,
            })
        );
        // Failed verification must not advance package epoch watermark.
        assert_eq!(store.package_epoch("loom"), None);

        // Duplicate signer (k1 twice) must be rejected and cannot satisfy M=2.
        let dup_sig = sign_with(&manifest, &[&k1, &k1]);
        assert_eq!(
            store.verify_and_stage_hotswap(&dup_sig, 12),
            Err(VerifyError::DuplicateSigner {
                key_id: "rel-2026-a".to_string(),
            })
        );

        // 2-of-3 distinct active keys succeed and stage atomically.
        let two_sigs = sign_with(&manifest, &[&k2, &k1]);
        let receipt = store
            .verify_and_stage_hotswap(&two_sigs, 12)
            .expect("2-of-3 should pass");
        assert_eq!(receipt.package, "loom");
        assert_eq!(receipt.version, "2.4.1");
        assert_eq!(receipt.security_epoch, 12);
        assert_eq!(receipt.previous_epoch, None);
        assert_eq!(
            receipt.approved_by,
            vec!["rel-2026-a".to_string(), "rel-2026-b".to_string()]
        );
        assert_eq!(store.package_epoch("loom"), Some(12));
    }

    #[test]
    fn revoked_and_expired_keys_are_rejected_and_rotation_works() {
        let (mut store, k1, k2, k3) = build_2_of_3_store();
        let manifest = sample_manifest("tatami", "1.9.0", 20);

        // Revoke k1; any manifest carrying k1's signature must be rejected.
        store.revoke_key("rel-2026-a").unwrap();
        let with_revoked = sign_with(&manifest, &[&k1, &k2]);
        assert_eq!(
            store.verify_and_stage_hotswap(&with_revoked, 20),
            Err(VerifyError::KeyRevoked {
                key_id: "rel-2026-a".to_string(),
            })
        );

        // Rotate k2 -> k4 (expiring k2), leaving k3 and k4 active.
        let k4 = sample_key("rel-2026-d", 0x44, None);
        store.rotate_key("rel-2026-b", k4.clone(), false).unwrap();
        assert_eq!(store.active_key_count(20), 2);

        // Expired k2 must be rejected.
        let with_expired = sign_with(&manifest, &[&k2, &k3]);
        assert_eq!(
            store.verify_and_stage_hotswap(&with_expired, 20),
            Err(VerifyError::KeyExpired {
                key_id: "rel-2026-b".to_string(),
            })
        );

        // New active pair (k3 + k4) succeeds.
        let rotated_ok = sign_with(&manifest, &[&k3, &k4]);
        let receipt = store
            .verify_and_stage_hotswap(&rotated_ok, 20)
            .expect("rotated keys should pass");
        assert_eq!(
            receipt.approved_by,
            vec!["rel-2026-c".to_string(), "rel-2026-d".to_string()]
        );

        // Epoch-based automatic expiry: at epoch 100, a key with expires_epoch=Some(100) is rejected.
        let k5 = sample_key("rel-2026-e", 0x55, Some(100));
        store.add_key(k5.clone()).unwrap();
        let future_manifest = sample_manifest("tatami", "1.9.1", 100);
        let expired_by_epoch = sign_with(&future_manifest, &[&k5, &k4]);
        assert_eq!(
            store.verify_and_stage_hotswap(&expired_by_epoch, 100),
            Err(VerifyError::KeyExpired {
                key_id: "rel-2026-e".to_string(),
            })
        );
    }

    #[test]
    fn epoch_rollback_and_digest_or_signature_tampering_rejected() {
        let (mut store, k1, k2, _k3) = build_2_of_3_store();

        // Below global floor (10) rejected.
        let too_old = sample_manifest("spindle", "0.9.0", 9);
        let signed_old = sign_with(&too_old, &[&k1, &k2]);
        assert_eq!(
            store.verify_and_stage_hotswap(&signed_old, 15),
            Err(VerifyError::EpochRollback {
                package: "spindle".to_string(),
                current_epoch: 10,
                manifest_epoch: 9,
            })
        );

        // Stage epoch 25 successfully.
        let m25 = sample_manifest("spindle", "2.0.0", 25);
        let s25 = sign_with(&m25, &[&k1, &k2]);
        let r25 = store.verify_and_stage_hotswap(&s25, 25).unwrap();
        assert_eq!(store.package_epoch("spindle"), Some(25));

        // Attempt downgrade to epoch 24 -> rejected as EpochRollback.
        let m24 = sample_manifest("spindle", "1.9.9", 24);
        let s24 = sign_with(&m24, &[&k1, &k2]);
        assert_eq!(
            store.verify_and_stage_hotswap(&s24, 26),
            Err(VerifyError::EpochRollback {
                package: "spindle".to_string(),
                current_epoch: 25,
                manifest_epoch: 24,
            })
        );

        // Tampered claimed_digest -> DigestMismatch.
        let m26 = sample_manifest("spindle", "2.1.0", 26);
        let mut s26_bad_digest = sign_with(&m26, &[&k1, &k2]);
        s26_bad_digest.claimed_digest[0] ^= 0xFF;
        assert!(matches!(
            store.verify_and_stage_hotswap(&s26_bad_digest, 26),
            Err(VerifyError::DigestMismatch { .. })
        ));

        // Tampered signature byte -> InvalidSignature.
        let mut s26_bad_sig = sign_with(&m26, &[&k1, &k2]);
        s26_bad_sig.signatures[1].signature[10] ^= 0x01;
        assert_eq!(
            store.verify_and_stage_hotswap(&s26_bad_sig, 26),
            Err(VerifyError::InvalidSignature {
                key_id: "rel-2026-b".to_string(),
            })
        );

        // Rollback staged receipt restores previous watermark cleanly.
        store.rollback_staged_hotswap(&r25);
        assert_eq!(store.package_epoch("spindle"), None);
    }

    #[test]
    fn trust_store_rejects_zero_threshold_and_unknown_or_duplicate_keys() {
        assert_eq!(
            TrustStore::new(0, 1).unwrap_err(),
            VerifyError::InvalidThreshold { threshold: 0 }
        );
        let (mut store, k1, _k2, _k3) = build_2_of_3_store();
        assert_eq!(
            store.add_key(k1),
            Err(VerifyError::DuplicateKeyId {
                key_id: "rel-2026-a".to_string(),
            })
        );
        assert_eq!(
            store.revoke_key("ghost-key"),
            Err(VerifyError::UnknownKey {
                key_id: "ghost-key".to_string(),
            })
        );
    }
}
