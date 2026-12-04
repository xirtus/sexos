// SPDX-License-Identifier: GPL-3.0-only
//! Auto Multi-Camera Podcast & Interview Switcher for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` automated camera switching
//! for 2..=8 synchronized camera angles:
//! - Active-speaker switching with hysteresis margin (`margin_db`) so brief
//!   level fluctuations never cause ping-pong cuts.
//! - Minimum shot hold duration (`min_hold_ms`, default 2000 ms) to preserve
//!   editorial pacing.
//! - Automatic wide-shot cut on simultaneous multi-speaker crosstalk when an
//!   optional wide camera is configured.
//! - Natural reaction-shot cadence on long single-speaker monologues (`> 15 s`),
//!   briefly cutting to a listening participant (or wide shot) before returning.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::f64::consts::{LN_10, LN_2};

/// Minimum number of synchronized camera tracks supported by the switcher.
pub const MIN_CAMERAS: usize = 2;
/// Maximum number of synchronized camera tracks supported by the switcher.
pub const MAX_CAMERAS: usize = 8;
/// Default minimum shot hold duration in milliseconds (2.0 s).
pub const DEFAULT_MIN_HOLD_MS: u64 = 2_000;
/// Default hysteresis margin in dB required for a challenger speaker to take focus.
pub const DEFAULT_MARGIN_DB: f32 = 4.5;
/// Default minimum speech RMS threshold in dBFS to treat a frame as active speech.
pub const DEFAULT_SPEECH_THRESHOLD_DB: f32 = -42.0;
/// Default dB window within which a second active speaker counts as crosstalk.
pub const DEFAULT_CROSSTALK_MARGIN_DB: f32 = 6.0;
/// Default sustained crosstalk duration (ms) before cutting to the wide shot.
pub const DEFAULT_CROSSTALK_TRIGGER_MS: u64 = 400;
/// Default continuous monologue duration (ms) before inserting a reaction shot (15.0 s).
pub const DEFAULT_MONOLOGUE_MAX_MS: u64 = 15_000;
/// Default reaction shot duration (ms) during long monologues (2.5 s).
pub const DEFAULT_REACTION_SHOT_MS: u64 = 2_500;
/// Floor level in dBFS used for silence / zero linear RMS.
pub const SILENCE_FLOOR_DB: f32 = -120.0;

/// Compact camera identifier (`0..=255`).
pub type CameraId = u8;

/// Per-frame speaker energy and voice-activity detection telemetry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameEnergy {
    /// Short-term frame RMS level in dBFS (e.g. `-18.0` for speech, `-90.0` for silence).
    pub rms_db: f32,
    /// Voice-activity detector flag for this frame.
    pub vad_active: bool,
}

impl FrameEnergy {
    /// Creates a new [`FrameEnergy`] sample.
    #[inline]
    pub const fn new(rms_db: f32, vad_active: bool) -> Self {
        Self { rms_db, vad_active }
    }

    /// Creates a silent, inactive [`FrameEnergy`] sample.
    #[inline]
    pub const fn silent() -> Self {
        Self {
            rms_db: SILENCE_FLOOR_DB,
            vad_active: false,
        }
    }

    /// Constructs a [`FrameEnergy`] sample from a linear RMS amplitude in `[0.0, 1.0+]`.
    #[inline]
    pub fn from_linear_rms(rms_linear: f32, vad_active: bool) -> Self {
        Self {
            rms_db: linear_to_db(rms_linear),
            vad_active,
        }
    }
}

/// One synchronized camera angle with its per-frame speaker energy timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraTrack {
    /// Unique identifier for this camera angle.
    pub camera_id: CameraId,
    /// Human-readable label (e.g. `"Host"`, `"Guest"`, `"Wide"`).
    pub label: String,
    /// Per-frame RMS/VAD timeline; all tracks must share the same frame count.
    pub frames: Vec<FrameEnergy>,
}

impl CameraTrack {
    /// Creates a new synchronized [`CameraTrack`].
    pub fn new(camera_id: CameraId, label: impl Into<String>, frames: Vec<FrameEnergy>) -> Self {
        Self {
            camera_id,
            label: label.into(),
            frames,
        }
    }
}

/// Configuration parameters for [`switch_multicam`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultiCamConfig {
    /// Duration of each [`FrameEnergy`] step in milliseconds (e.g. `100` for 10 Hz analysis).
    pub frame_duration_ms: u64,
    /// Optional wide-shot camera ID used for crosstalk cuts and fallback reaction shots.
    pub wide_camera_id: Option<CameraId>,
    /// Hysteresis margin in dB that a challenger must exceed over the active camera.
    pub margin_db: f32,
    /// Minimum RMS dBFS required (alongside `vad_active`) to count a speaker as active.
    pub speech_threshold_db: f32,
    /// Minimum duration (ms) a shot must be held before switching again.
    pub min_hold_ms: u64,
    /// Maximum dB delta between top-2 active speakers to qualify as simultaneous crosstalk.
    pub crosstalk_margin_db: f32,
    /// Sustained crosstalk duration (ms) required before cutting to the wide shot.
    pub crosstalk_trigger_ms: u64,
    /// Continuous single-speaker duration (ms) before inserting a reaction shot (`> 15 s`).
    pub monologue_max_ms: u64,
    /// Duration (ms) of each inserted reaction shot.
    pub reaction_shot_ms: u64,
}

impl Default for MultiCamConfig {
    fn default() -> Self {
        Self {
            frame_duration_ms: 100,
            wide_camera_id: None,
            margin_db: DEFAULT_MARGIN_DB,
            speech_threshold_db: DEFAULT_SPEECH_THRESHOLD_DB,
            min_hold_ms: DEFAULT_MIN_HOLD_MS,
            crosstalk_margin_db: DEFAULT_CROSSTALK_MARGIN_DB,
            crosstalk_trigger_ms: DEFAULT_CROSSTALK_TRIGGER_MS,
            monologue_max_ms: DEFAULT_MONOLOGUE_MAX_MS,
            reaction_shot_ms: DEFAULT_REACTION_SHOT_MS,
        }
    }
}

/// Editorial reason why a camera segment was selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchReason {
    /// Opening camera at the start of the timeline.
    Initial,
    /// Cut to the dominant active speaker after clearing hysteresis and minimum hold.
    ActiveSpeaker,
    /// Cut to the wide shot due to simultaneous multi-speaker crosstalk.
    CrosstalkWide,
    /// Brief reaction shot inserted during a long uninterrupted monologue.
    MonologueReaction,
    /// Return to the active speaker after a reaction shot completes.
    MonologueReturn,
}

/// A single contiguous camera shot in the switched edit decision list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraCut {
    /// Inclusive start time in milliseconds.
    pub start_ms: u64,
    /// Exclusive end time in milliseconds.
    pub end_ms: u64,
    /// Selected camera angle for this segment.
    pub camera_id: CameraId,
    /// Editorial trigger for this cut.
    pub reason: SwitchReason,
}

impl CameraCut {
    /// Duration of this shot in milliseconds.
    #[inline]
    pub const fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Validation errors returned by [`switch_multicam`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiCamError {
    /// Fewer than [`MIN_CAMERAS`] tracks were provided.
    TooFewCameras(usize),
    /// More than [`MAX_CAMERAS`] tracks were provided.
    TooManyCameras(usize),
    /// Two tracks shared the same [`CameraId`].
    DuplicateCameraId(CameraId),
    /// Configured `wide_camera_id` was not present in `tracks`.
    UnknownWideCamera(CameraId),
    /// Tracks contained zero frames.
    EmptyTimeline,
    /// `frame_duration_ms` was zero.
    ZeroFrameDuration,
    /// A track's frame count did not match the first track.
    FrameLengthMismatch {
        expected: usize,
        found: usize,
        camera_id: CameraId,
    },
}

/// Pure `no_std` natural logarithm for dB conversions.
#[inline]
fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return f64::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let mut e = exp_raw - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffffu64) | 0x3ff0_0000_0000_0000u64);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = y;
    for k in 1..=9 {
        term *= y2;
        sum += term / (2 * k + 1) as f64;
    }
    2.0 * sum + (e as f64) * LN_2
}

/// Pure `no_std` square root.
#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let guess_bits = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffffu64;
    let mut g = f64::from_bits(guess_bits);
    for _ in 0..6 {
        g = 0.5 * (g + x / g);
    }
    g
}

/// Converts a linear RMS amplitude to dBFS, floored at [`SILENCE_FLOOR_DB`].
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 1e-6 {
        return SILENCE_FLOOR_DB;
    }
    let db = 20.0 * (ln_f64(linear as f64) / LN_10);
    if db < SILENCE_FLOOR_DB as f64 {
        SILENCE_FLOOR_DB
    } else {
        db as f32
    }
}

/// Extracts per-frame [`FrameEnergy`] telemetry from mono `f32` PCM samples.
pub fn analyze_pcm_frames(
    samples: &[f32],
    sample_rate: u32,
    frame_duration_ms: u64,
    vad_threshold_db: f32,
) -> Vec<FrameEnergy> {
    if samples.is_empty() || sample_rate == 0 || frame_duration_ms == 0 {
        return Vec::new();
    }
    let frame_len = ((sample_rate as u64 * frame_duration_ms) / 1000).max(1) as usize;
    let mut out = Vec::with_capacity((samples.len() + frame_len - 1) / frame_len);
    for chunk in samples.chunks(frame_len) {
        let mut sum_sq = 0.0f64;
        for &s in chunk {
            let v = if s.is_finite() { s as f64 } else { 0.0 };
            sum_sq += v * v;
        }
        let rms = sqrt_f64(sum_sq / chunk.len() as f64) as f32;
        let rms_db = linear_to_db(rms);
        out.push(FrameEnergy {
            rms_db,
            vad_active: rms_db >= vad_threshold_db,
        });
    }
    out
}

/// Generates an automated multi-camera cut list from `2..=8` synchronized camera tracks.
pub fn switch_multicam(
    tracks: &[CameraTrack],
    config: &MultiCamConfig,
) -> Result<Vec<CameraCut>, MultiCamError> {
    if tracks.len() < MIN_CAMERAS {
        return Err(MultiCamError::TooFewCameras(tracks.len()));
    }
    if tracks.len() > MAX_CAMERAS {
        return Err(MultiCamError::TooManyCameras(tracks.len()));
    }
    if config.frame_duration_ms == 0 {
        return Err(MultiCamError::ZeroFrameDuration);
    }

    // Check duplicate IDs and frame count alignment.
    let expected_frames = tracks[0].frames.len();
    if expected_frames == 0 {
        return Err(MultiCamError::EmptyTimeline);
    }
    for (idx, t) in tracks.iter().enumerate() {
        for prev in &tracks[..idx] {
            if prev.camera_id == t.camera_id {
                return Err(MultiCamError::DuplicateCameraId(t.camera_id));
            }
        }
        if t.frames.len() != expected_frames {
            return Err(MultiCamError::FrameLengthMismatch {
                expected: expected_frames,
                found: t.frames.len(),
                camera_id: t.camera_id,
            });
        }
    }

    if let Some(wide_id) = config.wide_camera_id {
        if !tracks.iter().any(|t| t.camera_id == wide_id) {
            return Err(MultiCamError::UnknownWideCamera(wide_id));
        }
    }

    let dt = config.frame_duration_ms;
    let margin_db = if config.margin_db.is_finite() {
        config.margin_db.max(0.0)
    } else {
        DEFAULT_MARGIN_DB
    };
    let crosstalk_margin_db = if config.crosstalk_margin_db.is_finite() {
        config.crosstalk_margin_db.max(0.0)
    } else {
        DEFAULT_CROSSTALK_MARGIN_DB
    };
    let effective_reaction_ms = config.reaction_shot_ms.max(config.min_hold_ms);

    // Helper: find top-2 active speaker cameras (excluding optional wide camera) at frame `f`.
    let active_speakers_at = |f: usize| -> (Option<(CameraId, f32)>, Option<(CameraId, f32)>, usize) {
        let mut top1: Option<(CameraId, f32)> = None;
        let mut top2: Option<(CameraId, f32)> = None;
        let mut count = 0usize;

        for t in tracks {
            if config.wide_camera_id == Some(t.camera_id) {
                continue;
            }
            let fe = t.frames[f];
            let db = if fe.rms_db.is_finite() {
                fe.rms_db
            } else {
                SILENCE_FLOOR_DB
            };
            if !fe.vad_active || db < config.speech_threshold_db {
                continue;
            }
            count += 1;
            let cand = (t.camera_id, db);
            match top1 {
                None => top1 = Some(cand),
                Some(t1) if db > t1.1 || (db == t1.1 && cand.0 < t1.0) => {
                    top2 = top1;
                    top1 = Some(cand);
                }
                _ => match top2 {
                    None => top2 = Some(cand),
                    Some(t2) if db > t2.1 || (db == t2.1 && cand.0 < t2.0) => {
                        top2 = Some(cand);
                    }
                    _ => {}
                },
            }
        }
        (top1, top2, count)
    };

    let camera_db_at = |cam_id: CameraId, f: usize| -> f32 {
        for t in tracks {
            if t.camera_id == cam_id {
                let db = t.frames[f].rms_db;
                return if db.is_finite() { db } else { SILENCE_FLOOR_DB };
            }
        }
        SILENCE_FLOOR_DB
    };

    // Collect non-wide participant camera IDs for round-robin reaction shot selection.
    let mut speaker_cams: Vec<CameraId> = Vec::with_capacity(tracks.len());
    for t in tracks {
        if config.wide_camera_id != Some(t.camera_id) {
            speaker_cams.push(t.camera_id);
        }
    }

    // Choose initial camera at frame 0.
    let (init_top1, init_top2, init_active) = active_speakers_at(0);
    let init_crosstalk = init_active >= 2
        && match (init_top1, init_top2) {
            (Some((_, d1)), Some((_, d2))) => (d1 - d2) <= crosstalk_margin_db,
            _ => false,
        };
    let mut current_cam = if init_crosstalk {
        config
            .wide_camera_id
            .or_else(|| init_top1.map(|(id, _)| id))
            .unwrap_or(tracks[0].camera_id)
    } else if let Some((id, _)) = init_top1 {
        id
    } else {
        config.wide_camera_id.unwrap_or(tracks[0].camera_id)
    };

    let mut cuts: Vec<CameraCut> = Vec::new();
    let mut current_start_ms: u64 = 0;
    let mut current_reason = SwitchReason::Initial;

    let mut crosstalk_accum_ms: u64 = 0;
    let mut monologue_elapsed_ms: u64 = 0;
    let mut in_reaction_shot = false;
    let mut reaction_return_cam: CameraId = current_cam;
    let mut reaction_cursor: usize = 0;

    for f in 0..expected_frames {
        let time_ms = (f as u64) * dt;
        let shot_elapsed_ms = time_ms.saturating_sub(current_start_ms);

        let (top1, top2, active_count) = active_speakers_at(f);
        let is_crosstalk = active_count >= 2
            && match (top1, top2) {
                (Some((_, d1)), Some((_, d2))) => (d1 - d2) <= crosstalk_margin_db,
                _ => false,
            };

        if is_crosstalk {
            crosstalk_accum_ms = crosstalk_accum_ms.saturating_add(dt);
        } else {
            crosstalk_accum_ms = 0;
        }

        // Track continuous single-speaker monologue duration on a speaker camera.
        let on_wide = config.wide_camera_id == Some(current_cam);
        if !in_reaction_shot && !on_wide && !is_crosstalk {
            if let Some((top_id, _)) = top1 {
                if top_id == current_cam {
                    monologue_elapsed_ms = monologue_elapsed_ms.saturating_add(dt);
                } else {
                    monologue_elapsed_ms = 0;
                }
            }
        } else if on_wide {
            monologue_elapsed_ms = 0;
        }

        let mut next_switch: Option<(CameraId, SwitchReason)> = None;

        if in_reaction_shot {
            if shot_elapsed_ms >= effective_reaction_ms {
                // Return to the speaker (or whoever is actively speaking now).
                let target = if let Some(wide_id) = config.wide_camera_id {
                    if crosstalk_accum_ms >= config.crosstalk_trigger_ms {
                        wide_id
                    } else if let Some((top_id, _)) = top1 {
                        top_id
                    } else {
                        reaction_return_cam
                    }
                } else if let Some((top_id, _)) = top1 {
                    top_id
                } else {
                    reaction_return_cam
                };

                let reason = if config.wide_camera_id == Some(target) && is_crosstalk {
                    SwitchReason::CrosstalkWide
                } else {
                    SwitchReason::MonologueReturn
                };

                in_reaction_shot = false;
                monologue_elapsed_ms = 0;
                if target != current_cam {
                    next_switch = Some((target, reason));
                }
            }
        } else if shot_elapsed_ms >= config.min_hold_ms {
            // 1. Simultaneous crosstalk -> wide shot.
            if let Some(wide_id) = config.wide_camera_id {
                if crosstalk_accum_ms >= config.crosstalk_trigger_ms && current_cam != wide_id {
                    next_switch = Some((wide_id, SwitchReason::CrosstalkWide));
                }
            }

            // 2. Active speaker switch with hysteresis margin.
            if next_switch.is_none() {
                if let Some((top_id, top_db)) = top1 {
                    if top_id != current_cam {
                        if on_wide {
                            // Leave wide shot once crosstalk clears.
                            if crosstalk_accum_ms == 0 {
                                next_switch = Some((top_id, SwitchReason::ActiveSpeaker));
                            }
                        } else {
                            let cur_db = camera_db_at(current_cam, f);
                            if top_db >= cur_db + margin_db {
                                next_switch = Some((top_id, SwitchReason::ActiveSpeaker));
                            }
                        }
                    }
                }
            }

            // 3. Long monologue reaction-shot cadence (> monologue_max_ms).
            if next_switch.is_none()
                && !on_wide
                && config.monologue_max_ms > 0
                && monologue_elapsed_ms > config.monologue_max_ms
            {
                let mut picked: Option<CameraId> = None;
                let n = speaker_cams.len();
                if n > 1 {
                    for step in 0..n {
                        let idx = (reaction_cursor + step) % n;
                        let candidate = speaker_cams[idx];
                        if candidate != current_cam {
                            picked = Some(candidate);
                            reaction_cursor = (idx + 1) % n;
                            break;
                        }
                    }
                }
                if picked.is_none() {
                    if let Some(wide_id) = config.wide_camera_id {
                        if wide_id != current_cam {
                            picked = Some(wide_id);
                        }
                    }
                }
                if let Some(react_cam) = picked {
                    reaction_return_cam = current_cam;
                    in_reaction_shot = true;
                    monologue_elapsed_ms = 0;
                    next_switch = Some((react_cam, SwitchReason::MonologueReaction));
                }
            }
        }

        if let Some((new_cam, new_reason)) = next_switch {
            if time_ms > current_start_ms {
                cuts.push(CameraCut {
                    start_ms: current_start_ms,
                    end_ms: time_ms,
                    camera_id: current_cam,
                    reason: current_reason,
                });
            }
            current_cam = new_cam;
            current_start_ms = time_ms;
            current_reason = new_reason;
            if new_reason != SwitchReason::MonologueReaction {
                monologue_elapsed_ms = 0;
            }
        }
    }

    let total_ms = (expected_frames as u64) * dt;
    if total_ms > current_start_ms {
        cuts.push(CameraCut {
            start_ms: current_start_ms,
            end_ms: total_ms,
            camera_id: current_cam,
            reason: current_reason,
        });
    }

    Ok(cuts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_frames(n: usize, rms_db: f32, vad_active: bool) -> Vec<FrameEnergy> {
        vec![FrameEnergy::new(rms_db, vad_active); n]
    }

    #[test]
    fn validates_camera_counts_and_alignment() {
        let one = vec![CameraTrack::new(0, "Only", make_frames(10, -20.0, true))];
        assert_eq!(
            switch_multicam(&one, &MultiCamConfig::default()),
            Err(MultiCamError::TooFewCameras(1))
        );

        let nine: Vec<CameraTrack> = (0..9u8)
            .map(|id| CameraTrack::new(id, "Cam", make_frames(10, -20.0, true)))
            .collect();
        assert_eq!(
            switch_multicam(&nine, &MultiCamConfig::default()),
            Err(MultiCamError::TooManyCameras(9))
        );

        let mismatch = vec![
            CameraTrack::new(0, "A", make_frames(10, -20.0, true)),
            CameraTrack::new(1, "B", make_frames(8, -20.0, true)),
        ];
        assert_eq!(
            switch_multicam(&mismatch, &MultiCamConfig::default()),
            Err(MultiCamError::FrameLengthMismatch {
                expected: 10,
                found: 8,
                camera_id: 1,
            })
        );
    }

    #[test]
    fn respects_hysteresis_margin_and_min_hold() {
        // 100 ms per frame, 100 frames = 10 s.
        let mut cam_a = make_frames(100, -18.0, true);
        let mut cam_b = make_frames(100, -60.0, false);

        // At 1.0 s (frame 10..15): B is much louder (-10 dB), but min_hold_ms = 2000 ms blocks cut.
        for f in 10..15 {
            cam_b[f] = FrameEnergy::new(-10.0, true);
        }

        // At 3.0 s (frame 30..45): B is only 2 dB louder (-16 dB vs -18 dB) -> below 4.5 dB margin!
        for f in 30..45 {
            cam_b[f] = FrameEnergy::new(-16.0, true);
        }

        // At 5.0 s (frame 50..100): A stops talking, B speaks at -14 dB -> clears margin & hold.
        for f in 50..100 {
            cam_a[f] = FrameEnergy::new(-60.0, false);
            cam_b[f] = FrameEnergy::new(-14.0, true);
        }

        let tracks = vec![
            CameraTrack::new(1, "Host", cam_a),
            CameraTrack::new(2, "Guest", cam_b),
        ];
        let cfg = MultiCamConfig {
            frame_duration_ms: 100,
            margin_db: 4.5,
            min_hold_ms: 2_000,
            ..MultiCamConfig::default()
        };

        let cuts = switch_multicam(&tracks, &cfg).expect("valid 2-cam switch");
        assert_eq!(cuts.len(), 2);
        assert_eq!(cuts[0].camera_id, 1);
        assert_eq!(cuts[0].start_ms, 0);
        assert_eq!(cuts[0].end_ms, 5_000);
        assert_eq!(cuts[1].camera_id, 2);
        assert_eq!(cuts[1].start_ms, 5_000);
        assert_eq!(cuts[1].end_ms, 10_000);
        assert_eq!(cuts[1].reason, SwitchReason::ActiveSpeaker);
    }

    #[test]
    fn cuts_to_wide_shot_on_simultaneous_crosstalk() {
        // 100 ms per frame, 120 frames = 12 s.
        let mut host = make_frames(120, -16.0, true);
        let mut guest = make_frames(120, -65.0, false);
        let wide = make_frames(120, -65.0, false);

        // 3.0 s .. 7.0 s: both Host (-16 dB) and Guest (-17 dB) speak simultaneously.
        for f in 30..70 {
            guest[f] = FrameEnergy::new(-17.0, true);
        }
        // 7.0 s .. 12.0 s: only Guest speaks.
        for f in 70..120 {
            host[f] = FrameEnergy::new(-65.0, false);
            guest[f] = FrameEnergy::new(-16.0, true);
        }

        let tracks = vec![
            CameraTrack::new(1, "Host", host),
            CameraTrack::new(2, "Guest", guest),
            CameraTrack::new(9, "Wide", wide),
        ];
        let cfg = MultiCamConfig {
            frame_duration_ms: 100,
            wide_camera_id: Some(9),
            min_hold_ms: 2_000,
            crosstalk_margin_db: 6.0,
            crosstalk_trigger_ms: 400,
            ..MultiCamConfig::default()
        };

        let cuts = switch_multicam(&tracks, &cfg).expect("valid 3-cam switch");
        assert!(
            cuts.iter()
                .any(|c| c.camera_id == 9 && c.reason == SwitchReason::CrosstalkWide),
            "expected a wide-shot crosstalk cut, got: {cuts:?}"
        );
        // After crosstalk ends, should settle onto Guest (camera 2).
        let last = cuts.last().unwrap();
        assert_eq!(last.camera_id, 2);
        assert_eq!(last.reason, SwitchReason::ActiveSpeaker);
        // Every non-final cut must respect min_hold_ms = 2000.
        for c in &cuts {
            assert!(
                c.duration_ms() >= cfg.min_hold_ms,
                "shot shorter than min_hold_ms: {c:?}"
            );
        }
    }

    #[test]
    fn inserts_reaction_shot_on_long_monologue_over_15s() {
        // 100 ms per frame, 250 frames = 25 s continuous monologue by Host (cam 1).
        let host = make_frames(250, -15.0, true);
        let guest_a = make_frames(250, -65.0, false);
        let guest_b = make_frames(250, -65.0, false);

        let tracks = vec![
            CameraTrack::new(1, "Host", host),
            CameraTrack::new(2, "GuestA", guest_a),
            CameraTrack::new(3, "GuestB", guest_b),
        ];
        let cfg = MultiCamConfig {
            frame_duration_ms: 100,
            min_hold_ms: 2_000,
            monologue_max_ms: 15_000,
            reaction_shot_ms: 2_500,
            ..MultiCamConfig::default()
        };

        let cuts = switch_multicam(&tracks, &cfg).expect("valid monologue switch");
        assert_eq!(cuts.len(), 3, "expected Host -> Reaction -> Host, got: {cuts:?}");
        assert_eq!(cuts[0].camera_id, 1);
        assert!(cuts[0].duration_ms() >= 15_000);
        assert_eq!(cuts[1].camera_id, 2);
        assert_eq!(cuts[1].reason, SwitchReason::MonologueReaction);
        assert_eq!(cuts[1].duration_ms(), 2_500);
        assert_eq!(cuts[2].camera_id, 1);
        assert_eq!(cuts[2].reason, SwitchReason::MonologueReturn);
    }

    #[test]
    fn analyzes_pcm_frames_accurately() {
        // 1 second of 48 kHz audio: first 0.5 s silent, second 0.5 s 0.5-amplitude constant.
        let mut pcm = vec![0.0f32; 24_000];
        pcm.extend(core::iter::repeat(0.5f32).take(24_000));
        let frames = analyze_pcm_frames(&pcm, 48_000, 100, -30.0);
        assert_eq!(frames.len(), 10);
        assert!(!frames[0].vad_active);
        assert!(frames[5].vad_active);
        assert!((frames[5].rms_db - (-6.02)).abs() < 0.2);
    }
}
