// SPDX-License-Identifier: GPL-3.0-only
//! macOS-grade Trash / Recycle Bin with instant undo for `sexfiles`.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions):
//! - Records each trashed item's unique [`TrashId`], original path, byte size,
//!   deletion timestamp (milliseconds), and directory flag.
//! - Supports `move_to_trash`, instant `restore(id)` (and `undo_last`) with
//!   macOS-style conflict suffix generation (`name (restored N).ext`) when the
//!   original path is occupied.
//! - Supports age-based expiry (`purge_expired(now_ms, max_age_ms)`, default
//!   30 days), quota-driven oldest-first eviction (`enforce_quota`), single
//!   permanent deletion, and `empty_all`.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Default trash retention window: 30 days in milliseconds.
pub const DEFAULT_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
/// Default trash byte quota: 1 GiB.
pub const DEFAULT_QUOTA_BYTES: u64 = 1024 * 1024 * 1024;
/// Maximum allowed byte length for a tracked original path.
pub const MAX_TRASH_PATH_LEN: usize = 4096;
/// Maximum numbered conflict suffix attempts (`(restored 1)` .. `N`).
pub const MAX_CONFLICT_SUFFIX_ATTEMPTS: u32 = 10_000;

/// Unique monotonically assigned identifier for a trashed item.
pub type TrashId = u64;

/// Metadata record for a single item currently held in [`TrashBin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashEntry {
    pub id: TrashId,
    pub original_path: String,
    pub size_bytes: u64,
    pub deleted_at_ms: u64,
    pub is_dir: bool,
}

/// Resolution result returned by [`TrashBin::restore`] and [`TrashBin::undo_last`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestorePlan {
    pub entry: TrashEntry,
    pub target_path: String,
    pub renamed_for_conflict: bool,
}

/// Errors returned by [`TrashBin`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrashError {
    /// Path is empty, exceeds [`MAX_TRASH_PATH_LEN`], contains NUL, or contains `..`.
    InvalidPath,
    /// No trashed item exists with the requested [`TrashId`] (or bin is empty).
    NotFound,
    /// All conflict-resolution suffixes up to [`MAX_CONFLICT_SUFFIX_ATTEMPTS`] are occupied.
    ConflictLimitExceeded,
    /// Monotonic ID space was exhausted.
    IdExhausted,
}

/// Cumulative telemetry counters for a [`TrashBin`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrashStats {
    pub item_count: usize,
    pub total_bytes: u64,
    pub quota_bytes: u64,
    pub total_evicted: u64,
    pub total_purged_expired: u64,
    pub total_restored: u64,
}

/// In-memory Trash / Recycle Bin index with instant undo, expiry, and quota eviction.
#[derive(Clone, Debug)]
pub struct TrashBin {
    next_id: TrashId,
    quota_bytes: u64,
    max_age_ms: u64,
    entries: BTreeMap<TrashId, TrashEntry>,
    total_bytes: u64,
    total_evicted: u64,
    total_purged_expired: u64,
    total_restored: u64,
}

impl Default for TrashBin {
    fn default() -> Self {
        Self::new(DEFAULT_QUOTA_BYTES)
    }
}

impl TrashBin {
    /// Creates a new empty [`TrashBin`] with the given byte quota and default
    /// 30-day retention window ([`DEFAULT_MAX_AGE_MS`]).
    pub fn new(quota_bytes: u64) -> Self {
        Self::with_policy(quota_bytes, DEFAULT_MAX_AGE_MS)
    }

    /// Creates a new empty [`TrashBin`] with explicit byte quota and retention age.
    pub fn with_policy(quota_bytes: u64, max_age_ms: u64) -> Self {
        Self {
            next_id: 1,
            quota_bytes,
            max_age_ms,
            entries: BTreeMap::new(),
            total_bytes: 0,
            total_evicted: 0,
            total_purged_expired: 0,
            total_restored: 0,
        }
    }

    /// Configured quota in bytes.
    pub fn quota_bytes(&self) -> u64 {
        self.quota_bytes
    }

    /// Updates the configured byte quota. Call [`Self::enforce_quota`] to evict excess items.
    pub fn set_quota_bytes(&mut self, quota_bytes: u64) {
        self.quota_bytes = quota_bytes;
    }

    /// Configured default maximum age in milliseconds.
    pub fn max_age_ms(&self) -> u64 {
        self.max_age_ms
    }

    /// Updates the default maximum age in milliseconds.
    pub fn set_max_age_ms(&mut self, max_age_ms: u64) {
        self.max_age_ms = max_age_ms;
    }

    /// Number of items currently in the trash.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the trash contains no items.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Total bytes accounted for by all items currently in the trash.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Returns a snapshot of current trash statistics.
    pub fn stats(&self) -> TrashStats {
        TrashStats {
            item_count: self.entries.len(),
            total_bytes: self.total_bytes,
            quota_bytes: self.quota_bytes,
            total_evicted: self.total_evicted,
            total_purged_expired: self.total_purged_expired,
            total_restored: self.total_restored,
        }
    }

    /// Looks up a trashed entry by [`TrashId`].
    pub fn get(&self, id: TrashId) -> Option<&TrashEntry> {
        self.entries.get(&id)
    }

    /// Lists all trashed items ordered newest-first by `(deleted_at_ms, id)`.
    pub fn list_recent(&self) -> Vec<&TrashEntry> {
        let mut items: Vec<&TrashEntry> = self.entries.values().collect();
        items.sort_by(|a, b| {
            b.deleted_at_ms
                .cmp(&a.deleted_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        items
    }

    /// Lists all trashed items ordered oldest-first by `(deleted_at_ms, id)`.
    pub fn list_oldest_first(&self) -> Vec<&TrashEntry> {
        let mut items: Vec<&TrashEntry> = self.entries.values().collect();
        items.sort_by(|a, b| {
            a.deleted_at_ms
                .cmp(&b.deleted_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        items
    }

    /// Records a deleted file or directory in the trash bin and returns its unique [`TrashId`].
    pub fn move_to_trash(
        &mut self,
        original_path: &str,
        size_bytes: u64,
        deleted_at_ms: u64,
        is_dir: bool,
    ) -> Result<TrashId, TrashError> {
        validate_original_path(original_path)?;
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).ok_or(TrashError::IdExhausted)?;

        let entry = TrashEntry {
            id,
            original_path: String::from(original_path),
            size_bytes,
            deleted_at_ms,
            is_dir,
        };
        self.entries.insert(id, entry);
        self.total_bytes = self.total_bytes.saturating_add(size_bytes);
        Ok(id)
    }

    /// Restores a trashed item by [`TrashId`] to its original path, or to a
    /// conflict-suffixed path if `path_occupied` reports that the original path
    /// is currently taken.
    ///
    /// On error (such as [`TrashError::ConflictLimitExceeded`]), the item
    /// remains intact in the trash bin.
    pub fn restore<F>(
        &mut self,
        id: TrashId,
        mut path_occupied: F,
    ) -> Result<RestorePlan, TrashError>
    where
        F: FnMut(&str) -> bool,
    {
        let original_path = self
            .entries
            .get(&id)
            .ok_or(TrashError::NotFound)?
            .original_path
            .as_str();

        let (target_path, renamed_for_conflict) =
            resolve_restore_path(original_path, &mut path_occupied)?;

        let entry = self.entries.remove(&id).ok_or(TrashError::NotFound)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
        self.total_restored = self.total_restored.saturating_add(1);

        Ok(RestorePlan {
            entry,
            target_path,
            renamed_for_conflict,
        })
    }

    /// Instant macOS-style Cmd+Z undo: restores the most recently trashed item
    /// (highest `(deleted_at_ms, id)`).
    pub fn undo_last<F>(&mut self, path_occupied: F) -> Result<RestorePlan, TrashError>
    where
        F: FnMut(&str) -> bool,
    {
        let last_id = self
            .entries
            .values()
            .max_by(|a, b| {
                a.deleted_at_ms
                    .cmp(&b.deleted_at_ms)
                    .then_with(|| a.id.cmp(&b.id))
            })
            .map(|e| e.id)
            .ok_or(TrashError::NotFound)?;

        self.restore(last_id, path_occupied)
    }

    /// Permanently removes a single item from the trash without restoring it.
    pub fn delete_permanently(&mut self, id: TrashId) -> Option<TrashEntry> {
        let entry = self.entries.remove(&id)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
        Some(entry)
    }

    /// Purges all items whose age `now_ms - deleted_at_ms >= max_age_ms`.
    ///
    /// Items with `deleted_at_ms > now_ms` (clock regression) are preserved.
    /// Returns the purged entries sorted oldest-first.
    pub fn purge_expired(&mut self, now_ms: u64, max_age_ms: u64) -> Vec<TrashEntry> {
        let expired_ids: Vec<TrashId> = self
            .entries
            .values()
            .filter(|e| now_ms >= e.deleted_at_ms && (now_ms - e.deleted_at_ms) >= max_age_ms)
            .map(|e| e.id)
            .collect();

        let mut purged = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(entry) = self.entries.remove(&id) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
                self.total_purged_expired = self.total_purged_expired.saturating_add(1);
                purged.push(entry);
            }
        }
        purged.sort_by(|a, b| {
            a.deleted_at_ms
                .cmp(&b.deleted_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        purged
    }

    /// Convenience wrapper calling [`Self::purge_expired`] with the bin's
    /// configured [`Self::max_age_ms`] (default 30 days).
    pub fn purge_expired_default(&mut self, now_ms: u64) -> Vec<TrashEntry> {
        self.purge_expired(now_ms, self.max_age_ms)
    }

    /// Evicts oldest items first (ordered by `(deleted_at_ms, id)`) until
    /// `total_bytes <= quota_bytes` or the bin is empty.
    ///
    /// Returns the evicted entries in eviction order (oldest-first).
    pub fn enforce_quota(&mut self) -> Vec<TrashEntry> {
        if self.total_bytes <= self.quota_bytes {
            return Vec::new();
        }

        let mut order: Vec<(u64, TrashId)> = self
            .entries
            .values()
            .map(|e| (e.deleted_at_ms, e.id))
            .collect();
        order.sort_unstable();

        let mut evicted = Vec::new();
        for (_, id) in order {
            if self.total_bytes <= self.quota_bytes {
                break;
            }
            if let Some(entry) = self.entries.remove(&id) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
                self.total_evicted = self.total_evicted.saturating_add(1);
                evicted.push(entry);
            }
        }
        evicted
    }

    /// Empties the entire trash bin, returning all removed entries sorted oldest-first.
    pub fn empty_all(&mut self) -> Vec<TrashEntry> {
        let mut removed: Vec<TrashEntry> = Vec::with_capacity(self.entries.len());
        let ids: Vec<TrashId> = self.entries.keys().copied().collect();
        for id in ids {
            if let Some(entry) = self.entries.remove(&id) {
                removed.push(entry);
            }
        }
        self.total_bytes = 0;
        removed.sort_by(|a, b| {
            a.deleted_at_ms
                .cmp(&b.deleted_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        removed
    }
}

/// Validates that an original path is safe to store in the trash index.
fn validate_original_path(path: &str) -> Result<(), TrashError> {
    if path.is_empty() || path.len() > MAX_TRASH_PATH_LEN {
        return Err(TrashError::InvalidPath);
    }
    if path.as_bytes().contains(&0) {
        return Err(TrashError::InvalidPath);
    }
    for segment in path.split('/') {
        if segment == ".." {
            return Err(TrashError::InvalidPath);
        }
    }
    Ok(())
}

/// Resolves a destination restore path, appending ` (restored N)` before the
/// file extension if the original path is occupied.
fn resolve_restore_path<F>(
    original_path: &str,
    path_occupied: &mut F,
) -> Result<(String, bool), TrashError>
where
    F: FnMut(&str) -> bool,
{
    if !path_occupied(original_path) {
        return Ok((String::from(original_path), false));
    }

    let trimmed = original_path.trim_end_matches('/');
    let base_path = if trimmed.is_empty() {
        original_path
    } else {
        trimmed
    };

    let (dir_prefix, file_name) = match base_path.rfind('/') {
        Some(idx) => (&base_path[..=idx], &base_path[idx + 1..]),
        None => ("", base_path),
    };

    let (stem, ext) = split_stem_ext(file_name);

    for attempt in 1..=MAX_CONFLICT_SUFFIX_ATTEMPTS {
        let candidate = if ext.is_empty() {
            format!("{}{} (restored {})", dir_prefix, stem, attempt)
        } else {
            format!("{}{} (restored {}).{}", dir_prefix, stem, attempt, ext)
        };
        if !path_occupied(&candidate) {
            return Ok((candidate, true));
        }
    }

    Err(TrashError::ConflictLimitExceeded)
}

/// Splits a filename into `(stem, ext)` while preserving dotfiles (e.g. `.bashrc`
/// has stem `".bashrc"` and empty extension).
fn split_stem_ext(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        // Leading dot only (`.gitignore`) or trailing dot (`file.`) -> no extension.
        Some(dot) if dot > 0 && dot + 1 < file_name.len() => {
            (&file_name[..dot], &file_name[dot + 1..])
        }
        _ => (file_name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeSet;

    #[test]
    fn move_and_instant_restore_without_conflict() {
        let mut bin = TrashBin::new(1024 * 1024);
        let id1 = bin
            .move_to_trash("/Users/alice/report.pdf", 4096, 1_000, false)
            .unwrap();
        let id2 = bin
            .move_to_trash("/Users/alice/photos", 8192, 2_000, true)
            .unwrap();

        assert_eq!(bin.len(), 2);
        assert_eq!(bin.total_bytes(), 12_288);
        assert_eq!(bin.get(id1).unwrap().original_path, "/Users/alice/report.pdf");

        let plan = bin.restore(id1, |_| false).unwrap();
        assert_eq!(plan.target_path, "/Users/alice/report.pdf");
        assert!(!plan.renamed_for_conflict);
        assert_eq!(plan.entry.size_bytes, 4096);
        assert_eq!(bin.len(), 1);
        assert_eq!(bin.total_bytes(), 8192);

        // Instant Cmd+Z undo restores the remaining most-recent item.
        let undo = bin.undo_last(|_| false).unwrap();
        assert_eq!(undo.entry.id, id2);
        assert_eq!(undo.target_path, "/Users/alice/photos");
        assert!(undo.entry.is_dir);
        assert!(bin.is_empty());
        assert_eq!(bin.stats().total_restored, 2);
    }

    #[test]
    fn restore_generates_conflict_suffix_preserving_extensions_and_dotfiles() {
        let mut bin = TrashBin::new(1024 * 1024);
        let id_pdf = bin
            .move_to_trash("/docs/notes.pdf", 512, 100, false)
            .unwrap();
        let id_dot = bin
            .move_to_trash("/home/alice/.bashrc", 256, 200, false)
            .unwrap();
        let id_plain = bin
            .move_to_trash("/home/alice/README", 128, 300, false)
            .unwrap();

        let mut occupied = BTreeSet::new();
        occupied.insert(String::from("/docs/notes.pdf"));
        occupied.insert(String::from("/docs/notes (restored 1).pdf"));
        occupied.insert(String::from("/home/alice/.bashrc"));
        occupied.insert(String::from("/home/alice/README"));

        let plan_pdf = bin.restore(id_pdf, |p| occupied.contains(p)).unwrap();
        assert_eq!(plan_pdf.target_path, "/docs/notes (restored 2).pdf");
        assert!(plan_pdf.renamed_for_conflict);

        let plan_dot = bin.restore(id_dot, |p| occupied.contains(p)).unwrap();
        assert_eq!(plan_dot.target_path, "/home/alice/.bashrc (restored 1)");
        assert!(plan_dot.renamed_for_conflict);

        let plan_plain = bin.restore(id_plain, |p| occupied.contains(p)).unwrap();
        assert_eq!(plan_plain.target_path, "/home/alice/README (restored 1)");
        assert!(plan_plain.renamed_for_conflict);
    }

    #[test]
    fn purge_expired_respects_30_day_default_and_clock_skew() {
        let mut bin = TrashBin::new(1024 * 1024);
        let t0: u64 = 10_000_000;
        let old_id = bin.move_to_trash("/tmp/old.bin", 1000, t0, false).unwrap();
        let fresh_id = bin
            .move_to_trash("/tmp/fresh.bin", 2000, t0 + 1_000, false)
            .unwrap();
        let future_id = bin
            .move_to_trash("/tmp/future.bin", 3000, t0 + DEFAULT_MAX_AGE_MS + 5_000, false)
            .unwrap();

        // Exactly 30 days after t0: old_id expires, fresh_id (29d23h59m59s) and future_id stay.
        let now = t0 + DEFAULT_MAX_AGE_MS;
        let purged = bin.purge_expired_default(now);
        assert_eq!(purged.len(), 1);
        assert_eq!(purged[0].id, old_id);
        assert_eq!(bin.len(), 2);
        assert!(bin.get(fresh_id).is_some());
        assert!(bin.get(future_id).is_some());
        assert_eq!(bin.total_bytes(), 5000);
        assert_eq!(bin.stats().total_purged_expired, 1);
    }

    #[test]
    fn enforce_quota_evicts_oldest_first_and_empty_all_clears_bin() {
        let mut bin = TrashBin::new(1000);
        // Deliberately insert out-of-order timestamps to verify timestamp ordering.
        let id_mid = bin.move_to_trash("/a/mid", 400, 200, false).unwrap();
        let id_old = bin.move_to_trash("/a/old", 500, 100, false).unwrap();
        let id_new = bin.move_to_trash("/a/new", 400, 300, false).unwrap();
        assert_eq!(bin.total_bytes(), 1300);

        // Need to drop at least 300 bytes -> evicts id_old (500 bytes), leaving 800 <= 1000.
        let evicted = bin.enforce_quota();
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].id, id_old);
        assert_eq!(bin.total_bytes(), 800);
        assert!(bin.get(id_mid).is_some());
        assert!(bin.get(id_new).is_some());
        assert_eq!(bin.stats().total_evicted, 1);

        // Lower quota to 400 -> evicts id_mid next.
        bin.set_quota_bytes(400);
        let evicted2 = bin.enforce_quota();
        assert_eq!(evicted2.len(), 1);
        assert_eq!(evicted2[0].id, id_mid);
        assert_eq!(bin.total_bytes(), 400);

        // Empty all remaining items.
        let emptied = bin.empty_all();
        assert_eq!(emptied.len(), 1);
        assert_eq!(emptied[0].id, id_new);
        assert!(bin.is_empty());
        assert_eq!(bin.total_bytes(), 0);
    }

    #[test]
    fn rejects_invalid_paths_and_preserves_entry_on_conflict_overflow() {
        let mut bin = TrashBin::new(4096);
        assert_eq!(
            bin.move_to_trash("", 10, 1, false),
            Err(TrashError::InvalidPath)
        );
        assert_eq!(
            bin.move_to_trash("/a/../secret", 10, 1, false),
            Err(TrashError::InvalidPath)
        );
        assert_eq!(
            bin.move_to_trash("/a/bad\0name", 10, 1, false),
            Err(TrashError::InvalidPath)
        );

        let id = bin.move_to_trash("/a/stuck.txt", 100, 1, false).unwrap();
        assert_eq!(
            bin.restore(id, |_| true),
            Err(TrashError::ConflictLimitExceeded)
        );
        // Entry must remain in trash after a failed restore.
        assert_eq!(bin.len(), 1);
        assert_eq!(bin.total_bytes(), 100);
    }
}
