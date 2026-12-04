// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork A/B delta OTA feed model: HMAC-tagged manifests, anti-rollback epochs, boot-slot health.
//!
//! Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` OTA server module
//! providing:
//! - **`OtaChannel`** (`Stable`, `Beta`, `Canary`) feed channel binding.
//! - **`SignedOtaManifest`** with canonical length-prefixed serialization,
//!   pure-Rust FIPS 180-4 SHA-256, RFC 2104 HMAC-SHA256 tags (shared-key
//!   MACs, not public-key signatures: whoever can verify a tag holds the key
//!   that makes one, so a real feed needs Ed25519 like sex-pkg before devices
//!   rely on it), constant-time tag comparison, M-of-N threshold approval, and strict
//!   monotonic anti-rollback `security_epoch` enforcement.
//! - **`DeltaChunkPlan`** (`DeltaChunk::CopyFromSlotA` | `DeltaChunk::PatchDeltaBytes`)
//!   that reconstructs the standby image into `SlotB` (or `SlotA` on alternating
//!   swaps) and verifies the full post-image SHA-256 before ever marking the
//!   standby slot bootable for `Reboot`.
//! - **`SlotHealthController`** tracking A/B boot slots and `boot_attempts`
//!   (default max 3), promoting the standby slot to `Healthy` on the first clean
//!   userspace health-check, or automatically rolling back to the last `Healthy`
//!   slot (`SlotA`) after 3 failed boots.
//! - **`OtaFeedClient`** orchestrating manifest verification, delta staging,
//!   and health-gated epoch latching.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Domain prefix for canonical OTA manifest digests (`SXOTA` v1 manifest).
pub const OTA_MANIFEST_DOMAIN: &[u8] = b"SXOTA\x01MF";

/// Domain prefix for canonical delta chunk plan digests (`SXOTA` v1 plan).
pub const OTA_PLAN_DOMAIN: &[u8] = b"SXOTA\x01PL";

/// Domain prefix for HMAC-SHA256 release signature tags (`SXOTA` v1 signature).
pub const OTA_SIGNATURE_DOMAIN: &[u8] = b"SXOTA\x01SIG";

/// Default maximum failed boot attempts before automatic A/B rollback.
pub const DEFAULT_MAX_BOOT_ATTEMPTS: u8 = 3;

/// Default maximum standby image size accepted during delta reconstruction (64 MiB).
pub const DEFAULT_MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Default chunk size used by `DeltaChunkPlan::from_images` (4 KiB).
pub const DEFAULT_DELTA_CHUNK_BYTES: usize = 4096;

/// Release channel subscribed by an `OtaFeedClient`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OtaChannel {
    Stable,
    Beta,
    Canary,
}

impl OtaChannel {
    /// Canonical lowercase channel identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Canary => "canary",
        }
    }

    /// Canonical wire tag byte included in manifest digests.
    pub const fn tag_byte(self) -> u8 {
        match self {
            Self::Stable => 0x01,
            Self::Beta => 0x02,
            Self::Canary => 0x03,
        }
    }
}

impl fmt::Display for OtaChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A/B system boot slot identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BootSlot {
    SlotA,
    SlotB,
}

impl BootSlot {
    /// Returns the opposite standby slot.
    pub const fn other(self) -> Self {
        match self {
            Self::SlotA => Self::SlotB,
            Self::SlotB => Self::SlotA,
        }
    }

    /// Canonical slot label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SlotA => "SlotA",
            Self::SlotB => "SlotB",
        }
    }
}

impl fmt::Display for BootSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle state of an A/B boot slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    /// Confirmed bootable and verified by userspace health-check.
    Healthy,
    /// Verified `hotswap` image staged; awaiting `Reboot` and clean userspace health-check.
    StagedUnverified,
    /// Empty, invalidated, or rolled back after exhausting boot attempts.
    Unbootable,
}

/// Metadata tracked per A/B boot slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotMetadata {
    pub slot: BootSlot,
    pub state: SlotState,
    pub security_epoch: u64,
    pub image_sha256: [u8; 32],
    pub boot_attempts: u8,
}

/// Outcome returned by `SlotHealthController` boot lifecycle transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootOutcome {
    /// Standby slot passed its first clean userspace health-check and is now `Healthy`.
    PromotedHealthy {
        slot: BootSlot,
        security_epoch: u64,
    },
    /// Boot attempt recorded; slot remains active while under the failure limit.
    BootAttemptRecorded {
        slot: BootSlot,
        attempts: u8,
        max_attempts: u8,
    },
    /// Active unverified slot reached `max_boot_attempts` and rolled back to the healthy fallback slot.
    RolledBack {
        failed_slot: BootSlot,
        fallback_slot: BootSlot,
        fallback_epoch: u64,
    },
}

/// Lifecycle state of a trusted OTA release signing key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtaKeyStatus {
    Active,
    Revoked,
    Expired,
}

/// Trusted OTA signing key registered in `OtaFeedClient`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedOtaKey {
    pub key_id: String,
    pub key_material: [u8; 32],
    pub status: OtaKeyStatus,
    pub expires_epoch: Option<u64>,
}

impl TrustedOtaKey {
    /// Creates an active trusted OTA signing key.
    pub fn active(
        key_id: impl Into<String>,
        key_material: [u8; 32],
        expires_epoch: Option<u64>,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            key_material,
            status: OtaKeyStatus::Active,
            expires_epoch,
        }
    }

    /// Checks whether the key is active and not expired at `epoch`.
    pub fn check_usable(&self, epoch: u64) -> Result<(), OtaError> {
        match self.status {
            OtaKeyStatus::Revoked => Err(OtaError::KeyRevoked {
                key_id: self.key_id.clone(),
            }),
            OtaKeyStatus::Expired => Err(OtaError::KeyExpired {
                key_id: self.key_id.clone(),
            }),
            OtaKeyStatus::Active => {
                if let Some(exp) = self.expires_epoch {
                    if epoch >= exp {
                        return Err(OtaError::KeyExpired {
                            key_id: self.key_id.clone(),
                        });
                    }
                }
                Ok(())
            }
        }
    }
}

/// Detached HMAC-SHA256 signature tag attached to a `SignedOtaManifest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestSignature {
    pub key_id: String,
    pub tag: [u8; 32],
}

/// Errors produced by OTA manifest verification, delta staging, or A/B slot health control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OtaError {
    InvalidThreshold {
        threshold: usize,
    },
    DuplicateKeyId {
        key_id: String,
    },
    UnknownKey {
        key_id: String,
    },
    KeyRevoked {
        key_id: String,
    },
    KeyExpired {
        key_id: String,
    },
    DuplicateSigner {
        key_id: String,
    },
    InvalidSignature {
        key_id: String,
    },
    InsufficientSignatures {
        required: usize,
        valid: usize,
    },
    ChannelMismatch {
        expected: OtaChannel,
        actual: OtaChannel,
    },
    RollbackEpochRefused {
        current_epoch: u64,
        manifest_epoch: u64,
    },
    PlanDigestMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    ManifestPlanMismatch,
    SourceHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    ChunkHashMismatch {
        chunk_index: usize,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    ChunkOutOfBounds {
        chunk_index: usize,
        offset: u64,
        len: u64,
        source_len: usize,
    },
    TargetSizeExceeded {
        max_allowed: usize,
        requested: u64,
    },
    TargetSizeMismatch {
        expected: usize,
        actual: usize,
    },
    TargetHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    ArithmeticOverflow,
    NoHealthyFallbackSlot,
    SlotNotBootable {
        slot: BootSlot,
    },
    /// The running slot is not yet confirmed healthy; staging now would
    /// overwrite the healthy fallback slot.
    ActiveSlotUnconfirmed {
        slot: BootSlot,
    },
}

impl fmt::Display for OtaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreshold { threshold } => {
                write!(f, "invalid OTA signature threshold {}", threshold)
            }
            Self::DuplicateKeyId { key_id } => write!(f, "duplicate trusted key '{}'", key_id),
            Self::UnknownKey { key_id } => write!(f, "unknown OTA signing key '{}'", key_id),
            Self::KeyRevoked { key_id } => write!(f, "revoked OTA signing key '{}'", key_id),
            Self::KeyExpired { key_id } => write!(f, "expired OTA signing key '{}'", key_id),
            Self::DuplicateSigner { key_id } => {
                write!(f, "duplicate manifest signer '{}'", key_id)
            }
            Self::InvalidSignature { key_id } => {
                write!(f, "invalid HMAC signature tag for key '{}'", key_id)
            }
            Self::InsufficientSignatures { required, valid } => write!(
                f,
                "insufficient valid OTA signatures: need {}, got {}",
                required, valid
            ),
            Self::ChannelMismatch { expected, actual } => write!(
                f,
                "OTA channel mismatch: subscribed to {}, manifest is {}",
                expected, actual
            ),
            Self::RollbackEpochRefused {
                current_epoch,
                manifest_epoch,
            } => write!(
                f,
                "anti-rollback refused downgrade: manifest epoch {} < current epoch {}",
                manifest_epoch, current_epoch
            ),
            Self::PlanDigestMismatch { .. } => {
                f.write_str("delta chunk plan SHA-256 does not match signed manifest")
            }
            Self::ManifestPlanMismatch => {
                f.write_str("delta chunk plan metadata disagrees with signed manifest")
            }
            Self::SourceHashMismatch { .. } => {
                f.write_str("active slot image SHA-256 does not match delta source hash")
            }
            Self::ChunkHashMismatch { chunk_index, .. } => {
                write!(f, "tampered delta chunk {} failed SHA-256 check", chunk_index)
            }
            Self::ChunkOutOfBounds {
                chunk_index,
                offset,
                len,
                source_len,
            } => write!(
                f,
                "delta chunk {} copy range {}..{} exceeds active slot size {}",
                chunk_index,
                offset,
                offset.saturating_add(*len),
                source_len
            ),
            Self::TargetSizeExceeded {
                max_allowed,
                requested,
            } => write!(
                f,
                "target image size {} exceeds max hotswap bound {}",
                requested, max_allowed
            ),
            Self::TargetSizeMismatch { expected, actual } => write!(
                f,
                "reconstructed standby image size mismatch: expected {}, got {}",
                expected, actual
            ),
            Self::TargetHashMismatch { .. } => {
                f.write_str("reconstructed standby image SHA-256 mismatch; standby not marked bootable")
            }
            Self::ArithmeticOverflow => f.write_str("integer overflow while applying delta plan"),
            Self::NoHealthyFallbackSlot => {
                f.write_str("cannot roll back: fallback slot is not healthy")
            }
            Self::SlotNotBootable { slot } => {
                write!(f, "slot {} is not in a bootable state", slot)
            }
            Self::ActiveSlotUnconfirmed { slot } => {
                write!(f, "running slot {} is not confirmed healthy yet", slot)
            }
        }
    }
}

/// Signed OTA manifest authorizing a verified `hotswap` delta update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedOtaManifest {
    pub version: String,
    pub channel: OtaChannel,
    pub security_epoch: u64,
    pub source_image_sha256: [u8; 32],
    pub target_image_sha256: [u8; 32],
    pub target_image_size: u64,
    pub delta_plan_sha256: [u8; 32],
    pub signatures: Vec<ManifestSignature>,
}

impl SignedOtaManifest {
    /// Constructs an unsigned OTA manifest bound to a concrete `DeltaChunkPlan`.
    pub fn from_plan(
        version: impl Into<String>,
        channel: OtaChannel,
        security_epoch: u64,
        plan: &DeltaChunkPlan,
    ) -> Self {
        Self {
            version: version.into(),
            channel,
            security_epoch,
            source_image_sha256: plan.source_image_sha256,
            target_image_sha256: plan.target_image_sha256,
            target_image_size: plan.target_image_size,
            delta_plan_sha256: plan.canonical_digest(),
            signatures: Vec::new(),
        }
    }

    /// Deterministically serializes all signed manifest fields with explicit length prefixes.
    pub fn canonical_payload_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(140 + self.version.len());
        out.extend_from_slice(OTA_MANIFEST_DOMAIN);
        push_len_prefixed(&mut out, self.version.as_bytes());
        out.push(self.channel.tag_byte());
        out.extend_from_slice(&self.security_epoch.to_le_bytes());
        out.extend_from_slice(&self.source_image_sha256);
        out.extend_from_slice(&self.target_image_sha256);
        out.extend_from_slice(&self.target_image_size.to_le_bytes());
        out.extend_from_slice(&self.delta_plan_sha256);
        out
    }

    /// Computes the SHA-256 digest over `canonical_payload_bytes()`.
    pub fn canonical_digest(&self) -> [u8; 32] {
        sha256(&self.canonical_payload_bytes())
    }

    /// Signs this manifest using the provided trusted key material and appends the signature tag.
    pub fn sign_with(&mut self, key_id: impl Into<String>, key_material: &[u8; 32]) {
        let id = key_id.into();
        let digest = self.canonical_digest();
        let tag = compute_manifest_signature_tag(&id, key_material, &digest);
        self.signatures.push(ManifestSignature { key_id: id, tag });
    }
}

/// Receipt produced when `OtaFeedClient::verify_manifest` succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedManifestReceipt {
    pub version: String,
    pub channel: OtaChannel,
    pub security_epoch: u64,
    pub manifest_digest: [u8; 32],
    pub approved_by: Vec<String>,
}

/// A single operation in a chunked A/B delta patch plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaChunk {
    /// Copy `len` unmodified bytes from active slot (`SlotA`) starting at `src_offset`.
    CopyFromSlotA { src_offset: u64, len: u64 },
    /// Emit patched bytes directly into standby slot (`SlotB`), guarded by per-chunk SHA-256.
    PatchDeltaBytes {
        data: Vec<u8>,
        chunk_sha256: [u8; 32],
    },
}

impl DeltaChunk {
    /// Helper that builds a `PatchDeltaBytes` chunk with its exact SHA-256 digest.
    pub fn patch_bytes(data: Vec<u8>) -> Self {
        let chunk_sha256 = sha256(&data);
        Self::PatchDeltaBytes { data, chunk_sha256 }
    }
}

/// Chunked delta patch plan targeting the standby A/B slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeltaChunkPlan {
    pub source_image_sha256: [u8; 32],
    pub target_image_sha256: [u8; 32],
    pub target_image_size: u64,
    pub chunks: Vec<DeltaChunk>,
}

impl DeltaChunkPlan {
    /// Plans a chunked delta from `slot_a` to `target_image` using fixed `chunk_size` windows.
    ///
    /// Identical blocks emit `DeltaChunk::CopyFromSlotA`; differing or newly appended blocks
    /// emit `DeltaChunk::PatchDeltaBytes` with per-chunk SHA-256 verification.
    pub fn from_images(slot_a: &[u8], target_image: &[u8], chunk_size: usize) -> Self {
        let step = chunk_size.max(1);
        let mut chunks = Vec::new();
        let mut offset = 0usize;

        while offset < target_image.len() {
            let end = offset.saturating_add(step).min(target_image.len());
            let target_slice = &target_image[offset..end];
            let len = target_slice.len();

            let matches_slot_a = end <= slot_a.len() && &slot_a[offset..end] == target_slice;
            if matches_slot_a {
                // Coalesce contiguous CopyFromSlotA chunks to keep plans compact.
                if let Some(DeltaChunk::CopyFromSlotA {
                    src_offset,
                    len: prev_len,
                }) = chunks.last_mut()
                {
                    if src_offset.saturating_add(*prev_len) == offset as u64 {
                        *prev_len = prev_len.saturating_add(len as u64);
                        offset = end;
                        continue;
                    }
                }
                chunks.push(DeltaChunk::CopyFromSlotA {
                    src_offset: offset as u64,
                    len: len as u64,
                });
            } else {
                chunks.push(DeltaChunk::patch_bytes(target_slice.to_vec()));
            }
            offset = end;
        }

        Self {
            source_image_sha256: sha256(slot_a),
            target_image_sha256: sha256(target_image),
            target_image_size: target_image.len() as u64,
            chunks,
        }
    }

    /// Computes a deterministic SHA-256 commitment over the full chunk plan.
    pub fn canonical_digest(&self) -> [u8; 32] {
        let mut buf = Vec::with_capacity(96 + self.chunks.len() * 40);
        buf.extend_from_slice(OTA_PLAN_DOMAIN);
        buf.extend_from_slice(&self.source_image_sha256);
        buf.extend_from_slice(&self.target_image_sha256);
        buf.extend_from_slice(&self.target_image_size.to_le_bytes());
        buf.extend_from_slice(&(self.chunks.len() as u64).to_le_bytes());

        for chunk in &self.chunks {
            match chunk {
                DeltaChunk::CopyFromSlotA { src_offset, len } => {
                    buf.push(0x01);
                    buf.extend_from_slice(&src_offset.to_le_bytes());
                    buf.extend_from_slice(&len.to_le_bytes());
                }
                DeltaChunk::PatchDeltaBytes { data, chunk_sha256 } => {
                    buf.push(0x02);
                    buf.extend_from_slice(chunk_sha256);
                    push_len_prefixed(&mut buf, data);
                }
            }
        }
        sha256(&buf)
    }

    /// Applies the chunk plan against `slot_a`, verifying source hash, every delta chunk hash,
    /// strict size bounds, and the final reconstructed image SHA-256.
    pub fn apply_to_standby(
        &self,
        slot_a: &[u8],
        max_image_bytes: usize,
    ) -> Result<Vec<u8>, OtaError> {
        let actual_source_hash = sha256(slot_a);
        if !constant_time_eq(&actual_source_hash, &self.source_image_sha256) {
            return Err(OtaError::SourceHashMismatch {
                expected: self.source_image_sha256,
                actual: actual_source_hash,
            });
        }

        if self.target_image_size > max_image_bytes as u64 {
            return Err(OtaError::TargetSizeExceeded {
                max_allowed: max_image_bytes,
                requested: self.target_image_size,
            });
        }
        let expected_size = usize::try_from(self.target_image_size)
            .map_err(|_| OtaError::ArithmeticOverflow)?;
        let mut standby = Vec::with_capacity(expected_size);

        for (idx, chunk) in self.chunks.iter().enumerate() {
            match chunk {
                DeltaChunk::CopyFromSlotA { src_offset, len } => {
                    let start = usize::try_from(*src_offset)
                        .map_err(|_| OtaError::ArithmeticOverflow)?;
                    let count =
                        usize::try_from(*len).map_err(|_| OtaError::ArithmeticOverflow)?;
                    let end = start.checked_add(count).ok_or(OtaError::ArithmeticOverflow)?;
                    if end > slot_a.len() {
                        return Err(OtaError::ChunkOutOfBounds {
                            chunk_index: idx,
                            offset: *src_offset,
                            len: *len,
                            source_len: slot_a.len(),
                        });
                    }
                    let next_len = standby
                        .len()
                        .checked_add(count)
                        .ok_or(OtaError::ArithmeticOverflow)?;
                    if next_len > max_image_bytes {
                        return Err(OtaError::TargetSizeExceeded {
                            max_allowed: max_image_bytes,
                            requested: next_len as u64,
                        });
                    }
                    standby.extend_from_slice(&slot_a[start..end]);
                }
                DeltaChunk::PatchDeltaBytes { data, chunk_sha256 } => {
                    let actual_chunk_hash = sha256(data);
                    if !constant_time_eq(&actual_chunk_hash, chunk_sha256) {
                        return Err(OtaError::ChunkHashMismatch {
                            chunk_index: idx,
                            expected: *chunk_sha256,
                            actual: actual_chunk_hash,
                        });
                    }
                    let next_len = standby
                        .len()
                        .checked_add(data.len())
                        .ok_or(OtaError::ArithmeticOverflow)?;
                    if next_len > max_image_bytes {
                        return Err(OtaError::TargetSizeExceeded {
                            max_allowed: max_image_bytes,
                            requested: next_len as u64,
                        });
                    }
                    standby.extend_from_slice(data);
                }
            }
        }

        if standby.len() != expected_size {
            return Err(OtaError::TargetSizeMismatch {
                expected: expected_size,
                actual: standby.len(),
            });
        }

        let actual_target_hash = sha256(&standby);
        if !constant_time_eq(&actual_target_hash, &self.target_image_sha256) {
            return Err(OtaError::TargetHashMismatch {
                expected: self.target_image_sha256,
                actual: actual_target_hash,
            });
        }

        Ok(standby)
    }
}

/// Artifact returned after a verified delta is staged into the standby A/B slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedHotswapArtifact {
    pub target_slot: BootSlot,
    pub version: String,
    pub security_epoch: u64,
    pub image_sha256: [u8; 32],
    pub image_bytes: Vec<u8>,
    pub approved_by: Vec<String>,
    pub reboot_required: bool,
}

/// A/B slot boot-attempt tracker, promotion gate, and automatic rollback controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotHealthController {
    active_slot: BootSlot,
    slot_a: SlotMetadata,
    slot_b: SlotMetadata,
    max_boot_attempts: u8,
}

impl SlotHealthController {
    /// Initializes A/B slot health with `SlotA` `Healthy` and `SlotB` `Unbootable`.
    pub fn new(initial_epoch: u64, initial_image_sha256: [u8; 32]) -> Self {
        Self {
            active_slot: BootSlot::SlotA,
            slot_a: SlotMetadata {
                slot: BootSlot::SlotA,
                state: SlotState::Healthy,
                security_epoch: initial_epoch,
                image_sha256: initial_image_sha256,
                boot_attempts: 0,
            },
            slot_b: SlotMetadata {
                slot: BootSlot::SlotB,
                state: SlotState::Unbootable,
                security_epoch: 0,
                image_sha256: [0u8; 32],
                boot_attempts: 0,
            },
            max_boot_attempts: DEFAULT_MAX_BOOT_ATTEMPTS,
        }
    }

    /// Configures the failed-boot limit before automatic rollback (minimum 1).
    pub fn with_max_boot_attempts(mut self, max_attempts: u8) -> Self {
        self.max_boot_attempts = max_attempts.max(1);
        self
    }

    /// Currently selected boot slot.
    pub const fn active_slot(&self) -> BootSlot {
        self.active_slot
    }

    /// Opposite standby slot targeted by the next `hotswap` delta.
    pub const fn standby_slot(&self) -> BootSlot {
        self.active_slot.other()
    }

    /// Configured maximum boot attempts before automatic rollback.
    pub const fn max_boot_attempts(&self) -> u8 {
        self.max_boot_attempts
    }

    /// Returns metadata for the specified slot.
    pub fn slot_meta(&self, slot: BootSlot) -> &SlotMetadata {
        match slot {
            BootSlot::SlotA => &self.slot_a,
            BootSlot::SlotB => &self.slot_b,
        }
    }

    fn slot_meta_mut(&mut self, slot: BootSlot) -> &mut SlotMetadata {
        match slot {
            BootSlot::SlotA => &mut self.slot_a,
            BootSlot::SlotB => &mut self.slot_b,
        }
    }

    /// Highest `Healthy` security epoch across both slots.
    pub fn highest_healthy_epoch(&self) -> u64 {
        let a = if self.slot_a.state == SlotState::Healthy {
            self.slot_a.security_epoch
        } else {
            0
        };
        let b = if self.slot_b.state == SlotState::Healthy {
            self.slot_b.security_epoch
        } else {
            0
        };
        a.max(b)
    }

    /// Marks the standby slot bootable (`StagedUnverified`) after SHA-256 verification succeeds,
    /// switching `active_slot` to standby for the upcoming `Reboot`.
    pub fn mark_standby_bootable(
        &mut self,
        security_epoch: u64,
        image_sha256: [u8; 32],
    ) -> Result<BootSlot, OtaError> {
        // The standby slot is the fallback while the running slot is still
        // unverified: overwriting it would leave no healthy slot to roll back to.
        if self.slot_meta(self.active_slot).state != SlotState::Healthy {
            return Err(OtaError::ActiveSlotUnconfirmed {
                slot: self.active_slot,
            });
        }
        let floor = self.highest_healthy_epoch();
        if security_epoch < floor {
            return Err(OtaError::RollbackEpochRefused {
                current_epoch: floor,
                manifest_epoch: security_epoch,
            });
        }

        let target = self.standby_slot();
        let meta = self.slot_meta_mut(target);
        meta.state = SlotState::StagedUnverified;
        meta.security_epoch = security_epoch;
        meta.image_sha256 = image_sha256;
        meta.boot_attempts = 0;
        self.active_slot = target;
        Ok(target)
    }

    /// Records a failed boot attempt on the active unverified slot (e.g., watchdog reset or
    /// early crash before userspace health-check). Automatically rolls back to the healthy
    /// fallback slot once `boot_attempts >= max_boot_attempts`.
    pub fn record_boot_failure(&mut self) -> Result<BootOutcome, OtaError> {
        let active = self.active_slot;
        let max_attempts = self.max_boot_attempts;

        match self.slot_meta(active).state {
            SlotState::Unbootable => Err(OtaError::SlotNotBootable { slot: active }),
            SlotState::Healthy => {
                let attempts = self.slot_meta(active).boot_attempts;
                Ok(BootOutcome::BootAttemptRecorded {
                    slot: active,
                    attempts,
                    max_attempts,
                })
            }
            SlotState::StagedUnverified => {
                let next_attempts = self.slot_meta(active).boot_attempts.saturating_add(1);
                self.slot_meta_mut(active).boot_attempts = next_attempts;

                if next_attempts >= max_attempts {
                    let fallback = active.other();
                    let fallback_meta = self.slot_meta(fallback);
                    if fallback_meta.state != SlotState::Healthy {
                        return Err(OtaError::NoHealthyFallbackSlot);
                    }
                    let fallback_epoch = fallback_meta.security_epoch;
                    self.slot_meta_mut(active).state = SlotState::Unbootable;
                    self.active_slot = fallback;
                    Ok(BootOutcome::RolledBack {
                        failed_slot: active,
                        fallback_slot: fallback,
                        fallback_epoch,
                    })
                } else {
                    Ok(BootOutcome::BootAttemptRecorded {
                        slot: active,
                        attempts: next_attempts,
                        max_attempts,
                    })
                }
            }
        }
    }

    /// Promotes the active `StagedUnverified` slot to `Healthy` upon the first clean
    /// userspace health-check after `Reboot`.
    pub fn confirm_userspace_health(&mut self) -> Result<BootOutcome, OtaError> {
        let active = self.active_slot;
        let meta = self.slot_meta_mut(active);
        match meta.state {
            SlotState::Unbootable => Err(OtaError::SlotNotBootable { slot: active }),
            SlotState::Healthy | SlotState::StagedUnverified => {
                meta.state = SlotState::Healthy;
                meta.boot_attempts = 0;
                Ok(BootOutcome::PromotedHealthy {
                    slot: active,
                    security_epoch: meta.security_epoch,
                })
            }
        }
    }
}

/// Patchwork OTA feed client combining trust-store verification, anti-rollback enforcement,
/// chunked delta staging, and A/B `SlotHealthController`.
#[derive(Clone, Debug)]
pub struct OtaFeedClient {
    channel: OtaChannel,
    current_epoch: u64,
    signature_threshold: usize,
    max_image_bytes: usize,
    keys: BTreeMap<String, TrustedOtaKey>,
    health: SlotHealthController,
}

impl OtaFeedClient {
    /// Creates a new `OtaFeedClient` pinned to `channel` and `initial_epoch`.
    pub fn new(channel: OtaChannel, initial_epoch: u64, active_image_sha256: [u8; 32]) -> Self {
        Self {
            channel,
            current_epoch: initial_epoch,
            signature_threshold: 1,
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            keys: BTreeMap::new(),
            health: SlotHealthController::new(initial_epoch, active_image_sha256),
        }
    }

    /// Sets the M-of-N signature threshold required to accept an OTA manifest.
    pub fn with_signature_threshold(mut self, threshold: usize) -> Result<Self, OtaError> {
        if threshold == 0 {
            return Err(OtaError::InvalidThreshold { threshold });
        }
        self.signature_threshold = threshold;
        Ok(self)
    }

    /// Sets the maximum reconstructed standby image size in bytes.
    pub fn with_max_image_bytes(mut self, max_bytes: usize) -> Self {
        self.max_image_bytes = max_bytes;
        self
    }

    /// Registers a trusted OTA release signing key.
    pub fn add_trusted_key(&mut self, key: TrustedOtaKey) -> Result<(), OtaError> {
        if self.keys.contains_key(&key.key_id) {
            return Err(OtaError::DuplicateKeyId { key_id: key.key_id });
        }
        self.keys.insert(key.key_id.clone(), key);
        Ok(())
    }

    /// Permanently revokes a registered OTA release signing key.
    pub fn revoke_key(&mut self, key_id: &str) -> Result<(), OtaError> {
        let key = self.keys.get_mut(key_id).ok_or_else(|| OtaError::UnknownKey {
            key_id: key_id.to_string(),
        })?;
        key.status = OtaKeyStatus::Revoked;
        Ok(())
    }

    /// Subscribed OTA feed channel.
    pub const fn channel(&self) -> OtaChannel {
        self.channel
    }

    /// Current monotonic anti-rollback security epoch floor.
    pub const fn current_epoch(&self) -> u64 {
        self.current_epoch
    }

    /// Read-only access to the A/B `SlotHealthController`.
    pub const fn health(&self) -> &SlotHealthController {
        &self.health
    }

    /// Mutable access to the A/B `SlotHealthController`.
    pub fn health_mut(&mut self) -> &mut SlotHealthController {
        &mut self.health
    }

    /// Verifies channel match, monotonic anti-rollback epoch, and M-of-N HMAC-SHA256 signatures.
    pub fn verify_manifest(
        &self,
        manifest: &SignedOtaManifest,
    ) -> Result<VerifiedManifestReceipt, OtaError> {
        if manifest.channel != self.channel {
            return Err(OtaError::ChannelMismatch {
                expected: self.channel,
                actual: manifest.channel,
            });
        }

        if manifest.security_epoch < self.current_epoch {
            return Err(OtaError::RollbackEpochRefused {
                current_epoch: self.current_epoch,
                manifest_epoch: manifest.security_epoch,
            });
        }

        let digest = manifest.canonical_digest();
        let mut seen_signers = BTreeSet::new();
        let mut approved_by = Vec::new();

        for sig in &manifest.signatures {
            if !seen_signers.insert(sig.key_id.clone()) {
                return Err(OtaError::DuplicateSigner {
                    key_id: sig.key_id.clone(),
                });
            }

            let key = self
                .keys
                .get(&sig.key_id)
                .ok_or_else(|| OtaError::UnknownKey {
                    key_id: sig.key_id.clone(),
                })?;

            key.check_usable(manifest.security_epoch)?;

            let expected_tag =
                compute_manifest_signature_tag(&key.key_id, &key.key_material, &digest);
            if !constant_time_eq(&sig.tag, &expected_tag) {
                return Err(OtaError::InvalidSignature {
                    key_id: sig.key_id.clone(),
                });
            }

            approved_by.push(sig.key_id.clone());
        }

        if approved_by.len() < self.signature_threshold {
            return Err(OtaError::InsufficientSignatures {
                required: self.signature_threshold,
                valid: approved_by.len(),
            });
        }

        Ok(VerifiedManifestReceipt {
            version: manifest.version.clone(),
            channel: manifest.channel,
            security_epoch: manifest.security_epoch,
            manifest_digest: digest,
            approved_by,
        })
    }

    /// Verifies `manifest`, validates `plan` against `manifest`, applies delta chunks into
    /// the standby slot, checks final image SHA-256, and ONLY THEN marks the standby slot
    /// bootable for `Reboot`.
    pub fn stage_hotswap_delta(
        &mut self,
        manifest: &SignedOtaManifest,
        plan: &DeltaChunkPlan,
        active_slot_image: &[u8],
    ) -> Result<StagedHotswapArtifact, OtaError> {
        let receipt = self.verify_manifest(manifest)?;

        let actual_plan_digest = plan.canonical_digest();
        if !constant_time_eq(&actual_plan_digest, &manifest.delta_plan_sha256) {
            return Err(OtaError::PlanDigestMismatch {
                expected: manifest.delta_plan_sha256,
                actual: actual_plan_digest,
            });
        }

        if !constant_time_eq(&plan.source_image_sha256, &manifest.source_image_sha256)
            || !constant_time_eq(&plan.target_image_sha256, &manifest.target_image_sha256)
            || plan.target_image_size != manifest.target_image_size
        {
            return Err(OtaError::ManifestPlanMismatch);
        }

        let reconstructed = plan.apply_to_standby(active_slot_image, self.max_image_bytes)?;
        let final_sha256 = sha256(&reconstructed);
        if !constant_time_eq(&final_sha256, &manifest.target_image_sha256) {
            return Err(OtaError::TargetHashMismatch {
                expected: manifest.target_image_sha256,
                actual: final_sha256,
            });
        }

        let target_slot = self
            .health
            .mark_standby_bootable(manifest.security_epoch, final_sha256)?;

        Ok(StagedHotswapArtifact {
            target_slot,
            version: receipt.version,
            security_epoch: receipt.security_epoch,
            image_sha256: final_sha256,
            image_bytes: reconstructed,
            approved_by: receipt.approved_by,
            reboot_required: true,
        })
    }

    /// Confirms clean userspace health after `Reboot`, promoting the active standby slot to
    /// `Healthy` and latching the monotonic anti-rollback `current_epoch`.
    pub fn confirm_boot_health(&mut self) -> Result<BootOutcome, OtaError> {
        let outcome = self.health.confirm_userspace_health()?;
        if let BootOutcome::PromotedHealthy { security_epoch, .. } = &outcome {
            if *security_epoch > self.current_epoch {
                self.current_epoch = *security_epoch;
            }
        }
        Ok(outcome)
    }

    /// Records a failed boot attempt on the active unverified slot, automatically rolling
    /// back to the last `Healthy` slot once `max_boot_attempts` (default 3) is reached.
    pub fn record_boot_failure(&mut self) -> Result<BootOutcome, OtaError> {
        self.health.record_boot_failure()
    }
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 & RFC 2104 HMAC-SHA256
// ============================================================================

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

const SHA256_IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// Computes standard FIPS 180-4 SHA-256 over `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = SHA256_IV;
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let full_blocks = data.len() / 64;
    for block_idx in 0..full_blocks {
        let start = block_idx * 64;
        sha256_compress(&mut h, &data[start..start + 64]);
    }

    let rem = &data[full_blocks * 64..];
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let total_tail_len = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail_len - 8..total_tail_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut h, &tail[..64]);
    if total_tail_len == 128 {
        sha256_compress(&mut h, &tail[64..128]);
    }

    let mut digest = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let off = i * 4;
        w[i] = u32::from_be_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Computes standard RFC 2104 HMAC-SHA256 over `msg` using `key`.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        block_key[..32].copy_from_slice(&hashed);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + msg.len());
    for &b in &block_key {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 96];
    for i in 0..64 {
        outer[i] = block_key[i] ^ 0x5c;
    }
    outer[64..96].copy_from_slice(&inner_hash);
    sha256(&outer)
}

/// Computes a domain-separated HMAC-SHA256 release signature tag for a manifest digest.
pub fn compute_manifest_signature_tag(
    key_id: &str,
    key_material: &[u8; 32],
    manifest_digest: &[u8; 32],
) -> [u8; 32] {
    let mut msg = Vec::with_capacity(OTA_SIGNATURE_DOMAIN.len() + 4 + key_id.len() + 32);
    msg.extend_from_slice(OTA_SIGNATURE_DOMAIN);
    push_len_prefixed(&mut msg, key_id.as_bytes());
    msg.extend_from_slice(manifest_digest);
    hmac_sha256(key_material, &msg)
}

/// Constant-time comparison for 32-byte digests and HMAC tags.
pub fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn push_len_prefixed(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = bytes.len() as u32;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(bytes);
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_key(id: &str, seed: u8, expires_epoch: Option<u64>) -> TrustedOtaKey {
        let mut material = [0u8; 32];
        for (i, b) in material.iter_mut().enumerate() {
            *b = seed.wrapping_mul(29).wrapping_add(i as u8);
        }
        TrustedOtaKey::active(id, material, expires_epoch)
    }

    fn make_image(len: usize, seed: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(((i as u32).wrapping_mul(37).wrapping_add(seed as u32) & 0xFF) as u8);
        }
        out
    }

    #[test]
    fn test_sha256_and_hmac_rfc_vectors() {
        // FIPS 180-4 SHA-256("abc")
        let digest = sha256(b"abc");
        let expected_sha256: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expected_sha256);

        // RFC 4231 Test Case 2: Key = "Jefe", Data = "what do ya want for nothing?"
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let expected_hmac: [u8; 32] = [
            0x5b, 0xdc, 0xc1, 0x46, 0xbf, 0x60, 0x75, 0x4e, 0x6a, 0x04, 0x24, 0x26, 0x08, 0x95,
            0x75, 0xc7, 0x5a, 0x00, 0x3f, 0x08, 0x9d, 0x27, 0x39, 0x83, 0x9d, 0xec, 0x58, 0xb9,
            0x64, 0xec, 0x38, 0x43,
        ];
        assert_eq!(mac, expected_hmac);
    }

    #[test]
    fn test_valid_signed_delta_apply_and_final_sha256_match() {
        let slot_a = make_image(12_288, 0x11);
        let mut target = slot_a.clone();
        // Modify middle chunk and append a tail block so both CopyFromSlotA and PatchDeltaBytes run.
        for b in &mut target[4096..8192] {
            *b ^= 0x5A;
        }
        target.extend_from_slice(&make_image(1024, 0x77));

        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 4096);
        assert!(plan
            .chunks
            .iter()
            .any(|c| matches!(c, DeltaChunk::CopyFromSlotA { .. })));
        assert!(plan
            .chunks
            .iter()
            .any(|c| matches!(c, DeltaChunk::PatchDeltaBytes { .. })));

        let key = sample_key("rel-stable-1", 0x01, None);
        let mut manifest = SignedOtaManifest::from_plan("2026.12.4", OtaChannel::Stable, 12, &plan);
        manifest.sign_with(&key.key_id, &key.key_material);

        let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a));
        client.add_trusted_key(key).unwrap();

        let staged = client
            .stage_hotswap_delta(&manifest, &plan, &slot_a)
            .expect("valid signed delta must stage cleanly into SlotB");

        assert_eq!(staged.target_slot, BootSlot::SlotB);
        assert_eq!(staged.image_bytes, target);
        assert_eq!(staged.image_sha256, sha256(&target));
        assert!(staged.reboot_required);
        assert_eq!(client.health().active_slot(), BootSlot::SlotB);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::StagedUnverified
        );
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotA).state,
            SlotState::Healthy
        );
    }

    #[test]
    fn test_tampered_delta_chunk_refused_before_slot_b_bootable() {
        let slot_a = make_image(8192, 0x22);
        let mut target = slot_a.clone();
        target[5000] ^= 0xFF;

        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 4096);
        let key = sample_key("rel-stable-1", 0x02, None);
        let mut manifest = SignedOtaManifest::from_plan("2026.12.5", OtaChannel::Stable, 15, &plan);
        manifest.sign_with(&key.key_id, &key.key_material);

        let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a));
        client.add_trusted_key(key).unwrap();

        // Tamper 1 byte inside PatchDeltaBytes without re-signing manifest.
        let mut tampered_plan = plan.clone();
        for chunk in &mut tampered_plan.chunks {
            if let DeltaChunk::PatchDeltaBytes { data, .. } = chunk {
                data[0] ^= 0x01;
                break;
            }
        }
        assert!(matches!(
            client.stage_hotswap_delta(&manifest, &tampered_plan, &slot_a),
            Err(OtaError::PlanDigestMismatch { .. })
        ));
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );

        // Even if the manifest is re-signed over a plan whose chunk_sha256 disagrees with data,
        // apply_to_standby catches the tampered chunk directly and refuses to mark SlotB bootable.
        let mut bad_chunk_manifest =
            SignedOtaManifest::from_plan("2026.12.5", OtaChannel::Stable, 15, &tampered_plan);
        let k_ref = sample_key("rel-stable-1", 0x02, None);
        bad_chunk_manifest.sign_with(&k_ref.key_id, &k_ref.key_material);
        assert!(matches!(
            client.stage_hotswap_delta(&bad_chunk_manifest, &tampered_plan, &slot_a),
            Err(OtaError::ChunkHashMismatch { .. })
        ));
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
    }

    #[test]
    fn test_tampered_signature_revoked_and_expired_keys_refused() {
        let slot_a = make_image(4096, 0x33);
        let target = make_image(4096, 0x44);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 2048);

        let k1 = sample_key("rel-k1", 0x10, None);
        let k_rev = sample_key("rel-revoked", 0x20, None);
        let k_exp = sample_key("rel-expired", 0x30, Some(20));

        let mut client = OtaFeedClient::new(OtaChannel::Beta, 10, sha256(&slot_a));
        client.add_trusted_key(k1.clone()).unwrap();
        client.add_trusted_key(k_rev.clone()).unwrap();
        client.add_trusted_key(k_exp.clone()).unwrap();
        client.revoke_key("rel-revoked").unwrap();

        // 1. 1-bit flip in signature tag -> InvalidSignature.
        let mut m_tampered = SignedOtaManifest::from_plan("2026.12.6", OtaChannel::Beta, 15, &plan);
        m_tampered.sign_with(&k1.key_id, &k1.key_material);
        m_tampered.signatures[0].tag[7] ^= 0x80;
        assert_eq!(
            client.stage_hotswap_delta(&m_tampered, &plan, &slot_a),
            Err(OtaError::InvalidSignature {
                key_id: "rel-k1".to_string()
            })
        );

        // 2. Revoked key -> KeyRevoked.
        let mut m_rev = SignedOtaManifest::from_plan("2026.12.6", OtaChannel::Beta, 15, &plan);
        m_rev.sign_with(&k_rev.key_id, &k_rev.key_material);
        assert_eq!(
            client.verify_manifest(&m_rev),
            Err(OtaError::KeyRevoked {
                key_id: "rel-revoked".to_string()
            })
        );

        // 3. Expired key at epoch >= 20 -> KeyExpired.
        let mut m_exp = SignedOtaManifest::from_plan("2026.12.7", OtaChannel::Beta, 20, &plan);
        m_exp.sign_with(&k_exp.key_id, &k_exp.key_material);
        assert_eq!(
            client.verify_manifest(&m_exp),
            Err(OtaError::KeyExpired {
                key_id: "rel-expired".to_string()
            })
        );

        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
    }

    #[test]
    fn test_anti_rollback_downgrade_epoch_refused() {
        let slot_a = make_image(4096, 0x55);
        let target = make_image(4096, 0x66);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 2048);

        let key = sample_key("rel-main", 0x41, None);
        let mut client = OtaFeedClient::new(OtaChannel::Stable, 25, sha256(&slot_a));
        client.add_trusted_key(key.clone()).unwrap();

        // Downgrade epoch 24 < current 25 must be refused even with valid signature.
        let mut m_old = SignedOtaManifest::from_plan("2026.11.9", OtaChannel::Stable, 24, &plan);
        m_old.sign_with(&key.key_id, &key.key_material);
        assert_eq!(
            client.stage_hotswap_delta(&m_old, &plan, &slot_a),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 25,
                manifest_epoch: 24,
            })
        );

        // Upgrade to epoch 30, reboot, and confirm health -> latches epoch floor to 30.
        let mut m_new = SignedOtaManifest::from_plan("2026.12.8", OtaChannel::Stable, 30, &plan);
        m_new.sign_with(&key.key_id, &key.key_material);
        client
            .stage_hotswap_delta(&m_new, &plan, &slot_a)
            .expect("upgrade epoch 30 must stage");
        client
            .confirm_boot_health()
            .expect("healthy boot latches epoch 30");
        assert_eq!(client.current_epoch(), 30);

        // Now epoch 29 is strictly refused.
        let plan_back = DeltaChunkPlan::from_images(&target, &slot_a, 2048);
        let mut m_regress =
            SignedOtaManifest::from_plan("2026.12.7", OtaChannel::Stable, 29, &plan_back);
        m_regress.sign_with(&key.key_id, &key.key_material);
        assert_eq!(
            client.stage_hotswap_delta(&m_regress, &plan_back, &target),
            Err(OtaError::RollbackEpochRefused {
                current_epoch: 30,
                manifest_epoch: 29,
            })
        );
    }

    #[test]
    fn test_staging_while_unconfirmed_keeps_the_healthy_fallback() {
        let mut ctrl = SlotHealthController::new(5, sha256(b"slot-a"));
        assert_eq!(ctrl.mark_standby_bootable(6, sha256(b"slot-b")), Ok(BootSlot::SlotB));
        // Slot B runs unconfirmed; slot A (epoch 5) is the only healthy slot and
        // must not be overwritten by a second staging.
        assert_eq!(
            ctrl.mark_standby_bootable(5, sha256(b"again")),
            Err(OtaError::ActiveSlotUnconfirmed { slot: BootSlot::SlotB })
        );
        assert_eq!(ctrl.slot_meta(BootSlot::SlotA).state, SlotState::Healthy);
        assert_eq!(ctrl.highest_healthy_epoch(), 5);
        // Once B is confirmed, staging into A is allowed again.
        ctrl.confirm_userspace_health().unwrap();
        assert_eq!(ctrl.mark_standby_bootable(7, sha256(b"slot-a2")), Ok(BootSlot::SlotA));
    }

    #[test]
    fn test_channel_mismatch_refused() {
        let slot_a = make_image(4096, 0x71);
        let target = make_image(4096, 0x72);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 1024);

        let key = sample_key("rel-any", 0x51, None);
        let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a));
        client.add_trusted_key(key.clone()).unwrap();

        for wrong_channel in [OtaChannel::Beta, OtaChannel::Canary] {
            let mut m = SignedOtaManifest::from_plan("2026.12.9", wrong_channel, 20, &plan);
            m.sign_with(&key.key_id, &key.key_material);
            assert_eq!(
                client.stage_hotswap_delta(&m, &plan, &slot_a),
                Err(OtaError::ChannelMismatch {
                    expected: OtaChannel::Stable,
                    actual: wrong_channel,
                })
            );
        }
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
    }

    #[test]
    fn test_healthy_promotion_after_first_clean_boot() {
        let slot_a = make_image(4096, 0x81);
        let target = make_image(4096, 0x82);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 2048);

        let key = sample_key("rel-canary", 0x61, None);
        let mut client = OtaFeedClient::new(OtaChannel::Canary, 5, sha256(&slot_a));
        client.add_trusted_key(key.clone()).unwrap();

        let mut manifest = SignedOtaManifest::from_plan("2026.12.10", OtaChannel::Canary, 9, &plan);
        manifest.sign_with(&key.key_id, &key.key_material);
        client.stage_hotswap_delta(&manifest, &plan, &slot_a).unwrap();

        assert_eq!(client.health().active_slot(), BootSlot::SlotB);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::StagedUnverified
        );
        assert_eq!(client.health().slot_meta(BootSlot::SlotB).boot_attempts, 0);

        // First clean userspace health-check after Reboot promotes SlotB to Healthy.
        let outcome = client.confirm_boot_health().unwrap();
        assert_eq!(
            outcome,
            BootOutcome::PromotedHealthy {
                slot: BootSlot::SlotB,
                security_epoch: 9,
            }
        );
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Healthy
        );
        assert_eq!(client.health().slot_meta(BootSlot::SlotB).boot_attempts, 0);
        assert_eq!(client.current_epoch(), 9);
    }

    #[test]
    fn test_automatic_rollback_to_slot_a_after_three_failed_boots() {
        let slot_a = make_image(4096, 0x91);
        let target = make_image(4096, 0x92);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 2048);

        let key = sample_key("rel-stable", 0x71, None);
        let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a));
        client.add_trusted_key(key.clone()).unwrap();

        let mut manifest = SignedOtaManifest::from_plan("2026.12.11", OtaChannel::Stable, 14, &plan);
        manifest.sign_with(&key.key_id, &key.key_material);
        client.stage_hotswap_delta(&manifest, &plan, &slot_a).unwrap();

        assert_eq!(client.health().active_slot(), BootSlot::SlotB);

        // Boot failure 1 -> stays on SlotB.
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::BootAttemptRecorded {
                slot: BootSlot::SlotB,
                attempts: 1,
                max_attempts: 3,
            }
        );
        assert_eq!(client.health().active_slot(), BootSlot::SlotB);

        // Boot failure 2 -> stays on SlotB.
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::BootAttemptRecorded {
                slot: BootSlot::SlotB,
                attempts: 2,
                max_attempts: 3,
            }
        );
        assert_eq!(client.health().active_slot(), BootSlot::SlotB);

        // Boot failure 3 -> automatically rolls back to Healthy SlotA!
        assert_eq!(
            client.record_boot_failure().unwrap(),
            BootOutcome::RolledBack {
                failed_slot: BootSlot::SlotB,
                fallback_slot: BootSlot::SlotA,
                fallback_epoch: 10,
            }
        );
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotA).state,
            SlotState::Healthy
        );
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
        // Anti-rollback watermark remains at SlotA's healthy epoch 10.
        assert_eq!(client.current_epoch(), 10);
    }

    #[test]
    fn test_final_target_sha256_mismatch_never_marks_slot_b_bootable() {
        let slot_a = make_image(4096, 0xA1);
        let target = make_image(4096, 0xA2);
        let mut plan = DeltaChunkPlan::from_images(&slot_a, &target, 2048);
        // Corrupt expected target_image_sha256 in the plan so reconstructed bytes disagree.
        plan.target_image_sha256[0] ^= 0xFF;

        let key = sample_key("rel-stable", 0x81, None);
        let mut manifest = SignedOtaManifest::from_plan("2026.12.12", OtaChannel::Stable, 11, &plan);
        manifest.sign_with(&key.key_id, &key.key_material);

        let mut client = OtaFeedClient::new(OtaChannel::Stable, 10, sha256(&slot_a));
        client.add_trusted_key(key).unwrap();

        assert!(matches!(
            client.stage_hotswap_delta(&manifest, &plan, &slot_a),
            Err(OtaError::TargetHashMismatch { .. })
        ));
        assert_eq!(client.health().active_slot(), BootSlot::SlotA);
        assert_eq!(
            client.health().slot_meta(BootSlot::SlotB).state,
            SlotState::Unbootable
        );
    }

    #[test]
    fn test_m_of_n_threshold_and_duplicate_signer_rejection() {
        let slot_a = make_image(2048, 0xB1);
        let target = make_image(2048, 0xB2);
        let plan = DeltaChunkPlan::from_images(&slot_a, &target, 1024);

        let k1 = sample_key("quorum-1", 0x01, None);
        let k2 = sample_key("quorum-2", 0x02, None);
        let k3 = sample_key("quorum-3", 0x03, None);

        let mut client = OtaFeedClient::new(OtaChannel::Stable, 1, sha256(&slot_a))
            .with_signature_threshold(2)
            .unwrap();
        client.add_trusted_key(k1.clone()).unwrap();
        client.add_trusted_key(k2.clone()).unwrap();
        client.add_trusted_key(k3.clone()).unwrap();

        // 1-of-3 fails quorum.
        let mut m1 = SignedOtaManifest::from_plan("2026.12.13", OtaChannel::Stable, 2, &plan);
        m1.sign_with(&k1.key_id, &k1.key_material);
        assert_eq!(
            client.verify_manifest(&m1),
            Err(OtaError::InsufficientSignatures {
                required: 2,
                valid: 1
            })
        );

        // Duplicate signer (k1 twice) is rejected.
        m1.sign_with(&k1.key_id, &k1.key_material);
        assert_eq!(
            client.verify_manifest(&m1),
            Err(OtaError::DuplicateSigner {
                key_id: "quorum-1".to_string()
            })
        );

        // 2-of-3 distinct valid keys succeed.
        let mut m2 = SignedOtaManifest::from_plan("2026.12.13", OtaChannel::Stable, 2, &plan);
        m2.sign_with(&k1.key_id, &k1.key_material);
        m2.sign_with(&k3.key_id, &k3.key_material);
        let staged = client.stage_hotswap_delta(&m2, &plan, &slot_a).unwrap();
        assert_eq!(staged.approved_by, vec!["quorum-1", "quorum-3"]);
    }
}
