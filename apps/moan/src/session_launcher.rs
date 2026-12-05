// SPDX-License-Identifier: GPL-3.0-only
//! Ableton-Style Session View Clip Launcher (`#![no_std]` + `alloc`).
//!
//! Features:
//! - Tracks × Scenes clip grid with [`ClipSlotState`] (`Empty`, `Stopped`, `Queued`,
//!   `Playing`, `Stopping`) and per-clip metadata ([`ClipSlot`]).
//! - Per-track arm, mute, and solo controls with standard DAW solo-overrides-mute
//!   audibility logic.
//! - Per-scene names and optional tempo (BPM) / time-signature overrides applied
//!   automatically when a scene launches.
//! - Global [`LaunchQuantization`] (`None`, `Quarter`, `Half`, `Bar1`, `Bar2`, `Bar4`)
//!   synchronized to a beat/tick clock via [`SessionLauncher::advance_ticks`].
//! - Per-clip [`FollowAction`] (`None`, `Stop`, `PlayAgain`, `Next`, `Previous`,
//!   `First`, `Last`, `Random`, `Other`) with deterministic PRNG seed and bar-duration
//!   triggering.
//! - Structured transport events ([`LauncherEvent`]) returned by [`SessionLauncher::trigger_clip`],
//!   [`SessionLauncher::trigger_scene`], [`SessionLauncher::stop_track`],
//!   [`SessionLauncher::stop_all_clips`], and [`SessionLauncher::advance_ticks`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Default pulses (ticks) per quarter note.
pub const DEFAULT_PPQN: u64 = 960;

/// Default project tempo in BPM.
pub const DEFAULT_BPM: f32 = 120.0;

// ---------------------------------------------------------------------------
// Time Signature & Quantization
// ---------------------------------------------------------------------------

/// Musical time signature (e.g. `4/4`, `3/4`, `6/8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSignature {
    pub numerator: u8,
    pub denominator: u8,
}

impl Default for TimeSignature {
    fn default() -> Self {
        Self {
            numerator: 4,
            denominator: 4,
        }
    }
}

impl TimeSignature {
    pub const fn new(numerator: u8, denominator: u8) -> Self {
        let num = if numerator == 0 { 4 } else { numerator };
        let den = if denominator == 0 { 4 } else { denominator };
        Self {
            numerator: num,
            denominator: den,
        }
    }

    /// Number of ticks in a single bar at the given `ppqn` (ticks per quarter note).
    #[inline]
    pub const fn ticks_per_bar(self, ppqn: u64) -> u64 {
        let den = if self.denominator == 0 {
            4
        } else {
            self.denominator as u64
        };
        let num = if self.numerator == 0 {
            4
        } else {
            self.numerator as u64
        };
        (ppqn * 4 * num) / den
    }
}

/// Global launch quantization grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchQuantization {
    /// Launch or stop immediately on trigger (0-tick latency).
    None,
    /// Quantize to the next quarter note (`1/4`).
    Quarter,
    /// Quantize to the next half note (`1/2`).
    Half,
    /// Quantize to the next 1-bar boundary.
    Bar1,
    /// Quantize to the next 2-bar boundary.
    Bar2,
    /// Quantize to the next 4-bar boundary.
    Bar4,
}

impl LaunchQuantization {
    /// Grid spacing in ticks (`0` for [`LaunchQuantization::None`]).
    #[inline]
    pub const fn grid_ticks(self, ppqn: u64, ts: TimeSignature) -> u64 {
        let bar = ts.ticks_per_bar(ppqn);
        match self {
            LaunchQuantization::None => 0,
            LaunchQuantization::Quarter => ppqn,
            LaunchQuantization::Half => ppqn * 2,
            LaunchQuantization::Bar1 => bar,
            LaunchQuantization::Bar2 => bar * 2,
            LaunchQuantization::Bar4 => bar * 4,
        }
    }
}

// ---------------------------------------------------------------------------
// Follow Actions & Deterministic PRNG
// ---------------------------------------------------------------------------

/// Action taken automatically after a clip plays for `after_bars` bars.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowActionKind {
    None,
    Stop,
    PlayAgain,
    Next,
    Previous,
    First,
    Last,
    Random,
    Other,
}

/// Per-clip follow action configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowAction {
    pub kind: FollowActionKind,
    /// Number of bars the clip plays before triggering `kind` (`0` disables).
    pub after_bars: u32,
}

impl Default for FollowAction {
    fn default() -> Self {
        Self {
            kind: FollowActionKind::None,
            after_bars: 0,
        }
    }
}

impl FollowAction {
    pub const fn new(kind: FollowActionKind, after_bars: u32) -> Self {
        Self { kind, after_bars }
    }
}

/// Deterministic SplitMix64 PRNG for reproducible `Random` / `Other` follow actions.
#[derive(Clone, Copy, Debug)]
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}

// ---------------------------------------------------------------------------
// Clip Slot, Track & Scene Data Structures
// ---------------------------------------------------------------------------

/// Runtime playback state of a clip slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipSlotState {
    Empty,
    Stopped,
    Queued,
    Playing,
    Stopping,
}

/// Metadata for a populated clip inside a [`ClipSlot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipInfo {
    pub name: String,
    /// Nominal clip length in bars (`>= 1`).
    pub length_bars: u32,
    /// Whether the clip loops continuously when no follow action overrides it.
    pub looping: bool,
    /// Optional follow action triggered after `after_bars`.
    pub follow_action: FollowAction,
}

impl ClipInfo {
    pub fn new(name: impl Into<String>, length_bars: u32) -> Self {
        Self {
            name: name.into(),
            length_bars: length_bars.max(1),
            looping: true,
            follow_action: FollowAction::default(),
        }
    }

    pub fn with_follow_action(mut self, action: FollowAction) -> Self {
        self.follow_action = action;
        self
    }
}

/// A single cell in the Tracks × Scenes session grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipSlot {
    pub state: ClipSlotState,
    pub clip: Option<ClipInfo>,
}

impl ClipSlot {
    pub const fn empty() -> Self {
        Self {
            state: ClipSlotState::Empty,
            clip: None,
        }
    }

    pub fn populated(info: ClipInfo) -> Self {
        Self {
            state: ClipSlotState::Stopped,
            clip: Some(info),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.clip.is_none()
    }
}

/// Pending quantized action on a single track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingTrackAction {
    Launch { scene: usize, scheduled_tick: u64 },
    Stop { scheduled_tick: u64 },
}

impl PendingTrackAction {
    #[inline]
    fn scheduled_tick(self) -> u64 {
        match self {
            PendingTrackAction::Launch { scheduled_tick, .. } => scheduled_tick,
            PendingTrackAction::Stop { scheduled_tick } => scheduled_tick,
        }
    }
}

/// A track column in the Session View grid.
#[derive(Clone, Debug)]
pub struct SessionTrack {
    pub name: String,
    pub armed: bool,
    pub muted: bool,
    pub solo: bool,
    pub slots: Vec<ClipSlot>,
    playing_scene: Option<usize>,
    play_start_tick: u64,
    pending: Option<PendingTrackAction>,
}

impl SessionTrack {
    fn new(name: String, num_scenes: usize) -> Self {
        Self {
            name,
            armed: false,
            muted: false,
            solo: false,
            slots: vec![ClipSlot::empty(); num_scenes],
            playing_scene: None,
            play_start_tick: 0,
            pending: None,
        }
    }

    #[inline]
    pub fn playing_scene(&self) -> Option<usize> {
        self.playing_scene
    }
}

/// A scene row in the Session View grid with optional tempo & time-signature overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionScene {
    pub name: String,
    pub tempo_bpm: Option<f32>,
    pub time_signature: Option<TimeSignature>,
}

impl SessionScene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            tempo_bpm: None,
            time_signature: None,
        }
    }

    pub fn with_tempo(mut self, bpm: f32) -> Self {
        self.tempo_bpm = Some(bpm.clamp(20.0, 300.0));
        self
    }

    pub fn with_time_signature(mut self, ts: TimeSignature) -> Self {
        self.time_signature = Some(ts);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingScene {
    scene: usize,
    scheduled_tick: u64,
}

// ---------------------------------------------------------------------------
// Structured Transport Events
// ---------------------------------------------------------------------------

/// Structured transport event emitted by [`SessionLauncher`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LauncherEvent {
    ClipQueued {
        track: usize,
        scene: usize,
        scheduled_tick: u64,
    },
    ClipLaunched {
        track: usize,
        scene: usize,
        tick: u64,
    },
    ClipStopQueued {
        track: usize,
        scene: usize,
        scheduled_tick: u64,
    },
    ClipStopped {
        track: usize,
        scene: usize,
        tick: u64,
    },
    SceneLaunched {
        scene: usize,
        tick: u64,
    },
    TempoChanged {
        bpm: f32,
        tick: u64,
    },
    TimeSignatureChanged {
        time_signature: TimeSignature,
        tick: u64,
    },
    FollowActionTriggered {
        track: usize,
        from_scene: usize,
        action: FollowActionKind,
        tick: u64,
    },
}

// ---------------------------------------------------------------------------
// SessionLauncher
// ---------------------------------------------------------------------------

/// Ableton-style Session View Clip Launcher managing a Tracks × Scenes grid.
#[derive(Clone, Debug)]
pub struct SessionLauncher {
    tracks: Vec<SessionTrack>,
    scenes: Vec<SessionScene>,
    quantization: LaunchQuantization,
    ppqn: u64,
    tempo_bpm: f32,
    time_signature: TimeSignature,
    current_tick: u64,
    pending_scene: Option<PendingScene>,
    rng: DeterministicRng,
}

impl SessionLauncher {
    /// Create a new `num_tracks × num_scenes` Session Launcher with deterministic PRNG `seed`.
    pub fn new(num_tracks: usize, num_scenes: usize, seed: u64) -> Self {
        let mut tracks = Vec::with_capacity(num_tracks);
        for t in 0..num_tracks {
            tracks.push(SessionTrack::new(
                alloc::format!("Track {}", t + 1),
                num_scenes,
            ));
        }
        let mut scenes = Vec::with_capacity(num_scenes);
        for s in 0..num_scenes {
            scenes.push(SessionScene::new(alloc::format!("Scene {}", s + 1)));
        }
        Self {
            tracks,
            scenes,
            quantization: LaunchQuantization::Bar1,
            ppqn: DEFAULT_PPQN,
            tempo_bpm: DEFAULT_BPM,
            time_signature: TimeSignature::default(),
            current_tick: 0,
            pending_scene: None,
            rng: DeterministicRng::new(seed),
        }
    }

    #[inline]
    pub fn num_tracks(&self) -> usize {
        self.tracks.len()
    }

    #[inline]
    pub fn num_scenes(&self) -> usize {
        self.scenes.len()
    }

    #[inline]
    pub fn current_tick(&self) -> u64 {
        self.current_tick
    }

    #[inline]
    pub fn ppqn(&self) -> u64 {
        self.ppqn
    }

    #[inline]
    pub fn tempo_bpm(&self) -> f32 {
        self.tempo_bpm
    }

    #[inline]
    pub fn time_signature(&self) -> TimeSignature {
        self.time_signature
    }

    #[inline]
    pub fn ticks_per_bar(&self) -> u64 {
        self.time_signature.ticks_per_bar(self.ppqn)
    }

    #[inline]
    pub fn quantization(&self) -> LaunchQuantization {
        self.quantization
    }

    pub fn set_quantization(&mut self, q: LaunchQuantization) {
        self.quantization = q;
    }

    pub fn set_tempo(&mut self, bpm: f32) {
        self.tempo_bpm = bpm.clamp(20.0, 300.0);
    }

    pub fn set_time_signature(&mut self, ts: TimeSignature) {
        self.time_signature = ts;
    }

    /// Place or replace a clip at `(track, scene)`.
    pub fn set_clip(&mut self, track: usize, scene: usize, info: ClipInfo) -> bool {
        if let Some(t) = self.tracks.get_mut(track) {
            if let Some(slot) = t.slots.get_mut(scene) {
                *slot = ClipSlot::populated(info);
                return true;
            }
        }
        false
    }

    /// Remove a clip at `(track, scene)`.
    pub fn clear_clip(&mut self, track: usize, scene: usize) -> bool {
        if let Some(t) = self.tracks.get_mut(track) {
            if let Some(slot) = t.slots.get_mut(scene) {
                if t.playing_scene == Some(scene) {
                    t.playing_scene = None;
                }
                *slot = ClipSlot::empty();
                return true;
            }
        }
        false
    }

    /// Configure metadata (name, tempo override, time-signature override) for `scene`.
    pub fn set_scene(&mut self, scene: usize, meta: SessionScene) -> bool {
        if let Some(s) = self.scenes.get_mut(scene) {
            *s = meta;
            return true;
        }
        false
    }

    pub fn scene(&self, scene: usize) -> Option<&SessionScene> {
        self.scenes.get(scene)
    }

    pub fn track(&self, track: usize) -> Option<&SessionTrack> {
        self.tracks.get(track)
    }

    pub fn slot(&self, track: usize, scene: usize) -> Option<&ClipSlot> {
        self.tracks.get(track)?.slots.get(scene)
    }

    pub fn slot_state(&self, track: usize, scene: usize) -> Option<ClipSlotState> {
        self.slot(track, scene).map(|s| s.state)
    }

    // --- Track arm / mute / solo ---

    pub fn set_track_arm(&mut self, track: usize, armed: bool) -> bool {
        if let Some(t) = self.tracks.get_mut(track) {
            t.armed = armed;
            true
        } else {
            false
        }
    }

    pub fn set_track_mute(&mut self, track: usize, muted: bool) -> bool {
        if let Some(t) = self.tracks.get_mut(track) {
            t.muted = muted;
            true
        } else {
            false
        }
    }

    pub fn set_track_solo(&mut self, track: usize, solo: bool) -> bool {
        if let Some(t) = self.tracks.get_mut(track) {
            t.solo = solo;
            true
        } else {
            false
        }
    }

    /// Returns whether `track` is currently audible (solo overrides mute across tracks).
    pub fn is_track_audible(&self, track: usize) -> bool {
        let Some(t) = self.tracks.get(track) else {
            return false;
        };
        let any_solo = self.tracks.iter().any(|tr| tr.solo);
        if any_solo {
            t.solo
        } else {
            !t.muted
        }
    }

    // --- Quantization boundary helper ---

    #[inline]
    fn next_quantized_tick(&self) -> Option<u64> {
        let q = self.quantization.grid_ticks(self.ppqn, self.time_signature);
        if q == 0 {
            None
        } else {
            Some(((self.current_tick / q) + 1) * q)
        }
    }

    // --- Trigger / Stop API ---

    /// Trigger a clip slot at `(track, scene)`.
    ///
    /// If the slot is empty, this stops the track (matching Ableton Session View).
    /// Respects global [`LaunchQuantization`].
    pub fn trigger_clip(&mut self, track: usize, scene: usize) -> Vec<LauncherEvent> {
        let mut events = Vec::new();
        if track >= self.tracks.len() || scene >= self.scenes.len() {
            return events;
        }
        if self.tracks[track].slots[scene].is_empty() {
            return self.stop_track(track);
        }

        if let Some(scheduled_tick) = self.next_quantized_tick() {
            self.clear_pending_slot_visuals(track);
            self.tracks[track].slots[scene].state = ClipSlotState::Queued;
            self.tracks[track].pending = Some(PendingTrackAction::Launch {
                scene,
                scheduled_tick,
            });
            events.push(LauncherEvent::ClipQueued {
                track,
                scene,
                scheduled_tick,
            });
        } else {
            // An immediate launch replaces whatever was queued on this track.
            self.clear_pending_slot_visuals(track);
            self.execute_clip_launch(track, scene, self.current_tick, &mut events);
        }
        events
    }

    /// Trigger an entire scene row across all tracks.
    ///
    /// Non-empty slots in `scene` launch; tracks with an empty slot in `scene` stop.
    /// Applies the scene's tempo and time-signature overrides when the scene launches.
    pub fn trigger_scene(&mut self, scene: usize) -> Vec<LauncherEvent> {
        let mut events = Vec::new();
        if scene >= self.scenes.len() {
            return events;
        }

        if let Some(scheduled_tick) = self.next_quantized_tick() {
            self.pending_scene = Some(PendingScene {
                scene,
                scheduled_tick,
            });
            for t in 0..self.tracks.len() {
                self.clear_pending_slot_visuals(t);
                if !self.tracks[t].slots[scene].is_empty() {
                    self.tracks[t].slots[scene].state = ClipSlotState::Queued;
                    self.tracks[t].pending = Some(PendingTrackAction::Launch {
                        scene,
                        scheduled_tick,
                    });
                    events.push(LauncherEvent::ClipQueued {
                        track: t,
                        scene,
                        scheduled_tick,
                    });
                } else if let Some(playing) = self.tracks[t].playing_scene {
                    self.tracks[t].slots[playing].state = ClipSlotState::Stopping;
                    self.tracks[t].pending = Some(PendingTrackAction::Stop { scheduled_tick });
                    events.push(LauncherEvent::ClipStopQueued {
                        track: t,
                        scene: playing,
                        scheduled_tick,
                    });
                }
            }
        } else {
            let tick = self.current_tick;
            self.pending_scene = None;
            self.apply_scene_meta(scene, tick, &mut events);
            for t in 0..self.tracks.len() {
                self.clear_pending_slot_visuals(t);
                if !self.tracks[t].slots[scene].is_empty() {
                    self.execute_clip_launch(t, scene, tick, &mut events);
                } else {
                    self.execute_track_stop(t, tick, &mut events);
                }
            }
        }
        events
    }

    /// Stop playback on `track` (respecting global [`LaunchQuantization`]).
    pub fn stop_track(&mut self, track: usize) -> Vec<LauncherEvent> {
        let mut events = Vec::new();
        if track >= self.tracks.len() {
            return events;
        }

        if let Some(scheduled_tick) = self.next_quantized_tick() {
            self.clear_pending_slot_visuals(track);
            if let Some(playing) = self.tracks[track].playing_scene {
                self.tracks[track].slots[playing].state = ClipSlotState::Stopping;
                self.tracks[track].pending = Some(PendingTrackAction::Stop { scheduled_tick });
                events.push(LauncherEvent::ClipStopQueued {
                    track,
                    scene: playing,
                    scheduled_tick,
                });
            }
        } else {
            self.clear_pending_slot_visuals(track);
            self.execute_track_stop(track, self.current_tick, &mut events);
        }
        events
    }

    /// Stop playback on all tracks (respecting global [`LaunchQuantization`]).
    pub fn stop_all_clips(&mut self) -> Vec<LauncherEvent> {
        let mut events = Vec::new();
        self.pending_scene = None;
        for t in 0..self.tracks.len() {
            let mut ev = self.stop_track(t);
            events.append(&mut ev);
        }
        events
    }

    /// Advance the session clock by `delta_ticks`, firing quantized launches,
    /// stops, scene overrides, and per-clip follow actions in exact chronological order.
    pub fn advance_ticks(&mut self, delta_ticks: u64) -> Vec<LauncherEvent> {
        let mut events = Vec::new();
        if delta_ticks == 0 {
            return events;
        }
        let target_tick = self.current_tick.saturating_add(delta_ticks);

        loop {
            let Some(next_tick) = self.earliest_due_tick(target_tick) else {
                self.current_tick = target_tick;
                break;
            };
            self.current_tick = next_tick;

            // 1. Apply any pending scene metadata due at `next_tick`
            if let Some(ps) = self.pending_scene {
                if ps.scheduled_tick == next_tick {
                    self.pending_scene = None;
                    self.apply_scene_meta(ps.scene, next_tick, &mut events);
                }
            }

            // 2. Execute pending quantized track launches / stops due at `next_tick`
            let mut handled_by_pending = vec![false; self.tracks.len()];
            for t in 0..self.tracks.len() {
                if let Some(action) = self.tracks[t].pending {
                    if action.scheduled_tick() == next_tick {
                        self.tracks[t].pending = None;
                        handled_by_pending[t] = true;
                        match action {
                            PendingTrackAction::Launch { scene, .. } => {
                                self.execute_clip_launch(t, scene, next_tick, &mut events);
                            }
                            PendingTrackAction::Stop { .. } => {
                                self.execute_track_stop(t, next_tick, &mut events);
                            }
                        }
                    }
                }
            }

            // 3. Evaluate follow actions due at `next_tick` for tracks not overridden above
            for t in 0..self.tracks.len() {
                if handled_by_pending[t] {
                    continue;
                }
                if let Some((from_scene, fa_kind)) = self.follow_action_due_at(t, next_tick) {
                    events.push(LauncherEvent::FollowActionTriggered {
                        track: t,
                        from_scene,
                        action: fa_kind,
                        tick: next_tick,
                    });
                    self.execute_follow_action(t, from_scene, fa_kind, next_tick, &mut events);
                }
            }
        }

        events
    }

    // --- Internal execution helpers ---

    fn clear_pending_slot_visuals(&mut self, track: usize) {
        if let Some(prev) = self.tracks[track].pending.take() {
            match prev {
                PendingTrackAction::Launch { scene, .. } => {
                    let is_playing = self.tracks[track].playing_scene == Some(scene);
                    if !self.tracks[track].slots[scene].is_empty() {
                        self.tracks[track].slots[scene].state = if is_playing {
                            ClipSlotState::Playing
                        } else {
                            ClipSlotState::Stopped
                        };
                    }
                }
                PendingTrackAction::Stop { .. } => {
                    if let Some(playing) = self.tracks[track].playing_scene {
                        if !self.tracks[track].slots[playing].is_empty() {
                            self.tracks[track].slots[playing].state = ClipSlotState::Playing;
                        }
                    }
                }
            }
        }
    }

    fn apply_scene_meta(&mut self, scene: usize, tick: u64, events: &mut Vec<LauncherEvent>) {
        if let Some(s) = self.scenes.get(scene).cloned() {
            events.push(LauncherEvent::SceneLaunched { scene, tick });
            if let Some(bpm) = s.tempo_bpm {
                self.tempo_bpm = bpm;
                events.push(LauncherEvent::TempoChanged { bpm, tick });
            }
            if let Some(ts) = s.time_signature {
                self.time_signature = ts;
                events.push(LauncherEvent::TimeSignatureChanged {
                    time_signature: ts,
                    tick,
                });
            }
        }
    }

    fn execute_clip_launch(
        &mut self,
        track: usize,
        scene: usize,
        tick: u64,
        events: &mut Vec<LauncherEvent>,
    ) {
        if self.tracks[track].slots[scene].is_empty() {
            return;
        }
        // Stop previously playing clip if different
        if let Some(prev_scene) = self.tracks[track].playing_scene {
            if prev_scene != scene && !self.tracks[track].slots[prev_scene].is_empty() {
                self.tracks[track].slots[prev_scene].state = ClipSlotState::Stopped;
                events.push(LauncherEvent::ClipStopped {
                    track,
                    scene: prev_scene,
                    tick,
                });
            }
        }
        self.tracks[track].slots[scene].state = ClipSlotState::Playing;
        self.tracks[track].playing_scene = Some(scene);
        self.tracks[track].play_start_tick = tick;
        events.push(LauncherEvent::ClipLaunched { track, scene, tick });
    }

    fn execute_track_stop(&mut self, track: usize, tick: u64, events: &mut Vec<LauncherEvent>) {
        if let Some(prev_scene) = self.tracks[track].playing_scene.take() {
            if !self.tracks[track].slots[prev_scene].is_empty() {
                self.tracks[track].slots[prev_scene].state = ClipSlotState::Stopped;
            }
            events.push(LauncherEvent::ClipStopped {
                track,
                scene: prev_scene,
                tick,
            });
        }
    }

    fn follow_action_trigger_tick(&self, track: usize) -> Option<u64> {
        let tr = &self.tracks[track];
        let scene = tr.playing_scene?;
        let clip = tr.slots[scene].clip.as_ref()?;
        if clip.follow_action.kind == FollowActionKind::None || clip.follow_action.after_bars == 0 {
            return None;
        }
        let bar_ticks = self.ticks_per_bar();
        let dur = (clip.follow_action.after_bars as u64).saturating_mul(bar_ticks);
        if dur == 0 {
            return None;
        }
        Some(tr.play_start_tick.saturating_add(dur))
    }

    fn follow_action_due_at(&self, track: usize, tick: u64) -> Option<(usize, FollowActionKind)> {
        let due = self.follow_action_trigger_tick(track)?;
        if due == tick {
            let scene = self.tracks[track].playing_scene?;
            let kind = self.tracks[track].slots[scene].clip.as_ref()?.follow_action.kind;
            Some((scene, kind))
        } else {
            None
        }
    }

    fn earliest_due_tick(&self, target_tick: u64) -> Option<u64> {
        let mut earliest: Option<u64> = None;
        let mut consider = |t: u64| {
            if t > self.current_tick && t <= target_tick {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(t),
                    None => t,
                });
            }
        };

        if let Some(ps) = self.pending_scene {
            consider(ps.scheduled_tick);
        }
        for t in 0..self.tracks.len() {
            if let Some(p) = self.tracks[t].pending {
                consider(p.scheduled_tick());
            }
            if let Some(fa_tick) = self.follow_action_trigger_tick(t) {
                consider(fa_tick);
            }
        }
        earliest
    }

    fn populated_scenes_in_track(&self, track: usize) -> Vec<usize> {
        self.tracks[track]
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (!s.is_empty()).then_some(i))
            .collect()
    }

    fn execute_follow_action(
        &mut self,
        track: usize,
        from_scene: usize,
        kind: FollowActionKind,
        tick: u64,
        events: &mut Vec<LauncherEvent>,
    ) {
        let populated = self.populated_scenes_in_track(track);
        if populated.is_empty() {
            return;
        }

        match kind {
            FollowActionKind::None => {}
            FollowActionKind::Stop => {
                self.execute_track_stop(track, tick, events);
            }
            FollowActionKind::PlayAgain => {
                self.execute_clip_launch(track, from_scene, tick, events);
            }
            FollowActionKind::Next => {
                let target = populated
                    .iter()
                    .copied()
                    .find(|&s| s > from_scene)
                    .unwrap_or(populated[0]);
                self.execute_clip_launch(track, target, tick, events);
            }
            FollowActionKind::Previous => {
                let target = populated
                    .iter()
                    .copied()
                    .rev()
                    .find(|&s| s < from_scene)
                    .unwrap_or(*populated.last().unwrap());
                self.execute_clip_launch(track, target, tick, events);
            }
            FollowActionKind::First => {
                self.execute_clip_launch(track, populated[0], tick, events);
            }
            FollowActionKind::Last => {
                self.execute_clip_launch(track, *populated.last().unwrap(), tick, events);
            }
            FollowActionKind::Random => {
                let idx = self.rng.next_usize(populated.len());
                self.execute_clip_launch(track, populated[idx], tick, events);
            }
            FollowActionKind::Other => {
                let others: Vec<usize> = populated
                    .into_iter()
                    .filter(|&s| s != from_scene)
                    .collect();
                let target = if others.is_empty() {
                    from_scene
                } else {
                    let idx = self.rng.next_usize(others.len());
                    others[idx]
                };
                self.execute_clip_launch(track, target, tick, events);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_launch_stop_and_scene_cancel_queued_actions() {
        let mut l = SessionLauncher::new(1, 3, 42);
        l.set_clip(0, 0, ClipInfo::new("A", 2));
        l.set_clip(0, 1, ClipInfo::new("B", 2));
        l.advance_ticks(100);

        // Queue B for the next bar, then launch A immediately: B must not fire later.
        l.set_quantization(LaunchQuantization::Bar1);
        l.trigger_clip(0, 1);
        assert_eq!(l.slot_state(0, 1), Some(ClipSlotState::Queued));
        l.set_quantization(LaunchQuantization::None);
        l.trigger_clip(0, 0);
        assert!(l.track(0).unwrap().pending.is_none());
        assert_eq!(l.slot_state(0, 1), Some(ClipSlotState::Stopped));
        l.advance_ticks(8000);
        assert_eq!(l.track(0).unwrap().playing_scene(), Some(0));

        // Queue a launch, then stop immediately: nothing starts at the boundary.
        l.set_quantization(LaunchQuantization::Bar1);
        l.trigger_clip(0, 1);
        l.set_quantization(LaunchQuantization::None);
        l.stop_track(0);
        assert!(l.track(0).unwrap().pending.is_none());
        l.advance_ticks(8000);
        assert_eq!(l.track(0).unwrap().playing_scene(), None);
        assert_eq!(l.slot_state(0, 1), Some(ClipSlotState::Stopped));

        // Queue a scene, then launch another scene immediately: the queued one is dropped.
        l.set_quantization(LaunchQuantization::Bar1);
        l.trigger_scene(1);
        l.set_quantization(LaunchQuantization::None);
        l.trigger_scene(0);
        assert!(l.track(0).unwrap().pending.is_none());
        l.advance_ticks(8000);
        assert_eq!(l.track(0).unwrap().playing_scene(), Some(0));
        assert_eq!(l.slot_state(0, 1), Some(ClipSlotState::Stopped));
    }

    #[test]
    fn quantized_clip_launch_fires_at_exact_grid_boundary() {
        let mut launcher = SessionLauncher::new(2, 4, 42);
        launcher.set_clip(0, 0, ClipInfo::new("Kick Loop", 2));
        launcher.set_quantization(LaunchQuantization::Bar1); // 4 * 960 = 3840 ticks

        // Advance partway into bar 1 (tick 500)
        assert!(launcher.advance_ticks(500).is_empty());

        // Trigger clip -> should queue for tick 3840
        let ev = launcher.trigger_clip(0, 0);
        assert_eq!(
            ev,
            vec![LauncherEvent::ClipQueued {
                track: 0,
                scene: 0,
                scheduled_tick: 3840
            }]
        );
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Queued));

        // Advance to tick 3839 -> still queued, not yet launched
        assert!(launcher.advance_ticks(3339).is_empty());
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Queued));

        // Advance 10 ticks (past 3840) -> launches at exact tick 3840
        let launch_ev = launcher.advance_ticks(10);
        assert_eq!(
            launch_ev,
            vec![LauncherEvent::ClipLaunched {
                track: 0,
                scene: 0,
                tick: 3840
            }]
        );
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Playing));

        // Test Quarter quantization stop
        launcher.set_quantization(LaunchQuantization::Quarter); // 960 ticks
        // Current tick is 3849 -> next quarter boundary is 5 * 960 = 4800
        let stop_q = launcher.stop_track(0);
        assert_eq!(
            stop_q,
            vec![LauncherEvent::ClipStopQueued {
                track: 0,
                scene: 0,
                scheduled_tick: 4800
            }]
        );
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Stopping));

        let stop_ev = launcher.advance_ticks(1000);
        assert_eq!(
            stop_ev,
            vec![LauncherEvent::ClipStopped {
                track: 0,
                scene: 0,
                tick: 4800
            }]
        );
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Stopped));
    }

    #[test]
    fn scene_launch_across_tracks_with_overrides_and_empty_slot_stop() {
        let mut launcher = SessionLauncher::new(3, 2, 7);
        launcher.set_quantization(LaunchQuantization::None);

        // Scene 0: all 3 tracks have clips
        launcher.set_clip(0, 0, ClipInfo::new("Drums A", 1));
        launcher.set_clip(1, 0, ClipInfo::new("Bass A", 1));
        launcher.set_clip(2, 0, ClipInfo::new("Pad A", 2));

        // Scene 1: tracks 0 and 2 have clips, track 1 is empty (should stop track 1!)
        launcher.set_clip(0, 1, ClipInfo::new("Drums B", 1));
        launcher.set_clip(2, 1, ClipInfo::new("Pad B", 2));
        launcher.set_scene(
            1,
            SessionScene::new("Breakdown")
                .with_tempo(128.0)
                .with_time_signature(TimeSignature::new(3, 4)),
        );

        let ev0 = launcher.trigger_scene(0);
        assert!(ev0.contains(&LauncherEvent::SceneLaunched { scene: 0, tick: 0 }));
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Playing));
        assert_eq!(launcher.slot_state(1, 0), Some(ClipSlotState::Playing));
        assert_eq!(launcher.slot_state(2, 0), Some(ClipSlotState::Playing));

        // Launch Scene 1
        let ev1 = launcher.trigger_scene(1);
        assert!(ev1.contains(&LauncherEvent::TempoChanged { bpm: 128.0, tick: 0 }));
        assert!(ev1.contains(&LauncherEvent::TimeSignatureChanged {
            time_signature: TimeSignature::new(3, 4),
            tick: 0
        }));
        assert_eq!(launcher.tempo_bpm(), 128.0);
        assert_eq!(launcher.time_signature(), TimeSignature::new(3, 4));
        assert_eq!(launcher.ticks_per_bar(), 3 * DEFAULT_PPQN);

        // Track 0 and 2 switched to scene 1; Track 1 stopped because slot (1, 1) is empty
        assert_eq!(launcher.slot_state(0, 0), Some(ClipSlotState::Stopped));
        assert_eq!(launcher.slot_state(0, 1), Some(ClipSlotState::Playing));
        assert_eq!(launcher.slot_state(1, 0), Some(ClipSlotState::Stopped));
        assert_eq!(launcher.track(1).unwrap().playing_scene(), None);
        assert_eq!(launcher.slot_state(2, 1), Some(ClipSlotState::Playing));

        // Track arm / mute / solo audibility
        launcher.set_track_arm(0, true);
        assert!(launcher.track(0).unwrap().armed);
        launcher.set_track_mute(1, true);
        assert!(launcher.is_track_audible(0));
        assert!(!launcher.is_track_audible(1));
        launcher.set_track_solo(2, true);
        assert!(!launcher.is_track_audible(0));
        assert!(launcher.is_track_audible(2));

        // Stop all clips
        let stop_all = launcher.stop_all_clips();
        assert_eq!(stop_all.len(), 2); // tracks 0 and 2 were playing
        assert_eq!(launcher.track(0).unwrap().playing_scene(), None);
        assert_eq!(launcher.track(2).unwrap().playing_scene(), None);
    }

    #[test]
    fn follow_actions_next_previous_repeat_and_deterministic_random() {
        let bar = 4 * DEFAULT_PPQN; // 3840 ticks

        // 1) Next -> Previous -> PlayAgain chain
        let mut launcher = SessionLauncher::new(1, 3, 12345);
        launcher.set_quantization(LaunchQuantization::None);
        launcher.set_clip(
            0,
            0,
            ClipInfo::new("A", 1).with_follow_action(FollowAction::new(FollowActionKind::Next, 1)),
        );
        launcher.set_clip(
            0,
            1,
            ClipInfo::new("B", 1)
                .with_follow_action(FollowAction::new(FollowActionKind::Previous, 1)),
        );
        launcher.set_clip(
            0,
            2,
            ClipInfo::new("C", 1)
                .with_follow_action(FollowAction::new(FollowActionKind::PlayAgain, 1)),
        );

        launcher.trigger_clip(0, 0);
        assert_eq!(launcher.track(0).unwrap().playing_scene(), Some(0));

        // After 1 bar: Next -> scene 1
        let ev1 = launcher.advance_ticks(bar);
        assert!(ev1.contains(&LauncherEvent::FollowActionTriggered {
            track: 0,
            from_scene: 0,
            action: FollowActionKind::Next,
            tick: bar
        }));
        assert_eq!(launcher.track(0).unwrap().playing_scene(), Some(1));

        // After 1 more bar: Previous -> back to scene 0
        let ev2 = launcher.advance_ticks(bar);
        assert!(ev2.contains(&LauncherEvent::FollowActionTriggered {
            track: 0,
            from_scene: 1,
            action: FollowActionKind::Previous,
            tick: bar * 2
        }));
        assert_eq!(launcher.track(0).unwrap().playing_scene(), Some(0));

        // Trigger scene 2 (PlayAgain) and advance 2 bars -> stays on scene 2 and retriggers twice
        launcher.trigger_clip(0, 2);
        let ev3 = launcher.advance_ticks(bar * 2);
        let play_again_count = ev3
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    LauncherEvent::FollowActionTriggered {
                        action: FollowActionKind::PlayAgain,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(play_again_count, 2);
        assert_eq!(launcher.track(0).unwrap().playing_scene(), Some(2));

        // 2) Deterministic Random & Other follow actions produce identical sequences for the same seed
        let run_random = |seed: u64| -> Vec<usize> {
            let mut l = SessionLauncher::new(1, 4, seed);
            l.set_quantization(LaunchQuantization::None);
            for s in 0..4 {
                let kind = if s % 2 == 0 {
                    FollowActionKind::Random
                } else {
                    FollowActionKind::Other
                };
                l.set_clip(
                    0,
                    s,
                    ClipInfo::new("R", 1).with_follow_action(FollowAction::new(kind, 1)),
                );
            }
            l.trigger_clip(0, 0);
            let mut seq = Vec::new();
            for _ in 0..8 {
                let prev = l.track(0).unwrap().playing_scene().unwrap();
                l.advance_ticks(bar);
                let next = l.track(0).unwrap().playing_scene().unwrap();
                if prev % 2 == 1 {
                    assert_ne!(next, prev, "Other follow action must pick a different clip");
                }
                seq.push(next);
            }
            seq
        };

        let seq_a = run_random(99_001);
        let seq_b = run_random(99_001);
        assert_eq!(seq_a, seq_b, "same PRNG seed must produce identical sequence");
    }
}
