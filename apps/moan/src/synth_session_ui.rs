// SPDX-License-Identifier: GPL-3.0-only
//! Live Wavetable-FM & Session Clip Launcher UI Controller (`#![no_std]` + `alloc`).
//!
//! Bridges Moan DAW's interactive UI layer with:
//! - [`crate::wavetable_fm::WavetableFmSynth`] (engine mode switching, wavetable morphing,
//!   4-op FM algorithm & operator tuning, unison voices/detune/spread, MIDI Note/CC macro
//!   routing, and NaN/Inf-free stereo audio rendering with peak metering).
//! - [`crate::session_launcher::SessionLauncher`] (clickable quantized clip launch/stop,
//!   scene launching, track arm/mute/solo toggles, follow-action editing, transport tick
//!   advancement, and live [`SessionGridViewModel`] snapshots for pad-grid rendering).

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::session_launcher::{
    ClipInfo, ClipSlotState, FollowAction, LaunchQuantization, LauncherEvent, SessionLauncher,
    SessionScene, TimeSignature,
};
use crate::wavetable_fm::{
    AdsrConfig, FmAlgorithm, InterpolationMode, WavetableFmSynth, DEFAULT_SAMPLE_RATE, MAX_UNISON,
    NUM_FM_OPS,
};

/// Active synthesis engine routing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SynthEngineMode {
    /// Wavetable oscillator bank only (`fm_level = 0.0`).
    Wavetable,
    /// 4-Operator FM engine only (`wt_level = 0.0`).
    Fm4Op,
    /// Dual-engine blend of Wavetable + 4-Operator FM.
    Dual,
}

/// Live UI snapshot of the Wavetable-FM synthesizer panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SynthPanelState {
    pub engine_mode: SynthEngineMode,
    pub wt_morph: f32,
    pub wt_interp: InterpolationMode,
    pub wt_level: f32,
    pub fm_level: f32,
    pub fm_algorithm: FmAlgorithm,
    pub fm_algorithm_index: usize,
    pub fm_feedback: f32,
    pub unison_voices: usize,
    pub unison_detune_cents: f32,
    pub stereo_spread: f32,
    pub master_gain: f32,
    pub active_voices: usize,
    pub last_peak_l: f32,
    pub last_peak_r: f32,
    /// Normalized macro CC values `[CC1 Morph, CC71 FM Feedback, CC74 Detune, CC75 Spread]`.
    pub cc_macro_values: [f32; 4],
}

/// View-model for a single pad in the Session View clip grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipPadViewModel {
    pub track: usize,
    pub scene: usize,
    pub state: ClipSlotState,
    pub clip_name: Option<String>,
    pub length_bars: u32,
    pub looping: bool,
    pub follow_action: FollowAction,
    pub is_playing: bool,
    pub is_queued: bool,
    pub is_stopping: bool,
    pub is_audible: bool,
    pub is_selected: bool,
}

/// View-model for a track column header in Session View.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackHeaderViewModel {
    pub track: usize,
    pub name: String,
    pub armed: bool,
    pub muted: bool,
    pub solo: bool,
    pub audible: bool,
    pub playing_scene: Option<usize>,
    pub is_selected: bool,
}

/// View-model for a scene launch row in Session View.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneRowViewModel {
    pub scene: usize,
    pub name: String,
    pub tempo_bpm: Option<f32>,
    pub time_signature: Option<TimeSignature>,
    pub active_clip_count: usize,
    pub queued_clip_count: usize,
}

/// Complete live Session View pad-grid snapshot for UI rendering.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionGridViewModel {
    pub num_tracks: usize,
    pub num_scenes: usize,
    pub current_tick: u64,
    pub bar: u64,
    pub beat: u64,
    pub tempo_bpm: f32,
    pub time_signature: TimeSignature,
    pub quantization: LaunchQuantization,
    pub any_track_soloed: bool,
    pub tracks: Vec<TrackHeaderViewModel>,
    pub scenes: Vec<SceneRowViewModel>,
    /// Row-major pad array (`scene * num_tracks + track`).
    pub pads: Vec<ClipPadViewModel>,
}

impl SessionGridViewModel {
    /// Look up the pad view-model at `(track, scene)`.
    #[inline]
    pub fn pad(&self, track: usize, scene: usize) -> Option<&ClipPadViewModel> {
        if track < self.num_tracks && scene < self.num_scenes {
            self.pads.get(scene * self.num_tracks + track)
        } else {
            None
        }
    }
}

/// Interactive UI actions dispatched to [`SynthSessionUi`].
#[derive(Clone, Debug, PartialEq)]
pub enum DawUiAction {
    // --- Wavetable-FM Synth actions ---
    SetEngineMode(SynthEngineMode),
    SetWavetableMorph(f32),
    SetWavetableInterpolation(InterpolationMode),
    SetEngineBlend {
        wt_level: f32,
        fm_level: f32,
    },
    SelectFmAlgorithm(usize),
    SetFmFeedback(f32),
    SetFmOperator {
        op_index: usize,
        ratio: f32,
        detune_cents: f32,
        level: f32,
    },
    SetUnison {
        voices: usize,
        detune_cents: f32,
        stereo_spread: f32,
    },
    SetMasterGain(f32),
    SetMasterAdsr(AdsrConfig),
    MidiNoteOn {
        note: u8,
        velocity: u8,
    },
    MidiNoteOff {
        note: u8,
    },
    MidiCc {
        cc: u8,
        value: u8,
    },
    SynthPanic,

    // --- Session Clip Launcher actions ---
    /// Click a clip pad: stops the track if already playing, otherwise launches quantized
    /// (or stops the track if the slot is empty).
    ClickClipSlot {
        track: usize,
        scene: usize,
    },
    SetClip {
        track: usize,
        scene: usize,
        info: ClipInfo,
    },
    ClearClip {
        track: usize,
        scene: usize,
    },
    EditFollowAction {
        track: usize,
        scene: usize,
        follow_action: FollowAction,
    },
    TriggerScene(usize),
    ConfigureScene {
        scene: usize,
        meta: SessionScene,
    },
    StopTrack(usize),
    StopAllClips,
    ToggleTrackArm(usize),
    ToggleTrackMute(usize),
    ToggleTrackSolo(usize),
    SelectTrack(usize),
    SetQuantization(LaunchQuantization),
    SetTempo(f32),
    SetTimeSignature(TimeSignature),
    AdvanceTicks(u64),
}

/// Result of dispatching a [`DawUiAction`] to [`SynthSessionUi`].
#[derive(Clone, Debug, PartialEq)]
pub struct DawActionOutcome {
    pub launcher_events: Vec<LauncherEvent>,
    pub state_changed: bool,
}

impl DawActionOutcome {
    const fn unchanged() -> Self {
        Self {
            launcher_events: Vec::new(),
            state_changed: false,
        }
    }

    const fn changed() -> Self {
        Self {
            launcher_events: Vec::new(),
            state_changed: true,
        }
    }

    fn with_events(events: Vec<LauncherEvent>, state_changed: bool) -> Self {
        Self {
            launcher_events: events,
            state_changed,
        }
    }
}

/// Live Wavetable-FM & Session Clip Launcher UI Controller.
#[derive(Clone, Debug)]
pub struct SynthSessionUi {
    synth: WavetableFmSynth,
    launcher: SessionLauncher,
    engine_mode: SynthEngineMode,
    dual_wt_level: f32,
    dual_fm_level: f32,
    selected_track: usize,
    selected_slot: Option<(usize, usize)>,
    last_peak_l: f32,
    last_peak_r: f32,
    cc_macro_values: [f32; 4],
}

impl SynthSessionUi {
    /// Construct a new live DAW UI controller with the given sample rate, grid size,
    /// and deterministic session PRNG seed.
    pub fn new(sample_rate: f32, num_tracks: usize, num_scenes: usize, seed: u64) -> Self {
        let synth = WavetableFmSynth::new(sample_rate);
        let launcher = SessionLauncher::new(num_tracks, num_scenes, seed);
        let dual_wt_level = synth.config.wt_level;
        let dual_fm_level = synth.config.fm_level;
        let cc_macro_values = [
            synth.config.wt_morph,
            synth.config.fm.feedback,
            (synth.config.unison_detune_cents / 100.0).clamp(0.0, 1.0),
            synth.config.stereo_width.clamp(0.0, 1.0),
        ];
        Self {
            synth,
            launcher,
            engine_mode: SynthEngineMode::Dual,
            dual_wt_level,
            dual_fm_level,
            selected_track: 0,
            selected_slot: None,
            last_peak_l: 0.0,
            last_peak_r: 0.0,
            cc_macro_values,
        }
    }

    /// Construct a default 4-track × 4-scene controller at 44.1 kHz.
    pub fn default_studio() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE, 4, 4, 0x5E55_1041)
    }

    #[inline]
    pub fn synth(&self) -> &WavetableFmSynth {
        &self.synth
    }

    #[inline]
    pub fn synth_mut(&mut self) -> &mut WavetableFmSynth {
        &mut self.synth
    }

    #[inline]
    pub fn launcher(&self) -> &SessionLauncher {
        &self.launcher
    }

    #[inline]
    pub fn launcher_mut(&mut self) -> &mut SessionLauncher {
        &mut self.launcher
    }

    #[inline]
    pub fn engine_mode(&self) -> SynthEngineMode {
        self.engine_mode
    }

    #[inline]
    pub fn selected_track(&self) -> usize {
        self.selected_track
    }

    #[inline]
    pub fn selected_slot(&self) -> Option<(usize, usize)> {
        self.selected_slot
    }

    /// Snapshot the current synthesizer panel state for UI display.
    pub fn synth_panel_state(&self) -> SynthPanelState {
        let cfg = &self.synth.config;
        SynthPanelState {
            engine_mode: self.engine_mode,
            wt_morph: cfg.wt_morph,
            wt_interp: cfg.wt_interp,
            wt_level: cfg.wt_level,
            fm_level: cfg.fm_level,
            fm_algorithm: cfg.fm.algorithm,
            fm_algorithm_index: cfg.fm.algorithm as usize,
            fm_feedback: cfg.fm.feedback,
            unison_voices: cfg.unison_voices,
            unison_detune_cents: cfg.unison_detune_cents,
            stereo_spread: cfg.stereo_width,
            master_gain: cfg.master_gain,
            active_voices: self.synth.active_voice_count(),
            last_peak_l: self.last_peak_l,
            last_peak_r: self.last_peak_r,
            cc_macro_values: self.cc_macro_values,
        }
    }

    /// Build a live [`SessionGridViewModel`] snapshot for pad-grid rendering.
    pub fn session_grid_view_model(&self) -> SessionGridViewModel {
        let num_tracks = self.launcher.num_tracks();
        let num_scenes = self.launcher.num_scenes();
        let current_tick = self.launcher.current_tick();
        let ticks_per_bar = self.launcher.ticks_per_bar().max(1);
        let ppqn = self.launcher.ppqn().max(1);
        let bar = (current_tick / ticks_per_bar) + 1;
        let beat = ((current_tick % ticks_per_bar) / ppqn) + 1;

        let mut tracks = Vec::with_capacity(num_tracks);
        let mut any_track_soloed = false;
        let mut track_audible = Vec::with_capacity(num_tracks);

        for t in 0..num_tracks {
            let audible = self.launcher.is_track_audible(t);
            track_audible.push(audible);
            if let Some(tr) = self.launcher.track(t) {
                if tr.solo {
                    any_track_soloed = true;
                }
                tracks.push(TrackHeaderViewModel {
                    track: t,
                    name: tr.name.clone(),
                    armed: tr.armed,
                    muted: tr.muted,
                    solo: tr.solo,
                    audible,
                    playing_scene: tr.playing_scene(),
                    is_selected: t == self.selected_track,
                });
            }
        }

        let mut scenes = Vec::with_capacity(num_scenes);
        let mut pads = Vec::with_capacity(num_tracks * num_scenes);

        for s in 0..num_scenes {
            let mut active_clip_count = 0usize;
            let mut queued_clip_count = 0usize;

            for t in 0..num_tracks {
                let slot = self.launcher.slot(t, s);
                let state = slot.map(|sl| sl.state).unwrap_or(ClipSlotState::Empty);
                let clip_info = slot.and_then(|sl| sl.clip.as_ref());

                let is_playing = state == ClipSlotState::Playing;
                let is_queued = state == ClipSlotState::Queued;
                let is_stopping = state == ClipSlotState::Stopping;
                if is_playing {
                    active_clip_count += 1;
                }
                if is_queued {
                    queued_clip_count += 1;
                }

                pads.push(ClipPadViewModel {
                    track: t,
                    scene: s,
                    state,
                    clip_name: clip_info.map(|c| c.name.clone()),
                    length_bars: clip_info.map(|c| c.length_bars).unwrap_or(0),
                    looping: clip_info.map(|c| c.looping).unwrap_or(false),
                    follow_action: clip_info.map(|c| c.follow_action).unwrap_or_default(),
                    is_playing,
                    is_queued,
                    is_stopping,
                    is_audible: track_audible.get(t).copied().unwrap_or(false),
                    is_selected: self.selected_slot == Some((t, s)),
                });
            }

            if let Some(sc) = self.launcher.scene(s) {
                scenes.push(SceneRowViewModel {
                    scene: s,
                    name: sc.name.clone(),
                    tempo_bpm: sc.tempo_bpm,
                    time_signature: sc.time_signature,
                    active_clip_count,
                    queued_clip_count,
                });
            }
        }

        SessionGridViewModel {
            num_tracks,
            num_scenes,
            current_tick,
            bar,
            beat,
            tempo_bpm: self.launcher.tempo_bpm(),
            time_signature: self.launcher.time_signature(),
            quantization: self.launcher.quantization(),
            any_track_soloed,
            tracks,
            scenes,
            pads,
        }
    }

    /// Dispatch a live UI action to the synthesizer or session clip launcher.
    pub fn dispatch(&mut self, action: DawUiAction) -> DawActionOutcome {
        match action {
            DawUiAction::SetEngineMode(mode) => {
                self.set_engine_mode(mode);
                DawActionOutcome::changed()
            }
            DawUiAction::SetWavetableMorph(morph) => {
                let m = sanitize_unit(morph);
                self.synth.config.wt_morph = m;
                self.cc_macro_values[0] = m;
                DawActionOutcome::changed()
            }
            DawUiAction::SetWavetableInterpolation(interp) => {
                self.synth.config.wt_interp = interp;
                DawActionOutcome::changed()
            }
            DawUiAction::SetEngineBlend { wt_level, fm_level } => {
                let wt = sanitize_range(wt_level, 0.0, 2.0);
                let fm = sanitize_range(fm_level, 0.0, 2.0);
                self.dual_wt_level = wt;
                self.dual_fm_level = fm;
                self.engine_mode = if wt > 0.0 && fm == 0.0 {
                    SynthEngineMode::Wavetable
                } else if fm > 0.0 && wt == 0.0 {
                    SynthEngineMode::Fm4Op
                } else {
                    SynthEngineMode::Dual
                };
                self.synth.config.wt_level = wt;
                self.synth.config.fm_level = fm;
                DawActionOutcome::changed()
            }
            DawUiAction::SelectFmAlgorithm(idx) => {
                self.synth.config.fm.algorithm = FmAlgorithm::from_index(idx.min(7));
                DawActionOutcome::changed()
            }
            DawUiAction::SetFmFeedback(fb) => {
                let clamped = sanitize_unit(fb);
                self.synth.config.fm.feedback = clamped;
                self.cc_macro_values[1] = clamped;
                DawActionOutcome::changed()
            }
            DawUiAction::SetFmOperator {
                op_index,
                ratio,
                detune_cents,
                level,
            } => {
                if op_index >= NUM_FM_OPS {
                    return DawActionOutcome::unchanged();
                }
                let op = &mut self.synth.config.fm.operators[op_index];
                op.ratio = sanitize_range(ratio, 0.01, 32.0);
                op.detune_cents = sanitize_range(detune_cents, -1200.0, 1200.0);
                op.level = sanitize_range(level, 0.0, 2.0);
                DawActionOutcome::changed()
            }
            DawUiAction::SetUnison {
                voices,
                detune_cents,
                stereo_spread,
            } => {
                let v = voices.clamp(1, MAX_UNISON);
                let d = sanitize_range(detune_cents, 0.0, 200.0);
                let s = sanitize_unit(stereo_spread);
                self.synth.config.unison_voices = v;
                self.synth.config.unison_detune_cents = d;
                self.synth.config.stereo_width = s;
                self.cc_macro_values[2] = (d / 100.0).clamp(0.0, 1.0);
                self.cc_macro_values[3] = s;
                DawActionOutcome::changed()
            }
            DawUiAction::SetMasterGain(gain) => {
                self.synth.config.master_gain = sanitize_range(gain, 0.0, 2.0);
                DawActionOutcome::changed()
            }
            DawUiAction::SetMasterAdsr(adsr) => {
                self.synth.config.master_env = AdsrConfig {
                    attack_s: sanitize_range(adsr.attack_s, 0.0, 10.0),
                    decay_s: sanitize_range(adsr.decay_s, 0.0, 10.0),
                    sustain: sanitize_unit(adsr.sustain),
                    release_s: sanitize_range(adsr.release_s, 0.0, 10.0),
                };
                DawActionOutcome::changed()
            }
            DawUiAction::MidiNoteOn { note, velocity } => {
                self.synth.note_on(note.min(127), velocity.min(127));
                DawActionOutcome::changed()
            }
            DawUiAction::MidiNoteOff { note } => {
                self.synth.note_off(note.min(127));
                DawActionOutcome::changed()
            }
            DawUiAction::MidiCc { cc, value } => {
                let changed = self.apply_midi_cc(cc, value);
                if changed {
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::SynthPanic => {
                self.synth.panic();
                self.last_peak_l = 0.0;
                self.last_peak_r = 0.0;
                DawActionOutcome::changed()
            }

            // --- Session Clip Launcher ---
            DawUiAction::ClickClipSlot { track, scene } => {
                let Some(slot) = self.launcher.slot(track, scene) else {
                    return DawActionOutcome::unchanged();
                };
                self.selected_track = track;
                self.selected_slot = Some((track, scene));
                let events = if slot.state == ClipSlotState::Playing {
                    self.launcher.stop_track(track)
                } else {
                    self.launcher.trigger_clip(track, scene)
                };
                DawActionOutcome::with_events(events, true)
            }
            DawUiAction::SetClip { track, scene, info } => {
                let ok = self.launcher.set_clip(track, scene, info);
                if ok {
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::ClearClip { track, scene } => {
                let ok = self.launcher.clear_clip(track, scene);
                if ok {
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::EditFollowAction {
                track,
                scene,
                follow_action,
            } => {
                let Some(mut info) = self
                    .launcher
                    .slot(track, scene)
                    .and_then(|s| s.clip.clone())
                else {
                    return DawActionOutcome::unchanged();
                };
                info.follow_action = follow_action;
                let ok = self.launcher.set_clip(track, scene, info);
                if ok {
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::TriggerScene(scene) => {
                if scene >= self.launcher.num_scenes() {
                    return DawActionOutcome::unchanged();
                }
                let events = self.launcher.trigger_scene(scene);
                DawActionOutcome::with_events(events, true)
            }
            DawUiAction::ConfigureScene { scene, meta } => {
                let ok = self.launcher.set_scene(scene, meta);
                if ok {
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::StopTrack(track) => {
                if track >= self.launcher.num_tracks() {
                    return DawActionOutcome::unchanged();
                }
                let events = self.launcher.stop_track(track);
                DawActionOutcome::with_events(events, true)
            }
            DawUiAction::StopAllClips => {
                let events = self.launcher.stop_all_clips();
                DawActionOutcome::with_events(events, true)
            }
            DawUiAction::ToggleTrackArm(track) => {
                let Some(armed) = self.launcher.track(track).map(|t| !t.armed) else {
                    return DawActionOutcome::unchanged();
                };
                self.launcher.set_track_arm(track, armed);
                DawActionOutcome::changed()
            }
            DawUiAction::ToggleTrackMute(track) => {
                let Some(muted) = self.launcher.track(track).map(|t| !t.muted) else {
                    return DawActionOutcome::unchanged();
                };
                self.launcher.set_track_mute(track, muted);
                DawActionOutcome::changed()
            }
            DawUiAction::ToggleTrackSolo(track) => {
                let Some(solo) = self.launcher.track(track).map(|t| !t.solo) else {
                    return DawActionOutcome::unchanged();
                };
                self.launcher.set_track_solo(track, solo);
                DawActionOutcome::changed()
            }
            DawUiAction::SelectTrack(track) => {
                if track >= self.launcher.num_tracks() {
                    return DawActionOutcome::unchanged();
                }
                self.selected_track = track;
                DawActionOutcome::changed()
            }
            DawUiAction::SetQuantization(q) => {
                self.launcher.set_quantization(q);
                DawActionOutcome::changed()
            }
            DawUiAction::SetTempo(bpm) => {
                if bpm.is_finite() {
                    self.launcher.set_tempo(bpm);
                    DawActionOutcome::changed()
                } else {
                    DawActionOutcome::unchanged()
                }
            }
            DawUiAction::SetTimeSignature(ts) => {
                self.launcher.set_time_signature(ts);
                DawActionOutcome::changed()
            }
            DawUiAction::AdvanceTicks(delta) => {
                let events = self.launcher.advance_ticks(delta);
                DawActionOutcome::with_events(events, delta > 0)
            }
        }
    }

    /// Render a stereo audio buffer from the live Wavetable-FM synthesizer.
    ///
    /// Guarantees zero `NaN`/`Inf` samples and updates live peak meters.
    pub fn render_stereo(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let frames = out_l.len().min(out_r.len());
        if frames == 0 {
            return;
        }
        self.synth
            .render_stereo(&mut out_l[..frames], &mut out_r[..frames]);

        let mut peak_l = 0.0f32;
        let mut peak_r = 0.0f32;
        for i in 0..frames {
            let sl = if out_l[i].is_finite() {
                out_l[i]
            } else {
                0.0
            };
            let sr = if out_r[i].is_finite() {
                out_r[i]
            } else {
                0.0
            };
            out_l[i] = sl;
            out_r[i] = sr;
            let al = sl.abs();
            let ar = sr.abs();
            if al > peak_l {
                peak_l = al;
            }
            if ar > peak_r {
                peak_r = ar;
            }
        }
        self.last_peak_l = peak_l;
        self.last_peak_r = peak_r;
    }

    /// Convenience helper allocating and rendering `frames` stereo samples.
    pub fn render_stereo_frames(&mut self, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        self.render_stereo(&mut l, &mut r);
        (l, r)
    }

    fn set_engine_mode(&mut self, mode: SynthEngineMode) {
        if self.engine_mode == SynthEngineMode::Dual {
            self.dual_wt_level = self.synth.config.wt_level;
            self.dual_fm_level = self.synth.config.fm_level;
        }
        self.engine_mode = mode;
        match mode {
            SynthEngineMode::Wavetable => {
                self.synth.config.wt_level = 1.0;
                self.synth.config.fm_level = 0.0;
            }
            SynthEngineMode::Fm4Op => {
                self.synth.config.wt_level = 0.0;
                self.synth.config.fm_level = 1.0;
            }
            SynthEngineMode::Dual => {
                let wt = if self.dual_wt_level <= 0.0 && self.dual_fm_level <= 0.0 {
                    0.7
                } else {
                    self.dual_wt_level
                };
                let fm = if self.dual_wt_level <= 0.0 && self.dual_fm_level <= 0.0 {
                    0.3
                } else {
                    self.dual_fm_level
                };
                self.synth.config.wt_level = wt;
                self.synth.config.fm_level = fm;
            }
        }
    }

    fn apply_midi_cc(&mut self, cc: u8, value: u8) -> bool {
        let norm = (value.min(127) as f32) / 127.0;
        match cc {
            // CC 1: Mod Wheel -> Wavetable morph position (Macro 1)
            1 => {
                self.synth.config.wt_morph = norm;
                self.cc_macro_values[0] = norm;
                true
            }
            // CC 7: Channel Volume -> Master gain
            7 => {
                self.synth.config.master_gain = norm * 1.5;
                true
            }
            // CC 71: Resonance / Timbre -> FM Op4 self-feedback (Macro 2)
            71 => {
                self.synth.config.fm.feedback = norm;
                self.cc_macro_values[1] = norm;
                true
            }
            // CC 74: Brightness -> Unison detune spread in cents (Macro 3)
            74 => {
                self.synth.config.unison_detune_cents = norm * 100.0;
                self.cc_macro_values[2] = norm;
                true
            }
            // CC 75: Stereo Spread (Macro 4)
            75 => {
                self.synth.config.stereo_width = norm;
                self.cc_macro_values[3] = norm;
                true
            }
            // CC 76: FM Algorithm selector (0..=7)
            76 => {
                let alg_idx = ((value.min(127) as usize) * 8) / 128;
                self.synth.config.fm.algorithm = FmAlgorithm::from_index(alg_idx);
                true
            }
            // CC 120 (All Sound Off) / CC 123 (All Notes Off)
            120 | 123 => {
                self.synth.panic();
                self.last_peak_l = 0.0;
                self.last_peak_r = 0.0;
                true
            }
            _ => false,
        }
    }
}

#[inline]
fn sanitize_unit(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_range(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        lo
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_launcher::FollowActionKind;
    use crate::wavetable_fm::sqrt_f32;

    fn rms(buf: &[f32]) -> f32 {
        if buf.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = buf.iter().map(|&x| x * x).sum();
        sqrt_f32(sum_sq / buf.len() as f32)
    }

    #[test]
    fn live_synth_param_edits_and_midi_note_render_finite_audio() {
        let mut ui = SynthSessionUi::default_studio();

        // Switch to Wavetable mode, morph to Saw (0.5), configure unison, trigger chord
        assert!(ui.dispatch(DawUiAction::SetEngineMode(SynthEngineMode::Wavetable)).state_changed);
        assert!(ui.dispatch(DawUiAction::SetWavetableMorph(0.5)).state_changed);
        assert!(ui
            .dispatch(DawUiAction::SetUnison {
                voices: 5,
                detune_cents: 22.0,
                stereo_spread: 0.9,
            })
            .state_changed);
        assert!(ui.dispatch(DawUiAction::SetMasterGain(0.8)).state_changed);

        ui.dispatch(DawUiAction::MidiNoteOn { note: 60, velocity: 112 });
        ui.dispatch(DawUiAction::MidiNoteOn { note: 64, velocity: 100 });
        ui.dispatch(DawUiAction::MidiNoteOn { note: 67, velocity: 100 });

        let (l, r) = ui.render_stereo_frames(1024);
        assert_eq!(l.len(), 1024);
        assert_eq!(r.len(), 1024);
        for (&sl, &sr) in l.iter().zip(r.iter()) {
            assert!(sl.is_finite() && sr.is_finite(), "audio must have zero NaN/Inf");
            assert!(sl.abs() <= 1.0 && sr.abs() <= 1.0);
        }
        assert!(rms(&l) > 0.05 && rms(&r) > 0.05, "chord should render audible stereo signal");

        let panel = ui.synth_panel_state();
        assert_eq!(panel.engine_mode, SynthEngineMode::Wavetable);
        assert!((panel.wt_morph - 0.5).abs() < 1e-6);
        assert_eq!(panel.wt_level, 1.0);
        assert_eq!(panel.fm_level, 0.0);
        assert_eq!(panel.unison_voices, 5);
        assert!((panel.stereo_spread - 0.9).abs() < 1e-6);
        assert_eq!(panel.active_voices, 3);
        assert!(panel.last_peak_l > 0.05 && panel.last_peak_r > 0.05);

        // Release notes and verify panic silences immediately
        ui.dispatch(DawUiAction::MidiNoteOff { note: 60 });
        ui.dispatch(DawUiAction::SynthPanic);
        assert_eq!(ui.synth_panel_state().active_voices, 0);
        let (sl, sr) = ui.render_stereo_frames(256);
        assert_eq!(rms(&sl), 0.0);
        assert_eq!(rms(&sr), 0.0);
    }

    #[test]
    fn fm_algorithm_switching_all_8_and_dual_mode_restore() {
        let mut ui = SynthSessionUi::default_studio();

        // Set custom dual blend before switching to Fm4Op
        ui.dispatch(DawUiAction::SetEngineBlend {
            wt_level: 0.6,
            fm_level: 0.4,
        });
        assert_eq!(ui.engine_mode(), SynthEngineMode::Dual);

        ui.dispatch(DawUiAction::SetEngineMode(SynthEngineMode::Fm4Op));
        ui.dispatch(DawUiAction::SetFmFeedback(0.85));
        ui.dispatch(DawUiAction::SetMasterAdsr(AdsrConfig {
            attack_s: 0.001,
            decay_s: 0.1,
            sustain: 0.8,
            release_s: 0.05,
        }));

        for alg in 0..8 {
            ui.dispatch(DawUiAction::SelectFmAlgorithm(alg));
            let panel = ui.synth_panel_state();
            assert_eq!(panel.fm_algorithm_index, alg);
            assert_eq!(panel.fm_algorithm, FmAlgorithm::from_index(alg));
            assert_eq!(panel.wt_level, 0.0);
            assert_eq!(panel.fm_level, 1.0);

            ui.dispatch(DawUiAction::SynthPanic);
            ui.dispatch(DawUiAction::MidiNoteOn { note: 57, velocity: 120 });
            let (l, r) = ui.render_stereo_frames(512);
            for (&sl, &sr) in l.iter().zip(r.iter()) {
                assert!(sl.is_finite() && sr.is_finite());
            }
            assert!(
                rms(&l) > 0.03,
                "FM algorithm {alg} should render audible output"
            );
        }

        // Switching back to Dual must restore the saved dual blend (0.6 / 0.4)
        ui.dispatch(DawUiAction::SetEngineMode(SynthEngineMode::Dual));
        let restored = ui.synth_panel_state();
        assert_eq!(restored.engine_mode, SynthEngineMode::Dual);
        assert!((restored.wt_level - 0.6).abs() < 1e-6);
        assert!((restored.fm_level - 0.4).abs() < 1e-6);
    }

    #[test]
    fn midi_cc_macros_and_nan_sanitization() {
        let mut ui = SynthSessionUi::default_studio();

        // Route standard & macro CCs
        assert!(ui.dispatch(DawUiAction::MidiCc { cc: 1, value: 127 }).state_changed);
        assert!(ui.dispatch(DawUiAction::MidiCc { cc: 71, value: 64 }).state_changed);
        assert!(ui.dispatch(DawUiAction::MidiCc { cc: 74, value: 127 }).state_changed);
        assert!(ui.dispatch(DawUiAction::MidiCc { cc: 75, value: 127 }).state_changed);
        assert!(ui.dispatch(DawUiAction::MidiCc { cc: 76, value: 120 }).state_changed);
        assert!(!ui.dispatch(DawUiAction::MidiCc { cc: 99, value: 50 }).state_changed);

        let st = ui.synth_panel_state();
        assert!((st.wt_morph - 1.0).abs() < 1e-5);
        assert!((st.fm_feedback - (64.0 / 127.0)).abs() < 1e-4);
        assert!((st.unison_detune_cents - 100.0).abs() < 1e-4);
        assert!((st.stereo_spread - 1.0).abs() < 1e-5);
        assert_eq!(st.fm_algorithm_index, 7);

        // Inject NaN / Inf parameter values — must sanitize cleanly with zero NaN audio
        ui.dispatch(DawUiAction::SetWavetableMorph(f32::NAN));
        ui.dispatch(DawUiAction::SetFmFeedback(f32::INFINITY));
        ui.dispatch(DawUiAction::SetUnison {
            voices: 99,
            detune_cents: f32::NAN,
            stereo_spread: f32::NEG_INFINITY,
        });
        ui.dispatch(DawUiAction::MidiNoteOn { note: 62, velocity: 100 });
        let (l, r) = ui.render_stereo_frames(256);
        assert!(l.iter().all(|s| s.is_finite()));
        assert!(r.iter().all(|s| s.is_finite()));
        assert_eq!(ui.synth_panel_state().unison_voices, MAX_UNISON);

        // CC 123 (All Notes Off) silences all voices
        ui.dispatch(DawUiAction::MidiCc { cc: 123, value: 0 });
        assert_eq!(ui.synth_panel_state().active_voices, 0);
    }

    #[test]
    fn unison_spread_produces_live_stereo_width() {
        let mut ui = SynthSessionUi::default_studio();
        ui.dispatch(DawUiAction::SetEngineMode(SynthEngineMode::Wavetable));
        ui.dispatch(DawUiAction::SetUnison {
            voices: 5,
            detune_cents: 24.0,
            stereo_spread: 0.0,
        });
        ui.dispatch(DawUiAction::MidiNoteOn { note: 60, velocity: 110 });
        let (ml, mr) = ui.render_stereo_frames(1024);
        let mono_diff = ml
            .iter()
            .zip(mr.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(mono_diff < 1e-5, "spread=0.0 must be mono");

        ui.dispatch(DawUiAction::SynthPanic);
        ui.dispatch(DawUiAction::SetUnison {
            voices: 5,
            detune_cents: 24.0,
            stereo_spread: 1.0,
        });
        ui.dispatch(DawUiAction::MidiNoteOn { note: 60, velocity: 110 });
        let (wl, wr) = ui.render_stereo_frames(1024);
        let side: Vec<f32> = wl.iter().zip(wr.iter()).map(|(a, b)| a - b).collect();
        assert!(rms(&side) > 0.05, "spread=1.0 must decorrelate L/R stereo channels");
    }

    #[test]
    fn clickable_clip_launch_and_stop_quantization() {
        let mut ui = SynthSessionUi::new(DEFAULT_SAMPLE_RATE, 2, 3, 7);
        ui.dispatch(DawUiAction::SetClip {
            track: 0,
            scene: 0,
            info: ClipInfo::new("Bass Riff", 2),
        });
        ui.dispatch(DawUiAction::SetQuantization(LaunchQuantization::Bar1)); // 3840 ticks

        // Advance partway into bar 1
        ui.dispatch(DawUiAction::AdvanceTicks(600));

        // Click stopped clip -> queues for tick 3840
        let out = ui.dispatch(DawUiAction::ClickClipSlot { track: 0, scene: 0 });
        assert_eq!(
            out.launcher_events,
            vec![LauncherEvent::ClipQueued {
                track: 0,
                scene: 0,
                scheduled_tick: 3840,
            }]
        );
        assert_eq!(
            ui.session_grid_view_model().pad(0, 0).unwrap().state,
            ClipSlotState::Queued
        );

        // Advance to exact bar boundary -> clip launches
        let launched = ui.dispatch(DawUiAction::AdvanceTicks(3240));
        assert_eq!(
            launched.launcher_events,
            vec![LauncherEvent::ClipLaunched {
                track: 0,
                scene: 0,
                tick: 3840,
            }]
        );
        assert!(ui.session_grid_view_model().pad(0, 0).unwrap().is_playing);

        // Clicking the playing clip again queues a quantized stop at next bar (7680)
        ui.dispatch(DawUiAction::AdvanceTicks(480));
        let stop_q = ui.dispatch(DawUiAction::ClickClipSlot { track: 0, scene: 0 });
        assert_eq!(
            stop_q.launcher_events,
            vec![LauncherEvent::ClipStopQueued {
                track: 0,
                scene: 0,
                scheduled_tick: 7680,
            }]
        );
        assert!(ui.session_grid_view_model().pad(0, 0).unwrap().is_stopping);

        let stopped = ui.dispatch(DawUiAction::AdvanceTicks(3360));
        assert_eq!(
            stopped.launcher_events,
            vec![LauncherEvent::ClipStopped {
                track: 0,
                scene: 0,
                tick: 7680,
            }]
        );
        assert_eq!(
            ui.session_grid_view_model().pad(0, 0).unwrap().state,
            ClipSlotState::Stopped
        );
    }

    #[test]
    fn scene_launch_tempo_override_and_follow_action_progression() {
        let mut ui = SynthSessionUi::new(DEFAULT_SAMPLE_RATE, 2, 3, 99);
        ui.dispatch(DawUiAction::SetQuantization(LaunchQuantization::None));

        // Populate Scene 0 and Scene 1 on Track 0, Scene 0 on Track 1
        ui.dispatch(DawUiAction::SetClip {
            track: 0,
            scene: 0,
            info: ClipInfo::new("Intro Arp", 1),
        });
        ui.dispatch(DawUiAction::SetClip {
            track: 0,
            scene: 1,
            info: ClipInfo::new("Verse Lead", 2),
        });
        ui.dispatch(DawUiAction::SetClip {
            track: 1,
            scene: 0,
            info: ClipInfo::new("Intro Drums", 1),
        });

        // Edit follow-action on (0, 0) via UI action: advance to Next after 1 bar
        assert!(ui
            .dispatch(DawUiAction::EditFollowAction {
                track: 0,
                scene: 0,
                follow_action: FollowAction::new(FollowActionKind::Next, 1),
            })
            .state_changed);

        // Configure Scene 0 with tempo 128 BPM and 4/4
        ui.dispatch(DawUiAction::ConfigureScene {
            scene: 0,
            meta: SessionScene::new("Intro 128")
                .with_tempo(128.0)
                .with_time_signature(TimeSignature::new(4, 4)),
        });

        // Launch Scene 0 immediately
        let ev = ui.dispatch(DawUiAction::TriggerScene(0));
        assert!(ev.launcher_events.contains(&LauncherEvent::SceneLaunched {
            scene: 0,
            tick: 0,
        }));
        assert!(ev.launcher_events.contains(&LauncherEvent::TempoChanged {
            bpm: 128.0,
            tick: 0,
        }));
        assert_eq!(ui.session_grid_view_model().tempo_bpm, 128.0);
        assert!(ui.session_grid_view_model().pad(0, 0).unwrap().is_playing);
        assert!(ui.session_grid_view_model().pad(1, 0).unwrap().is_playing);

        // Advance 1 bar (3840 ticks) -> follow-action progresses Track 0 from Scene 0 to Scene 1
        let bar_ticks = ui.launcher().ticks_per_bar();
        let prog = ui.dispatch(DawUiAction::AdvanceTicks(bar_ticks));
        assert!(prog
            .launcher_events
            .contains(&LauncherEvent::FollowActionTriggered {
                track: 0,
                from_scene: 0,
                action: FollowActionKind::Next,
                tick: bar_ticks,
            }));
        assert!(prog.launcher_events.contains(&LauncherEvent::ClipLaunched {
            track: 0,
            scene: 1,
            tick: bar_ticks,
        }));

        let vm = ui.session_grid_view_model();
        assert_eq!(vm.tracks[0].playing_scene, Some(1));
        assert!(vm.pad(0, 1).unwrap().is_playing);
        assert!(!vm.pad(0, 0).unwrap().is_playing);
        assert!(vm.pad(1, 0).unwrap().is_playing);
    }

    #[test]
    fn track_arm_mute_solo_audibility_semantics() {
        let mut ui = SynthSessionUi::new(DEFAULT_SAMPLE_RATE, 3, 2, 11);

        // Initially all tracks audible, unarmed, unmuted, unsoloed
        let vm0 = ui.session_grid_view_model();
        assert!(!vm0.any_track_soloed);
        assert!(vm0.tracks.iter().all(|t| t.audible && !t.armed && !t.muted && !t.solo));

        // Arm Track 0 and mute Track 1
        ui.dispatch(DawUiAction::ToggleTrackArm(0));
        ui.dispatch(DawUiAction::ToggleTrackMute(1));
        let vm1 = ui.session_grid_view_model();
        assert!(vm1.tracks[0].armed);
        assert!(vm1.tracks[0].audible);
        assert!(vm1.tracks[1].muted);
        assert!(!vm1.tracks[1].audible);
        assert!(vm1.tracks[2].audible);

        // Solo Track 1 -> solo overrides mute on Track 1 and silences Track 0 & 2
        ui.dispatch(DawUiAction::ToggleTrackSolo(1));
        let vm2 = ui.session_grid_view_model();
        assert!(vm2.any_track_soloed);
        assert!(!vm2.tracks[0].audible);
        assert!(vm2.tracks[1].solo && vm2.tracks[1].audible);
        assert!(!vm2.tracks[2].audible);
        assert!(vm2.pad(1, 0).unwrap().is_audible);
        assert!(!vm2.pad(0, 0).unwrap().is_audible);

        // Unsolo Track 1 -> returns to mute-only behavior
        ui.dispatch(DawUiAction::ToggleTrackSolo(1));
        let vm3 = ui.session_grid_view_model();
        assert!(!vm3.any_track_soloed);
        assert!(vm3.tracks[0].audible);
        assert!(!vm3.tracks[1].audible);
        assert!(vm3.tracks[2].audible);
    }

    #[test]
    fn session_grid_view_model_snapshot_consistency() {
        let mut ui = SynthSessionUi::new(DEFAULT_SAMPLE_RATE, 3, 2, 123);
        ui.dispatch(DawUiAction::SetQuantization(LaunchQuantization::Quarter));
        ui.dispatch(DawUiAction::SetClip {
            track: 0,
            scene: 0,
            info: ClipInfo::new("Kick", 1),
        });
        ui.dispatch(DawUiAction::SetClip {
            track: 1,
            scene: 0,
            info: ClipInfo::new("Pad", 4)
                .with_follow_action(FollowAction::new(FollowActionKind::Stop, 4)),
        });
        ui.dispatch(DawUiAction::SetClip {
            track: 2,
            scene: 1,
            info: ClipInfo::new("Lead", 2),
        });

        // Queue (0, 0) and (1, 0) via scene launch, then select (2, 1)
        ui.dispatch(DawUiAction::TriggerScene(0));
        let vm_q = ui.session_grid_view_model();
        assert_eq!(vm_q.num_tracks, 3);
        assert_eq!(vm_q.num_scenes, 2);
        assert_eq!(vm_q.pads.len(), 6);
        assert_eq!(vm_q.bar, 1);
        assert_eq!(vm_q.beat, 1);
        assert_eq!(vm_q.scenes[0].queued_clip_count, 2);
        assert_eq!(vm_q.scenes[0].active_clip_count, 0);
        assert_eq!(vm_q.pad(0, 0).unwrap().clip_name.as_deref(), Some("Kick"));
        assert_eq!(vm_q.pad(1, 0).unwrap().length_bars, 4);
        assert_eq!(
            vm_q.pad(1, 0).unwrap().follow_action,
            FollowAction::new(FollowActionKind::Stop, 4)
        );
        assert_eq!(vm_q.pad(2, 0).unwrap().state, ClipSlotState::Empty);
        assert!(vm_q.pad(3, 0).is_none());

        // Advance 1 quarter note (960 ticks) -> Scene 0 clips become Playing, beat becomes 2
        ui.dispatch(DawUiAction::AdvanceTicks(960));
        ui.dispatch(DawUiAction::SelectTrack(2));
        let vm_p = ui.session_grid_view_model();
        assert_eq!(vm_p.bar, 1);
        assert_eq!(vm_p.beat, 2);
        assert_eq!(vm_p.scenes[0].active_clip_count, 2);
        assert_eq!(vm_p.scenes[0].queued_clip_count, 0);
        assert!(vm_p.tracks[2].is_selected);
        assert!(!vm_p.tracks[0].is_selected);

        // StopAllClips with immediate quantization clears all playing clips
        ui.dispatch(DawUiAction::SetQuantization(LaunchQuantization::None));
        ui.dispatch(DawUiAction::StopAllClips);
        let vm_stop = ui.session_grid_view_model();
        assert_eq!(vm_stop.scenes[0].active_clip_count, 0);
        assert!(vm_stop.tracks.iter().all(|t| t.playing_scene.is_none()));
    }

    #[test]
    fn out_of_bounds_and_invalid_actions_are_graceful_noops() {
        let mut ui = SynthSessionUi::new(DEFAULT_SAMPLE_RATE, 2, 2, 1);

        assert!(!ui
            .dispatch(DawUiAction::ClickClipSlot { track: 9, scene: 0 })
            .state_changed);
        assert!(!ui.dispatch(DawUiAction::TriggerScene(9)).state_changed);
        assert!(!ui.dispatch(DawUiAction::StopTrack(5)).state_changed);
        assert!(!ui.dispatch(DawUiAction::ToggleTrackArm(5)).state_changed);
        assert!(!ui.dispatch(DawUiAction::ToggleTrackMute(5)).state_changed);
        assert!(!ui.dispatch(DawUiAction::ToggleTrackSolo(5)).state_changed);
        assert!(!ui.dispatch(DawUiAction::SelectTrack(5)).state_changed);
        assert!(!ui
            .dispatch(DawUiAction::EditFollowAction {
                track: 0,
                scene: 0, // empty slot
                follow_action: FollowAction::new(FollowActionKind::Next, 1),
            })
            .state_changed);
        assert!(!ui
            .dispatch(DawUiAction::SetFmOperator {
                op_index: 99,
                ratio: 2.0,
                detune_cents: 0.0,
                level: 1.0,
            })
            .state_changed);
        assert!(!ui.dispatch(DawUiAction::SetTempo(f32::NAN)).state_changed);
    }
}
