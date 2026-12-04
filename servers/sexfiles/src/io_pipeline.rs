// SPDX-License-Identifier: GPL-3.0-only
//! Unified `#![no_std]` zero-copy I/O pipeline for `sexfiles`.
//!
//! Wires together all five storage-plane subsystems into a single cohesive
//! read/write path:
//! 1. [`quota_guard::QuotaGuard`] — pre-flight write admission, soft/hard byte
//!    and inode limits, token-bucket IOPS rate limiting, and atomic two-phase
//!    `reserve -> commit / rollback` accounting.
//! 2. [`compress`] — LZ4-lite block compression with automatic raw bypass for
//!    incompressible data.
//! 3. [`crypto_extent`] — RFC 8439 ChaCha20-Poly1305 per-extent AEAD sealing
//!    and opening in place, binding `(inode_id, extent_idx, generation, flags)`.
//! 4. [`extent_btree::ExtentBTree`] — cache-friendly $O(\log N)$ logical-to-
//!    physical extent index with automatic adjacent extent coalescing.
//! 5. [`readahead::ReadaheadPredictor`] — adaptive sequential/strided prefetch
//!    scheduling and hit/waste telemetry on demand reads.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::{compress, crypto_extent, extent_btree, quota_guard, readahead};

#[cfg(test)]
#[allow(dead_code)]
#[path = "compress.rs"]
pub mod compress;
#[cfg(test)]
#[allow(dead_code)]
#[path = "crypto_extent.rs"]
pub mod crypto_extent;
#[cfg(test)]
#[allow(dead_code)]
#[path = "extent_btree.rs"]
pub mod extent_btree;
#[cfg(test)]
#[allow(dead_code)]
#[path = "quota_guard.rs"]
pub mod quota_guard;
#[cfg(test)]
#[allow(dead_code)]
#[path = "readahead.rs"]
pub mod readahead;

#[path = "web_storage_store.rs"]
pub mod web_storage_store;

#[path = "hotswap_state.rs"]
pub mod hotswap_state;

use compress::{BlockMode, CompressConfig, CompressError};
use crypto_extent::{CryptoError, ExtentContext, KEY_LEN, TAG_LEN};
use extent_btree::{
    ExtentBTree, ExtentError, FileExtent, EXTENT_FLAG_COMPRESSED, EXTENT_FLAG_ENCRYPTED,
};
use quota_guard::{PrincipalId, QuotaDecision, QuotaError, QuotaGuard, QuotaLimits};
use readahead::{PrefetchPlan, ReadaheadConfig, ReadaheadPredictor};

/// Default logical block size in bytes (4 KiB).
pub const DEFAULT_BLOCK_SIZE: usize = 4096;

/// Default maximum decompressed extent size accepted on read (1 MiB).
pub const DEFAULT_MAX_EXTENT_BYTES: usize = 1024 * 1024;

/// Configuration for [`SexFilesIoPipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoPipelineConfig {
    /// LZ4-lite compression and incompressible bypass settings.
    pub compress: CompressConfig,
    /// Adaptive sequential/strided readahead configuration.
    pub readahead: ReadaheadConfig,
    /// Maximum decompressed extent payload size allowed on read.
    pub max_extent_bytes: usize,
    /// Optional global storage pool hard byte ceiling shared across principals.
    pub global_hard_bytes: Option<u64>,
}

impl Default for IoPipelineConfig {
    fn default() -> Self {
        Self {
            compress: CompressConfig::default(),
            readahead: ReadaheadConfig::default(),
            max_extent_bytes: DEFAULT_MAX_EXTENT_BYTES,
            global_hard_bytes: None,
        }
    }
}

/// Cumulative pipeline telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoPipelineStats {
    /// Total successful extent reads completed.
    pub reads: u64,
    /// Total successful extent writes committed.
    pub writes: u64,
    /// Net logical bytes saved by LZ4-lite compression (after block header).
    pub compressed_bytes_saved: u64,
    /// Total per-extent ChaCha20-Poly1305 AEAD tags verified on read.
    pub aead_verified: u64,
    /// Total writes rejected by quota or IOPS rate-limit admission.
    pub quota_denials: u64,
    /// Total demand reads satisfied by previously scheduled prefetches.
    pub prefetch_hits: u64,
    /// Total writes that bypassed LZ4-lite and stored raw payloads.
    pub raw_bypass_writes: u64,
    /// Total reads rejected due to AEAD authentication failure.
    pub aead_failures: u64,
    /// Total in-flight quota reservations rolled back after post-reserve errors.
    pub rollbacks: u64,
}

/// Errors returned by [`SexFilesIoPipeline`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoPipelineError {
    Quota(QuotaError),
    QuotaDenied(QuotaDecision),
    Compress(CompressError),
    Crypto(CryptoError),
    Extent(ExtentError),
    InodeNotFound(u64),
    ExtentNotFound { inode_id: u64, logical_block: u64 },
    PhysicalBlockNotFound(u64),
    EmptyWrite,
    ExtentIndexOverflow(u64),
    ExtentFlagMismatch,
    #[cfg(test)]
    InjectedWriteFault,
}

impl From<QuotaError> for IoPipelineError {
    fn from(err: QuotaError) -> Self {
        Self::Quota(err)
    }
}

impl From<CompressError> for IoPipelineError {
    fn from(err: CompressError) -> Self {
        Self::Compress(err)
    }
}

impl From<CryptoError> for IoPipelineError {
    fn from(err: CryptoError) -> Self {
        Self::Crypto(err)
    }
}

impl From<ExtentError> for IoPipelineError {
    fn from(err: ExtentError) -> Self {
        Self::Extent(err)
    }
}

/// Result returned by [`SexFilesIoPipeline::write_extent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteOutcome {
    pub inode_id: u64,
    pub logical_block: u64,
    pub physical_block: u64,
    pub generation: u64,
    pub quota_decision: QuotaDecision,
    pub block_mode: BlockMode,
    pub logical_bytes: usize,
    pub stored_bytes: usize,
    pub bytes_saved: usize,
}

/// Result returned by [`SexFilesIoPipeline::read_extent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadOutcome {
    /// Decrypted and decompressed extent plaintext.
    pub data: Vec<u8>,
    /// Physical block address resolved via the B+Tree extent map.
    pub physical_block: u64,
    /// Extent flags verified against both B+Tree metadata and AEAD AAD.
    pub flags: u32,
    /// Adaptive prefetch hints emitted for subsequent reads.
    pub prefetch_plan: PrefetchPlan,
}

/// Encrypted physical extent stored in the pipeline's backing block map.
#[derive(Clone, Debug)]
struct PhysicalExtentRecord {
    ciphertext: Vec<u8>,
    tag: [u8; TAG_LEN],
    generation: u64,
    flags: u32,
    stored_bytes: u64,
}

/// Per-inode extent map, owner principal, and adaptive readahead state.
#[derive(Clone, Debug)]
struct InodeState {
    owner: PrincipalId,
    extents: ExtentBTree,
    readahead: ReadaheadPredictor,
}

impl InodeState {
    fn new(owner: PrincipalId, readahead_cfg: ReadaheadConfig) -> Self {
        Self {
            owner,
            extents: ExtentBTree::new(),
            readahead: ReadaheadPredictor::new(readahead_cfg),
        }
    }
}

/// Unified zero-copy I/O pipeline wiring quota enforcement, LZ4-lite
/// compression, per-extent ChaCha20-Poly1305 AEAD, B+Tree extent mapping,
/// and adaptive sequential/strided readahead.
pub struct SexFilesIoPipeline {
    key: [u8; KEY_LEN],
    config: IoPipelineConfig,
    quota: QuotaGuard,
    inodes: BTreeMap<u64, InodeState>,
    storage: BTreeMap<u64, PhysicalExtentRecord>,
    next_physical_block: u64,
    next_generation: u64,
    stats: IoPipelineStats,
    #[cfg(test)]
    inject_post_reserve_fault: bool,
}

impl Drop for SexFilesIoPipeline {
    fn drop(&mut self) {
        crypto_extent::zeroize_bytes(&mut self.key);
    }
}

impl SexFilesIoPipeline {
    /// Creates a new pipeline with the supplied 256-bit AEAD key and config.
    pub fn new(key: [u8; KEY_LEN], config: IoPipelineConfig) -> Self {
        let quota = match config.global_hard_bytes {
            Some(cap) => QuotaGuard::with_global_hard_bytes(cap),
            None => QuotaGuard::new(),
        };
        Self {
            key,
            config,
            quota,
            inodes: BTreeMap::new(),
            storage: BTreeMap::new(),
            next_physical_block: 1,
            next_generation: 1,
            stats: IoPipelineStats::default(),
            #[cfg(test)]
            inject_post_reserve_fault: false,
        }
    }

    /// Creates a new pipeline with [`IoPipelineConfig::default()`].
    pub fn with_default_config(key: [u8; KEY_LEN]) -> Self {
        Self::new(key, IoPipelineConfig::default())
    }

    /// Registers a principal with storage and IOPS burst limits.
    pub fn register_principal(
        &mut self,
        principal: PrincipalId,
        limits: QuotaLimits,
        now_ms: u64,
    ) -> Result<(), IoPipelineError> {
        self.quota.register_principal(principal, limits, now_ms)?;
        Ok(())
    }

    /// Registers a principal with explicit sustained IOPS refill rate.
    pub fn register_principal_with_rate(
        &mut self,
        principal: PrincipalId,
        limits: QuotaLimits,
        refill_iops_per_sec: u32,
        now_ms: u64,
    ) -> Result<(), IoPipelineError> {
        self.quota
            .register_principal_with_rate(principal, limits, refill_iops_per_sec, now_ms)?;
        Ok(())
    }

    /// Returns a snapshot of cumulative pipeline statistics.
    #[inline]
    pub const fn stats(&self) -> IoPipelineStats {
        self.stats
    }

    /// Returns a read-only reference to the underlying [`QuotaGuard`].
    #[inline]
    pub const fn quota_guard(&self) -> &QuotaGuard {
        &self.quota
    }

    /// Returns a mutable reference to the underlying [`QuotaGuard`].
    #[inline]
    pub fn quota_guard_mut(&mut self) -> &mut QuotaGuard {
        &mut self.quota
    }

    /// Returns the [`ExtentBTree`] for `inode_id`, if present.
    #[inline]
    pub fn extent_tree(&self, inode_id: u64) -> Option<&ExtentBTree> {
        self.inodes.get(&inode_id).map(|i| &i.extents)
    }

    /// Returns the [`ReadaheadPredictor`] for `inode_id`, if present.
    #[inline]
    pub fn readahead(&self, inode_id: u64) -> Option<&ReadaheadPredictor> {
        self.inodes.get(&inode_id).map(|i| &i.readahead)
    }

    /// Returns immutable slices of `(ciphertext, tag)` for `physical_block`.
    #[inline]
    pub fn physical_record(&self, physical_block: u64) -> Option<(&[u8], &[u8; TAG_LEN])> {
        self.storage
            .get(&physical_block)
            .map(|r| (r.ciphertext.as_slice(), &r.tag))
    }

    /// Returns mutable slices of `(ciphertext, tag)` for `physical_block`
    /// (useful for scrub verification and fault-injection testing).
    #[inline]
    pub fn physical_record_mut(
        &mut self,
        physical_block: u64,
    ) -> Option<(&mut [u8], &mut [u8; TAG_LEN])> {
        self.storage
            .get_mut(&physical_block)
            .map(|r| (r.ciphertext.as_mut_slice(), &mut r.tag))
    }

    /// Executes the full write pipeline for a single logical extent:
    ///
    /// 1. Pre-flight quota & IOPS admission (`QuotaGuard::reserve`).
    /// 2. LZ4-lite compression with automatic incompressible raw bypass.
    /// 3. In-place RFC 8439 ChaCha20-Poly1305 per-extent AEAD sealing.
    /// 4. Physical extent placement and `ExtentBTree` insertion (with automatic
    ///    adjacent extent coalescing).
    /// 5. Atomic `QuotaGuard::commit` (refunding bytes saved by compression),
    ///    or `QuotaGuard::rollback` on any post-reserve failure.
    pub fn write_extent(
        &mut self,
        principal: PrincipalId,
        inode_id: u64,
        logical_block: u64,
        plaintext: &[u8],
        now_ms: u64,
    ) -> Result<WriteOutcome, IoPipelineError> {
        if plaintext.is_empty() {
            return Err(IoPipelineError::EmptyWrite);
        }
        let extent_idx = u32::try_from(logical_block)
            .map_err(|_| IoPipelineError::ExtentIndexOverflow(logical_block))?;
        let worst_case_encoded =
            compress::max_encoded_len(plaintext.len()).ok_or(CompressError::InputTooLarge)?;
        let worst_case_physical = (worst_case_encoded as u64)
            .checked_add(TAG_LEN as u64)
            .ok_or(CompressError::InputTooLarge)?;

        let is_new_inode = !self.inodes.contains_key(&inode_id);
        let inode_delta: u64 = if is_new_inode { 1 } else { 0 };

        // 1. Pre-flight quota & rate-limit admission.
        let reserve_outcome =
            self.quota
                .reserve(principal, worst_case_physical, inode_delta, now_ms)?;
        let Some(reservation) = reserve_outcome.reservation else {
            self.stats.quota_denials = self.stats.quota_denials.saturating_add(1);
            return Err(IoPipelineError::QuotaDenied(reserve_outcome.decision));
        };

        // 2-4. Execute fallible transform & commit; roll back reservation on any error.
        match self.finish_write_after_reserve(
            principal,
            inode_id,
            logical_block,
            extent_idx,
            plaintext,
            reservation.id,
            reservation.decision,
            inode_delta,
        ) {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                let _ = self.quota.rollback(reservation.id);
                self.stats.rollbacks = self.stats.rollbacks.saturating_add(1);
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_write_after_reserve(
        &mut self,
        principal: PrincipalId,
        inode_id: u64,
        logical_block: u64,
        extent_idx: u32,
        plaintext: &[u8],
        reservation_id: quota_guard::ReservationId,
        quota_decision: QuotaDecision,
        inode_delta: u64,
    ) -> Result<WriteOutcome, IoPipelineError> {
        // 2. LZ4-lite compress with automatic raw bypass.
        let mut payload = compress::compress_block_with_config(plaintext, self.config.compress)?;
        let (block_mode, _) = compress::parse_header(&payload)?;
        let flags = match block_mode {
            BlockMode::Lz4Lite => EXTENT_FLAG_ENCRYPTED | EXTENT_FLAG_COMPRESSED,
            BlockMode::Raw => EXTENT_FLAG_ENCRYPTED,
        };

        // 3. Seal in-place with per-extent ChaCha20-Poly1305 AEAD.
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let ctx = ExtentContext {
            inode_id,
            extent_idx,
            generation,
            flags,
        };
        let tag = crypto_extent::seal_extent_in_place(&self.key, &ctx, &mut payload)?;

        #[cfg(test)]
        if self.inject_post_reserve_fault {
            self.inject_post_reserve_fault = false;
            return Err(IoPipelineError::InjectedWriteFault);
        }

        let encoded_len = payload.len();
        let stored_bytes = encoded_len.saturating_add(TAG_LEN);
        let bytes_saved = plaintext.len().saturating_sub(encoded_len);

        // 4. Allocate physical block and update ExtentBTree (with auto-coalescing).
        let physical_block = self.next_physical_block;
        self.next_physical_block = self.next_physical_block.saturating_add(1);

        let extent = FileExtent::new(logical_block, physical_block, 1, flags);
        extent.validate()?;

        // Check if overwriting an existing logical block so we can reclaim its storage.
        let replaced_phys = self
            .inodes
            .get(&inode_id)
            .and_then(|inode| inode.extents.lookup(logical_block))
            .map(|m| (m.physical_block, self.inodes[&inode_id].owner));

        // 5. Commit actual physical bytes to QuotaGuard (refunding compression savings).
        self.quota.commit(
            reservation_id,
            plaintext.len() as u64,
            stored_bytes as u64,
            inode_delta,
        )?;

        // Commit state mutations after quota commit succeeds.
        let readahead_cfg = self.config.readahead;
        let inode = self
            .inodes
            .entry(inode_id)
            .or_insert_with(|| InodeState::new(principal, readahead_cfg));
        inode.extents.insert(extent)?;

        self.storage.insert(
            physical_block,
            PhysicalExtentRecord {
                ciphertext: payload,
                tag,
                generation,
                flags,
                stored_bytes: stored_bytes as u64,
            },
        );

        // Reclaim overwritten physical block & release its quota bytes.
        if let Some((old_phys, old_owner)) = replaced_phys {
            if let Some(old_rec) = self.storage.remove(&old_phys) {
                let _ = self.quota.release(old_owner, old_rec.stored_bytes, 0);
            }
        }

        self.stats.writes = self.stats.writes.saturating_add(1);
        self.stats.compressed_bytes_saved = self
            .stats
            .compressed_bytes_saved
            .saturating_add(bytes_saved as u64);
        if block_mode == BlockMode::Raw {
            self.stats.raw_bypass_writes = self.stats.raw_bypass_writes.saturating_add(1);
        }

        Ok(WriteOutcome {
            inode_id,
            logical_block,
            physical_block,
            generation,
            quota_decision,
            block_mode,
            logical_bytes: plaintext.len(),
            stored_bytes,
            bytes_saved,
        })
    }

    /// Executes the full read pipeline for a single logical extent:
    ///
    /// 1. $O(\log N)$ `ExtentBTree` logical-to-physical translation.
    /// 2. Per-extent ChaCha20-Poly1305 AEAD tag verification & in-place decryption.
    /// 3. LZ4-lite decompression (or raw bypass copy) bounded by `max_extent_bytes`.
    /// 4. Adaptive `ReadaheadPredictor` update returning prefetch hints.
    pub fn read_extent(
        &mut self,
        inode_id: u64,
        logical_block: u64,
    ) -> Result<ReadOutcome, IoPipelineError> {
        let extent_idx = u32::try_from(logical_block)
            .map_err(|_| IoPipelineError::ExtentIndexOverflow(logical_block))?;

        let mapping = {
            let inode = self
                .inodes
                .get(&inode_id)
                .ok_or(IoPipelineError::InodeNotFound(inode_id))?;
            inode
                .extents
                .lookup(logical_block)
                .ok_or(IoPipelineError::ExtentNotFound {
                    inode_id,
                    logical_block,
                })?
        };

        let record = self
            .storage
            .get(&mapping.physical_block)
            .ok_or(IoPipelineError::PhysicalBlockNotFound(
                mapping.physical_block,
            ))?;

        if record.flags != mapping.flags {
            return Err(IoPipelineError::ExtentFlagMismatch);
        }

        // Verify Poly1305 tag and decrypt in place on the working buffer.
        let ctx = ExtentContext {
            inode_id,
            extent_idx,
            generation: record.generation,
            flags: record.flags,
        };
        let mut work = record.ciphertext.clone();
        if let Err(err) = crypto_extent::open_extent_in_place(&self.key, &ctx, &mut work, &record.tag)
        {
            self.stats.aead_failures = self.stats.aead_failures.saturating_add(1);
            return Err(IoPipelineError::Crypto(err));
        }
        self.stats.aead_verified = self.stats.aead_verified.saturating_add(1);

        // Decompress (or copy verbatim if FLAG_RAW).
        let plaintext = compress::decompress_block(&work, self.config.max_extent_bytes)?;

        // Schedule adaptive sequential/strided readahead.
        let inode = self
            .inodes
            .get_mut(&inode_id)
            .ok_or(IoPipelineError::InodeNotFound(inode_id))?;
        let prev_hits = inode.readahead.telemetry().prefetches_hit;
        let prefetch_plan = inode.readahead.on_read_extent(logical_block);
        let delta_hits = inode
            .readahead
            .telemetry()
            .prefetches_hit
            .saturating_sub(prev_hits);

        self.stats.reads = self.stats.reads.saturating_add(1);
        self.stats.prefetch_hits = self.stats.prefetch_hits.saturating_add(delta_hits);

        Ok(ReadOutcome {
            data: plaintext,
            physical_block: mapping.physical_block,
            flags: mapping.flags,
            prefetch_plan,
        })
    }

    /// Punches a hole over `[start_block, start_block + block_count)` in `inode_id`,
    /// reclaiming physical extents and releasing committed quota bytes.
    pub fn punch_hole(
        &mut self,
        inode_id: u64,
        start_block: u64,
        block_count: u64,
    ) -> Result<u64, IoPipelineError> {
        let (owner, phys_to_free) = {
            let inode = self
                .inodes
                .get(&inode_id)
                .ok_or(IoPipelineError::InodeNotFound(inode_id))?;
            let mut phys = Vec::new();
            let end_block = start_block.saturating_add(block_count);
            for lb in start_block..end_block {
                if let Some(m) = inode.extents.lookup(lb) {
                    phys.push(m.physical_block);
                }
            }
            (inode.owner, phys)
        };

        let freed_blocks = self
            .inodes
            .get_mut(&inode_id)
            .ok_or(IoPipelineError::InodeNotFound(inode_id))?
            .extents
            .punch_hole(start_block, block_count);

        let mut freed_bytes: u64 = 0;
        for pb in phys_to_free {
            if let Some(rec) = self.storage.remove(&pb) {
                freed_bytes = freed_bytes.saturating_add(rec.stored_bytes);
            }
        }
        if freed_bytes > 0 {
            let _ = self.quota.release(owner, freed_bytes, 0);
        }

        Ok(freed_blocks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use readahead::AccessPattern;

    fn test_key() -> [u8; KEY_LEN] {
        [
            0x42, 0x19, 0xa7, 0x5c, 0x8e, 0x31, 0xd4, 0x0f,
            0x77, 0xb2, 0x63, 0xe8, 0x11, 0x9a, 0x4d, 0xc0,
            0x55, 0x28, 0xf1, 0x83, 0x0a, 0x6e, 0xbc, 0x37,
            0xd9, 0x44, 0x71, 0x2f, 0x95, 0x08, 0xe3, 0x6b,
        ]
    }

    fn generous_limits() -> QuotaLimits {
        QuotaLimits {
            soft_bytes: 128 * 1024,
            hard_bytes: 256 * 1024,
            max_inodes: 32,
            max_iops_burst: 64,
        }
    }

    fn repetitive_block(seed_tag: u8) -> Vec<u8> {
        let mut buf = Vec::with_capacity(DEFAULT_BLOCK_SIZE);
        for i in 0..256 {
            buf.extend_from_slice(b"SexFiles-ZC-Pipe");
            if i % 32 == 0 {
                let len = buf.len();
                buf[len - 1] = seed_tag.wrapping_add(i as u8);
            }
        }
        buf
    }

    fn pseudo_random_block(len: usize, mut seed: u64) -> Vec<u8> {
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((seed >> 33) as u8);
        }
        buf
    }

    #[test]
    fn end_to_end_write_compress_encrypt_btree_read_decrypt_decompress_round_trip() {
        let mut pipe = SexFilesIoPipeline::with_default_config(test_key());
        pipe.register_principal(1, generous_limits(), 0).unwrap();

        let original = repetitive_block(0x5A);
        let w = pipe.write_extent(1, 100, 0, &original, 10).unwrap();

        assert_eq!(w.quota_decision, QuotaDecision::Allow);
        assert_eq!(w.block_mode, BlockMode::Lz4Lite);
        assert!(
            w.stored_bytes < original.len(),
            "repetitive 4 KiB block should compress substantially: stored={}",
            w.stored_bytes
        );
        assert!(w.bytes_saved > 0);

        // Ciphertext on disk must not match plaintext.
        let (ct, _tag) = pipe.physical_record(w.physical_block).unwrap();
        assert_ne!(ct, original.as_slice());

        // Read back through B+Tree -> AEAD open -> LZ4-lite decompress.
        let r = pipe.read_extent(100, 0).unwrap();
        assert_eq!(r.data, original);
        assert_eq!(r.physical_block, w.physical_block);
        assert_eq!(r.flags, EXTENT_FLAG_ENCRYPTED | EXTENT_FLAG_COMPRESSED);

        // Verify pipeline stats and sub-1.0x write amplification in QuotaGuard.
        let stats = pipe.stats();
        assert_eq!(stats.writes, 1);
        assert_eq!(stats.reads, 1);
        assert_eq!(stats.aead_verified, 1);
        assert_eq!(stats.compressed_bytes_saved, w.bytes_saved as u64);
        assert_eq!(stats.quota_denials, 0);

        let usage = pipe.quota_guard().usage(1).unwrap();
        assert_eq!(usage.committed_bytes, w.stored_bytes as u64);
        assert_eq!(usage.reserved_bytes, 0);
        assert_eq!(usage.committed_inodes, 1);
        assert!(usage.write_amplification_x100() < 100);
    }

    #[test]
    fn incompressible_data_uses_raw_bypass_and_round_trips_bit_exact() {
        let mut pipe = SexFilesIoPipeline::with_default_config(test_key());
        pipe.register_principal(1, generous_limits(), 0).unwrap();

        let random_data = pseudo_random_block(DEFAULT_BLOCK_SIZE, 0xCAFE_BABE_1234_5678);
        let w = pipe.write_extent(1, 200, 0, &random_data, 0).unwrap();

        assert_eq!(w.block_mode, BlockMode::Raw);
        assert_eq!(w.bytes_saved, 0);
        assert_eq!(pipe.stats().raw_bypass_writes, 1);

        let r = pipe.read_extent(200, 0).unwrap();
        assert_eq!(r.data, random_data);
        assert_eq!(r.flags, EXTENT_FLAG_ENCRYPTED);
        assert_eq!(pipe.stats().aead_verified, 1);
    }

    #[test]
    fn tamper_bit_in_ciphertext_or_tag_rejected_by_aead() {
        let mut pipe = SexFilesIoPipeline::with_default_config(test_key());
        pipe.register_principal(1, generous_limits(), 0).unwrap();

        let block0 = repetitive_block(0x11);
        let block1 = repetitive_block(0x22);
        let w0 = pipe.write_extent(1, 300, 0, &block0, 0).unwrap();
        let w1 = pipe.write_extent(1, 300, 1, &block1, 1).unwrap();

        // Flip a single bit in ciphertext of block 0.
        {
            let (ct, _) = pipe.physical_record_mut(w0.physical_block).unwrap();
            ct[0] ^= 0x01;
        }
        let err0 = pipe.read_extent(300, 0).unwrap_err();
        assert_eq!(err0, IoPipelineError::Crypto(CryptoError::AuthenticationFailed));

        // Flip a single bit in Poly1305 tag of block 1.
        {
            let (_, tag) = pipe.physical_record_mut(w1.physical_block).unwrap();
            tag[TAG_LEN - 1] ^= 0x80;
        }
        let err1 = pipe.read_extent(300, 1).unwrap_err();
        assert_eq!(err1, IoPipelineError::Crypto(CryptoError::AuthenticationFailed));

        let stats = pipe.stats();
        assert_eq!(stats.aead_failures, 2);
        assert_eq!(stats.aead_verified, 0);
        assert_eq!(stats.reads, 0);
    }

    #[test]
    fn quota_denial_and_post_reserve_rollback_leave_zero_leaked_accounting() {
        let mut pipe = SexFilesIoPipeline::with_default_config(test_key());
        let tight_limits = QuotaLimits {
            soft_bytes: 2_048,
            hard_bytes: 4_500,
            max_inodes: 4,
            max_iops_burst: 3,
        };
        pipe.register_principal(7, tight_limits, 0).unwrap();

        // 1. Trigger post-reserve fault on first write -> must roll back reservation cleanly.
        let payload = repetitive_block(0x33);
        pipe.inject_post_reserve_fault = true;
        let err = pipe.write_extent(7, 400, 0, &payload, 0).unwrap_err();
        assert_eq!(err, IoPipelineError::InjectedWriteFault);

        let usage_after_rb = pipe.quota_guard().usage(7).unwrap();
        assert_eq!(usage_after_rb.reserved_bytes, 0);
        assert_eq!(usage_after_rb.reserved_inodes, 0);
        assert_eq!(usage_after_rb.committed_bytes, 0);
        assert_eq!(usage_after_rb.committed_inodes, 0);
        assert_eq!(usage_after_rb.active_reservations, 0);
        assert_eq!(pipe.stats().rollbacks, 1);
        assert!(pipe.extent_tree(400).is_none());

        // 2. Oversized write exceeding hard_bytes -> DenyQuotaExceeded, no leak.
        let huge = vec![0xAAu8; 8192];
        let denied = pipe.write_extent(7, 400, 0, &huge, 1).unwrap_err();
        assert_eq!(
            denied,
            IoPipelineError::QuotaDenied(QuotaDecision::DenyQuotaExceeded)
        );
        assert_eq!(pipe.stats().quota_denials, 1);

        // 3. Normal write succeeds (and stays under hard_bytes).
        let w = pipe.write_extent(7, 400, 0, &payload, 2).unwrap();
        assert_eq!(w.quota_decision, QuotaDecision::AllowWithSoftWarn);

        // 4. Exhaust remaining IOPS burst token (1 used by faulted write, 1 by normal write, 1 more).
        let _ = pipe.write_extent(7, 400, 1, &payload, 2).unwrap();
        let rate_limited = pipe.write_extent(7, 400, 2, &payload, 2).unwrap_err();
        assert_eq!(
            rate_limited,
            IoPipelineError::QuotaDenied(QuotaDecision::DenyRateLimited)
        );
        assert_eq!(pipe.stats().quota_denials, 2);

        let usage_final = pipe.quota_guard().usage(7).unwrap();
        assert_eq!(usage_final.reserved_bytes, 0);
        assert_eq!(usage_final.active_reservations, 0);
    }

    #[test]
    fn sequential_writes_coalesce_in_btree_and_reads_ramp_up_readahead() {
        let cfg = IoPipelineConfig {
            readahead: ReadaheadConfig {
                initial_window: 1,
                max_window: 8,
                ..ReadaheadConfig::default()
            },
            ..IoPipelineConfig::default()
        };
        let mut pipe = SexFilesIoPipeline::new(test_key(), cfg);
        pipe.register_principal(1, generous_limits(), 0).unwrap();

        // Write 8 consecutive compressible extents to inode 500.
        let mut expected = Vec::new();
        for blk in 0..8u64 {
            let data = repetitive_block(blk as u8);
            let w = pipe.write_extent(1, 500, blk, &data, blk * 10).unwrap();
            assert_eq!(w.block_mode, BlockMode::Lz4Lite);
            expected.push(data);
        }

        // All 8 contiguous extents with identical flags must have coalesced into 1 B+Tree extent!
        let tree = pipe.extent_tree(500).unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.total_blocks(), 8);
        assert_eq!(tree.fragmentation_stats().coalesced_merges, 7);

        // Sequential reads should ramp readahead window: 0 -> 1 -> 2 -> 4 -> 8 -> 8 ...
        let expected_windows = [0u32, 1, 2, 4, 8, 8, 8, 8];
        for blk in 0..8u64 {
            let r = pipe.read_extent(500, blk).unwrap();
            assert_eq!(r.data, expected[blk as usize]);
            assert_eq!(r.prefetch_plan.window_extents, expected_windows[blk as usize]);
            if blk == 0 {
                assert_eq!(r.prefetch_plan.pattern, AccessPattern::Initial);
            } else {
                assert_eq!(r.prefetch_plan.pattern, AccessPattern::Sequential);
            }
        }

        let stats = pipe.stats();
        assert_eq!(stats.reads, 8);
        assert_eq!(stats.aead_verified, 8);
        // Reads 2..=7 were all prefetched by earlier sequential reads (6 prefetch hits).
        assert_eq!(stats.prefetch_hits, 6);
    }

    #[test]
    fn overwrite_and_punch_hole_reclaim_storage_and_release_quota() {
        let mut pipe = SexFilesIoPipeline::with_default_config(test_key());
        pipe.register_principal(1, generous_limits(), 0).unwrap();

        let v1 = repetitive_block(0x01);
        let v2 = repetitive_block(0x02);
        let w1 = pipe.write_extent(1, 600, 0, &v1, 0).unwrap();
        let bytes_v1 = pipe.quota_guard().usage(1).unwrap().committed_bytes;
        assert_eq!(bytes_v1, w1.stored_bytes as u64);

        // Overwrite logical block 0: old physical block is reclaimed and quota reflects only v2.
        let w2 = pipe.write_extent(1, 600, 0, &v2, 10).unwrap();
        assert_ne!(w1.physical_block, w2.physical_block);
        assert!(pipe.physical_record(w1.physical_block).is_none());
        assert_eq!(
            pipe.quota_guard().usage(1).unwrap().committed_bytes,
            w2.stored_bytes as u64
        );
        assert_eq!(pipe.read_extent(600, 0).unwrap().data, v2);

        // Punch hole on logical block 0: frees extent and releases committed bytes to 0.
        let freed = pipe.punch_hole(600, 0, 1).unwrap();
        assert_eq!(freed, 1);
        assert_eq!(pipe.quota_guard().usage(1).unwrap().committed_bytes, 0);
        assert_eq!(
            pipe.read_extent(600, 0).unwrap_err(),
            IoPipelineError::ExtentNotFound {
                inode_id: 600,
                logical_block: 0,
            }
        );
    }
}
