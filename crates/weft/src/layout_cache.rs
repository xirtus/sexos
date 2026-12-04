// SPDX-License-Identifier: GPL-3.0-only
//! Memoized layout cache with O(1) LRU eviction and dirty-ancestor subtree pruning.
//!
//! At high refresh rates (120–360 Hz), most UI subtrees are unchanged from frame to
//! frame. [`LayoutCache`] caches computed [`CachedLayout`] results keyed by
//! `(node_id, parent_constraints_hash, content_version)` in an open-addressed table
//! backed by an intrusive doubly-linked LRU arena (zero `unsafe`, `#![no_std]` + `alloc`).
//!
//! When a widget mutates, calling [`LayoutCache::invalidate_node`] marks that node and
//! every ancestor up to the root as dirty (bumping their invalidation epochs) while
//! leaving untouched sibling subtrees clean so they return their cached [`Rect`] and
//! measured size in O(1).

use alloc::vec;
use alloc::vec::Vec;

use crate::geom::Rect;

/// Opaque widget / layout node identifier (compatible with `weft::Id::index() as u64`).
pub type NodeId = u64;

/// Sentinel index for empty hash buckets and intrusive LRU list ends.
const NONE: u32 = u32::MAX;

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Parent layout constraints that determine how a child node is measured and positioned.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Constraints {
    pub max_width: Option<f32>,
    pub max_height: Option<f32>,
    pub min_width: f32,
    pub min_height: f32,
    pub scale: f32,
}

impl Constraints {
    /// Creates tight/bounded constraints for a viewport or container of `(max_width, max_height)`.
    pub const fn bounded(max_width: f32, max_height: f32, scale: f32) -> Self {
        Self {
            max_width: Some(max_width),
            max_height: Some(max_height),
            min_width: 0.0,
            min_height: 0.0,
            scale,
        }
    }

    /// Computes a deterministic 64-bit FNV-1a fingerprint of these constraints.
    ///
    /// Canonicalizes `-0.0` to `+0.0` and NaN to a fixed bit pattern so equivalent
    /// floating-point constraints always hash identically.
    pub fn hash(&self) -> u64 {
        let mut h = FNV_OFFSET_BASIS;
        h = hash_opt_f32(h, self.max_width);
        h = hash_opt_f32(h, self.max_height);
        h = hash_u32(h, canonical_f32_bits(self.min_width));
        h = hash_u32(h, canonical_f32_bits(self.min_height));
        h = hash_u32(h, canonical_f32_bits(self.scale));
        h
    }
}

/// Composite lookup key for a memoized layout result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutKey {
    pub node_id: NodeId,
    pub parent_constraints_hash: u64,
    pub content_version: u64,
}

impl LayoutKey {
    pub const fn new(node_id: NodeId, parent_constraints_hash: u64, content_version: u64) -> Self {
        Self {
            node_id,
            parent_constraints_hash,
            content_version,
        }
    }
}

/// Cached layout geometry for a node: final bounding [`Rect`] and measured content size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CachedLayout {
    pub rect: Rect,
    pub measured_w: f32,
    pub measured_h: f32,
}

impl CachedLayout {
    pub const fn new(rect: Rect, measured_w: f32, measured_h: f32) -> Self {
        Self {
            rect,
            measured_w,
            measured_h,
        }
    }

    pub const fn from_rect(rect: Rect) -> Self {
        Self {
            rect,
            measured_w: rect.w,
            measured_h: rect.h,
        }
    }
}

/// Runtime telemetry for [`LayoutCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub invalidations: u64,
}

impl CacheStats {
    /// Total number of `get` lookups (`hits + misses`).
    pub const fn total_lookups(&self) -> u64 {
        self.hits + self.misses
    }

    /// Fraction of lookups satisfied from the cache in `[0.0, 1.0]`.
    pub fn hit_rate(&self) -> f64 {
        let total = self.total_lookups();
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CacheSlot {
    key: LayoutKey,
    value: CachedLayout,
    epoch: u64,
    prev: u32,
    next: u32,
    occupied: bool,
}

#[derive(Clone, Copy, Debug)]
struct NodeMeta {
    node_id: NodeId,
    parent: Option<NodeId>,
    dirty: bool,
    epoch: u64,
    occupied: bool,
}

impl NodeMeta {
    const EMPTY: Self = Self {
        node_id: 0,
        parent: None,
        dirty: false,
        epoch: 0,
        occupied: false,
    };
}

/// Open-addressed O(1) table mapping `NodeId -> NodeMeta`.
#[derive(Clone, Debug)]
struct NodeTable {
    entries: Vec<NodeMeta>,
    len: usize,
}

impl NodeTable {
    fn new(initial_buckets: usize) -> Self {
        let cap = initial_buckets.next_power_of_two().max(16);
        Self {
            entries: vec![NodeMeta::EMPTY; cap],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.entries.fill(NodeMeta::EMPTY);
        self.len = 0;
    }

    fn get(&self, node_id: NodeId) -> Option<&NodeMeta> {
        let mask = self.entries.len() - 1;
        let mut idx = (mix_u64(node_id) as usize) & mask;
        loop {
            let entry = &self.entries[idx];
            if !entry.occupied {
                return None;
            }
            if entry.node_id == node_id {
                return Some(entry);
            }
            idx = (idx + 1) & mask;
        }
    }

    fn get_or_insert_mut(&mut self, node_id: NodeId) -> &mut NodeMeta {
        // Keep load factor <= 0.5 for fast O(1) linear probing.
        if (self.len + 1) * 2 > self.entries.len() {
            self.grow();
        }
        let mask = self.entries.len() - 1;
        let mut idx = (mix_u64(node_id) as usize) & mask;
        loop {
            if !self.entries[idx].occupied {
                self.entries[idx] = NodeMeta {
                    node_id,
                    parent: None,
                    dirty: false,
                    epoch: 0,
                    occupied: true,
                };
                self.len += 1;
                return &mut self.entries[idx];
            }
            if self.entries[idx].node_id == node_id {
                return &mut self.entries[idx];
            }
            idx = (idx + 1) & mask;
        }
    }

    fn remove(&mut self, node_id: NodeId) {
        let mask = self.entries.len() - 1;
        let mut pos = (mix_u64(node_id) as usize) & mask;
        loop {
            if !self.entries[pos].occupied {
                return;
            }
            if self.entries[pos].node_id == node_id {
                break;
            }
            pos = (pos + 1) & mask;
        }

        self.len -= 1;
        let mut hole = pos;
        let mut cur = (hole + 1) & mask;
        while self.entries[cur].occupied {
            let home = (mix_u64(self.entries[cur].node_id) as usize) & mask;
            let dist_hole = hole.wrapping_sub(home) & mask;
            let dist_cur = cur.wrapping_sub(home) & mask;
            if dist_hole < dist_cur {
                self.entries[hole] = self.entries[cur];
                hole = cur;
            }
            cur = (cur + 1) & mask;
        }
        self.entries[hole] = NodeMeta::EMPTY;
    }

    fn grow(&mut self) {
        let new_cap = (self.entries.len() * 2).max(16);
        let mut next = vec![NodeMeta::EMPTY; new_cap];
        let mask = new_cap - 1;
        for entry in &self.entries {
            if !entry.occupied {
                continue;
            }
            let mut idx = (mix_u64(entry.node_id) as usize) & mask;
            while next[idx].occupied {
                idx = (idx + 1) & mask;
            }
            next[idx] = *entry;
        }
        self.entries = next;
    }
}

/// Bounded O(1) LRU layout cache with dirty-ancestor subtree invalidation.
#[derive(Clone, Debug)]
pub struct LayoutCache {
    capacity: usize,
    buckets: Vec<u32>,
    slots: Vec<CacheSlot>,
    free_list: Vec<u32>,
    len: usize,
    lru_head: u32,
    lru_tail: u32,
    nodes: NodeTable,
    stats: CacheStats,
}

impl LayoutCache {
    /// Creates a new [`LayoutCache`] holding at most `capacity` entries (clamped to `>= 1`).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        let bucket_count = capacity
            .saturating_mul(2)
            .next_power_of_two()
            .max(16);
        Self {
            capacity,
            buckets: vec![NONE; bucket_count],
            slots: Vec::with_capacity(capacity.min(1024)),
            free_list: Vec::new(),
            len: 0,
            lru_head: NONE,
            lru_tail: NONE,
            nodes: NodeTable::new(bucket_count),
            stats: CacheStats::default(),
        }
    }

    /// Maximum number of cached layout entries before LRU eviction triggers.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of layout entries currently stored in the cache.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no layout entries are currently cached.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns current hit/miss/eviction/invalidation counters.
    pub const fn stats(&self) -> CacheStats {
        self.stats
    }

    /// Resets hit/miss/eviction/invalidation counters without clearing cached entries.
    pub fn reset_stats(&mut self) {
        self.stats = CacheStats::default();
    }

    /// Registers or updates the parent of `node_id` for dirty-ancestor propagation.
    pub fn set_parent(&mut self, node_id: NodeId, parent_id: Option<NodeId>) {
        let meta = self.nodes.get_or_insert_mut(node_id);
        meta.parent = parent_id;
    }

    /// Returns the registered parent of `node_id`, if any.
    pub fn parent(&self, node_id: NodeId) -> Option<NodeId> {
        self.nodes.get(node_id).and_then(|m| m.parent)
    }

    /// Returns `true` if `node_id` is currently marked dirty.
    pub fn is_dirty(&self, node_id: NodeId) -> bool {
        self.nodes.get(node_id).map_or(false, |m| m.dirty)
    }

    /// Marks `node_id` and every ancestor up to the root dirty, bumping their
    /// invalidation epochs so stale cached layouts cannot be returned.
    ///
    /// Stops early if an ancestor is already dirty (making repeated invalidations
    /// in the same frame amortized O(1)) and guards against parent cycles.
    /// Returns the number of newly dirtied nodes.
    pub fn invalidate_node(&mut self, node_id: NodeId) -> usize {
        let mut current = Some(node_id);
        let mut dirtied = 0usize;
        // Cycle guard bounded by total tracked nodes + 1.
        let max_steps = self.nodes.len.saturating_add(1);

        for _ in 0..max_steps {
            let Some(id) = current else { break };
            let meta = self.nodes.get_or_insert_mut(id);
            if meta.dirty {
                break;
            }
            meta.dirty = true;
            meta.epoch = meta.epoch.wrapping_add(1);
            dirtied += 1;
            self.stats.invalidations += 1;
            current = meta.parent;
        }

        dirtied
    }

    /// Removes parent/dirty tracking for a deleted widget node.
    pub fn remove_node(&mut self, node_id: NodeId) {
        self.nodes.remove(node_id);
    }

    /// Looks up a cached layout in O(1), promoting it to MRU on hit.
    ///
    /// Returns `None` if the key is absent, if `key.node_id` is currently dirty,
    /// or if the cached entry predates the node's latest invalidation epoch.
    pub fn get(&mut self, key: LayoutKey) -> Option<CachedLayout> {
        let (node_dirty, node_epoch) = self
            .nodes
            .get(key.node_id)
            .map_or((false, 0), |m| (m.dirty, m.epoch));
        if node_dirty {
            self.stats.misses += 1;
            return None;
        }

        let Some(bucket_pos) = self.find_bucket(key) else {
            self.stats.misses += 1;
            return None;
        };

        let slot_idx = self.buckets[bucket_pos];
        let slot = self.slots[slot_idx as usize];
        if slot.epoch != node_epoch {
            // Entry predates an invalidation of this node; evict stale entry.
            self.remove_bucket_and_slot(bucket_pos, slot_idx);
            self.stats.misses += 1;
            return None;
        }

        self.touch_lru(slot_idx);
        self.stats.hits += 1;
        Some(slot.value)
    }

    /// Read-only O(1) lookup that does not update LRU order or statistics.
    pub fn peek(&self, key: LayoutKey) -> Option<CachedLayout> {
        let (node_dirty, node_epoch) = self
            .nodes
            .get(key.node_id)
            .map_or((false, 0), |m| (m.dirty, m.epoch));
        if node_dirty {
            return None;
        }
        let bucket_pos = self.find_bucket(key)?;
        let slot = self.slots[self.buckets[bucket_pos] as usize];
        if slot.epoch != node_epoch {
            return None;
        }
        Some(slot.value)
    }

    /// Inserts or updates a layout result in O(1), clearing `key.node_id`'s dirty
    /// flag and evicting the least-recently-used entry if the cache is at capacity.
    pub fn insert(&mut self, key: LayoutKey, value: CachedLayout) {
        let node_epoch = {
            let meta = self.nodes.get_or_insert_mut(key.node_id);
            meta.dirty = false;
            meta.epoch
        };

        if let Some(bucket_pos) = self.find_bucket(key) {
            let slot_idx = self.buckets[bucket_pos];
            let slot = &mut self.slots[slot_idx as usize];
            slot.value = value;
            slot.epoch = node_epoch;
            self.touch_lru(slot_idx);
            return;
        }

        let slot_idx = if self.len >= self.capacity {
            // Evict LRU tail and reuse its slot in O(1).
            let evicted = self.lru_tail;
            debug_assert_ne!(evicted, NONE);
            let evicted_key = self.slots[evicted as usize].key;
            if let Some(ev_bucket) = self.find_bucket(evicted_key) {
                self.remove_bucket_only(ev_bucket);
            }
            self.detach_lru(evicted);
            self.len -= 1;
            self.stats.evictions += 1;
            evicted
        } else if let Some(reused) = self.free_list.pop() {
            reused
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(CacheSlot {
                key,
                value,
                epoch: node_epoch,
                prev: NONE,
                next: NONE,
                occupied: false,
            });
            idx
        };

        self.slots[slot_idx as usize] = CacheSlot {
            key,
            value,
            epoch: node_epoch,
            prev: NONE,
            next: NONE,
            occupied: true,
        };
        self.insert_bucket(key, slot_idx);
        self.push_front_lru(slot_idx);
        self.len += 1;
    }

    /// Returns the cached layout for `key` in O(1), or computes, inserts, and
    /// returns it on a cache miss.
    pub fn get_or_compute<F: FnOnce() -> CachedLayout>(
        &mut self,
        key: LayoutKey,
        compute: F,
    ) -> CachedLayout {
        if let Some(cached) = self.get(key) {
            return cached;
        }
        let computed = compute();
        self.insert(key, computed);
        computed
    }

    /// Clears all cached layout entries while preserving registered parent links.
    pub fn clear(&mut self) {
        self.buckets.fill(NONE);
        self.slots.clear();
        self.free_list.clear();
        self.len = 0;
        self.lru_head = NONE;
        self.lru_tail = NONE;
    }

    /// Clears all cached layout entries, parent links, and statistics.
    pub fn clear_all(&mut self) {
        self.clear();
        self.nodes.clear();
        self.stats = CacheStats::default();
    }

    fn find_bucket(&self, key: LayoutKey) -> Option<usize> {
        let mask = self.buckets.len() - 1;
        let mut pos = (hash_key(key) as usize) & mask;
        loop {
            let slot_idx = self.buckets[pos];
            if slot_idx == NONE {
                return None;
            }
            if self.slots[slot_idx as usize].key == key {
                return Some(pos);
            }
            pos = (pos + 1) & mask;
        }
    }

    fn insert_bucket(&mut self, key: LayoutKey, slot_idx: u32) {
        let mask = self.buckets.len() - 1;
        let mut pos = (hash_key(key) as usize) & mask;
        while self.buckets[pos] != NONE {
            pos = (pos + 1) & mask;
        }
        self.buckets[pos] = slot_idx;
    }

    /// Backward-shift deletion in linear probing (zero tombstones).
    fn remove_bucket_only(&mut self, pos: usize) {
        let mask = self.buckets.len() - 1;
        let mut hole = pos;
        let mut cur = (hole + 1) & mask;
        while self.buckets[cur] != NONE {
            let slot_idx = self.buckets[cur];
            let home = (hash_key(self.slots[slot_idx as usize].key) as usize) & mask;
            let dist_hole = hole.wrapping_sub(home) & mask;
            let dist_cur = cur.wrapping_sub(home) & mask;
            if dist_hole < dist_cur {
                self.buckets[hole] = slot_idx;
                hole = cur;
            }
            cur = (cur + 1) & mask;
        }
        self.buckets[hole] = NONE;
    }

    fn remove_bucket_and_slot(&mut self, bucket_pos: usize, slot_idx: u32) {
        self.remove_bucket_only(bucket_pos);
        self.detach_lru(slot_idx);
        self.slots[slot_idx as usize].occupied = false;
        self.free_list.push(slot_idx);
        self.len -= 1;
    }

    fn detach_lru(&mut self, idx: u32) {
        let prev = self.slots[idx as usize].prev;
        let next = self.slots[idx as usize].next;
        if prev != NONE {
            self.slots[prev as usize].next = next;
        } else {
            self.lru_head = next;
        }
        if next != NONE {
            self.slots[next as usize].prev = prev;
        } else {
            self.lru_tail = prev;
        }
        self.slots[idx as usize].prev = NONE;
        self.slots[idx as usize].next = NONE;
    }

    fn push_front_lru(&mut self, idx: u32) {
        let old_head = self.lru_head;
        self.slots[idx as usize].prev = NONE;
        self.slots[idx as usize].next = old_head;
        if old_head != NONE {
            self.slots[old_head as usize].prev = idx;
        } else {
            self.lru_tail = idx;
        }
        self.lru_head = idx;
    }

    fn touch_lru(&mut self, idx: u32) {
        if self.lru_head == idx {
            return;
        }
        self.detach_lru(idx);
        self.push_front_lru(idx);
    }
}

#[inline]
fn canonical_f32_bits(v: f32) -> u32 {
    if v.is_nan() {
        0x7fc0_0000
    } else if v == 0.0 {
        0
    } else {
        v.to_bits()
    }
}

#[inline]
fn hash_u32(mut h: u64, v: u32) -> u64 {
    for b in v.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn hash_opt_f32(mut h: u64, v: Option<f32>) -> u64 {
    match v {
        None => {
            h ^= 0;
            h.wrapping_mul(FNV_PRIME)
        }
        Some(val) => {
            h ^= 1;
            h = h.wrapping_mul(FNV_PRIME);
            hash_u32(h, canonical_f32_bits(val))
        }
    }
}

#[inline]
fn mix_u64(mut x: u64) -> u64 {
    // SplitMix64 finalizer for well-distributed bucket indices.
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn hash_key(key: LayoutKey) -> u64 {
    let a = mix_u64(key.node_id);
    let b = mix_u64(key.parent_constraints_hash ^ 0x9e37_79b9_7f4a_7c15);
    let c = mix_u64(key.content_version ^ 0xc2b2_ae3d_27d4_eb4f);
    mix_u64(a ^ b.rotate_left(21) ^ c.rotate_right(17))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constraints_hash_canonicalizes_negative_zero_and_distinguishes_bounds() {
        let a = Constraints {
            max_width: Some(-0.0),
            max_height: Some(600.0),
            min_width: 0.0,
            min_height: -0.0,
            scale: 2.0,
        };
        let b = Constraints {
            max_width: Some(0.0),
            max_height: Some(600.0),
            min_width: 0.0,
            min_height: 0.0,
            scale: 2.0,
        };
        assert_eq!(a.hash(), b.hash());

        let c = Constraints::bounded(1280.0, 720.0, 2.0);
        let d = Constraints::bounded(1280.0, 721.0, 2.0);
        assert_ne!(c.hash(), d.hash());
    }

    #[test]
    fn lru_eviction_keeps_recently_used_entries() {
        let mut cache = LayoutCache::new(3);
        let c_hash = Constraints::bounded(800.0, 600.0, 1.0).hash();

        let k1 = LayoutKey::new(1, c_hash, 1);
        let k2 = LayoutKey::new(2, c_hash, 1);
        let k3 = LayoutKey::new(3, c_hash, 1);
        let k4 = LayoutKey::new(4, c_hash, 1);

        cache.insert(k1, CachedLayout::from_rect(Rect::new(0.0, 0.0, 10.0, 10.0)));
        cache.insert(k2, CachedLayout::from_rect(Rect::new(0.0, 0.0, 20.0, 20.0)));
        cache.insert(k3, CachedLayout::from_rect(Rect::new(0.0, 0.0, 30.0, 30.0)));
        assert_eq!(cache.len(), 3);

        // Touch k1 so k2 becomes the least-recently-used entry.
        assert_eq!(cache.get(k1).unwrap().rect.w, 10.0);

        // Inserting k4 must evict k2, preserving k1, k3, k4.
        cache.insert(k4, CachedLayout::from_rect(Rect::new(0.0, 0.0, 40.0, 40.0)));
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.stats().evictions, 1);
        assert!(cache.peek(k2).is_none());
        assert!(cache.peek(k1).is_some());
        assert!(cache.peek(k3).is_some());
        assert!(cache.peek(k4).is_some());
    }

    #[test]
    fn dirty_ancestor_propagation_prunes_untouched_siblings() {
        // Tree:
        //   0 (root)
        //   ├── 1 (sidebar) -> 10, 11
        //   └── 2 (content) -> 20, 21
        let mut cache = LayoutCache::new(64);
        cache.set_parent(1, Some(0));
        cache.set_parent(2, Some(0));
        cache.set_parent(10, Some(1));
        cache.set_parent(11, Some(1));
        cache.set_parent(20, Some(2));
        cache.set_parent(21, Some(2));

        let c_hash = Constraints::bounded(1920.0, 1080.0, 2.0).hash();
        for id in [0, 1, 2, 10, 11, 20, 21] {
            let key = LayoutKey::new(id, c_hash, 1);
            cache.insert(key, CachedLayout::from_rect(Rect::new(0.0, 0.0, id as f32, 24.0)));
        }

        // Mutate leaf 21 -> invalidates 21, 2, and 0 only.
        let dirtied = cache.invalidate_node(21);
        assert_eq!(dirtied, 3);
        assert!(cache.is_dirty(21));
        assert!(cache.is_dirty(2));
        assert!(cache.is_dirty(0));
        // Untouched sibling subtrees remain clean and cached!
        assert!(!cache.is_dirty(1));
        assert!(!cache.is_dirty(10));
        assert!(!cache.is_dirty(11));
        assert!(!cache.is_dirty(20));

        assert!(cache.get(LayoutKey::new(21, c_hash, 1)).is_none());
        assert!(cache.get(LayoutKey::new(2, c_hash, 1)).is_none());
        assert!(cache.get(LayoutKey::new(0, c_hash, 1)).is_none());
        assert_eq!(cache.get(LayoutKey::new(1, c_hash, 1)).unwrap().rect.w, 1.0);
        assert_eq!(cache.get(LayoutKey::new(10, c_hash, 1)).unwrap().rect.w, 10.0);
        assert_eq!(cache.get(LayoutKey::new(20, c_hash, 1)).unwrap().rect.w, 20.0);

        // Stale pre-invalidation key cannot falsely hit even after node 21 is re-inserted
        // with a new content_version and later queried with the old version.
        cache.insert(
            LayoutKey::new(21, c_hash, 2),
            CachedLayout::from_rect(Rect::new(0.0, 0.0, 99.0, 24.0)),
        );
        assert!(!cache.is_dirty(21));
        assert!(cache.get(LayoutKey::new(21, c_hash, 1)).is_none());
        assert_eq!(cache.get(LayoutKey::new(21, c_hash, 2)).unwrap().rect.w, 99.0);
    }

    #[test]
    fn partial_mutation_hit_rate_exceeds_ninety_percent_on_large_tree() {
        // Simulate a 4-level UI tree: 1 root + 10 panels + 100 widgets = 111 nodes.
        let mut cache = LayoutCache::new(512);
        let root: NodeId = 0;
        let mut versions = [1u64; 111];
        for panel in 1..=10u64 {
            cache.set_parent(panel, Some(root));
            for slot in 0..10u64 {
                let widget = 10 + (panel - 1) * 10 + slot + 1;
                cache.set_parent(widget, Some(panel));
            }
        }

        let c_hash = Constraints::bounded(1440.0, 900.0, 2.0).hash();

        // Warm frame: populate all 111 nodes.
        for id in 0..111u64 {
            let key = LayoutKey::new(id, c_hash, versions[id as usize]);
            cache.get_or_compute(key, || {
                CachedLayout::from_rect(Rect::new(0.0, 0.0, 100.0, 32.0))
            });
        }
        cache.reset_stats();

        // Run 60 frames where 1 leaf widget mutates per frame (e.g. blinking caret / live counter).
        let mut recomputations = 0u64;
        for frame in 0..60u64 {
            let mutated_leaf = 11 + (frame % 100);
            versions[mutated_leaf as usize] += 1;
            cache.invalidate_node(mutated_leaf);

            // Simulate top-down layout pass across all 111 nodes.
            for id in 0..111u64 {
                let key = LayoutKey::new(id, c_hash, versions[id as usize]);
                cache.get_or_compute(key, || {
                    recomputations += 1;
                    CachedLayout::from_rect(Rect::new(0.0, 0.0, 100.0, 32.0))
                });
            }
        }

        let stats = cache.stats();
        // Each frame only invalidates 3 nodes (leaf, its panel, root) out of 111 => 108/111 hits (~97.3%).
        assert_eq!(recomputations, 60 * 3);
        assert_eq!(stats.misses, 60 * 3);
        assert_eq!(stats.hits, 60 * 108);
        assert!(
            stats.hit_rate() > 0.97,
            "expected >97% hit rate on partial mutations, got {:.4}",
            stats.hit_rate()
        );
    }

    #[test]
    fn cycle_guard_prevents_infinite_loop_in_invalidate_node() {
        let mut cache = LayoutCache::new(16);
        cache.set_parent(1, Some(2));
        cache.set_parent(2, Some(1));
        let dirtied = cache.invalidate_node(1);
        assert_eq!(dirtied, 2);
        assert!(cache.is_dirty(1));
        assert!(cache.is_dirty(2));
        // Second call stops immediately because node 1 is already dirty.
        assert_eq!(cache.invalidate_node(1), 0);
    }
}
