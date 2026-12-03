// SPDX-License-Identifier: GPL-3.0-only
//! Bounded, `no_std`, zero-heap O(1) directory listing cache for `sexfiles`.
//!
//! Architecture:
//! - Caches up to [`CAPACITY`] (32) serialized `w::LIST` directory entry pages
//!   keyed by `(normalized_path, cursor)`, with a strict total byte budget
//!   ([`DEFAULT_BYTE_BUDGET`] = 64 KiB) so memory stays bounded.
//! - Zero heap allocation (`const fn new()`), safe in static BSS on `sexfiles`'s
//!   fixed 128 KiB ELF heap.
//! - Global LRU eviction triggered when either the slot cap (`CAPACITY`) or the
//!   total payload byte budget (`byte_budget`) would be exceeded.
//! - Strict parent-directory and sibling-safe subtree-prefix invalidation helpers
//!   for `CREATE`, `MKDIR`, `WRITE`/`TRUNCATE`, `REMOVE`, `RENAME`, `MOVE_IF_ID`,
//!   and `ORGANIZE_MOVE`.

/// Maximum number of cached directory listing pages.
pub const CAPACITY: usize = 32;
/// Maximum normalized absolute path length cached in-line.
pub const MAX_PATH_LEN: usize = 256;
/// Maximum serialized listing payload size per page (matches `w::LIST` 4000 B cap).
pub const MAX_PAYLOAD_BYTES: usize = 4000;
/// Default total byte budget across all cached directory listings (64 KiB).
pub const DEFAULT_BYTE_BUDGET: usize = 64 * 1024;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Diagnostic counters for [`DirCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub insertions: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub used_entries: usize,
    pub used_bytes: usize,
    pub byte_budget: usize,
}

#[derive(Clone, Copy)]
struct DirSlot {
    valid: bool,
    path_len: u16,
    payload_len: u16,
    path_hash: u64,
    cursor: u64,
    lru_tick: u64,
    path: [u8; MAX_PATH_LEN],
    payload: [u8; MAX_PAYLOAD_BYTES],
}

impl DirSlot {
    const EMPTY: Self = Self {
        valid: false,
        path_len: 0,
        payload_len: 0,
        path_hash: 0,
        cursor: 0,
        lru_tick: 0,
        path: [0; MAX_PATH_LEN],
        payload: [0; MAX_PAYLOAD_BYTES],
    };

    #[inline]
    fn as_path(&self) -> &[u8] {
        &self.path[..self.path_len as usize]
    }

    #[inline]
    fn as_payload(&self) -> &[u8] {
        &self.payload[..self.payload_len as usize]
    }
}

/// Computes 64-bit FNV-1a hash of a byte slice.
#[inline]
pub const fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    h
}

/// Normalizes an absolute VFS path into `out`:
/// - Requires leading `'/'` and no NUL bytes.
/// - Collapses repeated `'/'` (`"/a//b"` -> `"/a/b"`).
/// - Removes trailing `'/'` except for root `"/"`.
/// - Collapses `"."` segments; rejects `".."` segments (returns `None` so
///   callers bypass the cache and let the underlying filesystem resolve/reject).
/// - Returns `None` if the normalized path exceeds `MAX_PATH_LEN`.
pub fn normalize_path(raw: &[u8], out: &mut [u8; MAX_PATH_LEN]) -> Option<usize> {
    if raw.is_empty() || raw[0] != b'/' {
        return None;
    }
    let mut len = 0usize;
    let mut i = 0usize;

    while i < raw.len() {
        let b = raw[i];
        if b == 0 {
            return None;
        }
        if b == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        while i < raw.len() && raw[i] != b'/' {
            if raw[i] == 0 {
                return None;
            }
            i += 1;
        }
        let seg = &raw[start..i];
        if seg == b"." {
            continue;
        }
        if seg == b".." {
            return None;
        }
        if len + 1 + seg.len() > MAX_PATH_LEN {
            return None;
        }
        out[len] = b'/';
        len += 1;
        out[len..len + seg.len()].copy_from_slice(seg);
        len += seg.len();
    }

    if len == 0 {
        out[0] = b'/';
        len = 1;
    }
    Some(len)
}

/// Computes the parent slice of an already-normalized absolute path.
/// Returns `None` for `"/"` (root has no distinct parent).
#[inline]
fn normalized_parent(norm: &[u8]) -> Option<&[u8]> {
    if norm.len() <= 1 {
        return None;
    }
    let mut i = norm.len();
    while i > 0 {
        i -= 1;
        if norm[i] == b'/' {
            return Some(if i == 0 { b"/" } else { &norm[..i] });
        }
    }
    None
}

/// Returns true if `candidate` equals `prefix` or is strictly inside `prefix`
/// (both must be normalized absolute paths).
#[inline]
fn path_matches_prefix(candidate: &[u8], prefix: &[u8]) -> bool {
    if prefix == b"/" {
        return !candidate.is_empty() && candidate[0] == b'/';
    }
    if candidate.len() < prefix.len() {
        return false;
    }
    if &candidate[..prefix.len()] != prefix {
        return false;
    }
    candidate.len() == prefix.len() || candidate[prefix.len()] == b'/'
}

/// Bounded LRU directory listing cache with a configurable total byte budget.
pub struct DirCache {
    slots: [DirSlot; CAPACITY],
    clock: u64,
    used_entries: usize,
    used_bytes: usize,
    byte_budget: usize,
    hits: u64,
    misses: u64,
    insertions: u64,
    evictions: u64,
    invalidations: u64,
}

impl DirCache {
    /// Creates an empty directory listing cache with [`DEFAULT_BYTE_BUDGET`].
    pub const fn new() -> Self {
        Self::with_byte_budget(DEFAULT_BYTE_BUDGET)
    }

    /// Creates an empty directory listing cache with an explicit total byte budget.
    pub const fn with_byte_budget(byte_budget: usize) -> Self {
        Self {
            slots: [DirSlot::EMPTY; CAPACITY],
            clock: 0,
            used_entries: 0,
            used_bytes: 0,
            byte_budget,
            hits: 0,
            misses: 0,
            insertions: 0,
            evictions: 0,
            invalidations: 0,
        }
    }

    #[inline]
    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// Looks up a cached serialized directory listing page for `(raw_path, cursor)`.
    ///
    /// On hit, copies the serialized bytes into `out[..len]` and returns `Some(len)`.
    /// Returns `None` on miss, invalid/overlong path, or if `out` is smaller than
    /// the cached payload.
    pub fn lookup(&mut self, raw_path: &[u8], cursor: u64, out: &mut [u8]) -> Option<usize> {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut norm_buf) else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };
        let norm = &norm_buf[..norm_len];
        let hash = fnv1a_64(norm);

        let mut found = None;
        for i in 0..CAPACITY {
            let s = &self.slots[i];
            if s.valid && s.path_hash == hash && s.cursor == cursor && s.as_path() == norm {
                found = Some(i);
                break;
            }
        }

        let Some(idx) = found else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };

        let len = self.slots[idx].payload_len as usize;
        if out.len() < len {
            self.misses = self.misses.saturating_add(1);
            return None;
        }

        let tick = self.next_tick();
        let slot = &mut self.slots[idx];
        slot.lru_tick = tick;
        out[..len].copy_from_slice(slot.as_payload());
        self.hits = self.hits.saturating_add(1);
        Some(len)
    }

    /// Evicts the least-recently-used valid entry (excluding `skip_idx` if any).
    /// Returns `true` if an entry was evicted.
    fn evict_one_lru(&mut self, skip_idx: Option<usize>) -> bool {
        let mut victim: Option<usize> = None;
        let mut oldest_tick = u64::MAX;

        for i in 0..CAPACITY {
            if skip_idx == Some(i) {
                continue;
            }
            let s = &self.slots[i];
            if s.valid && (victim.is_none() || s.lru_tick < oldest_tick) {
                oldest_tick = s.lru_tick;
                victim = Some(i);
            }
        }

        if let Some(idx) = victim {
            let freed = self.slots[idx].payload_len as usize;
            self.slots[idx].valid = false;
            self.slots[idx].payload_len = 0;
            self.slots[idx].path_len = 0;
            self.used_entries = self.used_entries.saturating_sub(1);
            self.used_bytes = self.used_bytes.saturating_sub(freed);
            self.evictions = self.evictions.saturating_add(1);
            true
        } else {
            false
        }
    }

    /// Inserts or replaces a serialized directory listing page for `(raw_path, cursor)`.
    ///
    /// Returns `false` if the path cannot be normalized, the payload is empty, or
    /// the payload exceeds [`MAX_PAYLOAD_BYTES`] or the configured `byte_budget`.
    pub fn insert(&mut self, raw_path: &[u8], cursor: u64, payload: &[u8]) -> bool {
        if payload.is_empty()
            || payload.len() > MAX_PAYLOAD_BYTES
            || payload.len() > self.byte_budget
        {
            return false;
        }
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut norm_buf) else {
            return false;
        };
        let norm = &norm_buf[..norm_len];
        let hash = fnv1a_64(norm);

        // Check if an entry for `(norm, cursor)` already exists.
        let mut existing = None;
        for i in 0..CAPACITY {
            let s = &self.slots[i];
            if s.valid && s.path_hash == hash && s.cursor == cursor && s.as_path() == norm {
                existing = Some(i);
                break;
            }
        }

        if let Some(idx) = existing {
            let old_len = self.slots[idx].payload_len as usize;
            self.used_bytes = self.used_bytes.saturating_sub(old_len);
            while self.used_bytes + payload.len() > self.byte_budget {
                if !self.evict_one_lru(Some(idx)) {
                    // Restore and bail if budget cannot be met.
                    self.used_bytes += old_len;
                    return false;
                }
            }
            let tick = self.next_tick();
            let slot = &mut self.slots[idx];
            slot.payload[..payload.len()].copy_from_slice(payload);
            slot.payload_len = payload.len() as u16;
            slot.lru_tick = tick;
            self.used_bytes += payload.len();
            self.insertions = self.insertions.saturating_add(1);
            return true;
        }

        // Evict LRU entries until both slot capacity and byte budget allow insertion.
        while self.used_entries >= CAPACITY || self.used_bytes + payload.len() > self.byte_budget {
            if !self.evict_one_lru(None) {
                return false;
            }
        }

        // Find an empty slot.
        let mut free_idx = None;
        for i in 0..CAPACITY {
            if !self.slots[i].valid {
                free_idx = Some(i);
                break;
            }
        }
        let Some(idx) = free_idx else {
            return false;
        };

        let tick = self.next_tick();
        let slot = &mut self.slots[idx];
        slot.valid = true;
        slot.path_len = norm_len as u16;
        slot.payload_len = payload.len() as u16;
        slot.path_hash = hash;
        slot.cursor = cursor;
        slot.lru_tick = tick;
        slot.path[..norm_len].copy_from_slice(norm);
        slot.payload[..payload.len()].copy_from_slice(payload);

        self.used_entries += 1;
        self.used_bytes += payload.len();
        self.insertions = self.insertions.saturating_add(1);
        true
    }

    fn invalidate_exact_norm(&mut self, norm: &[u8]) {
        let hash = fnv1a_64(norm);
        for i in 0..CAPACITY {
            let s = &mut self.slots[i];
            if s.valid && s.path_hash == hash && s.as_path() == norm {
                let freed = s.payload_len as usize;
                s.valid = false;
                s.payload_len = 0;
                s.path_len = 0;
                self.used_entries = self.used_entries.saturating_sub(1);
                self.used_bytes = self.used_bytes.saturating_sub(freed);
                self.invalidations = self.invalidations.saturating_add(1);
            }
        }
    }

    fn invalidate_prefix_norm(&mut self, prefix: &[u8]) {
        for i in 0..CAPACITY {
            let s = &mut self.slots[i];
            if s.valid && path_matches_prefix(s.as_path(), prefix) {
                let freed = s.payload_len as usize;
                s.valid = false;
                s.payload_len = 0;
                s.path_len = 0;
                self.used_entries = self.used_entries.saturating_sub(1);
                self.used_bytes = self.used_bytes.saturating_sub(freed);
                self.invalidations = self.invalidations.saturating_add(1);
            }
        }
    }

    /// Invalidates all cached pages for `raw_path`.
    /// Conservatively clears the cache if `raw_path` cannot be normalized.
    pub fn invalidate_path(&mut self, raw_path: &[u8]) {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut norm_buf) else {
            self.clear();
            return;
        };
        self.invalidate_exact_norm(&norm_buf[..norm_len]);
    }

    /// Invalidates all cached pages for the parent directory of `raw_path`.
    /// Conservatively clears the cache if `raw_path` cannot be normalized.
    pub fn invalidate_parent(&mut self, raw_path: &[u8]) {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut norm_buf) else {
            self.clear();
            return;
        };
        if let Some(parent) = normalized_parent(&norm_buf[..norm_len]) {
            self.invalidate_exact_norm(parent);
        }
    }

    /// Invalidates `raw_prefix` and all cached descendant directories (sibling-safe).
    /// Conservatively clears the cache if `raw_prefix` cannot be normalized.
    pub fn invalidate_prefix(&mut self, raw_prefix: &[u8]) {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_prefix, &mut norm_buf) else {
            self.clear();
            return;
        };
        self.invalidate_prefix_norm(&norm_buf[..norm_len]);
    }

    /// Invalidation hook for `CREATE`: invalidates parent directory listing.
    pub fn on_create(&mut self, path: &[u8]) {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(path, &mut norm_buf) else {
            self.clear();
            return;
        };
        let norm = &norm_buf[..norm_len];
        self.invalidate_exact_norm(norm);
        if let Some(parent) = normalized_parent(norm) {
            self.invalidate_exact_norm(parent);
        }
    }

    /// Invalidation hook for `MKDIR`: invalidates parent directory and new dir path.
    pub fn on_mkdir(&mut self, path: &[u8]) {
        self.on_create(path);
    }

    /// Invalidation hook for `WRITE` / `TRUNCATE`: invalidates parent directory
    /// because `w::LIST` entries embed each child file's byte size.
    pub fn on_write(&mut self, path: &[u8]) {
        self.invalidate_parent(path);
    }

    /// Invalidation hook for `REMOVE`: invalidates parent directory and the
    /// removed path's entire subtree.
    pub fn on_remove(&mut self, path: &[u8]) {
        let mut norm_buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(path, &mut norm_buf) else {
            self.clear();
            return;
        };
        let norm = &norm_buf[..norm_len];
        self.invalidate_prefix_norm(norm);
        if let Some(parent) = normalized_parent(norm) {
            self.invalidate_exact_norm(parent);
        }
    }

    /// Invalidation hook for `RENAME`, `MOVE_IF_ID`, and `ORGANIZE_MOVE`:
    /// invalidates both source and destination parents and subtrees.
    pub fn on_rename(&mut self, from: &[u8], to: &[u8]) {
        self.on_remove(from);
        self.on_remove(to);
    }

    /// Clears every cached directory listing.
    pub fn clear(&mut self) {
        for i in 0..CAPACITY {
            if self.slots[i].valid {
                self.slots[i].valid = false;
                self.slots[i].payload_len = 0;
                self.slots[i].path_len = 0;
                self.invalidations = self.invalidations.saturating_add(1);
            }
        }
        self.used_entries = 0;
        self.used_bytes = 0;
    }

    /// Returns a snapshot of diagnostic counters.
    pub fn stats(&self) -> DirCacheStats {
        DirCacheStats {
            hits: self.hits,
            misses: self.misses,
            insertions: self.insertions,
            evictions: self.evictions,
            invalidations: self.invalidations,
            used_entries: self.used_entries,
            used_bytes: self.used_bytes,
            byte_budget: self.byte_budget,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_listing(tag: u8, len: usize) -> Vec<u8> {
        let mut buf = vec![tag; len];
        // First 8 bytes represent the `next` cursor header.
        for b in buf.iter_mut().take(8) {
            *b = 0;
        }
        buf
    }

    #[test]
    fn normalization_and_hit_miss() {
        let mut cache = DirCache::new();
        let payload = fake_listing(0x42, 64);
        let mut out = [0u8; 128];

        assert_eq!(cache.lookup(b"/home/docs", 0, &mut out), None);
        assert_eq!(cache.stats().misses, 1);

        assert!(cache.insert(b"/home//docs/", 0, &payload));
        assert_eq!(cache.lookup(b"/home/docs", 0, &mut out), Some(64));
        assert_eq!(&out[..64], &payload[..]);

        assert_eq!(cache.lookup(b"/home/./docs///", 0, &mut out), Some(64));
        assert_eq!(cache.stats().hits, 2);

        // Different cursor misses cleanly.
        assert_eq!(cache.lookup(b"/home/docs", 12, &mut out), None);

        // Relative or `..` paths bypass cleanly.
        assert!(!cache.insert(b"relative/dir", 0, &payload));
        assert!(!cache.insert(b"/home/../etc", 0, &payload));
        assert_eq!(cache.lookup(b"/home/../etc", 0, &mut out), None);
    }

    #[test]
    fn lru_eviction_on_slot_capacity() {
        let mut cache = DirCache::new();
        let payload = fake_listing(0x11, 32);
        let mut out = [0u8; 64];

        // Fill all 32 slots.
        for i in 0..CAPACITY {
            let p = format!("/dir_{i}");
            assert!(cache.insert(p.as_bytes(), 0, &payload));
        }
        assert_eq!(cache.stats().used_entries, CAPACITY);
        assert_eq!(cache.stats().evictions, 0);

        // Touch `/dir_0` so `/dir_1` becomes the LRU victim.
        assert_eq!(cache.lookup(b"/dir_0", 0, &mut out), Some(32));

        // Insert a 33rd directory; `/dir_1` must be evicted while `/dir_0` survives.
        assert!(cache.insert(b"/dir_overflow", 0, &payload));
        assert_eq!(cache.stats().used_entries, CAPACITY);
        assert_eq!(cache.stats().evictions, 1);
        assert_eq!(cache.lookup(b"/dir_0", 0, &mut out), Some(32));
        assert_eq!(cache.lookup(b"/dir_1", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/dir_overflow", 0, &mut out), Some(32));
    }

    #[test]
    fn byte_budget_evicts_lru_entries() {
        // Tight 1000-byte budget; each entry is 400 bytes -> at most 2 fit.
        let mut cache = DirCache::with_byte_budget(1000);
        let p1 = fake_listing(1, 400);
        let p2 = fake_listing(2, 400);
        let p3 = fake_listing(3, 400);
        let mut out = [0u8; 512];

        assert!(cache.insert(b"/a", 0, &p1));
        assert!(cache.insert(b"/b", 0, &p2));
        assert_eq!(cache.stats().used_bytes, 800);
        assert_eq!(cache.stats().evictions, 0);

        // Touch `/a` so `/b` is LRU.
        assert_eq!(cache.lookup(b"/a", 0, &mut out), Some(400));

        // Inserting `/c` (400 B) exceeds 1000 B -> evicts `/b`.
        assert!(cache.insert(b"/c", 0, &p3));
        assert_eq!(cache.stats().used_bytes, 800);
        assert_eq!(cache.stats().evictions, 1);
        assert_eq!(cache.lookup(b"/b", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/a", 0, &mut out), Some(400));
        assert_eq!(cache.lookup(b"/c", 0, &mut out), Some(400));

        // Payload larger than entire budget bypasses cleanly without evicting existing entries.
        let huge = fake_listing(9, 1200);
        assert!(!cache.insert(b"/huge", 0, &huge));
        assert_eq!(cache.stats().used_entries, 2);
        assert_eq!(cache.stats().used_bytes, 800);
    }

    #[test]
    fn strict_parent_and_subtree_invalidation() {
        let mut cache = DirCache::new();
        let payload = fake_listing(0x55, 48);
        let mut out = [0u8; 64];

        assert!(cache.insert(b"/", 0, &payload));
        assert!(cache.insert(b"/work", 0, &payload));
        assert!(cache.insert(b"/work/dir", 0, &payload));
        assert!(cache.insert(b"/work/dir", 5, &payload)); // second page
        assert!(cache.insert(b"/work/dir/sub", 0, &payload));
        assert!(cache.insert(b"/work/dir2", 0, &payload)); // sibling prefix trap
        assert!(cache.insert(b"/other", 0, &payload));

        // CREATE inside `/work/dir` invalidates `/work/dir` (all cursors) but not siblings or `/work`.
        cache.on_create(b"/work/dir/new.txt");
        assert_eq!(cache.lookup(b"/work/dir", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/work/dir", 5, &mut out), None);
        assert_eq!(cache.lookup(b"/work/dir/sub", 0, &mut out), Some(48));
        assert_eq!(cache.lookup(b"/work/dir2", 0, &mut out), Some(48));
        assert_eq!(cache.lookup(b"/work", 0, &mut out), Some(48));

        // Re-populate `/work/dir`, then REMOVE `/work/dir` -> invalidates `/work`, `/work/dir`,
        // `/work/dir/sub`, without touching `/work/dir2` or `/other`.
        assert!(cache.insert(b"/work/dir", 0, &payload));
        cache.on_remove(b"/work/dir");
        assert_eq!(cache.lookup(b"/work", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/work/dir", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/work/dir/sub", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/work/dir2", 0, &mut out), Some(48));
        assert_eq!(cache.lookup(b"/other", 0, &mut out), Some(48));
    }

    #[test]
    fn rename_and_write_invalidation() {
        let mut cache = DirCache::new();
        let payload = fake_listing(0x77, 40);
        let mut out = [0u8; 64];

        assert!(cache.insert(b"/src", 0, &payload));
        assert!(cache.insert(b"/src/tree", 0, &payload));
        assert!(cache.insert(b"/src/tree/leaf", 0, &payload));
        assert!(cache.insert(b"/dst", 0, &payload));
        assert!(cache.insert(b"/dst/target", 0, &payload));
        assert!(cache.insert(b"/keep", 0, &payload));

        cache.on_rename(b"/src/tree", b"/dst/target");
        assert_eq!(cache.lookup(b"/src", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/src/tree", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/src/tree/leaf", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/dst", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/dst/target", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/keep", 0, &mut out), Some(40));

        // WRITE on `/keep/file.txt` invalidates `/keep` (child size changed).
        cache.on_write(b"/keep/file.txt");
        assert_eq!(cache.lookup(b"/keep", 0, &mut out), None);
    }

    #[test]
    fn replace_existing_entry_updates_bytes_accurately() {
        let mut cache = DirCache::with_byte_budget(500);
        let small = fake_listing(1, 100);
        let larger = fake_listing(2, 350);
        let mut out = [0u8; 512];

        assert!(cache.insert(b"/x", 0, &small));
        assert!(cache.insert(b"/y", 0, &small));
        assert_eq!(cache.stats().used_bytes, 200);

        // Replacing `/x` with 350 bytes fits alongside `/y` (350 + 100 = 450 <= 500).
        assert!(cache.insert(b"/x", 0, &larger));
        assert_eq!(cache.stats().used_entries, 2);
        assert_eq!(cache.stats().used_bytes, 450);
        assert_eq!(cache.lookup(b"/x", 0, &mut out), Some(350));
        assert_eq!(&out[..350], &larger[..]);

        // Replacing `/y` with 350 bytes requires evicting `/x` (350 + 350 > 500).
        assert!(cache.insert(b"/y", 0, &larger));
        assert_eq!(cache.stats().used_entries, 1);
        assert_eq!(cache.stats().used_bytes, 350);
        assert_eq!(cache.lookup(b"/x", 0, &mut out), None);
        assert_eq!(cache.lookup(b"/y", 0, &mut out), Some(350));
    }
}
