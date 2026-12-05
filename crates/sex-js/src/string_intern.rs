// SPDX-License-Identifier: GPL-3.0-only
//! FNV-1a Open-Addressed String Interner with GC Sweep & LRU Eviction.
//!
//! Deduplicates JavaScript property keys, identifiers, and dynamic strings into
//! compact 32-bit [`InternedStr`] handles for O(1) integer equality (`a == b`),
//! drastically reducing memory overhead and string comparison latency across
//! property lookups, hidden-class transitions, and DOM attribute maps.
//!
//! Supports:
//! - **Pinned static strings** (`intern_pinned`) for JS keywords and common
//!   property keys that survive all GC sweeps and LRU evictions.
//! - **GC mark-sweep reclamation** (`clear_marks`, `mark`, `sweep_unmarked`) for
//!   unmarked dynamic strings.
//! - **LRU eviction** (`evict_lru`) to cap dynamic string memory under churn.
//! - **Memory-saved telemetry** ([`InternStats`]) tracking deduplication hits,
//!   cumulative bytes saved, and bytes reclaimed.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const BUCKET_EMPTY: u32 = u32::MAX;
const BUCKET_TOMBSTONE: u32 = u32::MAX - 1;
const MIN_TABLE_CAP: usize = 32;

/// Deterministic 64-bit FNV-1a hash (compile-time usable, `#![no_std]`).
#[inline]
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    hash
}

/// Compact 32-bit handle to an interned string in [`StringInterner`].
///
/// Equality (`a == b`) is a single O(1) `u32` comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InternedStr(pub u32);

impl InternedStr {
    /// Returns the raw `u32` identifier.
    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Returns the entry table index as `usize`.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Telemetry counters for [`StringInterner`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InternStats {
    /// Total `intern` / `intern_pinned` calls.
    pub total_intern_calls: u64,
    /// Number of calls that resolved to an already-interned string.
    pub dedup_hits: u64,
    /// Cumulative unique string entries created.
    pub unique_strings_created: u64,
    /// Current number of live interned strings (pinned + dynamic).
    pub live_strings: usize,
    /// Current number of pinned (non-evictable) strings.
    pub pinned_strings: usize,
    /// Current UTF-8 byte length stored across all live interned strings.
    pub live_bytes: usize,
    /// Cumulative UTF-8 bytes avoided by deduplication hits.
    pub bytes_saved: u64,
    /// Cumulative unmarked dynamic strings reclaimed by `sweep_unmarked`.
    pub strings_swept: u64,
    /// Cumulative dynamic strings evicted by `evict_lru`.
    pub strings_evicted: u64,
    /// Cumulative UTF-8 bytes reclaimed by sweeps and LRU evictions.
    pub bytes_reclaimed: u64,
    /// Number of open-addressed hash table rehashes performed.
    pub rehashes: u64,
}

impl InternStats {
    /// Deduplication hit rate in basis points (`0..=10_000`, where `10_000 == 100.00%`).
    #[inline]
    pub const fn dedup_hit_rate_bps(&self) -> u32 {
        if self.total_intern_calls == 0 {
            0
        } else {
            ((self.dedup_hits * 10_000) / self.total_intern_calls) as u32
        }
    }
}

#[derive(Clone, Debug)]
struct InternEntry {
    text: String,
    hash: u64,
    pinned: bool,
    marked: bool,
    last_access_tick: u64,
}

/// FNV-1a open-addressed string interner with GC sweep and LRU eviction.
pub struct StringInterner {
    buckets: Vec<u32>,
    tombstones: usize,
    entries: Vec<Option<InternEntry>>,
    free_ids: Vec<u32>,
    tick: u64,
    stats: InternStats,
}

impl Default for StringInterner {
    fn default() -> Self {
        Self::new()
    }
}

impl StringInterner {
    /// Creates a new interner with default initial table capacity.
    pub fn new() -> Self {
        Self::with_capacity(MIN_TABLE_CAP)
    }

    /// Creates a new interner pre-sized for at least `expected_strings` entries.
    pub fn with_capacity(expected_strings: usize) -> Self {
        let cap = (expected_strings.saturating_mul(2))
            .max(MIN_TABLE_CAP)
            .next_power_of_two();
        Self {
            buckets: vec![BUCKET_EMPTY; cap],
            tombstones: 0,
            entries: Vec::with_capacity(expected_strings),
            free_ids: Vec::new(),
            tick: 0,
            stats: InternStats::default(),
        }
    }

    /// Returns a snapshot of interner memory and deduplication telemetry.
    #[inline]
    pub const fn stats(&self) -> InternStats {
        self.stats
    }

    /// Total number of currently live interned strings (pinned + dynamic).
    #[inline]
    pub const fn len(&self) -> usize {
        self.stats.live_strings
    }

    /// Returns `true` if no strings are currently interned.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.stats.live_strings == 0
    }

    /// Number of currently live pinned strings.
    #[inline]
    pub const fn pinned_len(&self) -> usize {
        self.stats.pinned_strings
    }

    /// Number of currently live dynamic (non-pinned) strings.
    #[inline]
    pub const fn dynamic_len(&self) -> usize {
        self.stats.live_strings.saturating_sub(self.stats.pinned_strings)
    }

    /// Interns a dynamic string `s`, returning its O(1) [`InternedStr`] handle.
    ///
    /// If `s` is already present, returns the existing handle, refreshes its LRU
    /// timestamp, and credits `s.len()` to `stats.bytes_saved`.
    pub fn intern(&mut self, s: &str) -> InternedStr {
        self.intern_internal(s, false)
    }

    /// Interns `s` and pins it so it is never reclaimed by `sweep_unmarked` or `evict_lru`.
    ///
    /// If `s` was previously interned as dynamic, it is upgraded to pinned.
    pub fn intern_pinned(&mut self, s: &str) -> InternedStr {
        self.intern_internal(s, true)
    }

    fn intern_internal(&mut self, s: &str, pin: bool) -> InternedStr {
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        self.stats.total_intern_calls += 1;

        let hash = fnv1a_64(s.as_bytes());
        let mask = self.buckets.len() - 1;
        let mut idx = (hash as usize) & mask;
        let mut first_tombstone: Option<usize> = None;

        loop {
            let bucket = self.buckets[idx];
            if bucket == BUCKET_EMPTY {
                break;
            }
            if bucket == BUCKET_TOMBSTONE {
                if first_tombstone.is_none() {
                    first_tombstone = Some(idx);
                }
            } else if let Some(entry) = self.entries[bucket as usize].as_mut() {
                if entry.hash == hash && entry.text == s {
                    entry.last_access_tick = now;
                    if pin && !entry.pinned {
                        entry.pinned = true;
                        self.stats.pinned_strings += 1;
                    }
                    self.stats.dedup_hits += 1;
                    self.stats.bytes_saved += s.len() as u64;
                    return InternedStr(bucket);
                }
            }
            idx = (idx + 1) & mask;
        }

        // Not found: check load factor before inserting (keep <= 70%).
        let occupied_plus_tomb = self.stats.live_strings + self.tombstones + 1;
        if occupied_plus_tomb * 10 >= self.buckets.len() * 7 {
            let new_cap = if (self.stats.live_strings + 1) * 10 >= self.buckets.len() * 5 {
                self.buckets.len() * 2
            } else {
                // Mostly tombstones: rehash in place at the same capacity.
                self.buckets.len()
            };
            self.rehash(new_cap);
            // Re-probe for insertion slot after rehash.
            return self.insert_fresh_after_rehash(s, hash, pin, now);
        }

        let insert_bucket = first_tombstone.unwrap_or(idx);
        if first_tombstone.is_some() {
            self.tombstones = self.tombstones.saturating_sub(1);
        }

        let id = self.allocate_entry(s, hash, pin, now);
        self.buckets[insert_bucket] = id;
        InternedStr(id)
    }

    fn insert_fresh_after_rehash(
        &mut self,
        s: &str,
        hash: u64,
        pin: bool,
        now: u64,
    ) -> InternedStr {
        let mask = self.buckets.len() - 1;
        let mut idx = (hash as usize) & mask;
        while self.buckets[idx] != BUCKET_EMPTY {
            idx = (idx + 1) & mask;
        }
        let id = self.allocate_entry(s, hash, pin, now);
        self.buckets[idx] = id;
        InternedStr(id)
    }

    fn allocate_entry(&mut self, s: &str, hash: u64, pin: bool, now: u64) -> u32 {
        let entry = InternEntry {
            text: String::from(s),
            hash,
            pinned: pin,
            marked: false,
            last_access_tick: now,
        };
        let id = if let Some(reused) = self.free_ids.pop() {
            self.entries[reused as usize] = Some(entry);
            reused
        } else {
            let id = self.entries.len() as u32;
            self.entries.push(Some(entry));
            id
        };

        self.stats.unique_strings_created += 1;
        self.stats.live_strings += 1;
        self.stats.live_bytes += s.len();
        if pin {
            self.stats.pinned_strings += 1;
        }
        id
    }

    fn rehash(&mut self, new_cap: usize) {
        let cap = new_cap.max(MIN_TABLE_CAP).next_power_of_two();
        let mut new_buckets = vec![BUCKET_EMPTY; cap];
        let mask = cap - 1;

        for (id, slot) in self.entries.iter().enumerate() {
            if let Some(entry) = slot {
                let mut idx = (entry.hash as usize) & mask;
                while new_buckets[idx] != BUCKET_EMPTY {
                    idx = (idx + 1) & mask;
                }
                new_buckets[idx] = id as u32;
            }
        }

        self.buckets = new_buckets;
        self.tombstones = 0;
        self.stats.rehashes += 1;
    }

    /// Looks up `s` without inserting it or mutating stats.
    pub fn lookup(&self, s: &str) -> Option<InternedStr> {
        let hash = fnv1a_64(s.as_bytes());
        let mask = self.buckets.len() - 1;
        let mut idx = (hash as usize) & mask;

        loop {
            let bucket = self.buckets[idx];
            if bucket == BUCKET_EMPTY {
                return None;
            }
            if bucket != BUCKET_TOMBSTONE {
                if let Some(entry) = self.entries[bucket as usize].as_ref() {
                    if entry.hash == hash && entry.text == s {
                        return Some(InternedStr(bucket));
                    }
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    /// Resolves an [`InternedStr`] handle back to its UTF-8 slice in O(1).
    #[inline]
    pub fn resolve(&self, id: InternedStr) -> Option<&str> {
        self.entries
            .get(id.index())
            .and_then(|slot| slot.as_ref())
            .map(|entry| entry.text.as_str())
    }

    /// Returns `true` if `id` is live and pinned.
    #[inline]
    pub fn is_pinned(&self, id: InternedStr) -> bool {
        self.entries
            .get(id.index())
            .and_then(|slot| slot.as_ref())
            .map_or(false, |entry| entry.pinned)
    }

    /// Clears GC mark bits on all live entries in preparation for a mark-sweep cycle.
    pub fn clear_marks(&mut self) {
        for slot in &mut self.entries {
            if let Some(entry) = slot.as_mut() {
                entry.marked = false;
            }
        }
    }

    /// Marks `id` as reachable for the current GC cycle and refreshes its LRU tick.
    pub fn mark(&mut self, id: InternedStr) -> bool {
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        if let Some(Some(entry)) = self.entries.get_mut(id.index()) {
            entry.marked = true;
            entry.last_access_tick = now;
            true
        } else {
            false
        }
    }

    /// Sweeps all unmarked dynamic (non-pinned) strings, returning the count reclaimed.
    ///
    /// Pinned strings always survive. After sweeping, remaining mark bits are cleared.
    pub fn sweep_unmarked(&mut self) -> usize {
        let mut swept = 0usize;
        let mask = self.buckets.len() - 1;

        for id in 0..self.entries.len() {
            let should_remove = match self.entries[id].as_mut() {
                Some(entry) if !entry.pinned && !entry.marked => true,
                Some(entry) => {
                    entry.marked = false;
                    false
                }
                None => false,
            };

            if should_remove {
                if let Some(entry) = self.entries[id].take() {
                    self.remove_bucket_entry(id as u32, entry.hash, mask);
                    self.free_ids.push(id as u32);
                    let len = entry.text.len();
                    self.stats.live_strings = self.stats.live_strings.saturating_sub(1);
                    self.stats.live_bytes = self.stats.live_bytes.saturating_sub(len);
                    self.stats.strings_swept += 1;
                    self.stats.bytes_reclaimed += len as u64;
                    swept += 1;
                }
            }
        }

        // Compact tombstones if they exceed 25% of table capacity.
        if self.tombstones * 4 > self.buckets.len() {
            let cap = self.buckets.len();
            self.rehash(cap);
        }

        swept
    }

    /// Evicts least-recently-used dynamic strings until `dynamic_len() <= max_dynamic`.
    ///
    /// Pinned strings are never evicted. Returns the number of strings evicted.
    pub fn evict_lru(&mut self, max_dynamic: usize) -> usize {
        let current_dynamic = self.dynamic_len();
        if current_dynamic <= max_dynamic {
            return 0;
        }
        let to_evict = current_dynamic - max_dynamic;

        let mut candidates: Vec<(u64, u32)> = Vec::with_capacity(current_dynamic);
        for (id, slot) in self.entries.iter().enumerate() {
            if let Some(entry) = slot {
                if !entry.pinned {
                    candidates.push((entry.last_access_tick, id as u32));
                }
            }
        }

        // Sort ascending by `last_access_tick` so oldest entries come first.
        candidates.sort_unstable_by_key(|&(tick, id)| (tick, id));

        let mask = self.buckets.len() - 1;
        let mut evicted = 0usize;
        for &(_, id) in candidates.iter().take(to_evict) {
            if let Some(entry) = self.entries[id as usize].take() {
                self.remove_bucket_entry(id, entry.hash, mask);
                self.free_ids.push(id);
                let len = entry.text.len();
                self.stats.live_strings = self.stats.live_strings.saturating_sub(1);
                self.stats.live_bytes = self.stats.live_bytes.saturating_sub(len);
                self.stats.strings_evicted += 1;
                self.stats.bytes_reclaimed += len as u64;
                evicted += 1;
            }
        }

        if self.tombstones * 4 > self.buckets.len() {
            let cap = self.buckets.len();
            self.rehash(cap);
        }

        evicted
    }

    fn remove_bucket_entry(&mut self, target_id: u32, hash: u64, mask: usize) {
        let mut idx = (hash as usize) & mask;
        loop {
            let bucket = self.buckets[idx];
            if bucket == BUCKET_EMPTY {
                return;
            }
            if bucket == target_id {
                self.buckets[idx] = BUCKET_TOMBSTONE;
                self.tombstones += 1;
                return;
            }
            idx = (idx + 1) & mask;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn dedup_and_o1_handle_equality_with_bytes_saved_telemetry() {
        let mut interner = StringInterner::new();

        let a = interner.intern("prototype");
        let b = interner.intern("constructor");
        let a2 = interner.intern("prototype");
        let a3 = interner.intern("prototype");

        // O(1) integer handle equality.
        assert_eq!(a, a2);
        assert_eq!(a, a3);
        assert_ne!(a, b);
        assert_eq!(interner.resolve(a), Some("prototype"));
        assert_eq!(interner.resolve(b), Some("constructor"));
        assert_eq!(interner.lookup("prototype"), Some(a));
        assert_eq!(interner.lookup("missing"), None);

        let stats = interner.stats();
        assert_eq!(stats.total_intern_calls, 4);
        assert_eq!(stats.dedup_hits, 2);
        assert_eq!(stats.unique_strings_created, 2);
        assert_eq!(stats.live_strings, 2);
        assert_eq!(stats.live_bytes, "prototype".len() + "constructor".len());
        assert_eq!(stats.bytes_saved, (2 * "prototype".len()) as u64);
        assert_eq!(stats.dedup_hit_rate_bps(), 5_000);
    }

    #[test]
    fn open_addressed_table_rehashes_cleanly_under_high_cardinality() {
        let mut interner = StringInterner::with_capacity(8);
        let mut handles = Vec::new();

        for i in 0..256 {
            let key = format!("prop_key_{i}");
            let h = interner.intern(&key);
            handles.push((h, key));
        }

        assert!(interner.stats().rehashes >= 3);
        assert_eq!(interner.len(), 256);

        // Re-intern all 256 keys: 100% dedup hits and identical handles.
        for (expected, key) in &handles {
            let got = interner.intern(key);
            assert_eq!(got, *expected);
            assert_eq!(interner.resolve(got), Some(key.as_str()));
        }
        assert_eq!(interner.stats().dedup_hits, 256);
    }

    #[test]
    fn gc_sweep_reclaims_unmarked_dynamic_strings_and_preserves_pinned() {
        let mut interner = StringInterner::new();

        let pinned = interner.intern_pinned("length");
        let kept = interner.intern("dynamic_live");
        let dead1 = interner.intern("temp_key_1");
        let dead2 = interner.intern("temp_key_2");

        assert!(interner.is_pinned(pinned));
        assert!(!interner.is_pinned(kept));

        interner.clear_marks();
        assert!(interner.mark(kept));
        let swept = interner.sweep_unmarked();

        assert_eq!(swept, 2);
        assert_eq!(interner.resolve(pinned), Some("length"));
        assert_eq!(interner.resolve(kept), Some("dynamic_live"));
        assert_eq!(interner.resolve(dead1), None);
        assert_eq!(interner.resolve(dead2), None);
        assert_eq!(interner.lookup("temp_key_1"), None);
        assert_eq!(interner.len(), 2);
        assert_eq!(interner.pinned_len(), 1);
        assert_eq!(interner.dynamic_len(), 1);

        let stats = interner.stats();
        assert_eq!(stats.strings_swept, 2);
        assert_eq!(
            stats.bytes_reclaimed,
            ("temp_key_1".len() + "temp_key_2".len()) as u64
        );

        // Slot reuse: inserting a new string reuses a freed entry slot.
        let reused = interner.intern("reused_slot_str");
        assert!(reused == dead1 || reused == dead2);
        assert_eq!(interner.resolve(reused), Some("reused_slot_str"));
    }

    #[test]
    fn lru_eviction_drops_oldest_dynamic_strings_first() {
        let mut interner = StringInterner::new();

        let pinned = interner.intern_pinned("toString");
        let s1 = interner.intern("alpha");
        let s2 = interner.intern("beta");
        let s3 = interner.intern("gamma");
        let s4 = interner.intern("delta");

        // Touch `alpha` so `beta` and `gamma` become the two oldest dynamic strings.
        assert_eq!(interner.intern("alpha"), s1);

        let evicted = interner.evict_lru(2);
        assert_eq!(evicted, 2);
        assert_eq!(interner.dynamic_len(), 2);
        assert_eq!(interner.pinned_len(), 1);

        assert_eq!(interner.resolve(pinned), Some("toString"));
        assert_eq!(interner.resolve(s1), Some("alpha"));
        assert_eq!(interner.resolve(s4), Some("delta"));
        assert_eq!(interner.resolve(s2), None);
        assert_eq!(interner.resolve(s3), None);
        assert_eq!(interner.stats().strings_evicted, 2);
    }
}
