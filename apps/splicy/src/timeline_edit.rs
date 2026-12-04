// SPDX-License-Identifier: GPL-3.0-only
//! Scarlet-Style 3-Column Timeline & Magnetic Trim Engine.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`MagneticTimeline`]: multi-track non-linear editor timeline supporting
//!   [`TrimMode::Ripple`], [`TrimMode::Roll`], [`TrimMode::Slip`], [`TrimMode::Slide`],
//!   and [`TrimMode::Standard`] via [`MagneticTimeline::drag_trim_in`] and
//!   [`MagneticTimeline::drag_trim_out`], plus [`MagneticTimeline::blade_split`],
//!   [`MagneticTimeline::ripple_delete`] with automatic magnetic gap closure and
//!   linked audio/video clip sync, and full undo/redo history.
//! - [`ShortcutDecoder`]: classic NLE keyboard shortcut decoder (`J/K/L` shuttle
//!   playback with `K+J`/`K+L` single-frame step, `I/O` in/out marks, `B` blade,
//!   `V` select, `Cmd/Ctrl+Z` undo, `Cmd/Ctrl+Shift+Z` redo, trim-mode hotkeys).
//! - [`solve_three_column_layout`]: deterministic 3-column Scarlet/FCP layout solver
//!   (`MediaBin | Viewer + AI Chat | Inspector` above a full-width magnetic timeline).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// 1. Multi-Track Magnetic Timeline & Drag-to-Trim Engine
// ---------------------------------------------------------------------------

/// Unique identifier for a clip on a [`MagneticTimeline`].
pub type ClipId = u64;

/// Unique identifier for a track on a [`MagneticTimeline`].
pub type TrackId = u32;

/// Shared identifier linking synchronized clips (e.g. a video clip and its audio).
pub type LinkGroupId = u64;

/// Track media role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditTrackKind {
    Video,
    Audio,
    Subtitle,
    Effects,
}

/// Active NLE drag-to-trim mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrimMode {
    /// Trims the clip and ripples all downstream clips so magnetic gaps close/open cleanly.
    #[default]
    Ripple,
    /// Moves the shared edit point between two adjacent clips without altering total duration.
    Roll,
    /// Slides the clip's source in/out window without changing its timeline start or duration.
    Slip,
    /// Slides the clip along the timeline while trimming adjacent neighbors to keep total duration fixed.
    Slide,
    /// Trims only the target clip edge without shifting downstream clips (clamped to neighbors).
    Standard,
}

/// Editing tool selection for the timeline canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditTool {
    #[default]
    Select,
    Blade,
    Trim,
    Range,
    TrackSelect,
}

/// A single clip instance placed on a [`TimelineTrack`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineClip {
    pub id: ClipId,
    pub track_id: TrackId,
    pub media_id: u32,
    pub link_group: Option<LinkGroupId>,
    /// Start frame on the timeline.
    pub timeline_start: u64,
    /// Inclusive start frame inside the source media.
    pub source_in: u64,
    /// Exclusive end frame inside the source media (`source_out > source_in`).
    pub source_out: u64,
    /// Total available frames in the underlying source media (`source_out <= source_duration`).
    pub source_duration: u64,
}

impl TimelineClip {
    /// Duration of the clip in frames.
    #[inline]
    pub const fn duration(&self) -> u64 {
        self.source_out.saturating_sub(self.source_in)
    }

    /// Exclusive end frame of the clip on the timeline.
    #[inline]
    pub const fn timeline_end(&self) -> u64 {
        self.timeline_start.saturating_add(self.duration())
    }

    /// Available head handle before `source_in`.
    #[inline]
    pub const fn head_handle(&self) -> u64 {
        self.source_in
    }

    /// Available tail handle after `source_out`.
    #[inline]
    pub const fn tail_handle(&self) -> u64 {
        self.source_duration.saturating_sub(self.source_out)
    }
}

/// A single track containing non-overlapping, time-sorted clips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineTrack {
    pub id: TrackId,
    pub kind: EditTrackKind,
    pub name: String,
    /// When `true`, gaps close automatically after ripple edits and deletions.
    pub magnetic: bool,
    pub locked: bool,
    pub muted: bool,
    pub clips: Vec<TimelineClip>,
}

impl TimelineTrack {
    /// Returns the exclusive end frame of the last clip on this track, or `0` if empty.
    pub fn duration(&self) -> u64 {
        self.clips.last().map_or(0, TimelineClip::timeline_end)
    }

    /// Finds the clip index spanning `frame` (`start <= frame < end`).
    pub fn clip_index_at(&self, frame: u64) -> Option<usize> {
        let idx = self.clips.partition_point(|c| c.timeline_end() <= frame);
        self.clips
            .get(idx)
            .filter(|c| frame >= c.timeline_start && frame < c.timeline_end())
            .map(|_| idx)
    }
}

/// Errors returned by timeline editing operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineEditError {
    TrackNotFound(TrackId),
    ClipNotFound(ClipId),
    TrackLocked(TrackId),
    InvalidRange,
    SplitPointOutOfBounds,
    NoAdjacentClip,
    ClipOverlap,
}

/// Summary of an applied drag-trim operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrimOutcome {
    /// Actual frame delta applied after clamping to source handles and neighbor bounds.
    pub applied_delta: i64,
    /// Number of clips modified (including linked A/V clips and neighbors).
    pub affected_clips: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TimelineSnapshot {
    tracks: Vec<TimelineTrack>,
    next_clip_id: ClipId,
    next_link_group: LinkGroupId,
    playhead: u64,
    in_point: Option<u64>,
    out_point: Option<u64>,
}

/// Multi-track magnetic timeline with ripple/roll/slip/slide trim, blade split,
/// linked audio/video sync, and undo/redo history.
#[derive(Clone, Debug)]
pub struct MagneticTimeline {
    pub fps_num: u32,
    pub fps_den: u32,
    pub tracks: Vec<TimelineTrack>,
    pub playhead: u64,
    pub in_point: Option<u64>,
    pub out_point: Option<u64>,
    pub link_sync: bool,
    next_track_id: TrackId,
    next_clip_id: ClipId,
    next_link_group: LinkGroupId,
    undo_stack: Vec<TimelineSnapshot>,
    redo_stack: Vec<TimelineSnapshot>,
    max_history: usize,
}

impl MagneticTimeline {
    /// Creates an empty magnetic timeline at `fps_num / fps_den` (defaults to 30/1 if invalid).
    pub fn new(fps_num: u32, fps_den: u32) -> Self {
        let (fps_num, fps_den) = if fps_num == 0 || fps_den == 0 {
            (30, 1)
        } else {
            (fps_num, fps_den)
        };
        Self {
            fps_num,
            fps_den,
            tracks: Vec::new(),
            playhead: 0,
            in_point: None,
            out_point: None,
            link_sync: true,
            next_track_id: 1,
            next_clip_id: 1,
            next_link_group: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_history: 128,
        }
    }

    /// Adds a track and returns its [`TrackId`].
    pub fn add_track(&mut self, kind: EditTrackKind, name: &str, magnetic: bool) -> TrackId {
        let id = self.next_track_id;
        self.next_track_id = self.next_track_id.saturating_add(1);
        self.tracks.push(TimelineTrack {
            id,
            kind,
            name: name.to_string(),
            magnetic,
            locked: false,
            muted: false,
            clips: Vec::new(),
        });
        id
    }

    /// Allocates a new link group ID for synchronizing audio/video clips.
    pub fn alloc_link_group(&mut self) -> LinkGroupId {
        let g = self.next_link_group;
        self.next_link_group = self.next_link_group.saturating_add(1);
        g
    }

    /// Appends or inserts a clip on `track_id` at `timeline_start`.
    pub fn add_clip(
        &mut self,
        track_id: TrackId,
        media_id: u32,
        timeline_start: u64,
        source_in: u64,
        source_out: u64,
        source_duration: u64,
        link_group: Option<LinkGroupId>,
    ) -> Result<ClipId, TimelineEditError> {
        self.insert_clip(
            track_id,
            media_id,
            timeline_start,
            source_in,
            source_out,
            source_duration,
            link_group,
            true,
        )
    }

    /// Validates and inserts one clip; pushes an undo snapshot first when `record_undo`.
    #[allow(clippy::too_many_arguments)]
    fn insert_clip(
        &mut self,
        track_id: TrackId,
        media_id: u32,
        timeline_start: u64,
        source_in: u64,
        source_out: u64,
        source_duration: u64,
        link_group: Option<LinkGroupId>,
        record_undo: bool,
    ) -> Result<ClipId, TimelineEditError> {
        if source_out <= source_in || source_out > source_duration {
            return Err(TimelineEditError::InvalidRange);
        }
        let ti = self
            .track_index(track_id)
            .ok_or(TimelineEditError::TrackNotFound(track_id))?;
        if self.tracks[ti].locked {
            return Err(TimelineEditError::TrackLocked(track_id));
        }
        let new_end = timeline_start.saturating_add(source_out - source_in);
        for existing in &self.tracks[ti].clips {
            if timeline_start < existing.timeline_end() && new_end > existing.timeline_start {
                return Err(TimelineEditError::ClipOverlap);
            }
        }
        if record_undo {
            self.push_undo();
        }
        let id = self.next_clip_id;
        self.next_clip_id = self.next_clip_id.saturating_add(1);
        let clip = TimelineClip {
            id,
            track_id,
            media_id,
            link_group,
            timeline_start,
            source_in,
            source_out,
            source_duration,
        };
        let track = &mut self.tracks[ti];
        let pos = track
            .clips
            .partition_point(|c| c.timeline_start < timeline_start);
        track.clips.insert(pos, clip);
        Ok(id)
    }

    /// Convenience helper: adds a linked video + audio clip pair in lockstep.
    pub fn add_linked_av_clip(
        &mut self,
        video_track: TrackId,
        audio_track: TrackId,
        media_id: u32,
        timeline_start: u64,
        source_in: u64,
        source_out: u64,
        source_duration: u64,
    ) -> Result<(ClipId, ClipId, LinkGroupId), TimelineEditError> {
        // One undo step for the pair: snapshot before either insert, and put the
        // timeline back to it if the audio half fails.
        let before = self.capture_snapshot();
        let group = self.alloc_link_group();
        let inserted = self
            .insert_clip(
                video_track,
                media_id,
                timeline_start,
                source_in,
                source_out,
                source_duration,
                Some(group),
                false,
            )
            .and_then(|v_id| {
                self.insert_clip(
                    audio_track,
                    media_id,
                    timeline_start,
                    source_in,
                    source_out,
                    source_duration,
                    Some(group),
                    false,
                )
                .map(|a_id| (v_id, a_id))
            });
        match inserted {
            Ok((v_id, a_id)) => {
                if self.undo_stack.len() >= self.max_history {
                    self.undo_stack.remove(0);
                }
                self.undo_stack.push(before);
                self.redo_stack.clear();
                Ok((v_id, a_id, group))
            }
            Err(e) => {
                self.restore_snapshot(before);
                Err(e)
            }
        }
    }

    /// Returns a reference to a clip by ID.
    pub fn clip(&self, clip_id: ClipId) -> Option<&TimelineClip> {
        let (ti, ci) = self.find_clip(clip_id)?;
        Some(&self.tracks[ti].clips[ci])
    }

    /// Returns a reference to a track by ID.
    pub fn track(&self, track_id: TrackId) -> Option<&TimelineTrack> {
        let ti = self.track_index(track_id)?;
        Some(&self.tracks[ti])
    }

    /// Total timeline duration across all tracks.
    pub fn duration(&self) -> u64 {
        self.tracks.iter().map(TimelineTrack::duration).max().unwrap_or(0)
    }

    /// Drags the incoming (left) edge of `clip_id` by `delta_frames` under `mode`.
    ///
    /// - Positive `delta_frames` trims inward (shortens clip / advances `source_in`).
    /// - Negative `delta_frames` extends outward (lengthens clip / pulls `source_in` earlier).
    /// - When [`Self::link_sync`] is enabled, all clips sharing `clip.link_group` are
    ///   clamped to the intersection of their valid delta ranges and trimmed in lockstep.
    pub fn drag_trim_in(
        &mut self,
        clip_id: ClipId,
        delta_frames: i64,
        mode: TrimMode,
    ) -> Result<TrimOutcome, TimelineEditError> {
        if delta_frames == 0 {
            let _ = self
                .find_clip(clip_id)
                .ok_or(TimelineEditError::ClipNotFound(clip_id))?;
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }
        match mode {
            TrimMode::Ripple => self.apply_ripple_trim(clip_id, delta_frames, true),
            TrimMode::Roll => self.apply_roll_trim_in(clip_id, delta_frames),
            TrimMode::Slip => self.apply_slip_trim(clip_id, delta_frames),
            TrimMode::Slide => self.apply_slide_trim(clip_id, delta_frames),
            TrimMode::Standard => self.apply_standard_trim_in(clip_id, delta_frames),
        }
    }

    /// Drags the outgoing (right) edge of `clip_id` by `delta_frames` under `mode`.
    ///
    /// - Positive `delta_frames` extends the clip outward (`source_out` increases).
    /// - Negative `delta_frames` trims the clip inward (`source_out` decreases).
    /// - When [`Self::link_sync`] is enabled, all clips sharing `clip.link_group` are
    ///   trimmed in lockstep.
    pub fn drag_trim_out(
        &mut self,
        clip_id: ClipId,
        delta_frames: i64,
        mode: TrimMode,
    ) -> Result<TrimOutcome, TimelineEditError> {
        if delta_frames == 0 {
            let _ = self
                .find_clip(clip_id)
                .ok_or(TimelineEditError::ClipNotFound(clip_id))?;
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }
        match mode {
            TrimMode::Ripple => self.apply_ripple_trim(clip_id, delta_frames, false),
            TrimMode::Roll => self.apply_roll_trim_out(clip_id, delta_frames),
            TrimMode::Slip => self.apply_slip_trim(clip_id, delta_frames),
            TrimMode::Slide => self.apply_slide_trim(clip_id, delta_frames),
            TrimMode::Standard => self.apply_standard_trim_out(clip_id, delta_frames),
        }
    }

    /// Splits `clip_id` at timeline frame `at_frame`, returning `(left_clip_id, right_clip_id)`.
    ///
    /// If [`Self::link_sync`] is enabled and the clip belongs to a `link_group`, all
    /// unlocked linked clips spanning `at_frame` are also split, and the resulting
    /// right-hand halves receive a new shared `link_group` so A/V sync is preserved.
    pub fn blade_split(
        &mut self,
        clip_id: ClipId,
        at_frame: u64,
    ) -> Result<(ClipId, ClipId), TimelineEditError> {
        let (ti, ci) = self
            .find_clip(clip_id)
            .ok_or(TimelineEditError::ClipNotFound(clip_id))?;
        if self.tracks[ti].locked {
            return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
        }
        let target = &self.tracks[ti].clips[ci];
        if at_frame <= target.timeline_start || at_frame >= target.timeline_end() {
            return Err(TimelineEditError::SplitPointOutOfBounds);
        }

        let group = target.link_group;
        let targets = self.collect_group_clips(clip_id);
        let right_group = if group.is_some() {
            Some(self.alloc_link_group())
        } else {
            None
        };

        self.push_undo();
        let mut primary_right_id = 0;

        for (t_idx, c_idx) in targets {
            if self.tracks[t_idx].locked {
                continue;
            }
            let clip = &self.tracks[t_idx].clips[c_idx];
            if at_frame <= clip.timeline_start || at_frame >= clip.timeline_end() {
                continue;
            }
            let offset = at_frame - clip.timeline_start;
            let split_source = clip.source_in + offset;
            let is_primary = clip.id == clip_id;
            let right_id = self.next_clip_id;
            self.next_clip_id = self.next_clip_id.saturating_add(1);

            let right_clip = TimelineClip {
                id: right_id,
                track_id: clip.track_id,
                media_id: clip.media_id,
                link_group: right_group,
                timeline_start: at_frame,
                source_in: split_source,
                source_out: clip.source_out,
                source_duration: clip.source_duration,
            };
            self.tracks[t_idx].clips[c_idx].source_out = split_source;
            self.tracks[t_idx].clips.insert(c_idx + 1, right_clip);

            if is_primary {
                primary_right_id = right_id;
            }
        }

        Ok((clip_id, primary_right_id))
    }

    /// Splits all clips across all unlocked tracks that strictly span `at_frame`.
    /// Returns the list of `(left_id, right_id)` pairs created.
    pub fn blade_split_all_at(&mut self, at_frame: u64) -> Vec<(ClipId, ClipId)> {
        let mut to_split: Vec<ClipId> = Vec::new();
        for track in &self.tracks {
            if track.locked {
                continue;
            }
            if let Some(ci) = track.clip_index_at(at_frame) {
                let c = &track.clips[ci];
                if at_frame > c.timeline_start && at_frame < c.timeline_end() {
                    to_split.push(c.id);
                }
            }
        }
        let mut pairs = Vec::new();
        let mut already_split_groups: Vec<LinkGroupId> = Vec::new();
        for id in to_split {
            let grp = self.clip(id).and_then(|c| c.link_group);
            if self.link_sync {
                if let Some(g) = grp {
                    if already_split_groups.contains(&g) {
                        continue;
                    }
                    already_split_groups.push(g);
                }
            }
            if let Ok(pair) = self.blade_split(id, at_frame) {
                pairs.push(pair);
            }
        }
        pairs
    }

    /// Deletes `clip_id` (and all linked A/V clips when `link_sync` is enabled),
    /// automatically closing the resulting magnetic gap on affected tracks and
    /// keeping downstream clips in sync. Returns the closed gap duration in frames.
    pub fn ripple_delete(&mut self, clip_id: ClipId) -> Result<u64, TimelineEditError> {
        let (ti, ci) = self
            .find_clip(clip_id)
            .ok_or(TimelineEditError::ClipNotFound(clip_id))?;
        if self.tracks[ti].locked {
            return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
        }

        let targets = self.collect_group_clips(clip_id);
        for &(t_idx, _) in &targets {
            if self.tracks[t_idx].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[t_idx].id));
            }
        }

        let primary = &self.tracks[ti].clips[ci];
        let cut_start = primary.timeline_start;
        let cut_dur = primary.duration();

        self.push_undo();

        // Remove targets in reverse clip-index order per track, then ripple downstream clips.
        let mut affected_tracks: Vec<(usize, u64, u64)> = Vec::new();
        for (t_idx, c_idx) in targets.into_iter().rev() {
            let removed = self.tracks[t_idx].clips.remove(c_idx);
            affected_tracks.push((t_idx, removed.timeline_start, removed.duration()));
        }

        for (t_idx, rem_start, rem_dur) in affected_tracks {
            let track = &mut self.tracks[t_idx];
            for clip in &mut track.clips {
                if clip.timeline_start >= rem_start {
                    clip.timeline_start = clip.timeline_start.saturating_sub(rem_dur);
                }
            }
            if track.magnetic {
                Self::pack_magnetic_track(track);
            }
        }

        // Keep playhead within bounds if it was past the cut.
        if self.playhead > cut_start {
            self.playhead = self.playhead.saturating_sub(cut_dur).max(cut_start);
        }

        Ok(cut_dur)
    }

    /// Packs all clips on magnetic tracks so no unintended gaps remain.
    pub fn close_magnetic_gaps(&mut self) {
        self.push_undo();
        for track in &mut self.tracks {
            if track.magnetic && !track.locked {
                Self::pack_magnetic_track(track);
            }
        }
    }

    /// Undoes the most recent timeline mutation. Returns `true` if a state was restored.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.capture_snapshot();
        self.redo_stack.push(current);
        self.restore_snapshot(prev);
        true
    }

    /// Redoes the most recently undone timeline mutation. Returns `true` if restored.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.capture_snapshot();
        self.undo_stack.push(current);
        self.restore_snapshot(next);
        true
    }

    /// Number of states currently available on the undo stack.
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of states currently available on the redo stack.
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    // ── Internal helpers ─────────────────────────────────────────────────────

    fn track_index(&self, track_id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == track_id)
    }

    fn find_clip(&self, clip_id: ClipId) -> Option<(usize, usize)> {
        for (ti, track) in self.tracks.iter().enumerate() {
            if let Some(ci) = track.clips.iter().position(|c| c.id == clip_id) {
                return Some((ti, ci));
            }
        }
        None
    }

    /// Collects `(track_idx, clip_idx)` for `clip_id` and (if `link_sync` is on)
    /// all other clips sharing its `link_group`.
    fn collect_group_clips(&self, clip_id: ClipId) -> Vec<(usize, usize)> {
        let Some((ti, ci)) = self.find_clip(clip_id) else {
            return Vec::new();
        };
        let group = self.tracks[ti].clips[ci].link_group;
        if !self.link_sync || group.is_none() {
            return alloc::vec![(ti, ci)];
        }
        let mut out = Vec::new();
        for (t_idx, track) in self.tracks.iter().enumerate() {
            for (c_idx, c) in track.clips.iter().enumerate() {
                if c.link_group == group {
                    out.push((t_idx, c_idx));
                }
            }
        }
        out
    }

    fn pack_magnetic_track(track: &mut TimelineTrack) {
        let mut cursor = 0u64;
        for clip in &mut track.clips {
            clip.timeline_start = cursor;
            cursor = clip.timeline_end();
        }
    }

    fn capture_snapshot(&self) -> TimelineSnapshot {
        TimelineSnapshot {
            tracks: self.tracks.clone(),
            next_clip_id: self.next_clip_id,
            next_link_group: self.next_link_group,
            playhead: self.playhead,
            in_point: self.in_point,
            out_point: self.out_point,
        }
    }

    fn restore_snapshot(&mut self, snap: TimelineSnapshot) {
        self.tracks = snap.tracks;
        self.next_clip_id = snap.next_clip_id;
        self.next_link_group = snap.next_link_group;
        self.playhead = snap.playhead;
        self.in_point = snap.in_point;
        self.out_point = snap.out_point;
    }

    fn push_undo(&mut self) {
        let snap = self.capture_snapshot();
        if self.undo_stack.len() >= self.max_history {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snap);
        self.redo_stack.clear();
    }

    fn apply_ripple_trim(
        &mut self,
        clip_id: ClipId,
        delta: i64,
        is_in_edge: bool,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        // Compute the shared clamped delta across all linked clips.
        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let c = &self.tracks[ti].clips[ci];
            if is_in_edge {
                // source_in + d in [0, source_out - 1]
                let lo = -(c.source_in as i64);
                let hi = (c.duration().saturating_sub(1)) as i64;
                min_delta = min_delta.max(lo);
                max_delta = max_delta.min(hi);
            } else {
                // source_out + d in [source_in + 1, source_duration]
                let lo = -((c.duration().saturating_sub(1)) as i64);
                let hi = c.tail_handle() as i64;
                min_delta = min_delta.max(lo);
                max_delta = max_delta.min(hi);
            }
        }
        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        // For in-edge ripple: shortening by +d reduces duration by d -> downstream shifts by -d.
        // For out-edge ripple: lengthening by +d increases duration by d -> downstream shifts by +d.
        let downstream_shift: i64 = if is_in_edge { -applied } else { applied };

        for (ti, ci) in targets {
            let track = &mut self.tracks[ti];
            let c = &mut track.clips[ci];
            if is_in_edge {
                c.source_in = add_signed_u64(c.source_in, applied);
            } else {
                c.source_out = add_signed_u64(c.source_out, applied);
            }
            affected += 1;

            for later in &mut track.clips[(ci + 1)..] {
                later.timeline_start = add_signed_u64(later.timeline_start, downstream_shift);
                affected += 1;
            }
            if track.magnetic {
                Self::pack_magnetic_track(track);
            }
        }

        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }

    fn apply_roll_trim_out(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let track = &self.tracks[ti];
            let left = &track.clips[ci];
            let right = track
                .clips
                .get(ci + 1)
                .ok_or(TimelineEditError::NoAdjacentClip)?;
            if left.timeline_end() != right.timeline_start {
                return Err(TimelineEditError::NoAdjacentClip);
            }
            // Left can shrink by -(left.duration - 1), extend by +left.tail_handle
            // Right can extend left by -right.head_handle, shrink right by +(right.duration - 1)
            let lo = (-((left.duration().saturating_sub(1)) as i64))
                .max(-(right.head_handle() as i64));
            let hi = (left.tail_handle() as i64)
                .min((right.duration().saturating_sub(1)) as i64);
            min_delta = min_delta.max(lo);
            max_delta = max_delta.min(hi);
        }

        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        for (ti, ci) in targets {
            let track = &mut self.tracks[ti];
            track.clips[ci].source_out = add_signed_u64(track.clips[ci].source_out, applied);
            track.clips[ci + 1].timeline_start =
                add_signed_u64(track.clips[ci + 1].timeline_start, applied);
            track.clips[ci + 1].source_in =
                add_signed_u64(track.clips[ci + 1].source_in, applied);
            affected += 2;
        }
        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }

    fn apply_roll_trim_in(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let (ti, ci) = self
            .find_clip(clip_id)
            .ok_or(TimelineEditError::ClipNotFound(clip_id))?;
        if ci == 0 {
            return Err(TimelineEditError::NoAdjacentClip);
        }
        let left_id = self.tracks[ti].clips[ci - 1].id;
        self.apply_roll_trim_out(left_id, delta)
    }

    fn apply_slip_trim(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let c = &self.tracks[ti].clips[ci];
            min_delta = min_delta.max(-(c.head_handle() as i64));
            max_delta = max_delta.min(c.tail_handle() as i64);
        }

        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        for (ti, ci) in targets {
            let c = &mut self.tracks[ti].clips[ci];
            c.source_in = add_signed_u64(c.source_in, applied);
            c.source_out = add_signed_u64(c.source_out, applied);
            affected += 1;
        }
        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }

    fn apply_slide_trim(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let track = &self.tracks[ti];
            let mid = &track.clips[ci];

            // Left neighbor constraint (if adjacent)
            if ci > 0 && track.clips[ci - 1].timeline_end() == mid.timeline_start {
                let left = &track.clips[ci - 1];
                min_delta = min_delta.max(-((left.duration().saturating_sub(1)) as i64));
                max_delta = max_delta.min(left.tail_handle() as i64);
            } else {
                // Free gap to left: cannot cross 0 or non-adjacent left neighbor
                let left_bound = if ci > 0 {
                    track.clips[ci - 1].timeline_end()
                } else {
                    0
                };
                min_delta = min_delta.max(-((mid.timeline_start - left_bound) as i64));
            }

            // Right neighbor constraint (if adjacent)
            if ci + 1 < track.clips.len() && track.clips[ci + 1].timeline_start == mid.timeline_end()
            {
                let right = &track.clips[ci + 1];
                min_delta = min_delta.max(-(right.head_handle() as i64));
                max_delta = max_delta.min((right.duration().saturating_sub(1)) as i64);
            } else if ci + 1 < track.clips.len() {
                let gap = track.clips[ci + 1].timeline_start - mid.timeline_end();
                max_delta = max_delta.min(gap as i64);
            }
        }

        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        for (ti, ci) in targets {
            let track = &mut self.tracks[ti];
            let mid_start = track.clips[ci].timeline_start;
            let mid_end = track.clips[ci].timeline_end();

            if ci > 0 && track.clips[ci - 1].timeline_end() == mid_start {
                track.clips[ci - 1].source_out =
                    add_signed_u64(track.clips[ci - 1].source_out, applied);
                affected += 1;
            }
            if ci + 1 < track.clips.len() && track.clips[ci + 1].timeline_start == mid_end {
                track.clips[ci + 1].timeline_start =
                    add_signed_u64(track.clips[ci + 1].timeline_start, applied);
                track.clips[ci + 1].source_in =
                    add_signed_u64(track.clips[ci + 1].source_in, applied);
                affected += 1;
            }
            track.clips[ci].timeline_start =
                add_signed_u64(track.clips[ci].timeline_start, applied);
            affected += 1;
        }
        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }

    fn apply_standard_trim_in(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let track = &self.tracks[ti];
            let c = &track.clips[ci];
            let left_bound = if ci > 0 {
                track.clips[ci - 1].timeline_end()
            } else {
                0
            };
            let max_extend_left = (c.timeline_start - left_bound).min(c.head_handle());
            min_delta = min_delta.max(-(max_extend_left as i64));
            max_delta = max_delta.min((c.duration().saturating_sub(1)) as i64);
        }

        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        for (ti, ci) in targets {
            let c = &mut self.tracks[ti].clips[ci];
            c.timeline_start = add_signed_u64(c.timeline_start, applied);
            c.source_in = add_signed_u64(c.source_in, applied);
            affected += 1;
        }
        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }

    fn apply_standard_trim_out(
        &mut self,
        clip_id: ClipId,
        delta: i64,
    ) -> Result<TrimOutcome, TimelineEditError> {
        let targets = self.collect_group_clips(clip_id);
        if targets.is_empty() {
            return Err(TimelineEditError::ClipNotFound(clip_id));
        }

        let mut min_delta = i64::MIN;
        let mut max_delta = i64::MAX;
        for &(ti, ci) in &targets {
            if self.tracks[ti].locked {
                return Err(TimelineEditError::TrackLocked(self.tracks[ti].id));
            }
            let track = &self.tracks[ti];
            let c = &track.clips[ci];
            let max_extend_right = if ci + 1 < track.clips.len() {
                (track.clips[ci + 1].timeline_start - c.timeline_end()).min(c.tail_handle())
            } else {
                c.tail_handle()
            };
            min_delta = min_delta.max(-((c.duration().saturating_sub(1)) as i64));
            max_delta = max_delta.min(max_extend_right as i64);
        }

        let applied = delta.clamp(min_delta, max_delta);
        if applied == 0 {
            return Ok(TrimOutcome {
                applied_delta: 0,
                affected_clips: 0,
            });
        }

        self.push_undo();
        let mut affected = 0usize;
        for (ti, ci) in targets {
            let c = &mut self.tracks[ti].clips[ci];
            c.source_out = add_signed_u64(c.source_out, applied);
            affected += 1;
        }
        Ok(TrimOutcome {
            applied_delta: applied,
            affected_clips: affected,
        })
    }
}

#[inline]
fn add_signed_u64(base: u64, delta: i64) -> u64 {
    if delta >= 0 {
        base.saturating_add(delta as u64)
    } else {
        base.saturating_sub(delta.unsigned_abs())
    }
}

// ---------------------------------------------------------------------------
// 2. Classic Video Editor Keyboard Shortcut Decoder (J/K/L, I/O, B, V, Undo)
// ---------------------------------------------------------------------------

/// Modifier keys held during a keyboard event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        cmd: false,
        shift: false,
        alt: false,
    };

    /// Returns `true` when either `Ctrl` or `Cmd` (platform primary modifier) is held.
    #[inline]
    pub const fn primary(self) -> bool {
        self.ctrl || self.cmd
    }
}

/// Logical key codes recognized by the NLE shortcut decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCode {
    J,
    K,
    L,
    I,
    O,
    B,
    V,
    Z,
    Y,
    R,
    T,
    A,
    M,
    X,
    Space,
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    Other(char),
}

impl KeyCode {
    /// Maps an ASCII character to a [`KeyCode`].
    pub const fn from_ascii(ch: char) -> Self {
        match ch {
            'j' | 'J' => KeyCode::J,
            'k' | 'K' => KeyCode::K,
            'l' | 'L' => KeyCode::L,
            'i' | 'I' => KeyCode::I,
            'o' | 'O' => KeyCode::O,
            'b' | 'B' => KeyCode::B,
            'v' | 'V' => KeyCode::V,
            'z' | 'Z' => KeyCode::Z,
            'y' | 'Y' => KeyCode::Y,
            'r' | 'R' => KeyCode::R,
            't' | 'T' => KeyCode::T,
            'a' | 'A' => KeyCode::A,
            'm' | 'M' => KeyCode::M,
            'x' | 'X' => KeyCode::X,
            ' ' => KeyCode::Space,
            c => KeyCode::Other(c),
        }
    }
}

/// High-level editor command decoded from a keyboard shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorCommand {
    ShuttleReverse { rate: i8 },
    ShuttlePause,
    ShuttleForward { rate: i8 },
    StepFrames(i32),
    TogglePlayPause,
    JumpStart,
    JumpEnd,
    MarkIn,
    MarkOut,
    ClearInOut,
    SelectTool(EditTool),
    SetTrimMode(TrimMode),
    BladeAtPlayhead,
    RippleDelete,
    DeleteSelection,
    Undo,
    Redo,
    ToggleLinkSync,
    AddMarker,
    Noop,
}

/// Stateful classic NLE keyboard shortcut decoder.
///
/// Tracks `J/K/L` shuttle speed (`-8, -4, -2, -1, 0, 1, 2, 4, 8`) and whether
/// `K` is currently held so `K+J` / `K+L` steps backward/forward by 1 frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShortcutDecoder {
    shuttle_rate: i8,
    k_held: bool,
}

impl ShortcutDecoder {
    pub const fn new() -> Self {
        Self {
            shuttle_rate: 0,
            k_held: false,
        }
    }

    /// Current J/K/L shuttle speed (`0` paused, negative reverse, positive forward).
    #[inline]
    pub const fn shuttle_rate(&self) -> i8 {
        self.shuttle_rate
    }

    /// Notify decoder when a key is released (used to track `K` hold for `K+J`/`K+L`).
    pub fn key_up(&mut self, key: KeyCode) {
        if key == KeyCode::K {
            self.k_held = false;
        }
    }

    /// Decodes a key-down event into an [`EditorCommand`].
    pub fn decode(&mut self, key: KeyCode, mods: Modifiers) -> EditorCommand {
        // Primary-modifier shortcuts (Cmd/Ctrl + ...)
        if mods.primary() {
            return match key {
                KeyCode::Z if mods.shift => EditorCommand::Redo,
                KeyCode::Z => EditorCommand::Undo,
                KeyCode::Y => EditorCommand::Redo,
                KeyCode::B => EditorCommand::BladeAtPlayhead,
                KeyCode::L => EditorCommand::ToggleLinkSync,
                _ => EditorCommand::Noop,
            };
        }

        // Alt-modified shortcuts
        if mods.alt {
            return match key {
                KeyCode::X => EditorCommand::ClearInOut,
                _ => EditorCommand::Noop,
            };
        }

        match key {
            KeyCode::J => {
                if self.k_held {
                    self.shuttle_rate = 0;
                    EditorCommand::StepFrames(-1)
                } else {
                    self.shuttle_rate = match self.shuttle_rate {
                        r if r >= 0 => -1,
                        -1 => -2,
                        -2 => -4,
                        _ => -8,
                    };
                    EditorCommand::ShuttleReverse {
                        rate: self.shuttle_rate,
                    }
                }
            }
            KeyCode::K => {
                self.k_held = true;
                self.shuttle_rate = 0;
                EditorCommand::ShuttlePause
            }
            KeyCode::L => {
                if self.k_held {
                    self.shuttle_rate = 0;
                    EditorCommand::StepFrames(1)
                } else {
                    self.shuttle_rate = match self.shuttle_rate {
                        r if r <= 0 => 1,
                        1 => 2,
                        2 => 4,
                        _ => 8,
                    };
                    EditorCommand::ShuttleForward {
                        rate: self.shuttle_rate,
                    }
                }
            }
            KeyCode::Space => {
                self.shuttle_rate = 0;
                EditorCommand::TogglePlayPause
            }
            KeyCode::I => EditorCommand::MarkIn,
            KeyCode::O => EditorCommand::MarkOut,
            KeyCode::B => EditorCommand::SelectTool(EditTool::Blade),
            KeyCode::V => EditorCommand::SelectTool(EditTool::Select),
            KeyCode::A => EditorCommand::SelectTool(EditTool::TrackSelect),
            KeyCode::R if mods.shift => EditorCommand::SetTrimMode(TrimMode::Ripple),
            KeyCode::R => EditorCommand::SelectTool(EditTool::Range),
            KeyCode::T if mods.shift => EditorCommand::SetTrimMode(TrimMode::Roll),
            KeyCode::T => EditorCommand::SelectTool(EditTool::Trim),
            KeyCode::Y if mods.shift => EditorCommand::SetTrimMode(TrimMode::Slide),
            KeyCode::Y => EditorCommand::SetTrimMode(TrimMode::Slip),
            KeyCode::M => EditorCommand::AddMarker,
            KeyCode::Left => EditorCommand::StepFrames(if mods.shift { -10 } else { -1 }),
            KeyCode::Right => EditorCommand::StepFrames(if mods.shift { 10 } else { 1 }),
            KeyCode::Home => EditorCommand::JumpStart,
            KeyCode::End => EditorCommand::JumpEnd,
            KeyCode::Backspace | KeyCode::Delete => {
                if mods.shift {
                    EditorCommand::RippleDelete
                } else {
                    EditorCommand::DeleteSelection
                }
            }
            _ => EditorCommand::Noop,
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Scarlet 3-Column Layout Solver (MediaBin | Viewer + AI Chat | Inspector)
// ---------------------------------------------------------------------------

/// Integer pixel rectangle used by the 3-column workspace layout solver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl LayoutRect {
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    #[inline]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
}

/// Named workspace panes in the Scarlet 3-column layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspacePane {
    Toolbar,
    MediaBin,
    Viewer,
    AiChat,
    Inspector,
    Timeline,
    StatusBar,
}

/// Configuration knobs for [`solve_three_column_layout`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThreeColumnConfig {
    pub toolbar_h: i32,
    pub status_h: i32,
    pub gutter: i32,
    pub media_bin_ratio: f32,
    pub inspector_ratio: f32,
    pub timeline_ratio: f32,
    pub ai_chat_ratio: f32,
    pub min_media_bin_w: i32,
    pub min_center_w: i32,
    pub min_inspector_w: i32,
    pub min_timeline_h: i32,
    pub min_viewer_h: i32,
    pub min_ai_chat_h: i32,
    pub media_bin_open: bool,
    pub inspector_open: bool,
    pub ai_chat_open: bool,
}

impl Default for ThreeColumnConfig {
    fn default() -> Self {
        Self {
            toolbar_h: 36,
            status_h: 24,
            gutter: 2,
            media_bin_ratio: 0.22,
            inspector_ratio: 0.24,
            timeline_ratio: 0.36,
            ai_chat_ratio: 0.32,
            min_media_bin_w: 180,
            min_center_w: 260,
            min_inspector_w: 200,
            min_timeline_h: 140,
            min_viewer_h: 120,
            min_ai_chat_h: 96,
            media_bin_open: true,
            inspector_open: true,
            ai_chat_open: true,
        }
    }
}

/// Solved 3-column Scarlet workspace geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreeColumnLayout {
    pub toolbar: LayoutRect,
    pub media_bin: LayoutRect,
    pub center_column: LayoutRect,
    pub viewer: LayoutRect,
    pub ai_chat: LayoutRect,
    pub inspector: LayoutRect,
    pub timeline: LayoutRect,
    pub status_bar: LayoutRect,
}

impl ThreeColumnLayout {
    /// Returns which workspace pane contains `(px, py)`, if any.
    pub const fn hit_test(self, px: i32, py: i32) -> Option<WorkspacePane> {
        if self.toolbar.contains(px, py) {
            Some(WorkspacePane::Toolbar)
        } else if self.media_bin.contains(px, py) {
            Some(WorkspacePane::MediaBin)
        } else if self.viewer.contains(px, py) {
            Some(WorkspacePane::Viewer)
        } else if self.ai_chat.contains(px, py) {
            Some(WorkspacePane::AiChat)
        } else if self.inspector.contains(px, py) {
            Some(WorkspacePane::Inspector)
        } else if self.timeline.contains(px, py) {
            Some(WorkspacePane::Timeline)
        } else if self.status_bar.contains(px, py) {
            Some(WorkspacePane::StatusBar)
        } else {
            None
        }
    }
}

/// Computes the Scarlet 3-column layout (`MediaBin | Viewer + AI Chat | Inspector`)
/// above a full-width magnetic timeline dock, guaranteed non-overlapping and strictly
/// within `[0, width) x [0, height)`.
pub fn solve_three_column_layout(
    width: i32,
    height: i32,
    cfg: &ThreeColumnConfig,
) -> ThreeColumnLayout {
    let w = width.max(0);
    let h = height.max(0);
    let gutter = cfg.gutter.max(0);

    let toolbar_h = cfg.toolbar_h.clamp(0, h);
    let rem_after_top = (h - toolbar_h).max(0);
    let status_h = cfg.status_h.clamp(0, rem_after_top);
    let body_y = toolbar_h;
    let body_h = (rem_after_top - status_h).max(0);

    let toolbar = LayoutRect {
        x: 0,
        y: 0,
        w,
        h: toolbar_h,
    };
    let status_bar = LayoutRect {
        x: 0,
        y: h - status_h,
        w,
        h: status_h,
    };

    // Vertical split of body into upper 3-column deck and lower full-width timeline.
    let v_gutter = if body_h > gutter { gutter } else { 0 };
    let usable_body_h = (body_h - v_gutter).max(0);
    let desired_tl_h = ((usable_body_h as f32) * cfg.timeline_ratio.clamp(0.15, 0.75)) as i32;
    let min_upper_h = cfg.min_viewer_h.min(usable_body_h / 2);
    let timeline_h = desired_tl_h
        .max(cfg.min_timeline_h.min(usable_body_h - min_upper_h))
        .clamp(0, usable_body_h);
    let upper_h = (usable_body_h - timeline_h).max(0);

    let timeline = LayoutRect {
        x: 0,
        y: body_y + upper_h + v_gutter,
        w,
        h: timeline_h,
    };

    // Horizontal 3-column split of upper deck: MediaBin | Center | Inspector.
    let left_open = cfg.media_bin_open && w > 0;
    let right_open = cfg.inspector_open && w > 0;
    let h_gutters = (if left_open { 1 } else { 0 } + if right_open { 1 } else { 0 }) * gutter;
    let avail_w = (w - h_gutters).max(0);

    let mut left_w = if left_open {
        let desired = ((avail_w as f32) * cfg.media_bin_ratio.clamp(0.08, 0.45)) as i32;
        desired.max(cfg.min_media_bin_w)
    } else {
        0
    };
    let mut right_w = if right_open {
        let desired = ((avail_w as f32) * cfg.inspector_ratio.clamp(0.08, 0.45)) as i32;
        desired.max(cfg.min_inspector_w)
    } else {
        0
    };

    // Guarantee center column gets at least min_center_w (scaled down if window is tiny).
    let min_center = cfg.min_center_w.min(avail_w);
    let max_side_total = (avail_w - min_center).max(0);
    if left_w + right_w > max_side_total {
        let side_sum = (left_w + right_w).max(1);
        left_w = ((left_w as i64 * max_side_total as i64) / side_sum as i64) as i32;
        right_w = (max_side_total - left_w).max(0);
    }
    let center_w = (avail_w - left_w - right_w).max(0);

    let mut cursor_x = 0;
    let media_bin = if left_open && left_w > 0 {
        let r = LayoutRect {
            x: cursor_x,
            y: body_y,
            w: left_w,
            h: upper_h,
        };
        cursor_x += left_w + gutter;
        r
    } else {
        LayoutRect::EMPTY
    };

    let center_column = LayoutRect {
        x: cursor_x,
        y: body_y,
        w: center_w,
        h: upper_h,
    };
    cursor_x += center_w + if right_open { gutter } else { 0 };

    let inspector = if right_open && right_w > 0 {
        LayoutRect {
            x: cursor_x,
            y: body_y,
            w: right_w,
            h: upper_h,
        }
    } else {
        LayoutRect::EMPTY
    };

    // Split center column vertically into Viewer (top) + AI Chat (bottom).
    let (viewer, ai_chat) = if cfg.ai_chat_open && upper_h > gutter {
        let usable_c_h = (upper_h - gutter).max(0);
        let desired_chat_h = ((usable_c_h as f32) * cfg.ai_chat_ratio.clamp(0.15, 0.65)) as i32;
        let min_v = cfg.min_viewer_h.min(usable_c_h / 2);
        let chat_h = desired_chat_h
            .max(cfg.min_ai_chat_h.min(usable_c_h - min_v))
            .clamp(0, usable_c_h);
        let viewer_h = (usable_c_h - chat_h).max(0);
        (
            LayoutRect {
                x: center_column.x,
                y: center_column.y,
                w: center_column.w,
                h: viewer_h,
            },
            LayoutRect {
                x: center_column.x,
                y: center_column.y + viewer_h + gutter,
                w: center_column.w,
                h: chat_h,
            },
        )
    } else {
        (center_column, LayoutRect::EMPTY)
    };

    ThreeColumnLayout {
        toolbar,
        media_bin,
        center_column,
        viewer,
        ai_chat,
        inspector,
        timeline,
        status_bar,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_av_timeline() -> (MagneticTimeline, TrackId, TrackId, ClipId, ClipId, ClipId, ClipId) {
        let mut tl = MagneticTimeline::new(30, 1);
        let v = tl.add_track(EditTrackKind::Video, "V1", true);
        let a = tl.add_track(EditTrackKind::Audio, "A1", true);
        // Clip 1: frames [0..100), source [20..120) out of 200 (20f head handle, 80f tail handle)
        let (v1, a1, _) = tl.add_linked_av_clip(v, a, 1, 0, 20, 120, 200).unwrap();
        // Clip 2: frames [100..200), source [30..130) out of 200 (30f head handle, 70f tail handle)
        let (v2, a2, _) = tl.add_linked_av_clip(v, a, 2, 100, 30, 130, 200).unwrap();
        (tl, v, a, v1, a1, v2, a2)
    }

    #[test]
    fn linked_av_insert_is_one_undo_step() {
        let mut tl = MagneticTimeline::new(30, 1);
        let v = tl.add_track(EditTrackKind::Video, "V1", true);
        let a = tl.add_track(EditTrackKind::Audio, "A1", true);
        let (v1, a1, _) = tl.add_linked_av_clip(v, a, 1, 0, 20, 120, 200).unwrap();
        assert_eq!(tl.undo_depth(), 1);
        assert!(tl.undo());
        assert!(tl.clip(v1).is_none() && tl.clip(a1).is_none());
        assert!(tl.redo());
        assert!(tl.clip(v1).is_some() && tl.clip(a1).is_some());

        // A failed audio half leaves the timeline and the history as they were.
        tl.tracks[1].locked = true;
        let depth = tl.undo_depth();
        assert!(tl.add_linked_av_clip(v, a, 2, 100, 0, 50, 200).is_err());
        assert_eq!(tl.undo_depth(), depth);
        assert_eq!(tl.track(v).unwrap().clips.len(), 1);
    }

    #[test]
    fn ripple_drag_trim_in_and_out_syncs_linked_av_and_closes_gaps() {
        let (mut tl, _, _, v1, a1, v2, a2) = sample_av_timeline();

        // Ripple trim in-point of v1 inward by +15 frames -> duration 85, v2 & a2 pull to 85
        let out = tl.drag_trim_in(v1, 15, TrimMode::Ripple).unwrap();
        assert_eq!(out.applied_delta, 15);
        assert_eq!(tl.clip(v1).unwrap().source_in, 35);
        assert_eq!(tl.clip(a1).unwrap().source_in, 35);
        assert_eq!(tl.clip(v1).unwrap().duration(), 85);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 85);
        assert_eq!(tl.clip(a2).unwrap().timeline_start, 85);

        // Ripple trim out-point of v1 outward by +25 frames -> duration 110, v2 & a2 push to 110
        let out2 = tl.drag_trim_out(v1, 25, TrimMode::Ripple).unwrap();
        assert_eq!(out2.applied_delta, 25);
        assert_eq!(tl.clip(v1).unwrap().source_out, 145);
        assert_eq!(tl.clip(a1).unwrap().source_out, 145);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 110);
        assert_eq!(tl.clip(a2).unwrap().timeline_start, 110);

        // Undo restores previous state cleanly
        assert!(tl.undo());
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 85);
        assert!(tl.redo());
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 110);
    }

    #[test]
    fn roll_slip_and_slide_preserve_total_duration_and_av_sync() {
        let (mut tl, v, a, v1, a1, v2, a2) = sample_av_timeline();
        let (v3, a3, _) = tl.add_linked_av_clip(v, a, 3, 200, 40, 140, 200).unwrap();
        let total = tl.duration();
        assert_eq!(total, 300);

        // Roll edit between clip 1 and clip 2 by +20 frames
        let roll = tl.drag_trim_out(v1, 20, TrimMode::Roll).unwrap();
        assert_eq!(roll.applied_delta, 20);
        assert_eq!(tl.clip(v1).unwrap().duration(), 120);
        assert_eq!(tl.clip(a1).unwrap().duration(), 120);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 120);
        assert_eq!(tl.clip(a2).unwrap().timeline_start, 120);
        assert_eq!(tl.clip(v2).unwrap().source_in, 50);
        assert_eq!(tl.duration(), total);

        // Slip clip 2 by -15 frames (timeline start & duration unchanged, source window shifts)
        let slip = tl.drag_trim_in(v2, -15, TrimMode::Slip).unwrap();
        assert_eq!(slip.applied_delta, -15);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 120);
        assert_eq!(tl.clip(v2).unwrap().source_in, 35);
        assert_eq!(tl.clip(v2).unwrap().source_out, 115);
        assert_eq!(tl.clip(a2).unwrap().source_in, 35);
        assert_eq!(tl.duration(), total);

        // Slide clip 2 by +10 frames (clip 1 extends +10, clip 3 trims in +10, clip 2 duration fixed)
        let slide = tl.drag_trim_out(v2, 10, TrimMode::Slide).unwrap();
        assert_eq!(slide.applied_delta, 10);
        assert_eq!(tl.clip(v1).unwrap().duration(), 130);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 130);
        assert_eq!(tl.clip(v2).unwrap().duration(), 80);
        assert_eq!(tl.clip(v3).unwrap().timeline_start, 210);
        assert_eq!(tl.clip(a3).unwrap().timeline_start, 210);
        assert_eq!(tl.clip(v3).unwrap().source_in, 50);
        assert_eq!(tl.duration(), total);
    }

    #[test]
    fn blade_split_and_ripple_delete_maintain_magnetic_av_sync() {
        let (mut tl, v, a, v1, _a1, v2, a2) = sample_av_timeline();

        // Blade split clip 1 at frame 40 -> splits both V1 and A1, assigns new link group to right half
        let (left_v, right_v) = tl.blade_split(v1, 40).unwrap();
        assert_eq!(left_v, v1);
        assert_eq!(tl.track(v).unwrap().clips.len(), 3);
        assert_eq!(tl.track(a).unwrap().clips.len(), 3);
        let right_v_clip = tl.clip(right_v).unwrap().clone();
        let right_a_clip = tl.track(a).unwrap().clips[1].clone();
        assert_eq!(right_v_clip.timeline_start, 40);
        assert_eq!(right_v_clip.duration(), 60);
        assert_eq!(right_v_clip.source_in, 60);
        assert_eq!(right_v_clip.link_group, right_a_clip.link_group);
        assert_ne!(tl.clip(left_v).unwrap().link_group, right_v_clip.link_group);

        // Ripple delete the right half of clip 1 (60 frames) -> clip 2 snaps from 100 to 40 on both V1 & A1
        let closed = tl.ripple_delete(right_v).unwrap();
        assert_eq!(closed, 60);
        assert_eq!(tl.track(v).unwrap().clips.len(), 2);
        assert_eq!(tl.track(a).unwrap().clips.len(), 2);
        assert_eq!(tl.clip(v2).unwrap().timeline_start, 40);
        assert_eq!(tl.clip(a2).unwrap().timeline_start, 40);
        assert_eq!(tl.duration(), 140);
    }

    #[test]
    fn shortcut_decoder_handles_jkl_shuttle_io_blade_select_and_undo() {
        let mut dec = ShortcutDecoder::new();

        // Forward shuttle L: 1 -> 2 -> 4 -> 8
        assert_eq!(dec.decode(KeyCode::L, Modifiers::NONE), EditorCommand::ShuttleForward { rate: 1 });
        assert_eq!(dec.decode(KeyCode::L, Modifiers::NONE), EditorCommand::ShuttleForward { rate: 2 });
        assert_eq!(dec.decode(KeyCode::L, Modifiers::NONE), EditorCommand::ShuttleForward { rate: 4 });
        assert_eq!(dec.decode(KeyCode::L, Modifiers::NONE), EditorCommand::ShuttleForward { rate: 8 });

        // K pauses, K+J steps -1 frame, K+L steps +1 frame
        assert_eq!(dec.decode(KeyCode::K, Modifiers::NONE), EditorCommand::ShuttlePause);
        assert_eq!(dec.decode(KeyCode::J, Modifiers::NONE), EditorCommand::StepFrames(-1));
        assert_eq!(dec.decode(KeyCode::L, Modifiers::NONE), EditorCommand::StepFrames(1));
        dec.key_up(KeyCode::K);

        // Reverse shuttle J: -1 -> -2
        assert_eq!(dec.decode(KeyCode::J, Modifiers::NONE), EditorCommand::ShuttleReverse { rate: -1 });
        assert_eq!(dec.decode(KeyCode::J, Modifiers::NONE), EditorCommand::ShuttleReverse { rate: -2 });

        // I/O, B, V, Cmd+Z, Ctrl+Shift+Z
        assert_eq!(dec.decode(KeyCode::I, Modifiers::NONE), EditorCommand::MarkIn);
        assert_eq!(dec.decode(KeyCode::O, Modifiers::NONE), EditorCommand::MarkOut);
        assert_eq!(dec.decode(KeyCode::B, Modifiers::NONE), EditorCommand::SelectTool(EditTool::Blade));
        assert_eq!(dec.decode(KeyCode::V, Modifiers::NONE), EditorCommand::SelectTool(EditTool::Select));

        let cmd = Modifiers { cmd: true, ..Modifiers::NONE };
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Modifiers::NONE };
        assert_eq!(dec.decode(KeyCode::Z, cmd), EditorCommand::Undo);
        assert_eq!(dec.decode(KeyCode::Z, ctrl_shift), EditorCommand::Redo);
    }

    #[test]
    fn three_column_layout_solver_is_non_overlapping_and_supports_panel_toggles() {
        let cfg = ThreeColumnConfig::default();
        let l = solve_three_column_layout(1440, 900, &cfg);

        // Verify all panes are non-empty and within [0..1440) x [0..900)
        for r in [l.toolbar, l.media_bin, l.viewer, l.ai_chat, l.inspector, l.timeline, l.status_bar] {
            assert!(!r.is_empty());
            assert!(r.x >= 0 && r.y >= 0 && r.right() <= 1440 && r.bottom() <= 900);
        }

        // Strict left-to-right ordering: MediaBin | Viewer+AIChat | Inspector
        assert!(l.media_bin.right() <= l.center_column.x);
        assert!(l.center_column.right() <= l.inspector.x);
        // Viewer sits above AI Chat inside center column
        assert_eq!(l.viewer.x, l.center_column.x);
        assert_eq!(l.ai_chat.x, l.center_column.x);
        assert!(l.viewer.bottom() <= l.ai_chat.y);
        // Timeline spans full width below the 3 columns
        assert_eq!(l.timeline.w, 1440);
        assert!(l.center_column.bottom() <= l.timeline.y);

        // Hit-testing finds every pane
        assert_eq!(l.hit_test(l.media_bin.x + 10, l.media_bin.y + 10), Some(WorkspacePane::MediaBin));
        assert_eq!(l.hit_test(l.viewer.x + 10, l.viewer.y + 10), Some(WorkspacePane::Viewer));
        assert_eq!(l.hit_test(l.ai_chat.x + 10, l.ai_chat.y + 10), Some(WorkspacePane::AiChat));
        assert_eq!(l.hit_test(l.inspector.x + 10, l.inspector.y + 10), Some(WorkspacePane::Inspector));
        assert_eq!(l.hit_test(l.timeline.x + 10, l.timeline.y + 10), Some(WorkspacePane::Timeline));

        // Collapsing AI chat gives full center column height to Viewer
        let mut no_chat = cfg;
        no_chat.ai_chat_open = false;
        let l2 = solve_three_column_layout(1440, 900, &no_chat);
        assert!(l2.ai_chat.is_empty());
        assert_eq!(l2.viewer, l2.center_column);

        // Tiny window never produces negative sizes
        let tiny = solve_three_column_layout(120, 80, &cfg);
        assert!(tiny.viewer.w >= 0 && tiny.viewer.h >= 0);
        assert!(tiny.timeline.w >= 0 && tiny.timeline.h >= 0);
    }
}
