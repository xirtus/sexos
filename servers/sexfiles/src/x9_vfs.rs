// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` X9 VFS Bridge for `sexfiles`.
//!
//! Maps X9 protocol filesystem operations (`Attach`, `Walk`, `Stat`, `Read`,
//! `Write`, `Clunk`, and 1-RTT compound `Walk + Stat + Read`) onto a bounded
//! table of [`MAX_FIDS`] (64) FID slots while:
//! - Consulting [`DentryCache`] for O(1) positive and negative stat/walk fast
//!   paths without touching the underlying filesystem backend.
//! - Consulting [`DirCache`] for O(1) directory listing reads (`Read` on a
//!   directory FID).
//! - Invalidating both caches strictly on mutating `Write` operations.
//! - Enforcing strict path traversal guards (rejecting `..`, NUL, backslash,
//!   embedded slashes, and any escape above the attached root prefix).
//! - Enforcing per-FID capability guards (e.g. rejecting `Write` on read-only
//!   FIDs and preventing capability escalation across `Walk`).

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::dentry_cache::{DentryCache, DentryEntry, DentryKind, DentryLookup};
#[cfg(not(test))]
use crate::dir_cache::DirCache;

#[cfg(test)]
#[path = "dentry_cache.rs"]
#[allow(dead_code)]
mod dentry_cache;
#[cfg(test)]
#[path = "dir_cache.rs"]
#[allow(dead_code)]
mod dir_cache;
#[cfg(test)]
use dentry_cache::{DentryCache, DentryEntry, DentryKind, DentryLookup};
#[cfg(test)]
use dir_cache::DirCache;

/// Maximum concurrent active FIDs tracked by one [`X9VfsBridge`].
pub const MAX_FIDS: usize = 64;
/// Maximum normalized absolute path length (matches `DentryCache` / `DirCache`).
pub const MAX_PATH_LEN: usize = 256;
/// Maximum number of path components permitted in a single `Walk` request.
pub const MAX_WALK_COMPONENTS: usize = 16;
/// Maximum payload bytes permitted in a single `Read` or `Write` request (64 KiB).
pub const MAX_IO_BYTES: usize = 64 * 1024;
/// Maximum directory listing page size served from `DirCache` (matches `w::LIST`).
pub const DIR_LIST_BUF_LEN: usize = 4000;

/// X9 file identifier (FID).
pub type Fid = u32;
/// Sentinel FID value meaning "no FID".
pub const NOFID: Fid = u32::MAX;

/// Capability bitmask carried by each attached or walked FID.
///
/// Capabilities can be narrowed across `Walk` but never escalated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct X9Caps(pub u32);

impl X9Caps {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const STAT: Self = Self(1 << 2);
    pub const LIST: Self = Self(1 << 3);

    pub const READ_ONLY: Self = Self(Self::READ.0 | Self::STAT.0 | Self::LIST.0);
    pub const READ_WRITE: Self = Self(Self::READ.0 | Self::WRITE.0 | Self::STAT.0 | Self::LIST.0);

    #[inline]
    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }

    #[inline]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

/// Metadata returned by X9 `Attach`, `Walk`, `Stat`, and compound `Walk+Stat+Read`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct X9Stat {
    pub inode: u64,
    pub kind: DentryKind,
    pub size: u64,
    pub mode: u32,
    pub mtime: u64,
}

impl From<DentryEntry> for X9Stat {
    #[inline]
    fn from(e: DentryEntry) -> Self {
        Self {
            inode: e.inode,
            kind: e.kind,
            size: e.size,
            mode: e.mode,
            mtime: e.mtime,
        }
    }
}

impl From<X9Stat> for DentryEntry {
    #[inline]
    fn from(s: X9Stat) -> Self {
        Self {
            inode: s.inode,
            kind: s.kind,
            size: s.size,
            mode: s.mode,
            mtime: s.mtime,
        }
    }
}

/// Errors returned by [`X9VfsBridge`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X9VfsError {
    /// FID is `NOFID` or does not refer to an active slot.
    InvalidFid,
    /// Target `new_fid` is already bound to an active slot.
    FidInUse,
    /// All [`MAX_FIDS`] FID slots are currently occupied.
    FidTableFull,
    /// Path or walk component attempted traversal (`..`, NUL, `\`, embedded `/`,
    /// empty component, or escape above attach root).
    PathTraversal,
    /// Normalized absolute path exceeds [`MAX_PATH_LEN`].
    PathTooLong,
    /// Walk request exceeded [`MAX_WALK_COMPONENTS`].
    TooManyWalkComponents,
    /// FID lacks the required capability (e.g. `Write` on a read-only FID).
    PermissionDenied,
    /// Target path does not exist.
    NotFound,
    /// Attempted to walk through or list a non-directory FID.
    NotADirectory,
    /// Attempted to write file data to a directory FID.
    IsADirectory,
    /// Requested I/O byte count exceeds [`MAX_IO_BYTES`].
    IoTooLarge,
    /// Underlying filesystem backend returned an error code.
    BackendError(i64),
}

/// Backend storage interface plugged into [`X9VfsBridge`].
pub trait X9VfsBackend {
    /// Resolves metadata for a normalized absolute path.
    fn stat_path(&self, path: &[u8]) -> Result<X9Stat, X9VfsError>;

    /// Reads up to `max_len` bytes from a regular file at `offset`.
    fn read_file(&self, path: &[u8], offset: u64, max_len: usize) -> Result<Vec<u8>, X9VfsError>;

    /// Lists serialized directory entries starting at `cursor`.
    fn list_dir(&self, path: &[u8], cursor: u64) -> Result<Vec<u8>, X9VfsError>;

    /// Writes `data` into a regular file at `offset`, returning bytes written.
    fn write_file(&mut self, path: &[u8], offset: u64, data: &[u8]) -> Result<usize, X9VfsError>;
}

/// Result of a 1-RTT compound `Walk + Stat + Read` operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkStatReadResult {
    pub fid: Fid,
    pub stat: X9Stat,
    pub data: Vec<u8>,
    pub dentry_cache_hit: bool,
    pub dir_cache_hit: bool,
}

/// Diagnostic counters for [`X9VfsBridge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct X9BridgeStats {
    pub active_fids: usize,
    pub max_fids: usize,
    pub attaches: u64,
    pub walks: u64,
    pub stats: u64,
    pub reads: u64,
    pub writes: u64,
    pub clunks: u64,
    pub compounds: u64,
    pub dentry_fast_hits: u64,
    pub dentry_negative_hits: u64,
    pub dir_fast_hits: u64,
    pub traversal_rejects: u64,
    pub cap_rejects: u64,
}

#[derive(Clone, Copy)]
struct FidSlot {
    in_use: bool,
    fid: Fid,
    kind: DentryKind,
    caps: X9Caps,
    inode: u64,
    root_len: u16,
    path_len: u16,
    root: [u8; MAX_PATH_LEN],
    path: [u8; MAX_PATH_LEN],
}

impl FidSlot {
    const EMPTY: Self = Self {
        in_use: false,
        fid: NOFID,
        kind: DentryKind::File,
        caps: X9Caps::NONE,
        inode: 0,
        root_len: 0,
        path_len: 0,
        root: [0; MAX_PATH_LEN],
        path: [0; MAX_PATH_LEN],
    };

    #[inline]
    fn root_bytes(&self) -> &[u8] {
        &self.root[..self.root_len as usize]
    }

    #[inline]
    fn path_bytes(&self) -> &[u8] {
        &self.path[..self.path_len as usize]
    }
}

/// Validates and normalizes an absolute path, rejecting traversal (`..`), NUL,
/// backslash (`\`), relative paths, and paths exceeding [`MAX_PATH_LEN`].
pub fn sanitize_absolute_path(
    raw: &[u8],
    out: &mut [u8; MAX_PATH_LEN],
) -> Result<usize, X9VfsError> {
    if raw.is_empty() || raw[0] != b'/' {
        return Err(X9VfsError::PathTraversal);
    }
    let mut len = 0usize;
    let mut i = 0usize;

    while i < raw.len() {
        let b = raw[i];
        if b == 0 || b == b'\\' {
            return Err(X9VfsError::PathTraversal);
        }
        if b == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        while i < raw.len() && raw[i] != b'/' {
            if raw[i] == 0 || raw[i] == b'\\' {
                return Err(X9VfsError::PathTraversal);
            }
            i += 1;
        }
        let seg = &raw[start..i];
        if seg == b".." {
            return Err(X9VfsError::PathTraversal);
        }
        if seg == b"." {
            continue;
        }
        if len + 1 + seg.len() > MAX_PATH_LEN {
            return Err(X9VfsError::PathTooLong);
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
    Ok(len)
}

/// Validates a single `Walk` path component.
/// Rejects empty names, `.`, `..`, NUL, `/`, and `\`.
fn validate_walk_component(comp: &[u8]) -> Result<(), X9VfsError> {
    if comp.is_empty() || comp == b"." || comp == b".." {
        return Err(X9VfsError::PathTraversal);
    }
    for &b in comp {
        if b == 0 || b == b'/' || b == b'\\' {
            return Err(X9VfsError::PathTraversal);
        }
    }
    Ok(())
}

/// Returns `true` iff normalized `path` equals `root` or lies strictly inside `root`.
#[inline]
fn is_contained_in_root(path: &[u8], root: &[u8]) -> bool {
    if root == b"/" {
        return !path.is_empty() && path[0] == b'/';
    }
    if path.len() < root.len() || &path[..root.len()] != root {
        return false;
    }
    path.len() == root.len() || path[root.len()] == b'/'
}

/// Joins a normalized base path and validated walk components into `out`.
fn join_walk_path(
    base_path: &[u8],
    root_prefix: &[u8],
    components: &[&[u8]],
    out: &mut [u8; MAX_PATH_LEN],
) -> Result<usize, X9VfsError> {
    if components.len() > MAX_WALK_COMPONENTS {
        return Err(X9VfsError::TooManyWalkComponents);
    }
    if base_path.len() > MAX_PATH_LEN {
        return Err(X9VfsError::PathTooLong);
    }
    let mut len = base_path.len();
    out[..len].copy_from_slice(base_path);

    for &comp in components {
        validate_walk_component(comp)?;
        let need_slash = !(len == 1 && out[0] == b'/');
        let add = (if need_slash { 1 } else { 0 }) + comp.len();
        if len + add > MAX_PATH_LEN {
            return Err(X9VfsError::PathTooLong);
        }
        if need_slash {
            out[len] = b'/';
            len += 1;
        }
        out[len..len + comp.len()].copy_from_slice(comp);
        len += comp.len();
    }

    if !is_contained_in_root(&out[..len], root_prefix) {
        return Err(X9VfsError::PathTraversal);
    }
    Ok(len)
}

/// Bounded X9 VFS Bridge mapping X9 operations onto [`MAX_FIDS`] FID slots
/// with [`DentryCache`] and [`DirCache`] fast paths.
pub struct X9VfsBridge {
    fids: [FidSlot; MAX_FIDS],
    active_fids: usize,
    dentry_cache: Box<DentryCache>,
    dir_cache: Box<DirCache>,
    stats: X9BridgeStats,
}

impl X9VfsBridge {
    /// Creates an empty [`X9VfsBridge`] with heap-boxed [`DentryCache`] and
    /// [`DirCache`] to keep stack frames small in `#![no_std]` environments.
    pub fn new() -> Self {
        Self {
            fids: [FidSlot::EMPTY; MAX_FIDS],
            active_fids: 0,
            dentry_cache: Box::new(DentryCache::new()),
            dir_cache: Box::new(DirCache::new()),
            stats: X9BridgeStats {
                max_fids: MAX_FIDS,
                ..X9BridgeStats::default()
            },
        }
    }

    /// Returns a snapshot of bridge counters and active FID utilization.
    pub fn stats(&self) -> X9BridgeStats {
        let mut s = self.stats;
        s.active_fids = self.active_fids;
        s.max_fids = MAX_FIDS;
        s
    }

    /// Returns the number of currently active FID slots (`0..=MAX_FIDS`).
    #[inline]
    pub fn active_fids(&self) -> usize {
        self.active_fids
    }

    /// Read-only access to the underlying [`DentryCache`].
    #[inline]
    pub fn dentry_cache(&self) -> &DentryCache {
        &self.dentry_cache
    }

    /// Read-only access to the underlying [`DirCache`].
    #[inline]
    pub fn dir_cache(&self) -> &DirCache {
        &self.dir_cache
    }

    /// Returns the normalized path bound to `fid`, if active.
    pub fn fid_path(&self, fid: Fid) -> Option<&[u8]> {
        let idx = self.find_fid(fid)?;
        Some(self.fids[idx].path_bytes())
    }

    /// Returns the capability mask bound to `fid`, if active.
    pub fn fid_caps(&self, fid: Fid) -> Option<X9Caps> {
        let idx = self.find_fid(fid)?;
        Some(self.fids[idx].caps)
    }

    fn find_fid(&self, fid: Fid) -> Option<usize> {
        if fid == NOFID {
            return None;
        }
        for i in 0..MAX_FIDS {
            if self.fids[i].in_use && self.fids[i].fid == fid {
                return Some(i);
            }
        }
        None
    }

    fn find_free_slot(&self) -> Option<usize> {
        for i in 0..MAX_FIDS {
            if !self.fids[i].in_use {
                return Some(i);
            }
        }
        None
    }

    /// Resolves `norm_path` via [`DentryCache`] first, falling back to `backend`
    /// on miss and caching both positive and negative results.
    fn resolve_stat_cached<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        norm_path: &[u8],
    ) -> Result<(X9Stat, bool), X9VfsError> {
        if let Some(hit) = self.dentry_cache.lookup(norm_path) {
            return match hit {
                DentryLookup::Hit(entry) => {
                    self.stats.dentry_fast_hits = self.stats.dentry_fast_hits.saturating_add(1);
                    Ok((X9Stat::from(entry), true))
                }
                DentryLookup::Negative => {
                    self.stats.dentry_negative_hits =
                        self.stats.dentry_negative_hits.saturating_add(1);
                    Err(X9VfsError::NotFound)
                }
            };
        }

        match backend.stat_path(norm_path) {
            Ok(st) => {
                self.dentry_cache
                    .insert_positive(norm_path, DentryEntry::from(st));
                Ok((st, false))
            }
            Err(X9VfsError::NotFound) => {
                self.dentry_cache.insert_negative(norm_path);
                Err(X9VfsError::NotFound)
            }
            Err(e) => Err(e),
        }
    }

    /// X9 `Attach`: binds `fid` to a sanitized root path with explicit `caps`.
    pub fn attach<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        fid: Fid,
        root_path: &[u8],
        caps: X9Caps,
    ) -> Result<X9Stat, X9VfsError> {
        if fid == NOFID {
            return Err(X9VfsError::InvalidFid);
        }
        if self.find_fid(fid).is_some() {
            return Err(X9VfsError::FidInUse);
        }
        let slot_idx = self.find_free_slot().ok_or(X9VfsError::FidTableFull)?;

        let mut norm = [0u8; MAX_PATH_LEN];
        let norm_len = match sanitize_absolute_path(root_path, &mut norm) {
            Ok(n) => n,
            Err(X9VfsError::PathTraversal) => {
                self.stats.traversal_rejects = self.stats.traversal_rejects.saturating_add(1);
                return Err(X9VfsError::PathTraversal);
            }
            Err(e) => return Err(e),
        };

        let (st, _) = self.resolve_stat_cached(backend, &norm[..norm_len])?;

        let slot = &mut self.fids[slot_idx];
        slot.in_use = true;
        slot.fid = fid;
        slot.kind = st.kind;
        slot.caps = caps;
        slot.inode = st.inode;
        slot.root_len = norm_len as u16;
        slot.path_len = norm_len as u16;
        slot.root[..norm_len].copy_from_slice(&norm[..norm_len]);
        slot.path[..norm_len].copy_from_slice(&norm[..norm_len]);

        self.active_fids += 1;
        self.stats.attaches = self.stats.attaches.saturating_add(1);
        Ok(st)
    }

    /// X9 `Walk`: walks `components` relative to `base_fid`, binding `new_fid`.
    ///
    /// Inherits `base_fid`'s capabilities and root containment boundary.
    pub fn walk<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        base_fid: Fid,
        new_fid: Fid,
        components: &[&[u8]],
    ) -> Result<X9Stat, X9VfsError> {
        let (st, _) = self.walk_internal(backend, base_fid, new_fid, components, None)?;
        Ok(st)
    }

    /// X9 `Walk` with optional capability narrowing (`base_caps & cap_mask`).
    /// Capabilities can never be escalated beyond `base_fid`'s capabilities.
    pub fn walk_with_caps<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        base_fid: Fid,
        new_fid: Fid,
        components: &[&[u8]],
        cap_mask: X9Caps,
    ) -> Result<X9Stat, X9VfsError> {
        let (st, _) =
            self.walk_internal(backend, base_fid, new_fid, components, Some(cap_mask))?;
        Ok(st)
    }

    fn walk_internal<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        base_fid: Fid,
        new_fid: Fid,
        components: &[&[u8]],
        cap_mask: Option<X9Caps>,
    ) -> Result<(X9Stat, bool), X9VfsError> {
        if new_fid == NOFID {
            return Err(X9VfsError::InvalidFid);
        }
        let base_idx = self.find_fid(base_fid).ok_or(X9VfsError::InvalidFid)?;
        let base = self.fids[base_idx];

        if !components.is_empty() && base.kind != DentryKind::Dir {
            return Err(X9VfsError::NotADirectory);
        }

        let replacing_self = new_fid == base_fid;
        let target_idx = if replacing_self {
            base_idx
        } else {
            if self.find_fid(new_fid).is_some() {
                return Err(X9VfsError::FidInUse);
            }
            self.find_free_slot().ok_or(X9VfsError::FidTableFull)?
        };

        let mut target_path = [0u8; MAX_PATH_LEN];
        let target_len = match join_walk_path(
            base.path_bytes(),
            base.root_bytes(),
            components,
            &mut target_path,
        ) {
            Ok(n) => n,
            Err(X9VfsError::PathTraversal) => {
                self.stats.traversal_rejects = self.stats.traversal_rejects.saturating_add(1);
                return Err(X9VfsError::PathTraversal);
            }
            Err(e) => return Err(e),
        };

        let (st, dentry_hit) = self.resolve_stat_cached(backend, &target_path[..target_len])?;
        let effective_caps = match cap_mask {
            Some(mask) => base.caps.intersect(mask),
            None => base.caps,
        };

        let slot = &mut self.fids[target_idx];
        slot.in_use = true;
        slot.fid = new_fid;
        slot.kind = st.kind;
        slot.caps = effective_caps;
        slot.inode = st.inode;
        slot.root_len = base.root_len;
        slot.root[..base.root_len as usize].copy_from_slice(base.root_bytes());
        slot.path_len = target_len as u16;
        slot.path[..target_len].copy_from_slice(&target_path[..target_len]);

        if !replacing_self {
            self.active_fids += 1;
        }
        self.stats.walks = self.stats.walks.saturating_add(1);
        Ok((st, dentry_hit))
    }

    /// X9 `Stat`: returns metadata for `fid`, consulting [`DentryCache`] first.
    pub fn stat<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        fid: Fid,
    ) -> Result<X9Stat, X9VfsError> {
        let (st, _) = self.stat_internal(backend, fid)?;
        Ok(st)
    }

    fn stat_internal<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        fid: Fid,
    ) -> Result<(X9Stat, bool), X9VfsError> {
        let idx = self.find_fid(fid).ok_or(X9VfsError::InvalidFid)?;
        let slot = self.fids[idx];
        if !slot.caps.contains(X9Caps::STAT) {
            self.stats.cap_rejects = self.stats.cap_rejects.saturating_add(1);
            return Err(X9VfsError::PermissionDenied);
        }

        let (st, hit) = self.resolve_stat_cached(backend, slot.path_bytes())?;
        self.fids[idx].kind = st.kind;
        self.fids[idx].inode = st.inode;
        self.stats.stats = self.stats.stats.saturating_add(1);
        Ok((st, hit))
    }

    /// X9 `Read`: reads file data or directory listing for `fid`.
    ///
    /// For directory FIDs, consults [`DirCache`] first and populates it on miss.
    pub fn read<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        fid: Fid,
        offset: u64,
        count: usize,
    ) -> Result<Vec<u8>, X9VfsError> {
        let (data, _) = self.read_internal(backend, fid, offset, count)?;
        Ok(data)
    }

    fn read_internal<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        fid: Fid,
        offset: u64,
        count: usize,
    ) -> Result<(Vec<u8>, bool), X9VfsError> {
        if count > MAX_IO_BYTES {
            return Err(X9VfsError::IoTooLarge);
        }
        let idx = self.find_fid(fid).ok_or(X9VfsError::InvalidFid)?;
        let slot = self.fids[idx];

        match slot.kind {
            DentryKind::Dir => {
                if !slot.caps.contains(X9Caps::LIST) {
                    self.stats.cap_rejects = self.stats.cap_rejects.saturating_add(1);
                    return Err(X9VfsError::PermissionDenied);
                }
                let mut buf = [0u8; DIR_LIST_BUF_LEN];
                if let Some(len) = self.dir_cache.lookup(slot.path_bytes(), offset, &mut buf) {
                    self.stats.dir_fast_hits = self.stats.dir_fast_hits.saturating_add(1);
                    self.stats.reads = self.stats.reads.saturating_add(1);
                    let take = core::cmp::min(len, count);
                    return Ok((buf[..take].to_vec(), true));
                }

                let mut listing = backend.list_dir(slot.path_bytes(), offset)?;
                if !listing.is_empty() && listing.len() <= DIR_LIST_BUF_LEN {
                    self.dir_cache.insert(slot.path_bytes(), offset, &listing);
                }
                if listing.len() > count {
                    listing.truncate(count);
                }
                self.stats.reads = self.stats.reads.saturating_add(1);
                Ok((listing, false))
            }
            DentryKind::File => {
                if !slot.caps.contains(X9Caps::READ) {
                    self.stats.cap_rejects = self.stats.cap_rejects.saturating_add(1);
                    return Err(X9VfsError::PermissionDenied);
                }
                let data = backend.read_file(slot.path_bytes(), offset, count)?;
                self.stats.reads = self.stats.reads.saturating_add(1);
                Ok((data, false))
            }
        }
    }

    /// X9 `Write`: writes `data` to file `fid` at `offset`.
    ///
    /// Enforces [`X9Caps::WRITE`] (rejecting read-only FIDs) and invalidates
    /// [`DentryCache`] and [`DirCache`] on success.
    pub fn write<B: X9VfsBackend>(
        &mut self,
        backend: &mut B,
        fid: Fid,
        offset: u64,
        data: &[u8],
    ) -> Result<usize, X9VfsError> {
        if data.len() > MAX_IO_BYTES {
            return Err(X9VfsError::IoTooLarge);
        }
        let idx = self.find_fid(fid).ok_or(X9VfsError::InvalidFid)?;
        let slot = self.fids[idx];

        if !slot.caps.contains(X9Caps::WRITE) {
            self.stats.cap_rejects = self.stats.cap_rejects.saturating_add(1);
            return Err(X9VfsError::PermissionDenied);
        }
        if slot.kind == DentryKind::Dir {
            return Err(X9VfsError::IsADirectory);
        }

        let written = backend.write_file(slot.path_bytes(), offset, data)?;
        self.dentry_cache
            .on_write(slot.path_bytes(), Some(slot.inode));
        self.dir_cache.on_write(slot.path_bytes());
        self.stats.writes = self.stats.writes.saturating_add(1);
        Ok(written)
    }

    /// X9 `Clunk`: releases `fid` and frees its slot in the bounded FID table.
    pub fn clunk(&mut self, fid: Fid) -> Result<(), X9VfsError> {
        let idx = self.find_fid(fid).ok_or(X9VfsError::InvalidFid)?;
        self.fids[idx] = FidSlot::EMPTY;
        self.active_fids = self.active_fids.saturating_sub(1);
        self.stats.clunks = self.stats.clunks.saturating_add(1);
        Ok(())
    }

    /// X9 1-RTT compound `Walk + Stat + Read`.
    ///
    /// Walks `components` from `base_fid` into `new_fid`, stats `new_fid`, and
    /// reads up to `count` bytes at `offset`. If `Stat` or `Read` fails and
    /// `new_fid` was newly allocated, `new_fid` is rolled back automatically.
    pub fn walk_stat_read<B: X9VfsBackend>(
        &mut self,
        backend: &B,
        base_fid: Fid,
        new_fid: Fid,
        components: &[&[u8]],
        offset: u64,
        count: usize,
    ) -> Result<WalkStatReadResult, X9VfsError> {
        let allocated_new = new_fid != base_fid;
        let (_walk_st, walk_dentry_hit) =
            self.walk_internal(backend, base_fid, new_fid, components, None)?;

        let (st, stat_dentry_hit) = match self.stat_internal(backend, new_fid) {
            Ok(v) => v,
            Err(e) => {
                if allocated_new {
                    let _ = self.clunk(new_fid);
                }
                return Err(e);
            }
        };

        let (data, dir_cache_hit) = match self.read_internal(backend, new_fid, offset, count) {
            Ok(v) => v,
            Err(e) => {
                if allocated_new {
                    let _ = self.clunk(new_fid);
                }
                return Err(e);
            }
        };

        self.stats.compounds = self.stats.compounds.saturating_add(1);
        Ok(WalkStatReadResult {
            fid: new_fid,
            stat: st,
            data,
            dentry_cache_hit: walk_dentry_hit || stat_dentry_hit,
            dir_cache_hit,
        })
    }
}

impl Default for X9VfsBridge {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;
    use core::cell::Cell;

    struct MockNode {
        stat: X9Stat,
        data: Vec<u8>,
    }

    struct MockBackend {
        nodes: BTreeMap<Vec<u8>, MockNode>,
        stat_calls: Cell<u64>,
        read_calls: Cell<u64>,
        list_calls: Cell<u64>,
        write_calls: Cell<u64>,
    }

    impl MockBackend {
        fn new() -> Self {
            let mut b = Self {
                nodes: BTreeMap::new(),
                stat_calls: Cell::new(0),
                read_calls: Cell::new(0),
                list_calls: Cell::new(0),
                write_calls: Cell::new(0),
            };
            b.add_dir(b"/", 1, b"home\0docs\0");
            b.add_dir(b"/home", 2, b"readme.txt\0secret.txt\0");
            b.add_file(b"/home/readme.txt", 3, b"hello x9 vfs bridge!");
            b.add_file(b"/home/secret.txt", 4, b"top-secret");
            b.add_dir(b"/docs", 5, b"spec.md\0");
            b.add_file(b"/docs/spec.md", 6, b"SXP9 protocol spec");
            b
        }

        fn add_dir(&mut self, path: &[u8], inode: u64, listing: &[u8]) {
            self.nodes.insert(
                path.to_vec(),
                MockNode {
                    stat: X9Stat {
                        inode,
                        kind: DentryKind::Dir,
                        size: listing.len() as u64,
                        mode: 0o755,
                        mtime: 100,
                    },
                    data: listing.to_vec(),
                },
            );
        }

        fn add_file(&mut self, path: &[u8], inode: u64, content: &[u8]) {
            self.nodes.insert(
                path.to_vec(),
                MockNode {
                    stat: X9Stat {
                        inode,
                        kind: DentryKind::File,
                        size: content.len() as u64,
                        mode: 0o644,
                        mtime: 200,
                    },
                    data: content.to_vec(),
                },
            );
        }
    }

    impl X9VfsBackend for MockBackend {
        fn stat_path(&self, path: &[u8]) -> Result<X9Stat, X9VfsError> {
            self.stat_calls.set(self.stat_calls.get() + 1);
            self.nodes
                .get(path)
                .map(|n| n.stat)
                .ok_or(X9VfsError::NotFound)
        }

        fn read_file(
            &self,
            path: &[u8],
            offset: u64,
            max_len: usize,
        ) -> Result<Vec<u8>, X9VfsError> {
            self.read_calls.set(self.read_calls.get() + 1);
            let node = self.nodes.get(path).ok_or(X9VfsError::NotFound)?;
            if node.stat.kind != DentryKind::File {
                return Err(X9VfsError::IsADirectory);
            }
            let start = core::cmp::min(offset as usize, node.data.len());
            let end = core::cmp::min(start.saturating_add(max_len), node.data.len());
            Ok(node.data[start..end].to_vec())
        }

        fn list_dir(&self, path: &[u8], cursor: u64) -> Result<Vec<u8>, X9VfsError> {
            self.list_calls.set(self.list_calls.get() + 1);
            let node = self.nodes.get(path).ok_or(X9VfsError::NotFound)?;
            if node.stat.kind != DentryKind::Dir {
                return Err(X9VfsError::NotADirectory);
            }
            if cursor > 0 {
                return Ok(Vec::new());
            }
            Ok(node.data.clone())
        }

        fn write_file(
            &mut self,
            path: &[u8],
            offset: u64,
            data: &[u8],
        ) -> Result<usize, X9VfsError> {
            self.write_calls.set(self.write_calls.get() + 1);
            let node = self.nodes.get_mut(path).ok_or(X9VfsError::NotFound)?;
            if node.stat.kind != DentryKind::File {
                return Err(X9VfsError::IsADirectory);
            }
            let start = offset as usize;
            let end = start + data.len();
            if end > node.data.len() {
                node.data.resize(end, 0);
            }
            node.data[start..end].copy_from_slice(data);
            node.stat.size = node.data.len() as u64;
            node.stat.mtime += 1;
            Ok(data.len())
        }
    }

    #[test]
    fn attach_walk_stat_read_clunk_uses_dentry_and_dir_caches() {
        let backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        // Attach root (cold miss -> 1 backend stat).
        let root_st = bridge.attach(&backend, 1, b"/", X9Caps::READ_ONLY).unwrap();
        assert_eq!(root_st.inode, 1);
        assert_eq!(backend.stat_calls.get(), 1);
        assert_eq!(bridge.active_fids(), 1);

        // Read directory listing twice: first misses DirCache, second hits DirCache.
        let list1 = bridge.read(&backend, 1, 0, 512).unwrap();
        assert_eq!(list1, b"home\0docs\0");
        assert_eq!(backend.list_calls.get(), 1);

        let list2 = bridge.read(&backend, 1, 0, 512).unwrap();
        assert_eq!(list2, b"home\0docs\0");
        assert_eq!(backend.list_calls.get(), 1);
        assert_eq!(bridge.stats().dir_fast_hits, 1);

        // Walk to /home/readme.txt (cold miss -> 2 backend stats).
        let file_st = bridge
            .walk(&backend, 1, 2, &[b"home", b"readme.txt"])
            .unwrap();
        assert_eq!(file_st.inode, 3);
        assert_eq!(bridge.fid_path(2), Some(&b"/home/readme.txt"[..]));
        assert_eq!(backend.stat_calls.get(), 2);

        // Repeated stat on FID 2 must hit DentryCache with zero backend calls.
        let st_again = bridge.stat(&backend, 2).unwrap();
        assert_eq!(st_again.size, 20);
        assert_eq!(backend.stat_calls.get(), 2);
        assert_eq!(bridge.stats().dentry_fast_hits, 1);

        // Read file slice.
        let slice = bridge.read(&backend, 2, 6, 6).unwrap();
        assert_eq!(slice, b"x9 vfs");

        // Clunk both FIDs.
        bridge.clunk(2).unwrap();
        bridge.clunk(1).unwrap();
        assert_eq!(bridge.active_fids(), 0);
        assert_eq!(bridge.clunk(1), Err(X9VfsError::InvalidFid));
    }

    #[test]
    fn compound_walk_stat_read_executes_in_one_call_and_hits_caches() {
        let backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        bridge.attach(&backend, 10, b"/home", X9Caps::READ_ONLY).unwrap();
        assert_eq!(backend.stat_calls.get(), 1);

        // First compound Walk+Stat+Read on /home/readme.txt:
        // walk populates DentryCache, stat immediately hits DentryCache!
        let res1 = bridge
            .walk_stat_read(&backend, 10, 11, &[b"readme.txt"], 0, 64)
            .unwrap();
        assert_eq!(res1.fid, 11);
        assert_eq!(res1.stat.inode, 3);
        assert_eq!(res1.data, b"hello x9 vfs bridge!");
        assert!(res1.dentry_cache_hit);
        assert!(!res1.dir_cache_hit);
        assert_eq!(backend.stat_calls.get(), 2);

        // Second compound on the same file into a new FID: zero backend stat calls.
        let res2 = bridge
            .walk_stat_read(&backend, 10, 12, &[b"readme.txt"], 0, 5)
            .unwrap();
        assert_eq!(res2.data, b"hello");
        assert!(res2.dentry_cache_hit);
        assert_eq!(backend.stat_calls.get(), 2);
        assert_eq!(bridge.stats().compounds, 2);

        // Compound on a directory populates and then hits DirCache.
        bridge.attach(&backend, 20, b"/", X9Caps::READ_ONLY).unwrap();
        let dir1 = bridge
            .walk_stat_read(&backend, 20, 21, &[b"docs"], 0, 256)
            .unwrap();
        assert_eq!(dir1.data, b"spec.md\0");
        assert!(!dir1.dir_cache_hit);

        let dir2 = bridge
            .walk_stat_read(&backend, 20, 22, &[b"docs"], 0, 256)
            .unwrap();
        assert_eq!(dir2.data, b"spec.md\0");
        assert!(dir2.dir_cache_hit);
    }

    #[test]
    fn path_traversal_and_escape_guards_reject_malicious_inputs() {
        let backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        // Attach rejects relative paths, `..`, NUL, and backslash.
        assert_eq!(
            bridge.attach(&backend, 1, b"home", X9Caps::READ_ONLY),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.attach(&backend, 1, b"/home/../docs", X9Caps::READ_ONLY),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.attach(&backend, 1, b"/home\0evil", X9Caps::READ_ONLY),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.attach(&backend, 1, b"/home\\docs", X9Caps::READ_ONLY),
            Err(X9VfsError::PathTraversal)
        );

        // Attach cleanly to /home and verify Walk cannot traverse out.
        bridge.attach(&backend, 1, b"/home", X9Caps::READ_ONLY).unwrap();
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b".."]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b"../docs/spec.md"]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b"."]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b""]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b"sub/file"]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(
            bridge.walk(&backend, 1, 2, &[b"a\\b"]),
            Err(X9VfsError::PathTraversal)
        );
        assert_eq!(bridge.active_fids(), 1);
        assert!(bridge.stats().traversal_rejects >= 10);
    }

    #[test]
    fn capability_guards_block_readonly_writes_and_invalidate_on_rw_write() {
        let mut backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        // Read-only attach -> Walk inherits READ_ONLY -> Write is denied.
        bridge.attach(&backend, 1, b"/home", X9Caps::READ_ONLY).unwrap();
        bridge.walk(&backend, 1, 2, &[b"readme.txt"]).unwrap();
        assert_eq!(
            bridge.write(&mut backend, 2, 0, b"pwned"),
            Err(X9VfsError::PermissionDenied)
        );
        assert_eq!(backend.write_calls.get(), 0);
        assert_eq!(bridge.stats().cap_rejects, 1);

        // Attempting to escalate caps during walk_with_caps stays clamped to READ_ONLY.
        bridge
            .walk_with_caps(&backend, 1, 3, &[b"readme.txt"], X9Caps::READ_WRITE)
            .unwrap();
        assert_eq!(bridge.fid_caps(3), Some(X9Caps::READ_ONLY));
        assert_eq!(
            bridge.write(&mut backend, 3, 0, b"nope"),
            Err(X9VfsError::PermissionDenied)
        );

        // Read-write attach -> Write succeeds and invalidates DentryCache + DirCache.
        bridge.attach(&backend, 4, b"/home", X9Caps::READ_WRITE).unwrap();
        // Prime DirCache for /home and DentryCache for /home/readme.txt.
        let _ = bridge.read(&backend, 4, 0, 256).unwrap();
        assert_eq!(backend.list_calls.get(), 1);
        bridge.walk(&backend, 4, 5, &[b"readme.txt"]).unwrap();
        let pre_stat_calls = backend.stat_calls.get();

        // Write extends the file from 20 bytes to 25 bytes.
        let written = bridge.write(&mut backend, 5, 20, b"12345").unwrap();
        assert_eq!(written, 5);
        assert_eq!(backend.write_calls.get(), 1);

        // Stat must now miss DentryCache and observe updated size = 25.
        let post_st = bridge.stat(&backend, 5).unwrap();
        assert_eq!(post_st.size, 25);
        assert_eq!(backend.stat_calls.get(), pre_stat_calls + 1);

        // DirCache for /home was invalidated by on_write -> next list hits backend.
        let _ = bridge.read(&backend, 4, 0, 256).unwrap();
        assert_eq!(backend.list_calls.get(), 2);

        // Writing to a directory FID is rejected even with READ_WRITE.
        assert_eq!(
            bridge.write(&mut backend, 4, 0, b"dir-bytes"),
            Err(X9VfsError::IsADirectory)
        );
    }

    #[test]
    fn bounded_fid_table_enforces_max_64_slots_and_reclaims_on_clunk() {
        let backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        for i in 0..MAX_FIDS {
            bridge
                .attach(&backend, (i + 1) as Fid, b"/", X9Caps::READ_ONLY)
                .unwrap();
        }
        assert_eq!(bridge.active_fids(), MAX_FIDS);

        // 65th FID must be rejected with FidTableFull.
        assert_eq!(
            bridge.attach(&backend, 999, b"/", X9Caps::READ_ONLY),
            Err(X9VfsError::FidTableFull)
        );
        // Duplicate FID must be rejected with FidInUse.
        assert_eq!(
            bridge.attach(&backend, 1, b"/", X9Caps::READ_ONLY),
            Err(X9VfsError::FidInUse)
        );
        // NOFID must be rejected.
        assert_eq!(
            bridge.attach(&backend, NOFID, b"/", X9Caps::READ_ONLY),
            Err(X9VfsError::InvalidFid)
        );

        // Clunk one slot and confirm reuse succeeds.
        bridge.clunk(32).unwrap();
        assert_eq!(bridge.active_fids(), MAX_FIDS - 1);
        bridge
            .attach(&backend, 999, b"/home", X9Caps::READ_ONLY)
            .unwrap();
        assert_eq!(bridge.active_fids(), MAX_FIDS);
    }

    #[test]
    fn negative_dentry_cache_and_compound_rollback_on_failure() {
        let backend = MockBackend::new();
        let mut bridge = X9VfsBridge::new();

        // Attach with STAT only (no READ) to verify compound rollback on Read failure.
        bridge.attach(&backend, 1, b"/home", X9Caps::STAT).unwrap();
        let err = bridge.walk_stat_read(&backend, 1, 2, &[b"readme.txt"], 0, 16);
        assert_eq!(err, Err(X9VfsError::PermissionDenied));
        // FID 2 must have been rolled back so no slot leaked.
        assert_eq!(bridge.active_fids(), 1);
        assert_eq!(bridge.fid_path(2), None);

        // Missing path caches negative dentry so repeated lookup avoids backend.
        let calls_before = backend.stat_calls.get();
        assert_eq!(
            bridge.walk(&backend, 1, 3, &[b"does_not_exist.txt"]),
            Err(X9VfsError::NotFound)
        );
        assert_eq!(backend.stat_calls.get(), calls_before + 1);
        assert_eq!(
            bridge.walk(&backend, 1, 3, &[b"does_not_exist.txt"]),
            Err(X9VfsError::NotFound)
        );
        assert_eq!(backend.stat_calls.get(), calls_before + 1);
        assert_eq!(bridge.stats().dentry_negative_hits, 1);

        // Oversized I/O request is rejected cleanly.
        bridge.attach(&backend, 4, b"/home", X9Caps::READ_ONLY).unwrap();
        bridge.walk(&backend, 4, 5, &[b"readme.txt"]).unwrap();
        assert_eq!(
            bridge.read(&backend, 5, 0, MAX_IO_BYTES + 1),
            Err(X9VfsError::IoTooLarge)
        );
        let too_many: Vec<&[u8]> = vec![b"a"; MAX_WALK_COMPONENTS + 1];
        assert_eq!(
            bridge.walk(&backend, 4, 6, &too_many),
            Err(X9VfsError::TooManyWalkComponents)
        );
    }
}
