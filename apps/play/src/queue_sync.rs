// SPDX-License-Identifier: GPL-3.0-only
//! Qupid unified playback queue, resume store, chapter index, and A/V sync controller.
//!
//! Designed as a pure `#![no_std]` + `alloc` engine so it compiles cleanly into
//! Qupid (`x86_64-sex-app.json`) and is also directly host-testable via `rustc --test`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Minimum playback position (5 seconds) required before a resume point is stored
/// or restored. Starting a title near the beginning always plays from 0 ms.
pub const MIN_RESUME_MS: u64 = 5_000;

/// Completion threshold (92%) at or above which an item is automatically marked
/// watched and its resume point is cleared.
pub const WATCHED_THRESHOLD_PCT: u64 = 92;

/// Lip-sync tolerance (±22 ms) between video PTS and audio PTS.
pub const LIP_SYNC_TOLERANCE_MS: i64 = 22;

/// Maximum number of resume/watched records retained in memory (bounded LRU).
pub const MAX_RESUME_ENTRIES: usize = 256;

/// Repeat mode for [`PlaybackQueue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    One,
    All,
}

/// Origin of a queued media item in Qupid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueSource {
    LocalFile(String),
    HttpUrl(String),
    BrootliteStream {
        url: String,
        addon: String,
        resolution: String,
    },
}

impl QueueSource {
    /// Returns the underlying path or URL string for playback.
    pub fn uri(&self) -> &str {
        match self {
            QueueSource::LocalFile(p) => p.as_str(),
            QueueSource::HttpUrl(u) => u.as_str(),
            QueueSource::BrootliteStream { url, .. } => url.as_str(),
        }
    }

    pub fn is_brootlite(&self) -> bool {
        matches!(self, QueueSource::BrootliteStream { .. })
    }
}

/// A single playable entry in Qupid's unified playback queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueItem {
    pub id: String,
    pub title: String,
    pub source: QueueSource,
    pub duration_ms: u64,
    pub subtitle_path: Option<String>,
}

/// Unified Up Next / shuffle / repeat playback queue with Brootlite stream handoff.
#[derive(Clone, Debug)]
pub struct PlaybackQueue {
    items: Vec<QueueItem>,
    /// Indices into `items` representing the active play order (identity when
    /// shuffle is off, Fisher-Yates permutation when shuffle is on).
    order: Vec<usize>,
    /// Current cursor inside `order`.
    cursor: Option<usize>,
    shuffle: bool,
    shuffle_seed: u64,
    repeat: RepeatMode,
}

impl Default for PlaybackQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackQueue {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            order: Vec::new(),
            cursor: None,
            shuffle: false,
            shuffle_seed: 0x5E40_500D_CAFE_BABEu64,
            repeat: RepeatMode::Off,
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    pub fn is_shuffled(&self) -> bool {
        self.shuffle
    }

    pub fn current_order_index(&self) -> Option<usize> {
        self.cursor
    }

    /// Returns the currently active item, if any.
    pub fn current(&self) -> Option<&QueueItem> {
        let pos = self.cursor?;
        let item_idx = *self.order.get(pos)?;
        self.items.get(item_idx)
    }

    /// Appends an item to the end of the queue. If the queue was empty, selects
    /// the newly added item as current.
    pub fn push(&mut self, item: QueueItem) -> usize {
        let idx = self.items.len();
        self.items.push(item);
        self.order.push(idx);
        if self.cursor.is_none() {
            self.cursor = Some(0);
        }
        idx
    }

    /// Inserts an item immediately after the currently playing item ("Play Next" / Up Next).
    /// If nothing is playing, appends and selects it as current.
    pub fn insert_up_next(&mut self, item: QueueItem) -> usize {
        let idx = self.items.len();
        self.items.push(item);
        match self.cursor {
            Some(pos) => {
                let insert_at = (pos + 1).min(self.order.len());
                self.order.insert(insert_at, idx);
            }
            None => {
                self.order.push(idx);
                self.cursor = Some(0);
            }
        }
        idx
    }

    /// Seamless Brootlite stream handoff into Qupid's queue.
    ///
    /// When `play_now` is `true`, the stream is inserted immediately after the
    /// current item and promoted to current right away. When `play_now` is
    /// `false`, it is queued as Up Next.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_brootlite_stream(
        &mut self,
        id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
        addon: impl Into<String>,
        resolution: impl Into<String>,
        duration_ms: u64,
        play_now: bool,
    ) -> usize {
        let item = QueueItem {
            id: id.into(),
            title: title.into(),
            source: QueueSource::BrootliteStream {
                url: url.into(),
                addon: addon.into(),
                resolution: resolution.into(),
            },
            duration_ms,
            subtitle_path: None,
        };
        if play_now {
            let idx = self.insert_up_next(item);
            if let Some(pos) = self.order.iter().position(|&i| i == idx) {
                self.cursor = Some(pos);
            }
            idx
        } else {
            self.insert_up_next(item)
        }
    }

    /// Returns the upcoming items after the current cursor in play order.
    pub fn up_next(&self) -> Vec<&QueueItem> {
        let Some(pos) = self.cursor else {
            return Vec::new();
        };
        if pos + 1 >= self.order.len() {
            return Vec::new();
        }
        self.order[pos + 1..]
            .iter()
            .filter_map(|&idx| self.items.get(idx))
            .collect()
    }

    /// Removes the item at play-order position `order_pos`.
    pub fn remove_at_order(&mut self, order_pos: usize) -> Option<QueueItem> {
        if order_pos >= self.order.len() {
            return None;
        }
        let item_idx = self.order.remove(order_pos);
        let removed = self.items.remove(item_idx);
        // Fix up remaining indices in `order` that shifted down.
        for idx in &mut self.order {
            if *idx > item_idx {
                *idx -= 1;
            }
        }
        if self.order.is_empty() {
            self.cursor = None;
        } else if let Some(cur) = self.cursor {
            if order_pos < cur {
                self.cursor = Some(cur - 1);
            } else if cur >= self.order.len() {
                self.cursor = Some(self.order.len() - 1);
            }
        }
        Some(removed)
    }

    /// Clears the entire queue.
    pub fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
        self.cursor = None;
    }

    /// Enables or disables deterministic shuffle using `seed`.
    ///
    /// When enabling shuffle, the currently active item (if any) is anchored at
    /// play-order position 0 and the remaining items are deterministically
    /// Fisher-Yates shuffled so playback never jumps unexpectedly.
    /// When disabling shuffle, canonical insertion order is restored while
    /// keeping the currently active item selected.
    pub fn set_shuffle(&mut self, enabled: bool, seed: u64) {
        self.shuffle = enabled;
        self.shuffle_seed = seed;
        let current_item_idx = self.cursor.and_then(|p| self.order.get(p).copied());

        if !enabled {
            self.order = (0..self.items.len()).collect();
            self.cursor = current_item_idx;
            return;
        }

        if self.items.is_empty() {
            self.order.clear();
            self.cursor = None;
            return;
        }

        let mut rest: Vec<usize> = (0..self.items.len())
            .filter(|&i| Some(i) != current_item_idx)
            .collect();

        // Deterministic SplitMix64 + Fisher-Yates shuffle.
        let mut state = if seed == 0 {
            0x9E37_79B9_7F4A_7C15u64
        } else {
            seed
        };
        if rest.len() > 1 {
            for i in (1..rest.len()).rev() {
                let r = splitmix64(&mut state);
                let j = (r as usize) % (i + 1);
                rest.swap(i, j);
            }
        }

        self.order.clear();
        if let Some(cur_idx) = current_item_idx {
            self.order.push(cur_idx);
            self.order.extend(rest);
            self.cursor = Some(0);
        } else {
            self.order = rest;
            self.cursor = Some(0);
        }
    }

    /// Advances to the next item according to [`RepeatMode`].
    pub fn next(&mut self) -> Option<&QueueItem> {
        if self.order.is_empty() {
            return None;
        }
        let cur = match self.cursor {
            Some(c) => c,
            None => {
                self.cursor = Some(0);
                return self.current();
            }
        };
        match self.repeat {
            RepeatMode::One => self.current(),
            RepeatMode::All => {
                self.cursor = Some((cur + 1) % self.order.len());
                self.current()
            }
            RepeatMode::Off => {
                if cur + 1 < self.order.len() {
                    self.cursor = Some(cur + 1);
                    self.current()
                } else {
                    None
                }
            }
        }
    }

    /// Moves to the previous item according to [`RepeatMode`].
    pub fn prev(&mut self) -> Option<&QueueItem> {
        if self.order.is_empty() {
            return None;
        }
        let cur = match self.cursor {
            Some(c) => c,
            None => {
                self.cursor = Some(0);
                return self.current();
            }
        };
        match self.repeat {
            RepeatMode::One => self.current(),
            RepeatMode::All => {
                let prev = if cur == 0 {
                    self.order.len() - 1
                } else {
                    cur - 1
                };
                self.cursor = Some(prev);
                self.current()
            }
            RepeatMode::Off => {
                if cur > 0 {
                    self.cursor = Some(cur - 1);
                    self.current()
                } else {
                    None
                }
            }
        }
    }

    /// Jumps directly to a play-order index.
    pub fn select_order(&mut self, order_pos: usize) -> Option<&QueueItem> {
        if order_pos < self.order.len() {
            self.cursor = Some(order_pos);
            self.current()
        } else {
            None
        }
    }

    /// Returns all items in their current play order.
    pub fn play_order_items(&self) -> Vec<&QueueItem> {
        self.order
            .iter()
            .filter_map(|&idx| self.items.get(idx))
            .collect()
    }
}

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Stored progress and watched state for a single media ID or path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeEntry {
    pub media_id: String,
    pub position_ms: Option<u64>,
    pub duration_ms: u64,
    pub watched: bool,
    pub last_updated: u64,
}

/// Outcome of recording a playback progress sample into [`ResumeStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeUpdate {
    /// Start was under [`MIN_RESUME_MS`]; resume point skipped/cleared.
    SkippedTooShort,
    /// Resume position persisted at `position_ms`.
    Saved(u64),
    /// Reached `>= 92%` completion; marked watched and resume point cleared.
    MarkedWatched,
}

/// Remembers exact `position_ms` per media ID/path with auto-watched detection
/// at `>= 92%` completion and `< 5s` start filtering.
#[derive(Clone, Debug)]
pub struct ResumeStore {
    entries: Vec<ResumeEntry>,
    max_entries: usize,
    clock: u64,
}

impl Default for ResumeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ResumeStore {
    pub fn new() -> Self {
        Self::with_capacity(MAX_RESUME_ENTRIES)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            entries: Vec::new(),
            max_entries: max_entries.max(1),
            clock: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records playback progress for `media_id`.
    ///
    /// - If `duration_ms > 0` and `position_ms / duration_ms >= 92%`, marks the
    ///   item watched and clears its saved resume point.
    /// - Otherwise, if `position_ms < 5_000` (5 seconds), skips storing a resume
    ///   point (and clears any stale resume point on an existing entry).
    /// - Otherwise persists `position_ms` (clamped to `duration_ms` when known).
    pub fn record_progress(
        &mut self,
        media_id: &str,
        position_ms: u64,
        duration_ms: u64,
    ) -> ResumeUpdate {
        self.clock += 1;
        let now = self.clock;

        let is_complete = duration_ms > 0
            && (position_ms as u128).saturating_mul(100)
                >= (duration_ms as u128).saturating_mul(WATCHED_THRESHOLD_PCT as u128);

        if is_complete {
            self.upsert(media_id, None, duration_ms, true, now);
            return ResumeUpdate::MarkedWatched;
        }

        if position_ms < MIN_RESUME_MS {
            if let Some(entry) = self.entries.iter_mut().find(|e| e.media_id == media_id) {
                entry.position_ms = None;
                if duration_ms > 0 {
                    entry.duration_ms = duration_ms;
                }
                entry.last_updated = now;
            }
            return ResumeUpdate::SkippedTooShort;
        }

        let clamped = if duration_ms > 0 {
            position_ms.min(duration_ms)
        } else {
            position_ms
        };
        self.upsert(media_id, Some(clamped), duration_ms, false, now);
        ResumeUpdate::Saved(clamped)
    }

    /// Returns the saved resume position in milliseconds, or `None` if no resume
    /// point exists, the item was marked watched, or the position is `< 5s`.
    pub fn resume_position(&self, media_id: &str) -> Option<u64> {
        let entry = self.entries.iter().find(|e| e.media_id == media_id)?;
        if entry.watched {
            return None;
        }
        entry.position_ms.filter(|&ms| ms >= MIN_RESUME_MS)
    }

    /// Returns `true` if `media_id` has been marked watched.
    pub fn is_watched(&self, media_id: &str) -> bool {
        self.entries
            .iter()
            .find(|e| e.media_id == media_id)
            .map(|e| e.watched)
            .unwrap_or(false)
    }

    /// Explicitly marks `media_id` as watched and clears any saved resume point.
    pub fn mark_watched(&mut self, media_id: &str, duration_ms: u64) {
        self.clock += 1;
        let now = self.clock;
        self.upsert(media_id, None, duration_ms, true, now);
    }

    /// Clears the saved resume point and watched flag for `media_id`.
    pub fn forget(&mut self, media_id: &str) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.media_id == media_id) {
            self.entries.swap_remove(pos);
            true
        } else {
            false
        }
    }

    fn upsert(
        &mut self,
        media_id: &str,
        position_ms: Option<u64>,
        duration_ms: u64,
        watched: bool,
        now: u64,
    ) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.media_id == media_id) {
            entry.position_ms = position_ms;
            if duration_ms > 0 {
                entry.duration_ms = duration_ms;
            }
            entry.watched = watched;
            entry.last_updated = now;
            return;
        }
        if self.entries.len() >= self.max_entries {
            if let Some((lru_idx, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_updated)
            {
                self.entries.swap_remove(lru_idx);
            }
        }
        self.entries.push(ResumeEntry {
            media_id: String::from(media_id),
            position_ms,
            duration_ms,
            watched,
            last_updated: now,
        });
    }
}

/// A single chapter marker in a media stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChapterEntry {
    pub title: String,
    pub start_ms: u64,
}

/// Sorted chapter index supporting O(log N) active lookup and next/prev jumps.
#[derive(Clone, Debug, Default)]
pub struct ChapterIndex {
    chapters: Vec<ChapterEntry>,
}

impl ChapterIndex {
    pub fn new() -> Self {
        Self {
            chapters: Vec::new(),
        }
    }

    /// Builds a sorted [`ChapterIndex`] from arbitrary chapter markers.
    pub fn from_entries(mut chapters: Vec<ChapterEntry>) -> Self {
        chapters.sort_by_key(|c| c.start_ms);
        Self { chapters }
    }

    pub fn len(&self) -> usize {
        self.chapters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chapters.is_empty()
    }

    pub fn as_slice(&self) -> &[ChapterEntry] {
        &self.chapters
    }

    /// Returns the active chapter `(index, &ChapterEntry)` at `position_ms`, i.e.
    /// the last chapter whose `start_ms <= position_ms`.
    pub fn active_chapter_at(&self, position_ms: u64) -> Option<(usize, &ChapterEntry)> {
        if self.chapters.is_empty() {
            return None;
        }
        let next_pos = self.chapters.partition_point(|c| c.start_ms <= position_ms);
        if next_pos == 0 {
            None
        } else {
            let idx = next_pos - 1;
            Some((idx, &self.chapters[idx]))
        }
    }

    /// Returns the next chapter after `position_ms`, if one exists.
    pub fn next_chapter(&self, position_ms: u64) -> Option<(usize, &ChapterEntry)> {
        if self.chapters.is_empty() {
            return None;
        }
        let next_pos = self.chapters.partition_point(|c| c.start_ms <= position_ms);
        self.chapters.get(next_pos).map(|c| (next_pos, c))
    }

    /// Returns the previous chapter before the active chapter at `position_ms`.
    pub fn prev_chapter(&self, position_ms: u64) -> Option<(usize, &ChapterEntry)> {
        let (cur_idx, _) = self.active_chapter_at(position_ms)?;
        if cur_idx == 0 {
            None
        } else {
            let prev_idx = cur_idx - 1;
            Some((prev_idx, &self.chapters[prev_idx]))
        }
    }
}

/// Frame presentation decision emitted by [`AvSyncController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncDecision {
    /// Video is ahead of audio by more than [`LIP_SYNC_TOLERANCE_MS`]; wait `wait_ms`.
    Hold { wait_ms: u64 },
    /// Video and audio are within ±22 ms lip-sync tolerance; present now.
    Present,
    /// Video is behind audio by more than [`LIP_SYNC_TOLERANCE_MS`]; drop frame.
    DropFrame { behind_ms: u64 },
}

/// Audio/Video PTS drift controller keeping lip-sync within ±22 ms.
#[derive(Clone, Debug)]
pub struct AvSyncController {
    tolerance_ms: i64,
    last_drift_ms: i64,
    max_abs_drift_ms: u64,
    frames_presented: u64,
    frames_held: u64,
    frames_dropped: u64,
}

impl Default for AvSyncController {
    fn default() -> Self {
        Self::new()
    }
}

impl AvSyncController {
    pub fn new() -> Self {
        Self::with_tolerance(LIP_SYNC_TOLERANCE_MS)
    }

    pub fn with_tolerance(tolerance_ms: i64) -> Self {
        Self {
            tolerance_ms: tolerance_ms.abs(),
            last_drift_ms: 0,
            max_abs_drift_ms: 0,
            frames_presented: 0,
            frames_held: 0,
            frames_dropped: 0,
        }
    }

    pub fn tolerance_ms(&self) -> i64 {
        self.tolerance_ms
    }

    pub fn last_drift_ms(&self) -> i64 {
        self.last_drift_ms
    }

    pub fn max_abs_drift_ms(&self) -> u64 {
        self.max_abs_drift_ms
    }

    pub fn frames_presented(&self) -> u64 {
        self.frames_presented
    }

    pub fn frames_held(&self) -> u64 {
        self.frames_held
    }

    pub fn frames_dropped(&self) -> u64 {
        self.frames_dropped
    }

    /// Evaluates PTS drift (`video_pts_ms - audio_pts_ms`) and returns a
    /// [`SyncDecision`] (`Hold`, `Present`, or `DropFrame`).
    pub fn evaluate(&mut self, video_pts_ms: i64, audio_pts_ms: i64) -> SyncDecision {
        let drift = video_pts_ms.saturating_sub(audio_pts_ms);
        self.last_drift_ms = drift;
        let abs_drift = drift.unsigned_abs();
        if abs_drift > self.max_abs_drift_ms {
            self.max_abs_drift_ms = abs_drift;
        }

        if drift > self.tolerance_ms {
            self.frames_held += 1;
            SyncDecision::Hold { wait_ms: abs_drift }
        } else if drift < -self.tolerance_ms {
            self.frames_dropped += 1;
            SyncDecision::DropFrame {
                behind_ms: abs_drift,
            }
        } else {
            self.frames_presented += 1;
            SyncDecision::Present
        }
    }

    pub fn reset(&mut self) {
        self.last_drift_ms = 0;
        self.max_abs_drift_ms = 0;
        self.frames_presented = 0;
        self.frames_held = 0;
        self.frames_dropped = 0;
    }
}

/// Top-level Qupid media session engine uniting queue, resume, chapters, and A/V sync.
#[derive(Clone, Debug, Default)]
pub struct QupidEngine {
    pub queue: PlaybackQueue,
    pub resume: ResumeStore,
    pub chapters: ChapterIndex,
    pub av_sync: AvSyncController,
}

impl QupidEngine {
    pub fn new() -> Self {
        Self {
            queue: PlaybackQueue::new(),
            resume: ResumeStore::new(),
            chapters: ChapterIndex::new(),
            av_sync: AvSyncController::new(),
        }
    }

    /// Enqueues a Brootlite stream directly into Qupid's playback queue.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_brootlite_stream(
        &mut self,
        id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
        addon: impl Into<String>,
        resolution: impl Into<String>,
        duration_ms: u64,
        play_now: bool,
    ) -> usize {
        self.queue
            .enqueue_brootlite_stream(id, title, url, addon, resolution, duration_ms, play_now)
    }

    /// Returns the currently selected queue item along with its resolved start
    /// offset in milliseconds (`0` when no valid `>= 5s` resume point exists).
    pub fn active_with_resume(&self) -> Option<(&QueueItem, u64)> {
        let item = self.queue.current()?;
        let start_ms = self.resume.resume_position(&item.id).unwrap_or(0);
        Some((item, start_ms))
    }

    /// Records playback progress for the currently active queue item.
    pub fn report_progress(&mut self, position_ms: u64, duration_ms: u64) -> Option<ResumeUpdate> {
        let id = self.queue.current()?.id.clone();
        Some(self.resume.record_progress(&id, position_ms, duration_ms))
    }

    /// Evaluates A/V sync for an incoming video frame against the audio clock.
    pub fn sync_frame(&mut self, video_pts_ms: i64, audio_pts_ms: i64) -> SyncDecision {
        self.av_sync.evaluate(video_pts_ms, audio_pts_ms)
    }

    /// Replaces the active chapter index for the currently opened stream.
    pub fn load_chapters(&mut self, chapters: Vec<ChapterEntry>) {
        self.chapters = ChapterIndex::from_entries(chapters);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn local_item(id: &str, title: &str, duration_ms: u64) -> QueueItem {
        QueueItem {
            id: String::from(id),
            title: String::from(title),
            source: QueueSource::LocalFile(String::from(id)),
            duration_ms,
            subtitle_path: None,
        }
    }

    #[test]
    fn queue_up_next_and_brootlite_handoff() {
        let mut q = PlaybackQueue::new();
        q.push(local_item("ep1", "Episode 1", 2_400_000));
        q.push(local_item("ep3", "Episode 3", 2_400_000));
        assert_eq!(q.current().unwrap().id, "ep1");

        // Insert Ep 2 as Up Next right after Ep 1.
        q.insert_up_next(local_item("ep2", "Episode 2", 2_400_000));
        let next_ids: Vec<&str> = q.up_next().iter().map(|i| i.id.as_str()).collect();
        assert_eq!(next_ids, vec!["ep2", "ep3"]);

        // Seamless Brootlite stream handoff (play_now = true) jumps straight to the stream.
        q.enqueue_brootlite_stream(
            "tt1160419",
            "Dune (2021)",
            "http://127.0.0.1:8990/stream",
            "Torrentio",
            "1080p",
            9_300_000,
            true,
        );
        let cur = q.current().unwrap();
        assert_eq!(cur.id, "tt1160419");
        assert!(cur.source.is_brootlite());
        assert_eq!(cur.source.uri(), "http://127.0.0.1:8990/stream");

        // Advancing continues through the previously queued Up Next items.
        assert_eq!(q.next().unwrap().id, "ep2");
        assert_eq!(q.next().unwrap().id, "ep3");
        assert!(q.next().is_none());
    }

    #[test]
    fn queue_deterministic_shuffle_and_repeat_modes() {
        let mut q1 = PlaybackQueue::new();
        let mut q2 = PlaybackQueue::new();
        for i in 0..8 {
            let id = alloc::format!("track-{i}");
            q1.push(local_item(&id, &id, 180_000));
            q2.push(local_item(&id, &id, 180_000));
        }
        q1.select_order(2);
        q2.select_order(2);

        q1.set_shuffle(true, 42_000);
        q2.set_shuffle(true, 42_000);

        let o1: Vec<String> = q1.play_order_items().iter().map(|i| i.id.clone()).collect();
        let o2: Vec<String> = q2.play_order_items().iter().map(|i| i.id.clone()).collect();
        assert_eq!(o1, o2);
        // Active track stays anchored at position 0 when shuffle toggles on.
        assert_eq!(o1[0], "track-2");
        assert_eq!(q1.current().unwrap().id, "track-2");

        // Repeat One stays on current item.
        q1.set_repeat(RepeatMode::One);
        assert_eq!(q1.next().unwrap().id, "track-2");
        assert_eq!(q1.prev().unwrap().id, "track-2");

        // Repeat All wraps cleanly in both directions.
        q1.set_repeat(RepeatMode::All);
        assert_eq!(q1.prev().unwrap().id, o1[7]);
        assert_eq!(q1.next().unwrap().id, o1[0]);

        // Unshuffling restores canonical order while preserving current item.
        q1.set_shuffle(false, 42_000);
        assert_eq!(q1.current().unwrap().id, "track-2");
        assert_eq!(q1.current_order_index(), Some(2));
    }

    #[test]
    fn resume_store_thresholds_and_watched_clearing() {
        let mut store = ResumeStore::new();
        let duration = 100_000; // 100s

        // < 5s start is skipped.
        assert_eq!(
            store.record_progress("/media/film.mp4", 4_999, duration),
            ResumeUpdate::SkippedTooShort
        );
        assert_eq!(store.resume_position("/media/film.mp4"), None);
        assert!(!store.is_watched("/media/film.mp4"));

        // Exact 5s start is persisted.
        assert_eq!(
            store.record_progress("/media/film.mp4", 5_000, duration),
            ResumeUpdate::Saved(5_000)
        );
        assert_eq!(store.resume_position("/media/film.mp4"), Some(5_000));

        // 91.9% is still resumable, not watched.
        assert_eq!(
            store.record_progress("/media/film.mp4", 91_999, duration),
            ResumeUpdate::Saved(91_999)
        );
        assert_eq!(store.resume_position("/media/film.mp4"), Some(91_999));
        assert!(!store.is_watched("/media/film.mp4"));

        // >= 92% marks watched and clears resume point.
        assert_eq!(
            store.record_progress("/media/film.mp4", 92_000, duration),
            ResumeUpdate::MarkedWatched
        );
        assert!(store.is_watched("/media/film.mp4"));
        assert_eq!(store.resume_position("/media/film.mp4"), None);
    }

    #[test]
    fn chapter_index_lookup_and_navigation() {
        let idx = ChapterIndex::from_entries(vec![
            ChapterEntry {
                title: String::from("Act II"),
                start_ms: 600_000,
            },
            ChapterEntry {
                title: String::from("Cold Open"),
                start_ms: 0,
            },
            ChapterEntry {
                title: String::from("Credits"),
                start_ms: 1_800_000,
            },
            ChapterEntry {
                title: String::from("Intro"),
                start_ms: 90_000,
            },
        ]);

        assert_eq!(idx.active_chapter_at(0).unwrap().1.title, "Cold Open");
        assert_eq!(idx.active_chapter_at(89_999).unwrap().1.title, "Cold Open");
        assert_eq!(idx.active_chapter_at(90_000).unwrap().1.title, "Intro");
        assert_eq!(idx.active_chapter_at(1_900_000).unwrap().1.title, "Credits");

        assert_eq!(idx.next_chapter(10_000).unwrap().1.title, "Intro");
        assert_eq!(idx.next_chapter(90_000).unwrap().1.title, "Act II");
        assert!(idx.next_chapter(1_800_000).is_none());

        assert!(idx.prev_chapter(10_000).is_none());
        assert_eq!(idx.prev_chapter(90_000).unwrap().1.title, "Cold Open");
        assert_eq!(idx.prev_chapter(1_850_000).unwrap().1.title, "Act II");
    }

    #[test]
    fn av_sync_controller_tolerance_decisions() {
        let mut sync = AvSyncController::new();
        assert_eq!(sync.tolerance_ms(), 22);

        // Within ±22 ms -> Present
        assert_eq!(sync.evaluate(1_000, 1_000), SyncDecision::Present);
        assert_eq!(sync.evaluate(1_022, 1_000), SyncDecision::Present);
        assert_eq!(sync.evaluate(978, 1_000), SyncDecision::Present);

        // Ahead by > 22 ms -> Hold
        assert_eq!(
            sync.evaluate(1_055, 1_000),
            SyncDecision::Hold { wait_ms: 55 }
        );

        // Behind by > 22 ms -> DropFrame
        assert_eq!(
            sync.evaluate(950, 1_000),
            SyncDecision::DropFrame { behind_ms: 50 }
        );

        assert_eq!(sync.frames_presented(), 3);
        assert_eq!(sync.frames_held(), 1);
        assert_eq!(sync.frames_dropped(), 1);
        assert_eq!(sync.max_abs_drift_ms(), 55);
    }

    #[test]
    fn qupid_engine_end_to_end_session() {
        let mut engine = QupidEngine::new();
        engine.enqueue_brootlite_stream(
            "movie-42",
            "Solaris",
            "http://127.0.0.1:8990/stream",
            "Torrentio",
            "1080p",
            1_000_000,
            true,
        );
        assert_eq!(engine.active_with_resume().unwrap().1, 0);

        assert_eq!(
            engine.report_progress(450_000, 1_000_000),
            Some(ResumeUpdate::Saved(450_000))
        );
        assert_eq!(engine.active_with_resume().unwrap().1, 450_000);

        assert_eq!(engine.sync_frame(450_010, 450_000), SyncDecision::Present);
        assert_eq!(
            engine.report_progress(930_000, 1_000_000),
            Some(ResumeUpdate::MarkedWatched)
        );
        assert_eq!(engine.active_with_resume().unwrap().1, 0);
    }
}
