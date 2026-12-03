// SPDX-License-Identifier: GPL-3.0-only
//! Per-CPU / per-process 16-entry direct-mapped O(1) capability fast-lookup cache.
//! Pure `#![no_std]`, zero heap allocation, with wrapping `u64` epoch bulk invalidation.

pub const CAP_CACHE_SLOTS: usize = 16;
const SLOT_MASK: usize = CAP_CACHE_SLOTS - 1;

/// Direct-mapped capability cache slot (24 bytes on 64-bit, zero padding; `epoch == 0` = empty).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapCacheEntry {
    pub cap_id: u32, pub rights: u32, pub object_ptr: usize, pub epoch: u64,
}

impl CapCacheEntry {
    pub const EMPTY: Self = Self { cap_id: 0, rights: 0, object_ptr: 0, epoch: 0 };
}

/// Hit, miss, rights-denial, and invalidation telemetry for [`CapFastCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapCacheStats {
    pub hits: u64, pub misses: u64, pub rights_denials: u64,
    pub slot_invalidations: u64, pub bulk_invalidations: u64,
}

impl CapCacheStats {
    pub const fn total_lookups(&self) -> u64 { self.hits.saturating_add(self.misses) }
    /// Integer hit rate in basis points (`0..=10_000`, where `10_000` = 100.00%).
    pub const fn hit_rate_bps(&self) -> u32 {
        let total = self.total_lookups();
        if total == 0 { 0 } else { ((self.hits as u128 * 10_000) / (total as u128)) as u32 }
    }
}

/// Fixed-size 16-entry direct-mapped O(1) capability fast-lookup cache.
/// Epoch `0` is never active: `invalidate_all()` bumps `epoch` in O(1) without zeroing slots,
/// clearing all 16 slots only on `u64::MAX -> 0` wraparound so stale entries can never match.
#[repr(align(64))]
#[derive(Clone, Copy, Debug)]
pub struct CapFastCache {
    epoch: u64,
    stats: CapCacheStats,
    entries: [CapCacheEntry; CAP_CACHE_SLOTS],
}

impl CapFastCache {
    pub const fn new() -> Self { Self::with_epoch(1) }
    /// Construct an empty cache starting at `initial_epoch` (`0` is normalized to `1`).
    pub const fn with_epoch(initial_epoch: u64) -> Self {
        let epoch = if initial_epoch == 0 { 1 } else { initial_epoch };
        let stats = CapCacheStats { hits: 0, misses: 0, rights_denials: 0, slot_invalidations: 0, bulk_invalidations: 0 };
        Self { epoch, stats, entries: [CapCacheEntry::EMPTY; CAP_CACHE_SLOTS] }
    }

    #[inline(always)] pub const fn slot_index(cap_id: u32) -> usize { (cap_id as usize) & SLOT_MASK }
    #[inline(always)] pub const fn epoch(&self) -> u64 { self.epoch }
    #[inline(always)] pub const fn stats(&self) -> CapCacheStats { self.stats }
    pub fn reset_stats(&mut self) { self.stats = CapCacheStats::default(); }

    pub fn active_entries(&self) -> usize {
        self.entries.iter().filter(|e| e.epoch == self.epoch).count()
    }

    /// O(1) lookup: returns `Some(object_ptr)` iff `cap_id` is live in the current epoch
    /// and holds every bit in `required_rights`.
    #[inline] pub fn lookup(&mut self, cap_id: u32, required_rights: u32) -> Option<usize> {
        let entry = self.entries[Self::slot_index(cap_id)];
        if entry.epoch == self.epoch && entry.cap_id == cap_id {
            if (entry.rights & required_rights) == required_rights {
                self.stats.hits = self.stats.hits.wrapping_add(1);
                return Some(entry.object_ptr);
            }
            self.stats.rights_denials = self.stats.rights_denials.wrapping_add(1);
        }
        self.stats.misses = self.stats.misses.wrapping_add(1);
        None
    }

    /// Insert or overwrite the direct-mapped slot for `cap_id` at the current epoch.
    #[inline] pub fn insert(&mut self, cap_id: u32, object_ptr: usize, rights: u32) {
        self.entries[Self::slot_index(cap_id)] = CapCacheEntry { cap_id, rights, object_ptr, epoch: self.epoch };
    }

    /// Targeted O(1) invalidation of `cap_id`. Returns `true` if a live entry was evicted.
    #[inline] pub fn invalidate_slot(&mut self, cap_id: u32) -> bool {
        let entry = &mut self.entries[Self::slot_index(cap_id)];
        if entry.epoch == self.epoch && entry.cap_id == cap_id {
            entry.epoch = 0;
            self.stats.slot_invalidations = self.stats.slot_invalidations.wrapping_add(1);
            return true;
        }
        false
    }

    /// O(1) epoch-based bulk invalidation on revocation or context switch.
    #[inline] pub fn invalidate_all(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.epoch = 1;
            for entry in &mut self.entries { entry.epoch = 0; }
        }
        self.stats.bulk_invalidations = self.stats.bulk_invalidations.wrapping_add(1);
    }
}

impl Default for CapFastCache { fn default() -> Self { Self::new() } }
