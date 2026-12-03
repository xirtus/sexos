// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for the kernel 16-entry capability fast-lookup cache (`cap_fast_cache`).

#[path = "../kernel/src/cap_fast_cache.rs"]
mod cap_fast_cache;

use std::mem::{align_of, size_of};
use cap_fast_cache::{CapCacheEntry, CapCacheStats, CapFastCache, CAP_CACHE_SLOTS};

const READ: u32 = 1 << 0;
const WRITE: u32 = 1 << 1;
const GRANT: u32 = 1 << 2;
const CALL: u32 = 1 << 3;
const RECEIVE: u32 = 1 << 4;
const ALL: u32 = READ | WRITE | GRANT | CALL | RECEIVE;

#[test]
fn layout_alignment_and_initial_state() {
    assert_eq!(CAP_CACHE_SLOTS, 16);
    assert_eq!(size_of::<CapCacheEntry>(), 24);
    assert_eq!(align_of::<CapCacheEntry>(), 8);
    assert_eq!(align_of::<CapFastCache>(), 64);

    let cache = CapFastCache::default();
    assert_eq!(cache.epoch(), 1);
    assert_eq!(cache.active_entries(), 0);
    assert_eq!(cache.stats(), CapCacheStats::default());
    assert_eq!(cache.stats().total_lookups(), 0);
    assert_eq!(cache.stats().hit_rate_bps(), 0);

    // Epoch 0 is reserved as empty sentinel and must normalize to 1.
    let normalized = CapFastCache::with_epoch(0);
    assert_eq!(normalized.epoch(), 1);
}

#[test]
fn hit_miss_and_all_sixteen_slots() {
    let mut cache = CapFastCache::new();

    // Cold misses on empty cache.
    assert_eq!(cache.lookup(1, READ), None);
    assert_eq!(cache.lookup(16, CALL), None);
    assert_eq!(cache.stats().misses, 2);
    assert_eq!(cache.stats().hits, 0);

    // Populate 16 sequential cap IDs (1..=16) with zero slot collisions.
    for id in 1..=16u32 {
        let ptr = 0xFFFF_8000_0000_0000usize + (id as usize) * 0x100;
        cache.insert(id, ptr, READ | CALL);
    }
    assert_eq!(cache.active_entries(), 16);

    for id in 1..=16u32 {
        let expected = 0xFFFF_8000_0000_0000usize + (id as usize) * 0x100;
        assert_eq!(cache.lookup(id, READ), Some(expected));
    }
    assert_eq!(cache.stats().hits, 16);
    assert_eq!(cache.stats().misses, 2);

    // Direct-mapped eviction: cap_id 17 aliases slot_index(1) == 1.
    assert_eq!(CapFastCache::slot_index(1), CapFastCache::slot_index(17));
    cache.insert(17, 0xDEAD_BEEF_1700, ALL);
    assert_eq!(cache.lookup(17, ALL), Some(0xDEAD_BEEF_1700));
    assert_eq!(cache.lookup(1, READ), None);
    assert_eq!(cache.active_entries(), 16);
}

#[test]
fn rights_mismatch_denial_and_subset_matching() {
    let mut cache = CapFastCache::new();
    cache.insert(5, 0x1000_5000, READ | CALL);

    // Exact match and strict subsets succeed (including 0 required rights).
    assert_eq!(cache.lookup(5, 0), Some(0x1000_5000));
    assert_eq!(cache.lookup(5, READ), Some(0x1000_5000));
    assert_eq!(cache.lookup(5, CALL), Some(0x1000_5000));
    assert_eq!(cache.lookup(5, READ | CALL), Some(0x1000_5000));

    // Missing any required bit denies and records both rights_denials and misses.
    assert_eq!(cache.lookup(5, WRITE), None);
    assert_eq!(cache.lookup(5, READ | WRITE), None);
    assert_eq!(cache.lookup(5, READ | CALL | GRANT), None);
    assert_eq!(cache.lookup(5, RECEIVE), None);

    let s = cache.stats();
    assert_eq!(s.hits, 4);
    assert_eq!(s.misses, 4);
    assert_eq!(s.rights_denials, 4);
    assert_eq!(s.total_lookups(), 8);
    assert_eq!(s.hit_rate_bps(), 5_000);
}

#[test]
fn targeted_slot_invalidation() {
    let mut cache = CapFastCache::new();
    cache.insert(3, 0x3000, READ | WRITE);
    cache.insert(4, 0x4000, READ | WRITE);
    assert_eq!(cache.active_entries(), 2);

    // Invalidating an aliased cap_id (19 -> same slot as 3) must NOT evict cap_id 3.
    assert!(!cache.invalidate_slot(19));
    assert_eq!(cache.lookup(3, READ), Some(0x3000));
    assert_eq!(cache.stats().slot_invalidations, 0);

    // Targeted invalidation of cap_id 3 evicts only 3; cap_id 4 remains live.
    assert!(cache.invalidate_slot(3));
    assert_eq!(cache.active_entries(), 1);
    assert_eq!(cache.lookup(3, READ), None);
    assert_eq!(cache.lookup(4, WRITE), Some(0x4000));

    // Second invalidation of already-evicted cap_id 3 is a no-op returning false.
    assert!(!cache.invalidate_slot(3));
    assert_eq!(cache.stats().slot_invalidations, 1);

    // Re-inserting cap_id 3 with narrowed rights works immediately.
    cache.insert(3, 0x3001, READ);
    assert_eq!(cache.lookup(3, READ), Some(0x3001));
    assert_eq!(cache.lookup(3, WRITE), None);
}

#[test]
fn epoch_bulk_invalidation() {
    let mut cache = CapFastCache::new();
    for id in 1..=16u32 {
        cache.insert(id, 0x2000 + id as usize, ALL);
    }
    assert_eq!(cache.epoch(), 1);
    assert_eq!(cache.active_entries(), 16);

    // O(1) bulk invalidation bumps epoch and invalidates all 16 entries.
    cache.invalidate_all();
    assert_eq!(cache.epoch(), 2);
    assert_eq!(cache.active_entries(), 0);
    assert_eq!(cache.stats().bulk_invalidations, 1);

    for id in 1..=16u32 {
        assert_eq!(cache.lookup(id, READ), None);
        // Targeted invalidation on stale-epoch entries returns false.
        assert!(!cache.invalidate_slot(id));
    }

    // Re-populating at epoch 2 works normally.
    cache.insert(7, 0x7777, CALL | RECEIVE);
    assert_eq!(cache.active_entries(), 1);
    assert_eq!(cache.lookup(7, CALL), Some(0x7777));
}

#[test]
fn epoch_wraparound_safety() {
    // Start right below u64::MAX to exercise u64::MAX - 1 -> u64::MAX -> (wrap 0 -> 1) -> 2.
    let mut cache = CapFastCache::with_epoch(u64::MAX - 1);
    assert_eq!(cache.epoch(), u64::MAX - 1);
    cache.insert(2, 0x2222, ALL);
    assert_eq!(cache.lookup(2, ALL), Some(0x2222));

    // Advance to u64::MAX (normal O(1) bump).
    cache.invalidate_all();
    assert_eq!(cache.epoch(), u64::MAX);
    assert_eq!(cache.lookup(2, READ), None);

    // Populate all 16 slots at u64::MAX.
    for id in 0..16u32 {
        cache.insert(id, 0x9000 + id as usize, ALL);
    }
    assert_eq!(cache.active_entries(), 16);

    // Wraparound: u64::MAX.wrapping_add(1) == 0 -> resets to 1 and clears all 16 slots.
    cache.invalidate_all();
    assert_eq!(cache.epoch(), 1);
    assert_eq!(cache.active_entries(), 0);
    for id in 0..16u32 {
        assert_eq!(cache.lookup(id, 0), None);
    }

    // Cache remains completely usable after wraparound.
    cache.insert(9, 0x9999, READ | GRANT);
    assert_eq!(cache.lookup(9, GRANT), Some(0x9999));
    cache.invalidate_all();
    assert_eq!(cache.epoch(), 2);
    assert_eq!(cache.lookup(9, READ), None);
}

#[test]
fn hit_rate_stats_and_reset() {
    let mut cache = CapFastCache::new();
    cache.insert(10, 0xA000, READ | WRITE);

    // 3 hits, 1 miss (unknown cap) -> 75.00% = 7500 bps.
    assert_eq!(cache.lookup(10, READ), Some(0xA000));
    assert_eq!(cache.lookup(10, WRITE), Some(0xA000));
    assert_eq!(cache.lookup(10, READ | WRITE), Some(0xA000));
    assert_eq!(cache.lookup(11, READ), None);

    let s = cache.stats();
    assert_eq!(s.hits, 3);
    assert_eq!(s.misses, 1);
    assert_eq!(s.rights_denials, 0);
    assert_eq!(s.total_lookups(), 4);
    assert_eq!(s.hit_rate_bps(), 7_500);

    // Reset clears all telemetry without invalidating cached entries.
    cache.reset_stats();
    assert_eq!(cache.stats(), CapCacheStats::default());
    assert_eq!(cache.lookup(10, READ), Some(0xA000));
    assert_eq!(cache.stats().hit_rate_bps(), 10_000);
}
