// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite Personal Watchlist, Continue Watching shelf, and Series Up-Next resolver.
//!
//! Pure `#![no_std]` + `alloc` module: compiles into Brootlite (`x86_64-sex-app.json`)
//! and is directly host-testable via `rustc --test --edition 2021 apps/brootlite/src/watchlist.rs`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Completion threshold (92%) at or above which an item is automatically dropped
/// from the Continue Watching shelf (aligned with Qupid's `WATCHED_THRESHOLD_PCT`).
pub const WATCHED_COMPLETE_PCT: u64 = 92;

/// Maximum number of personal watchlist entries kept in memory.
pub const MAX_WATCHLIST_ENTRIES: usize = 512;

/// Maximum number of Continue Watching entries kept in memory.
pub const MAX_CONTINUE_WATCHING: usize = 128;

/// Content category for a watchlist or continue-watching entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchMediaKind {
    Movie,
    Series,
    Channel,
    Other,
}

/// An item saved in the user's personal Brootlite Watchlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchlistItem {
    pub id: String,
    pub title: String,
    pub kind: WatchMediaKind,
    pub poster_url: Option<String>,
    pub added_at_ms: u64,
}

/// A partially watched title shown on the Continue Watching shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinueWatchingEntry {
    pub id: String,
    pub title: String,
    pub kind: WatchMediaKind,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub last_watched_ms: u64,
}

impl ContinueWatchingEntry {
    /// Returns true when playback has reached or exceeded `WATCHED_COMPLETE_PCT` (92%).
    pub fn is_completed(&self) -> bool {
        is_watched_complete(self.position_ms, self.duration_ms)
    }

    /// Integer completion percentage clamped to `0..=100`.
    pub fn progress_pct(&self) -> u8 {
        if self.duration_ms == 0 {
            return 0;
        }
        let pct = ((self.position_ms as u128) * 100) / (self.duration_ms as u128);
        if pct >= 100 {
            100
        } else {
            pct as u8
        }
    }

    /// Remaining playback time in milliseconds.
    pub fn remaining_ms(&self) -> u64 {
        self.duration_ms.saturating_sub(self.position_ms)
    }
}

/// 1-based season/episode coordinate for episodic series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpisodeRef {
    pub season: u32,
    pub episode: u32,
}

/// Resolved next-episode handoff payload ready for seamless binge launch into Qupid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpNextHandoff {
    pub series_id: String,
    pub title: String,
    pub next: EpisodeRef,
    /// Stremio v3 canonical video identifier (`"<series_id>:<season>:<episode>"`).
    pub stremio_video_id: String,
}

/// Returns true when `position_ms` is at or above `WATCHED_COMPLETE_PCT` (92%) of `duration_ms`.
pub const fn is_watched_complete(position_ms: u64, duration_ms: u64) -> bool {
    duration_ms > 0
        && (position_ms as u128) * 100 >= (duration_ms as u128) * (WATCHED_COMPLETE_PCT as u128)
}

/// Resolves the next episode after `(season, episode)` given 1-based `season_lengths`
/// (where `season_lengths[s - 1]` is the episode count of season `s`).
///
/// - Advances `(season, episode + 1)` within the same season.
/// - Rolls over to `(next_non_empty_season, 1)` at a season finale.
/// - Returns `None` on invalid coordinates or after the series finale.
pub fn next_episode(season: u32, episode: u32, season_lengths: &[u32]) -> Option<EpisodeRef> {
    if season == 0 || episode == 0 {
        return None;
    }
    let season_idx = (season - 1) as usize;
    let cur_len = *season_lengths.get(season_idx)?;
    if cur_len == 0 || episode > cur_len {
        return None;
    }
    if episode < cur_len {
        return Some(EpisodeRef {
            season,
            episode: episode + 1,
        });
    }
    // Season finale: advance to the first subsequent season that has >= 1 episode.
    let mut next_idx = season_idx + 1;
    while next_idx < season_lengths.len() {
        if season_lengths[next_idx] > 0 {
            return Some(EpisodeRef {
                season: (next_idx + 1) as u32,
                episode: 1,
            });
        }
        next_idx += 1;
    }
    None
}

/// Unified Brootlite Watchlist + Continue Watching + Up-Next store.
#[derive(Clone, Debug)]
pub struct WatchlistStore {
    watchlist: Vec<WatchlistItem>,
    continue_watching: Vec<ContinueWatchingEntry>,
}

impl Default for WatchlistStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchlistStore {
    pub fn new() -> Self {
        Self {
            watchlist: Vec::new(),
            continue_watching: Vec::new(),
        }
    }

    // -------------------------------------------------------------------------
    // Personal Watchlist
    // -------------------------------------------------------------------------

    /// Adds an item to the personal watchlist if not already present.
    /// Returns `true` if inserted, `false` if duplicate or at capacity.
    pub fn add(&mut self, item: WatchlistItem) -> bool {
        if self.contains(&item.id) {
            return false;
        }
        if self.watchlist.len() >= MAX_WATCHLIST_ENTRIES {
            return false;
        }
        self.watchlist.push(item);
        true
    }

    /// Removes an item by `id` from the personal watchlist.
    pub fn remove(&mut self, id: &str) -> bool {
        if let Some(pos) = self.watchlist.iter().position(|it| it.id == id) {
            self.watchlist.remove(pos);
            true
        } else {
            false
        }
    }

    /// Returns true if `id` is present in the personal watchlist.
    pub fn contains(&self, id: &str) -> bool {
        self.watchlist.iter().any(|it| it.id == id)
    }

    pub fn len(&self) -> usize {
        self.watchlist.len()
    }

    pub fn is_empty(&self) -> bool {
        self.watchlist.is_empty()
    }

    /// Returns all watchlist items sorted by `added_at_ms` descending
    /// (most recently added first, tie-broken deterministically by `id`).
    pub fn list_by_added(&self) -> Vec<&WatchlistItem> {
        let mut out: Vec<&WatchlistItem> = self.watchlist.iter().collect();
        out.sort_by(|a, b| {
            b.added_at_ms
                .cmp(&a.added_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    // -------------------------------------------------------------------------
    // Continue Watching shelf
    // -------------------------------------------------------------------------

    /// Records or updates playback progress for a title.
    ///
    /// If progress is `>= 92%` (`WATCHED_COMPLETE_PCT`), the item is automatically
    /// dropped from the Continue Watching shelf and this method returns `false`.
    /// Otherwise the item is stored/updated and returns `true`.
    pub fn record_progress(&mut self, entry: ContinueWatchingEntry) -> bool {
        if entry.is_completed() {
            self.remove_continue_watching(&entry.id);
            return false;
        }
        if let Some(existing) = self
            .continue_watching
            .iter_mut()
            .find(|e| e.id == entry.id)
        {
            *existing = entry;
            return true;
        }
        if self.continue_watching.len() >= MAX_CONTINUE_WATCHING {
            if let Some((oldest_idx, _)) = self
                .continue_watching
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_watched_ms)
            {
                self.continue_watching.remove(oldest_idx);
            }
        }
        self.continue_watching.push(entry);
        true
    }

    /// Removes a specific title from the Continue Watching shelf.
    pub fn remove_continue_watching(&mut self, id: &str) -> bool {
        if let Some(pos) = self.continue_watching.iter().position(|e| e.id == id) {
            self.continue_watching.remove(pos);
            true
        } else {
            false
        }
    }

    /// Returns the Continue Watching shelf sorted by `last_watched_ms` descending,
    /// excluding any entries that have reached `>= 92%` completion.
    pub fn continue_watching(&self) -> Vec<&ContinueWatchingEntry> {
        let mut out: Vec<&ContinueWatchingEntry> = self
            .continue_watching
            .iter()
            .filter(|e| !e.is_completed())
            .collect();
        out.sort_by(|a, b| {
            b.last_watched_ms
                .cmp(&a.last_watched_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    // -------------------------------------------------------------------------
    // Series Up-Next resolver
    // -------------------------------------------------------------------------

    /// Resolves the next episode after `(season, episode)` using `season_lengths`.
    pub fn next_episode(
        season: u32,
        episode: u32,
        season_lengths: &[u32],
    ) -> Option<EpisodeRef> {
        next_episode(season, episode, season_lengths)
    }

    /// Builds a Qupid/Stremio binge handoff target for the next episode of a series.
    pub fn resolve_up_next(
        &self,
        series_id: &str,
        title: &str,
        season: u32,
        episode: u32,
        season_lengths: &[u32],
    ) -> Option<UpNextHandoff> {
        let next = next_episode(season, episode, season_lengths)?;
        let stremio_video_id = format!("{}:{}:{}", series_id, next.season, next.episode);
        Some(UpNextHandoff {
            series_id: String::from(series_id),
            title: String::from(title),
            next,
            stremio_video_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(id: &str, title: &str, added_at_ms: u64) -> WatchlistItem {
        WatchlistItem {
            id: String::from(id),
            title: String::from(title),
            kind: WatchMediaKind::Movie,
            poster_url: None,
            added_at_ms,
        }
    }

    fn mk_progress(
        id: &str,
        title: &str,
        position_ms: u64,
        duration_ms: u64,
        last_watched_ms: u64,
    ) -> ContinueWatchingEntry {
        ContinueWatchingEntry {
            id: String::from(id),
            title: String::from(title),
            kind: WatchMediaKind::Movie,
            season: None,
            episode: None,
            position_ms,
            duration_ms,
            last_watched_ms,
        }
    }

    #[test]
    fn watchlist_add_remove_contains_and_list_by_added() {
        let mut store = WatchlistStore::new();
        assert!(store.is_empty());

        assert!(store.add(mk_item("tt001", "Alpha", 1_000)));
        assert!(store.add(mk_item("tt002", "Beta", 3_000)));
        assert!(store.add(mk_item("tt003", "Gamma", 2_000)));
        // Duplicate add is rejected.
        assert!(!store.add(mk_item("tt002", "Beta Dup", 9_000)));

        assert_eq!(store.len(), 3);
        assert!(store.contains("tt001"));
        assert!(store.contains("tt002"));
        assert!(!store.contains("tt999"));

        let ordered: Vec<&str> = store
            .list_by_added()
            .into_iter()
            .map(|it| it.id.as_str())
            .collect();
        assert_eq!(ordered, alloc::vec!["tt002", "tt003", "tt001"]);

        assert!(store.remove("tt003"));
        assert!(!store.remove("tt003"));
        assert!(!store.contains("tt003"));
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn continue_watching_sorts_by_recency_and_drops_at_92_percent() {
        let mut store = WatchlistStore::new();

        // 50% watched at t=1000
        assert!(store.record_progress(mk_progress("m1", "Film One", 500_000, 1_000_000, 1_000)));
        // 91.9% watched at t=2000 -> still on shelf
        assert!(store.record_progress(mk_progress("m2", "Film Two", 919_000, 1_000_000, 2_000)));
        // 20% watched at t=3000 -> most recent
        assert!(store.record_progress(mk_progress("m3", "Film Three", 200_000, 1_000_000, 3_000)));

        let shelf: Vec<&str> = store
            .continue_watching()
            .into_iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(shelf, alloc::vec!["m3", "m2", "m1"]);

        // Reaching exact 92% automatically drops m2 from Continue Watching.
        assert!(!store.record_progress(mk_progress("m2", "Film Two", 920_000, 1_000_000, 4_000)));
        // Updating m1 to t=5000 moves it to the front.
        assert!(store.record_progress(mk_progress("m1", "Film One", 600_000, 1_000_000, 5_000)));

        let shelf_after: Vec<&str> = store
            .continue_watching()
            .into_iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(shelf_after, alloc::vec!["m1", "m3"]);
        assert_eq!(store.continue_watching()[0].progress_pct(), 60);
    }

    #[test]
    fn series_next_episode_resolver_and_qupid_handoff() {
        let lengths = [10, 8, 0, 6];

        // Mid-season advance.
        assert_eq!(
            WatchlistStore::next_episode(1, 3, &lengths),
            Some(EpisodeRef {
                season: 1,
                episode: 4
            })
        );

        // Season 1 finale -> Season 2 Episode 1.
        assert_eq!(
            WatchlistStore::next_episode(1, 10, &lengths),
            Some(EpisodeRef {
                season: 2,
                episode: 1
            })
        );

        // Season 2 finale skips empty Season 3 -> Season 4 Episode 1.
        assert_eq!(
            WatchlistStore::next_episode(2, 8, &lengths),
            Some(EpisodeRef {
                season: 4,
                episode: 1
            })
        );

        // Series finale -> None.
        assert_eq!(WatchlistStore::next_episode(4, 6, &lengths), None);

        // Out-of-range / invalid coordinates -> None.
        assert_eq!(WatchlistStore::next_episode(0, 1, &lengths), None);
        assert_eq!(WatchlistStore::next_episode(1, 0, &lengths), None);
        assert_eq!(WatchlistStore::next_episode(1, 11, &lengths), None);
        assert_eq!(WatchlistStore::next_episode(5, 1, &lengths), None);

        // Seamless Qupid binge handoff payload.
        let store = WatchlistStore::new();
        let handoff = store
            .resolve_up_next("tt0903747", "Breaking Bad", 1, 7, &[7, 13])
            .expect("next season handoff");
        assert_eq!(
            handoff.next,
            EpisodeRef {
                season: 2,
                episode: 1
            }
        );
        assert_eq!(handoff.stremio_video_id, "tt0903747:2:1");
    }
}
