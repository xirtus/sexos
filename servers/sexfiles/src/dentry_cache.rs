// SPDX-License-Identifier: GPL-3.0-only
//! Bounded, `no_std`, BSS-safe O(1) VFS dentry and stat cache for `sexfiles`.
//!
//! Architecture:
//! - 256 entries organized as 64 sets × 4-way set-associative LRU, indexed by
//!   64-bit FNV-1a hash of the normalized absolute path.
//! - Zero heap allocation (`const fn new()`), safe on `sexfiles`'s 128 KiB
//!   fixed ELF heap and in static BSS (~76 KiB).
//! - Caches both positive stat metadata `(inode, kind, size, mode, mtime)` and
//!   negative (`NotFound`) lookup entries so repeated `stat()`, `read()`, and
//!   `list()` lookups return in O(1) without touching `diskfs` directory blocks.
//! - Strict invalidation helpers for `create`, `mkdir`, `write`, `unlink`,
//!   `rmdir`, and `rename`, including exact-path, parent-directory, subtree
//!   prefix, and inode invalidation.

/// Number of cache sets (must be a power of two).
pub const NUM_SETS: usize = 64;
/// Associativity (ways per set).
pub const WAYS: usize = 4;
/// Total dentry cache capacity (`64 * 4 = 256` entries).
pub const CAPACITY: usize = NUM_SETS * WAYS;
/// Maximum normalized path length cached in-line (longer paths bypass cleanly).
pub const MAX_PATH_LEN: usize = 256;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Cached entry kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DentryKind {
    File = 0,
    Dir = 1,
}

/// Cached positive metadata for a resolved path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DentryEntry {
    pub inode: u64,
    pub kind: DentryKind,
    pub size: u64,
    pub mode: u32,
    pub mtime: u64,
}

/// Result of a cache lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DentryLookup {
    /// Positive hit with cached stat metadata.
    Hit(DentryEntry),
    /// Negative hit: path is known to be absent (`NotFound`).
    Negative,
}

/// Diagnostic counters for the dentry cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DentryStats {
    pub hits: u64,
    pub negative_hits: u64,
    pub misses: u64,
    pub insertions: u64,
    pub evictions: u64,
    pub invalidations: u64,
    pub used: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum SlotState {
    Empty = 0,
    Positive = 1,
    Negative = 2,
}

#[derive(Clone, Copy)]
struct DentrySlot {
    state: SlotState,
    kind: DentryKind,
    path_len: u16,
    mode: u32,
    hash: u64,
    inode: u64,
    size: u64,
    mtime: u64,
    lru_tick: u64,
    path: [u8; MAX_PATH_LEN],
}

impl DentrySlot {
    const EMPTY: Self = Self {
        state: SlotState::Empty,
        kind: DentryKind::File,
        path_len: 0,
        mode: 0,
        hash: 0,
        inode: 0,
        size: 0,
        mtime: 0,
        lru_tick: 0,
        path: [0; MAX_PATH_LEN],
    };

    #[inline]
    fn as_path(&self) -> &[u8] {
        &self.path[..self.path_len as usize]
    }

    #[inline]
    fn entry(&self) -> DentryEntry {
        DentryEntry {
            inode: self.inode,
            kind: self.kind,
            size: self.size,
            mode: self.mode,
            mtime: self.mtime,
        }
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
        // Scan one path component.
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

/// Bounded 256-entry, 4-way set-associative LRU VFS dentry/stat cache.
pub struct DentryCache {
    sets: [[DentrySlot; WAYS]; NUM_SETS],
    clock: u64,
    used: usize,
    hits: u64,
    negative_hits: u64,
    misses: u64,
    insertions: u64,
    evictions: u64,
    invalidations: u64,
}

impl DentryCache {
    /// Creates an empty dentry cache suitable for `static mut` BSS storage.
    pub const fn new() -> Self {
        Self {
            sets: [[DentrySlot::EMPTY; WAYS]; NUM_SETS],
            clock: 0,
            used: 0,
            hits: 0,
            negative_hits: 0,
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

    #[inline]
    const fn set_index(hash: u64) -> usize {
        (hash as usize) & (NUM_SETS - 1)
    }

    /// Looks up `raw_path` in O(1) (at most 4 way comparisons).
    pub fn lookup(&mut self, raw_path: &[u8]) -> Option<DentryLookup> {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            self.misses = self.misses.saturating_add(1);
            return None;
        };
        let norm = &buf[..norm_len];
        let hash = fnv1a_64(norm);
        let set_idx = Self::set_index(hash);

        let mut hit_way = None;
        for w in 0..WAYS {
            let slot = &self.sets[set_idx][w];
            if slot.state != SlotState::Empty
                && slot.hash == hash
                && slot.path_len as usize == norm_len
                && slot.as_path() == norm
            {
                hit_way = Some(w);
                break;
            }
        }

        if let Some(w) = hit_way {
            let tick = self.next_tick();
            let slot = &mut self.sets[set_idx][w];
            slot.lru_tick = tick;
            return match slot.state {
                SlotState::Positive => {
                    self.hits = self.hits.saturating_add(1);
                    Some(DentryLookup::Hit(slot.entry()))
                }
                SlotState::Negative => {
                    self.negative_hits = self.negative_hits.saturating_add(1);
                    Some(DentryLookup::Negative)
                }
                SlotState::Empty => None,
            };
        }

        self.misses = self.misses.saturating_add(1);
        None
    }

    /// Inserts or updates a positive dentry for `raw_path`.
    pub fn insert_positive(&mut self, raw_path: &[u8], entry: DentryEntry) {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            return;
        };
        self.insert_normalized(&buf[..norm_len], SlotState::Positive, Some(entry));
    }

    /// Inserts or updates a negative (`NotFound`) dentry for `raw_path`.
    pub fn insert_negative(&mut self, raw_path: &[u8]) {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            return;
        };
        self.insert_normalized(&buf[..norm_len], SlotState::Negative, None);
    }

    fn insert_normalized(&mut self, norm: &[u8], state: SlotState, entry: Option<DentryEntry>) {
        let hash = fnv1a_64(norm);
        let set_idx = Self::set_index(hash);
        let tick = self.next_tick();

        let mut target_way = None;
        let mut empty_way = None;
        let mut lru_way = 0usize;
        let mut min_tick = u64::MAX;

        for w in 0..WAYS {
            let slot = &self.sets[set_idx][w];
            if slot.state == SlotState::Empty {
                if empty_way.is_none() {
                    empty_way = Some(w);
                }
                continue;
            }
            if slot.hash == hash && slot.path_len as usize == norm.len() && slot.as_path() == norm {
                target_way = Some(w);
                break;
            }
            if slot.lru_tick < min_tick {
                min_tick = slot.lru_tick;
                lru_way = w;
            }
        }

        let way = if let Some(w) = target_way {
            w
        } else if let Some(w) = empty_way {
            self.used += 1;
            w
        } else {
            self.evictions = self.evictions.saturating_add(1);
            lru_way
        };

        let slot = &mut self.sets[set_idx][way];
        slot.state = state;
        slot.hash = hash;
        slot.path_len = norm.len() as u16;
        slot.path[..norm.len()].copy_from_slice(norm);
        slot.lru_tick = tick;
        if let Some(e) = entry {
            slot.inode = e.inode;
            slot.kind = e.kind;
            slot.size = e.size;
            slot.mode = e.mode;
            slot.mtime = e.mtime;
        } else {
            slot.inode = 0;
            slot.kind = DentryKind::File;
            slot.size = 0;
            slot.mode = 0;
            slot.mtime = 0;
        }
        self.insertions = self.insertions.saturating_add(1);
    }

    /// Invalidates the exact normalized path if present.
    pub fn invalidate_path(&mut self, raw_path: &[u8]) {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            return;
        };
        self.invalidate_exact_normalized(&buf[..norm_len]);
    }

    fn invalidate_exact_normalized(&mut self, norm: &[u8]) {
        let hash = fnv1a_64(norm);
        let set_idx = Self::set_index(hash);
        for w in 0..WAYS {
            let slot = &mut self.sets[set_idx][w];
            if slot.state != SlotState::Empty
                && slot.hash == hash
                && slot.path_len as usize == norm.len()
                && slot.as_path() == norm
            {
                slot.state = SlotState::Empty;
                slot.path_len = 0;
                self.used = self.used.saturating_sub(1);
                self.invalidations = self.invalidations.saturating_add(1);
                return;
            }
        }
    }

    /// Invalidates the parent directory entry of `raw_path` (if any).
    pub fn invalidate_parent(&mut self, raw_path: &[u8]) {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            return;
        };
        if let Some(parent) = normalized_parent(&buf[..norm_len]) {
            self.invalidate_exact_normalized(parent);
        }
    }

    /// Invalidates `raw_path` and every cached descendant under `raw_path/...`.
    pub fn invalidate_prefix(&mut self, raw_path: &[u8]) {
        let mut buf = [0u8; MAX_PATH_LEN];
        let Some(norm_len) = normalize_path(raw_path, &mut buf) else {
            // Unnormalizable mutation path (e.g. `..` or >256 bytes): play safe and clear.
            self.clear();
            return;
        };
        let prefix = &buf[..norm_len];
        if prefix == b"/" {
            self.clear();
            return;
        }
        for set in self.sets.iter_mut() {
            for slot in set.iter_mut() {
                if slot.state != SlotState::Empty && path_matches_prefix(slot.as_path(), prefix) {
                    slot.state = SlotState::Empty;
                    slot.path_len = 0;
                    self.used = self.used.saturating_sub(1);
                    self.invalidations = self.invalidations.saturating_add(1);
                }
            }
        }
    }

    /// Invalidates all positive entries matching `inode`.
    pub fn invalidate_inode(&mut self, inode: u64) {
        if inode == 0 {
            return;
        }
        for set in self.sets.iter_mut() {
            for slot in set.iter_mut() {
                if slot.state == SlotState::Positive && slot.inode == inode {
                    slot.state = SlotState::Empty;
                    slot.path_len = 0;
                    self.used = self.used.saturating_sub(1);
                    self.invalidations = self.invalidations.saturating_add(1);
                }
            }
        }
    }

    /// Invalidation hook for `create(path)`: clears any negative entry for `path`
    /// and invalidates its parent directory metadata.
    pub fn on_create(&mut self, path: &[u8]) {
        self.invalidate_path(path);
        self.invalidate_parent(path);
    }

    /// Invalidation hook for `mkdir(path)`: clears any negative entry for `path`
    /// and invalidates its parent directory metadata.
    pub fn on_mkdir(&mut self, path: &[u8]) {
        self.invalidate_path(path);
        self.invalidate_parent(path);
    }

    /// Invalidation hook for `write(path)` / `truncate(path)`: invalidates the
    /// path and any aliases sharing its inode.
    pub fn on_write(&mut self, path: &[u8], inode: Option<u64>) {
        self.invalidate_path(path);
        if let Some(id) = inode {
            self.invalidate_inode(id);
        }
    }

    /// Invalidation hook for `unlink(path)` / `remove(path)`: invalidates the
    /// path, any cached subtree under it, and its parent directory.
    pub fn on_unlink(&mut self, path: &[u8]) {
        self.invalidate_prefix(path);
        self.invalidate_parent(path);
    }

    /// Invalidation hook for `rmdir(path)`: invalidates the directory, any
    /// cached children (positive or negative), and its parent directory.
    pub fn on_rmdir(&mut self, path: &[u8]) {
        self.invalidate_prefix(path);
        self.invalidate_parent(path);
    }

    /// Invalidation hook for `rename(old_path, new_path)`: invalidates both
    /// source and destination subtrees and both parent directories.
    pub fn on_rename(&mut self, old_path: &[u8], new_path: &[u8]) {
        self.invalidate_prefix(old_path);
        self.invalidate_parent(old_path);
        self.invalidate_prefix(new_path);
        self.invalidate_parent(new_path);
    }

    /// Clears all entries from the cache.
    pub fn clear(&mut self) {
        if self.used == 0 {
            return;
        }
        let cleared = self.used as u64;
        for set in self.sets.iter_mut() {
            for slot in set.iter_mut() {
                slot.state = SlotState::Empty;
                slot.path_len = 0;
            }
        }
        self.used = 0;
        self.invalidations = self.invalidations.saturating_add(cleared);
    }

    /// Returns diagnostic statistics.
    pub fn stats(&self) -> DentryStats {
        DentryStats {
            hits: self.hits,
            negative_hits: self.negative_hits,
            misses: self.misses,
            insertions: self.insertions,
            evictions: self.evictions,
            invalidations: self.invalidations,
            used: self.used,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_entry(inode: u64, size: u64, mtime: u64) -> DentryEntry {
        DentryEntry {
            inode,
            kind: DentryKind::File,
            size,
            mode: 0o644,
            mtime,
        }
    }

    fn dir_entry(inode: u64, mtime: u64) -> DentryEntry {
        DentryEntry {
            inode,
            kind: DentryKind::Dir,
            size: 0,
            mode: 0o755,
            mtime,
        }
    }

    #[test]
    fn normalize_path_collapses_slashes_and_dots() {
        let mut out = [0u8; MAX_PATH_LEN];
        let n = normalize_path(b"///", &mut out).unwrap();
        assert_eq!(&out[..n], b"/");

        let n = normalize_path(b"/a//b/./c/", &mut out).unwrap();
        assert_eq!(&out[..n], b"/a/b/c");

        assert!(normalize_path(b"relative/path", &mut out).is_none());
        assert!(normalize_path(b"/a/../b", &mut out).is_none());
        assert!(normalize_path(b"/a/\0/b", &mut out).is_none());
        assert!(normalize_path(b"", &mut out).is_none());
    }

    #[test]
    fn positive_hit_miss_and_normalized_aliasing() {
        let mut cache = DentryCache::new();
        assert_eq!(cache.lookup(b"/bin/sh"), None);

        let entry = file_entry(42, 8192, 1700000000);
        cache.insert_positive(b"/bin/sh", entry);

        // Lookup with alternate equivalent spellings hits the same entry.
        assert_eq!(cache.lookup(b"/bin/sh"), Some(DentryLookup::Hit(entry)));
        assert_eq!(cache.lookup(b"//bin//sh/"), Some(DentryLookup::Hit(entry)));
        assert_eq!(cache.lookup(b"/bin/./sh"), Some(DentryLookup::Hit(entry)));

        let st = cache.stats();
        assert_eq!(st.hits, 3);
        assert_eq!(st.misses, 1);
        assert_eq!(st.used, 1);
    }

    #[test]
    fn negative_caching_and_create_invalidation() {
        let mut cache = DentryCache::new();
        let parent = dir_entry(10, 100);
        cache.insert_positive(b"/home", parent);
        cache.insert_negative(b"/home/missing.txt");

        assert_eq!(cache.lookup(b"/home/missing.txt"), Some(DentryLookup::Negative));
        assert_eq!(cache.stats().negative_hits, 1);

        // Creating the file must invalidate both the negative entry and its parent dir.
        cache.on_create(b"/home/missing.txt");
        assert_eq!(cache.lookup(b"/home/missing.txt"), None);
        assert_eq!(cache.lookup(b"/home"), None);

        // Inserting the newly created file works cleanly.
        let created = file_entry(99, 12, 200);
        cache.insert_positive(b"/home/missing.txt", created);
        assert_eq!(
            cache.lookup(b"/home/missing.txt"),
            Some(DentryLookup::Hit(created))
        );
    }

    #[test]
    fn four_way_lru_eviction_in_same_set() {
        let mut cache = DentryCache::new();
        // Find 5 distinct paths that hash to the exact same set (set 0).
        let mut same_set_paths: Vec<Vec<u8>> = Vec::new();
        let mut i = 0u64;
        while same_set_paths.len() < WAYS + 1 {
            let p = format!("/probe/item_{}", i).into_bytes();
            if DentryCache::set_index(fnv1a_64(&p)) == 0 {
                same_set_paths.push(p);
            }
            i += 1;
        }

        // Fill all 4 ways of set 0.
        for (idx, p) in same_set_paths[..WAYS].iter().enumerate() {
            cache.insert_positive(p, file_entry((idx + 1) as u64, 100, 1));
        }
        assert_eq!(cache.stats().evictions, 0);

        // Touch way 0 so way 1 becomes the LRU victim.
        assert!(matches!(
            cache.lookup(&same_set_paths[0]),
            Some(DentryLookup::Hit(_))
        ));

        // Insert 5th path into set 0 -> must evict way 1, NOT way 0.
        cache.insert_positive(&same_set_paths[WAYS], file_entry(999, 500, 2));
        assert_eq!(cache.stats().evictions, 1);
        assert!(matches!(
            cache.lookup(&same_set_paths[0]),
            Some(DentryLookup::Hit(_))
        ));
        assert_eq!(cache.lookup(&same_set_paths[1]), None);
        assert!(matches!(
            cache.lookup(&same_set_paths[WAYS]),
            Some(DentryLookup::Hit(_))
        ));
    }

    #[test]
    fn prefix_and_parent_invalidation_on_unlink_rmdir_and_rename() {
        let mut cache = DentryCache::new();
        cache.insert_positive(b"/work", dir_entry(1, 10));
        cache.insert_positive(b"/work/dir", dir_entry(2, 10));
        cache.insert_positive(b"/work/dir/a.txt", file_entry(3, 50, 10));
        cache.insert_negative(b"/work/dir/ghost.txt");
        cache.insert_positive(b"/work/dir2", dir_entry(4, 10));
        cache.insert_positive(b"/other/keep.txt", file_entry(5, 60, 10));

        // Unlinking `/work/dir` (or rmdir) must clear `/work/dir`, `/work/dir/a.txt`,
        // `/work/dir/ghost.txt`, and parent `/work`, WITHOUT touching `/work/dir2`
        // (sibling prefix trap!) or `/other/keep.txt`.
        cache.on_rmdir(b"/work/dir");
        assert_eq!(cache.lookup(b"/work/dir"), None);
        assert_eq!(cache.lookup(b"/work/dir/a.txt"), None);
        assert_eq!(cache.lookup(b"/work/dir/ghost.txt"), None);
        assert_eq!(cache.lookup(b"/work"), None);
        assert!(matches!(
            cache.lookup(b"/work/dir2"),
            Some(DentryLookup::Hit(_))
        ));
        assert!(matches!(
            cache.lookup(b"/other/keep.txt"),
            Some(DentryLookup::Hit(_))
        ));

        // Test rename invalidation across two directories.
        cache.insert_positive(b"/src", dir_entry(10, 10));
        cache.insert_positive(b"/src/sub", dir_entry(11, 10));
        cache.insert_positive(b"/src/sub/file", file_entry(12, 77, 10));
        cache.insert_positive(b"/dst", dir_entry(20, 10));
        cache.insert_negative(b"/dst/moved");
        cache.insert_positive(b"/dst/moved/old_child", file_entry(21, 88, 10));

        cache.on_rename(b"/src/sub", b"/dst/moved");
        assert_eq!(cache.lookup(b"/src"), None);
        assert_eq!(cache.lookup(b"/src/sub"), None);
        assert_eq!(cache.lookup(b"/src/sub/file"), None);
        assert_eq!(cache.lookup(b"/dst"), None);
        assert_eq!(cache.lookup(b"/dst/moved"), None);
        assert_eq!(cache.lookup(b"/dst/moved/old_child"), None);
        // Unrelated entry survives.
        assert!(matches!(
            cache.lookup(b"/other/keep.txt"),
            Some(DentryLookup::Hit(_))
        ));
    }

    #[test]
    fn write_and_inode_invalidation() {
        let mut cache = DentryCache::new();
        cache.insert_positive(b"/data/a", file_entry(777, 10, 1));
        cache.insert_positive(b"/data/b", file_entry(888, 20, 1));

        cache.on_write(b"/data/a", Some(777));
        assert_eq!(cache.lookup(b"/data/a"), None);
        assert!(matches!(cache.lookup(b"/data/b"), Some(DentryLookup::Hit(_))));
    }

    #[test]
    fn overlong_path_bypasses_cleanly() {
        let mut cache = DentryCache::new();
        let mut long_path = vec![b'/'];
        long_path.extend(core::iter::repeat(b'a').take(MAX_PATH_LEN + 16));
        cache.insert_positive(&long_path, file_entry(1, 1, 1));
        assert_eq!(cache.lookup(&long_path), None);
        assert_eq!(cache.stats().used, 0);
    }
}
