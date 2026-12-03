// SPDX-License-Identifier: GPL-3.0-only
//! APFS-grade Copy-on-Write (CoW) snapshot planner and block reference catalog
//! for `sexfiles`.
//!
//! `no_std` + `alloc` bounded snapshot catalog:
//! - Retains up to [`MAX_SNAPSHOTS`] (32) named, timestamped snapshots.
//! - Tracks per-block reference counts across the live filesystem and all
//!   retained snapshots (`refcount >= 1`).
//! - Decides CoW split eligibility in O(log N) via [`SnapshotCatalog::needs_cow`]
//!   and executes atomic live-to-new block splits via [`SnapshotCatalog::cow_split`].
//! - Reclaims unreferenced blocks immediately upon [`SnapshotCatalog::prune_snapshot`]
//!   or [`SnapshotCatalog::prune_oldest_unpinned`], reporting exact reclaimed
//!   block IDs and byte counts.

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

/// Maximum number of retained snapshots in a catalog.
pub const MAX_SNAPSHOTS: usize = 32;
/// Maximum UTF-8 byte length of a snapshot name.
pub const MAX_NAME_LEN: usize = 64;
/// Filesystem block size (4 KiB, matching `sexfs::BLOCK` and `page_cache::BLOCK_SIZE`).
pub const BLOCK_SIZE: usize = 4096;

/// Unique monotonic identifier assigned to each snapshot.
pub type SnapshotId = u32;
/// Logical/physical block identifier tracked by the snapshot catalog.
pub type BlockId = u64;

/// Errors returned by [`SnapshotCatalog`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// Catalog already holds [`MAX_SNAPSHOTS`] snapshots.
    CatalogFull,
    /// A snapshot with the same name already exists.
    DuplicateName,
    /// Snapshot name is empty, exceeds [`MAX_NAME_LEN`], or contains NUL.
    InvalidName,
    /// Requested snapshot ID does not exist.
    NotFound,
    /// Block is not currently attached to the live filesystem.
    BlockNotTracked,
    /// Snapshot is pinned and cannot be pruned until unpinned.
    SnapshotPinned,
}

/// Metadata summary for a retained snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub id: SnapshotId,
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    pub created_tick: u64,
    pub block_count: usize,
    pub pinned: bool,
}

impl SnapshotMeta {
    /// Returns the snapshot name as a UTF-8 string slice.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }

    /// Returns the raw name bytes.
    pub fn name_bytes(&self) -> &[u8] {
        &self.name[..self.name_len as usize]
    }
}

/// CoW split decision returned by [`SnapshotCatalog::cow_decision`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CowDecision {
    pub block_id: BlockId,
    /// `true` when the block is shared (`refcount > 1`) and must be copied to a
    /// freshly allocated block before mutating the live filesystem.
    pub needs_cow: bool,
    /// Current total reference count across live FS and all retained snapshots.
    pub refcount: u32,
}

/// Result of pruning a snapshot, detailing instant space reclamation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneReport {
    pub id: SnapshotId,
    /// Number of block references released by removing this snapshot.
    pub released_refs: usize,
    /// Block IDs whose reference count dropped to zero and may be freed now.
    pub reclaimed_blocks: Vec<BlockId>,
    /// Total bytes immediately reclaimed (`reclaimed_blocks.len() * BLOCK_SIZE`).
    pub reclaimed_bytes: u64,
}

/// Diagnostic snapshot catalog counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SnapshotStats {
    pub snapshot_count: usize,
    pub max_snapshots: usize,
    pub live_blocks: usize,
    pub tracked_blocks: usize,
    pub shared_blocks: usize,
    pub total_reclaimed_blocks: u64,
    pub total_cow_splits: u64,
}

struct SnapshotEntry {
    meta: SnapshotMeta,
    blocks: Vec<BlockId>,
}

/// Bounded APFS-style CoW snapshot catalog tracking live and snapshot block
/// reference counts.
pub struct SnapshotCatalog {
    snapshots: Vec<SnapshotEntry>,
    live_blocks: BTreeSet<BlockId>,
    refcounts: BTreeMap<BlockId, u32>,
    next_id: SnapshotId,
    total_reclaimed_blocks: u64,
    total_cow_splits: u64,
}

impl Default for SnapshotCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotCatalog {
    /// Creates an empty snapshot catalog.
    pub fn new() -> Self {
        Self {
            snapshots: Vec::new(),
            live_blocks: BTreeSet::new(),
            refcounts: BTreeMap::new(),
            next_id: 1,
            total_reclaimed_blocks: 0,
            total_cow_splits: 0,
        }
    }

    #[inline]
    fn inc_ref(&mut self, block_id: BlockId) {
        let entry = self.refcounts.entry(block_id).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Decrements a block's refcount, returning `true` if it reached zero and
    /// was removed from `refcounts`.
    #[inline]
    fn dec_ref(&mut self, block_id: BlockId) -> bool {
        let remove = match self.refcounts.get_mut(&block_id) {
            Some(rc) if *rc > 1 => {
                *rc -= 1;
                false
            }
            Some(_) => true,
            None => return false,
        };
        if remove {
            self.refcounts.remove(&block_id);
            true
        } else {
            false
        }
    }

    /// Attaches a block to the active live filesystem. Idempotent if already attached.
    pub fn attach_live_block(&mut self, block_id: BlockId) {
        if self.live_blocks.insert(block_id) {
            self.inc_ref(block_id);
        }
    }

    /// Attaches a slice of blocks to the active live filesystem.
    pub fn attach_live_blocks(&mut self, blocks: &[BlockId]) {
        for &b in blocks {
            self.attach_live_block(b);
        }
    }

    /// Detaches a block from the active live filesystem (e.g. file delete or truncate).
    ///
    /// Returns `true` if the block's reference count dropped to zero and it can
    /// be freed immediately; returns `false` if retained by at least one snapshot
    /// (or if the block was not attached).
    pub fn detach_live_block(&mut self, block_id: BlockId) -> bool {
        if !self.live_blocks.remove(&block_id) {
            return false;
        }
        if self.dec_ref(block_id) {
            self.total_reclaimed_blocks = self.total_reclaimed_blocks.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Returns `true` if `block_id` is currently referenced by the live filesystem.
    #[inline]
    pub fn is_live(&self, block_id: BlockId) -> bool {
        self.live_blocks.contains(&block_id)
    }

    /// Returns the total reference count for `block_id` across live FS + snapshots.
    #[inline]
    pub fn refcount(&self, block_id: BlockId) -> u32 {
        self.refcounts.get(&block_id).copied().unwrap_or(0)
    }

    /// Returns `true` when writing to `block_id` requires a Copy-on-Write split
    /// (`refcount > 1`, meaning at least one snapshot shares this block).
    #[inline]
    pub fn needs_cow(&self, block_id: BlockId) -> bool {
        self.refcount(block_id) > 1
    }

    /// Returns the full CoW split decision and current refcount for `block_id`.
    #[inline]
    pub fn cow_decision(&self, block_id: BlockId) -> CowDecision {
        let refcount = self.refcount(block_id);
        CowDecision {
            block_id,
            needs_cow: refcount > 1,
            refcount,
        }
    }

    /// Executes a Copy-on-Write split on `old_block` -> `new_block` for the live
    /// filesystem.
    ///
    /// - If `old_block` is shared (`needs_cow(old_block)` is `true`), detaches
    ///   `old_block` from the live filesystem (keeping it alive for snapshots),
    ///   attaches `new_block` to the live filesystem, increments `total_cow_splits`,
    ///   and returns `Ok(true)`.
    /// - If `old_block` is uniquely owned by the live filesystem (`refcount == 1`),
    ///   returns `Ok(false)` (caller may overwrite `old_block` in place).
    /// - Returns `Err(SnapshotError::BlockNotTracked)` if `old_block` is not live.
    pub fn cow_split(
        &mut self,
        old_block: BlockId,
        new_block: BlockId,
    ) -> Result<bool, SnapshotError> {
        if !self.live_blocks.contains(&old_block) {
            return Err(SnapshotError::BlockNotTracked);
        }
        if !self.needs_cow(old_block) {
            return Ok(false);
        }
        // Detach old_block from live (refcount >= 2 so it remains pinned by snapshots).
        self.live_blocks.remove(&old_block);
        let _ = self.dec_ref(old_block);
        // Attach new_block to live.
        self.attach_live_block(new_block);
        self.total_cow_splits = self.total_cow_splits.saturating_add(1);
        Ok(true)
    }

    /// Creates a named, timestamped snapshot of all current live blocks.
    pub fn create_snapshot(
        &mut self,
        name: &str,
        created_tick: u64,
    ) -> Result<SnapshotId, SnapshotError> {
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty()
            || name_bytes.len() > MAX_NAME_LEN
            || name_bytes.contains(&0)
        {
            return Err(SnapshotError::InvalidName);
        }
        if self.snapshots.len() >= MAX_SNAPSHOTS {
            return Err(SnapshotError::CatalogFull);
        }
        if self
            .snapshots
            .iter()
            .any(|s| s.meta.name_bytes() == name_bytes)
        {
            return Err(SnapshotError::DuplicateName);
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let mut blocks = Vec::with_capacity(self.live_blocks.len());
        for &b in &self.live_blocks {
            blocks.push(b);
        }
        for &b in &blocks {
            self.inc_ref(b);
        }

        let mut name_buf = [0u8; MAX_NAME_LEN];
        name_buf[..name_bytes.len()].copy_from_slice(name_bytes);

        let meta = SnapshotMeta {
            id,
            name: name_buf,
            name_len: name_bytes.len() as u8,
            created_tick,
            block_count: blocks.len(),
            pinned: false,
        };
        self.snapshots.push(SnapshotEntry { meta, blocks });
        Ok(id)
    }

    /// Sets or clears the `pinned` flag on a snapshot. Pinned snapshots cannot
    /// be pruned until unpinned.
    pub fn set_pinned(&mut self, id: SnapshotId, pinned: bool) -> Result<(), SnapshotError> {
        let entry = self
            .snapshots
            .iter_mut()
            .find(|s| s.meta.id == id)
            .ok_or(SnapshotError::NotFound)?;
        entry.meta.pinned = pinned;
        Ok(())
    }

    /// Looks up a snapshot ID by name.
    pub fn find_by_name(&self, name: &str) -> Option<SnapshotId> {
        let bytes = name.as_bytes();
        self.snapshots
            .iter()
            .find(|s| s.meta.name_bytes() == bytes)
            .map(|s| s.meta.id)
    }

    /// Returns metadata for a specific snapshot.
    pub fn get_meta(&self, id: SnapshotId) -> Option<SnapshotMeta> {
        self.snapshots
            .iter()
            .find(|s| s.meta.id == id)
            .map(|s| s.meta)
    }

    /// Returns metadata for all retained snapshots in catalog order.
    pub fn list_snapshots(&self) -> Vec<SnapshotMeta> {
        self.snapshots.iter().map(|s| s.meta).collect()
    }

    /// Returns the number of retained snapshots.
    #[inline]
    pub fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }

    /// Prunes a snapshot by ID, immediately decrementing reference counts and
    /// returning all blocks whose refcount dropped to zero.
    pub fn prune_snapshot(&mut self, id: SnapshotId) -> Result<PruneReport, SnapshotError> {
        let pos = self
            .snapshots
            .iter()
            .position(|s| s.meta.id == id)
            .ok_or(SnapshotError::NotFound)?;
        if self.snapshots[pos].meta.pinned {
            return Err(SnapshotError::SnapshotPinned);
        }
        let entry = self.snapshots.remove(pos);
        let released_refs = entry.blocks.len();
        let mut reclaimed_blocks = Vec::new();
        for b in entry.blocks {
            if self.dec_ref(b) {
                reclaimed_blocks.push(b);
            }
        }
        let reclaimed_count = reclaimed_blocks.len() as u64;
        self.total_reclaimed_blocks = self
            .total_reclaimed_blocks
            .saturating_add(reclaimed_count);
        Ok(PruneReport {
            id,
            released_refs,
            reclaimed_blocks,
            reclaimed_bytes: reclaimed_count.saturating_mul(BLOCK_SIZE as u64),
        })
    }

    /// Prunes the oldest unpinned snapshot (lowest `created_tick`, tie-breaking
    /// on lowest `id`) for instant space reclamation.
    pub fn prune_oldest_unpinned(&mut self) -> Option<PruneReport> {
        let target_id = self
            .snapshots
            .iter()
            .filter(|s| !s.meta.pinned)
            .min_by_key(|s| (s.meta.created_tick, s.meta.id))
            .map(|s| s.meta.id)?;
        self.prune_snapshot(target_id).ok()
    }

    /// Returns aggregate diagnostic counters for this catalog.
    pub fn stats(&self) -> SnapshotStats {
        let shared_blocks = self.refcounts.values().filter(|&&rc| rc > 1).count();
        SnapshotStats {
            snapshot_count: self.snapshots.len(),
            max_snapshots: MAX_SNAPSHOTS,
            live_blocks: self.live_blocks.len(),
            tracked_blocks: self.refcounts.len(),
            shared_blocks,
            total_reclaimed_blocks: self.total_reclaimed_blocks,
            total_cow_splits: self.total_cow_splits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cow_decision_and_split_preserve_snapshot_blocks() {
        let mut cat = SnapshotCatalog::new();
        cat.attach_live_blocks(&[10, 11, 12]);
        assert!(!cat.needs_cow(10));
        assert_eq!(cat.refcount(10), 1);

        // No split needed before any snapshot exists.
        assert_eq!(cat.cow_split(10, 100), Ok(false));
        assert!(cat.is_live(10));
        assert!(!cat.is_live(100));

        // Create snapshot: all live blocks become shared (refcount = 2).
        let snap1 = cat.create_snapshot("pre-upgrade", 1000).unwrap();
        assert!(cat.needs_cow(10));
        assert_eq!(cat.cow_decision(10), CowDecision {
            block_id: 10,
            needs_cow: true,
            refcount: 2,
        });

        // CoW split block 10 -> 100: block 10 stays pinned by snap1 (rc=1),
        // block 100 is exclusively owned by live FS (rc=1).
        assert_eq!(cat.cow_split(10, 100), Ok(true));
        assert!(!cat.is_live(10));
        assert!(cat.is_live(100));
        assert_eq!(cat.refcount(10), 1);
        assert_eq!(cat.refcount(100), 1);
        assert!(!cat.needs_cow(100));

        // Pruning snap1 immediately reclaims old block 10 (no longer live),
        // while keeping blocks 11 and 12 (still live).
        let report = cat.prune_snapshot(snap1).unwrap();
        assert_eq!(report.id, snap1);
        assert_eq!(report.released_refs, 3);
        assert_eq!(report.reclaimed_blocks, alloc::vec![10]);
        assert_eq!(report.reclaimed_bytes, BLOCK_SIZE as u64);
        assert_eq!(cat.refcount(10), 0);
        assert_eq!(cat.refcount(11), 1);
        assert_eq!(cat.refcount(12), 1);
        assert_eq!(cat.stats().total_cow_splits, 1);
        assert_eq!(cat.stats().total_reclaimed_blocks, 1);
    }

    #[test]
    fn multi_snapshot_refcounts_reclaim_only_when_last_holder_pruned() {
        let mut cat = SnapshotCatalog::new();
        cat.attach_live_blocks(&[1, 2, 3]);

        let s1 = cat.create_snapshot("hourly-1", 100).unwrap();
        let s2 = cat.create_snapshot("hourly-2", 200).unwrap();
        assert_eq!(cat.refcount(1), 3);

        // Delete block 1 from live FS: still held by s1 and s2 (rc=2).
        assert!(!cat.detach_live_block(1));
        assert_eq!(cat.refcount(1), 2);

        // Prune s1: block 1 still held by s2 (rc=1), nothing reclaimed yet.
        let r1 = cat.prune_snapshot(s1).unwrap();
        assert!(r1.reclaimed_blocks.is_empty());
        assert_eq!(cat.refcount(1), 1);

        // Prune s2: block 1 drops to rc=0 and is reclaimed instantly.
        let r2 = cat.prune_snapshot(s2).unwrap();
        assert_eq!(r2.reclaimed_blocks, alloc::vec![1]);
        assert_eq!(r2.reclaimed_bytes, BLOCK_SIZE as u64);
        assert_eq!(cat.refcount(1), 0);
    }

    #[test]
    fn bounded_catalog_enforces_32_snapshot_limit_and_name_validation() {
        let mut cat = SnapshotCatalog::new();
        cat.attach_live_block(42);

        assert_eq!(cat.create_snapshot("", 1), Err(SnapshotError::InvalidName));
        assert_eq!(
            cat.create_snapshot("bad\0name", 1),
            Err(SnapshotError::InvalidName)
        );
        let too_long = "a".repeat(MAX_NAME_LEN + 1);
        assert_eq!(
            cat.create_snapshot(&too_long, 1),
            Err(SnapshotError::InvalidName)
        );

        for i in 0..MAX_SNAPSHOTS {
            let name = alloc::format!("snap-{:02}", i);
            cat.create_snapshot(&name, (i as u64) * 10).unwrap();
        }
        assert_eq!(cat.snapshot_count(), MAX_SNAPSHOTS);
        assert_eq!(
            cat.create_snapshot("snap-00", 999),
            Err(SnapshotError::CatalogFull)
        );

        // Pin oldest snapshot ("snap-00") and verify prune_oldest_unpinned skips it.
        let id0 = cat.find_by_name("snap-00").unwrap();
        let id1 = cat.find_by_name("snap-01").unwrap();
        cat.set_pinned(id0, true).unwrap();
        assert_eq!(cat.prune_snapshot(id0), Err(SnapshotError::SnapshotPinned));

        let pruned = cat.prune_oldest_unpinned().unwrap();
        assert_eq!(pruned.id, id1);
        assert_eq!(cat.snapshot_count(), MAX_SNAPSHOTS - 1);

        // Duplicate name check now that there is space.
        assert_eq!(
            cat.create_snapshot("snap-00", 1000),
            Err(SnapshotError::DuplicateName)
        );
        cat.create_snapshot("snap-new", 1000).unwrap();
        assert_eq!(cat.snapshot_count(), MAX_SNAPSHOTS);
    }

    #[test]
    fn cow_split_untracked_block_returns_error() {
        let mut cat = SnapshotCatalog::new();
        assert_eq!(cat.cow_split(999, 1000), Err(SnapshotError::BlockNotTracked));
    }

    #[test]
    fn detach_unshared_live_block_reclaims_immediately() {
        let mut cat = SnapshotCatalog::new();
        cat.attach_live_block(7);
        assert!(cat.detach_live_block(7));
        assert_eq!(cat.refcount(7), 0);
        assert_eq!(cat.stats().total_reclaimed_blocks, 1);
        assert!(!cat.detach_live_block(7));
    }
}
