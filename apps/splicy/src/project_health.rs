// SPDX-License-Identifier: GPL-3.0-only
//! Pre-Export Project Health Checker for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` pre-flight auditor that inspects a
//! [`ProjectSnapshot`] before final delivery and emits a structured [`HealthReport`] with
//! [`IssueSeverity::{Blocker, Warning, Info}`] findings and actionable auto-fix suggestions:
//! - Offline or missing media assets (`Blocker`)
//! - Zero-length or negative-duration clips (`Blocker`)
//! - Audio true-peak clipping above `-1.0 dBTP` (`Blocker`)
//! - Accidental `1..=3` frame black-flash gaps between adjacent video clips (`Warning`)
//! - Mixed frame-rate clips relative to the timeline rate (`Warning`)
//! - Unrendered heavy effects (`Warning`)
//! - Active proxy playback notice (`Info`)

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::audio_duck::{measure_true_peak_dbtp, DEFAULT_TRUE_PEAK_CEILING_DBTP};
use crate::proxy::FrameRate;
use crate::timeline_edit::{ClipId, EditTrackKind, TrackId};

/// Default audio true-peak clipping threshold (`-1.0 dBTP`).
pub const HEALTH_TRUE_PEAK_CEILING_DBTP: f32 = DEFAULT_TRUE_PEAK_CEILING_DBTP;

/// Default minimum accidental black-flash gap in frames (`1` frame).
pub const DEFAULT_BLACK_FLASH_MIN_FRAMES: u64 = 1;

/// Default maximum accidental black-flash gap in frames (`3` frames).
pub const DEFAULT_BLACK_FLASH_MAX_FRAMES: u64 = 3;

/// Severity classification for a pre-export project health diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IssueSeverity {
    /// Export cannot proceed cleanly until resolved.
    Blocker,
    /// Export is possible but quality or sync may be degraded.
    Warning,
    /// Informational notice; does not affect green health status.
    Info,
}

/// Overall pre-export health indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    /// Zero blockers and zero warnings — ready to export.
    Green,
    /// Zero blockers, at least one warning — exportable with caution.
    Yellow,
    /// At least one blocker — export blocked until resolved.
    Red,
}

/// Structured machine-actionable auto-fix hint paired with each [`HealthIssue`].
#[derive(Clone, Debug, PartialEq)]
pub enum AutoFixAction {
    RelinkMedia {
        media_id: u32,
    },
    ConformFrameRate {
        clip_id: ClipId,
        target_fps: FrameRate,
    },
    ApplyTruePeakLimiter {
        track_id: TrackId,
        clip_id: Option<ClipId>,
        ceiling_dbtp: f32,
    },
    CloseBlackFlashGap {
        track_id: TrackId,
        left_clip_id: ClipId,
        right_clip_id: ClipId,
        gap_frames: u64,
    },
    RemoveInvalidClip {
        track_id: TrackId,
        clip_id: ClipId,
    },
    PreRenderEffect {
        clip_id: ClipId,
        effect_name: String,
    },
    SwitchToFullResOnExport {
        media_id: u32,
    },
}

/// Categorized pre-export diagnostic payload.
#[derive(Clone, Debug, PartialEq)]
pub enum HealthIssueKind {
    OfflineMedia {
        media_id: u32,
        path: String,
    },
    MissingMediaAsset {
        media_id: u32,
        clip_id: ClipId,
    },
    MixedFrameRate {
        clip_id: ClipId,
        clip_fps: FrameRate,
        project_fps: FrameRate,
    },
    AudioTruePeakClipping {
        track_id: TrackId,
        clip_id: Option<ClipId>,
        measured_dbtp: f32,
        ceiling_dbtp: f32,
    },
    BlackFlashGap {
        track_id: TrackId,
        left_clip_id: ClipId,
        right_clip_id: ClipId,
        gap_start_frame: i64,
        gap_frames: u64,
    },
    InvalidClipDuration {
        track_id: TrackId,
        clip_id: ClipId,
        duration_frames: i64,
    },
    UnrenderedHeavyEffect {
        track_id: TrackId,
        clip_id: ClipId,
        effect_name: String,
    },
    ProxyPlaybackActive {
        media_id: u32,
        path: String,
    },
}

/// A single finding emitted by [`ProjectHealthChecker`].
#[derive(Clone, Debug, PartialEq)]
pub struct HealthIssue {
    pub severity: IssueSeverity,
    pub kind: HealthIssueKind,
    pub message: String,
    pub auto_fix_suggestion: String,
    pub auto_fix_action: AutoFixAction,
}

/// Complete pre-export health audit report.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HealthReport {
    pub issues: Vec<HealthIssue>,
}

impl HealthReport {
    /// Number of [`IssueSeverity::Blocker`] issues.
    pub fn blocker_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Blocker)
            .count()
    }

    /// Number of [`IssueSeverity::Warning`] issues.
    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Warning)
            .count()
    }

    /// Number of [`IssueSeverity::Info`] issues.
    pub fn info_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Info)
            .count()
    }

    /// Aggregate health status (`Green`, `Yellow`, or `Red`).
    pub fn status(&self) -> HealthStatus {
        if self.blocker_count() > 0 {
            HealthStatus::Red
        } else if self.warning_count() > 0 {
            HealthStatus::Yellow
        } else {
            HealthStatus::Green
        }
    }

    /// Returns `true` when there are no blockers and export can proceed.
    #[inline]
    pub fn can_export(&self) -> bool {
        self.blocker_count() == 0
    }

    /// Returns `true` when the project has zero blockers and zero warnings.
    #[inline]
    pub fn is_green(&self) -> bool {
        self.status() == HealthStatus::Green
    }

    /// All blocker issues.
    pub fn blockers(&self) -> Vec<&HealthIssue> {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Blocker)
            .collect()
    }

    /// All warning issues.
    pub fn warnings(&self) -> Vec<&HealthIssue> {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Warning)
            .collect()
    }

    /// All informational notices.
    pub fn infos(&self) -> Vec<&HealthIssue> {
        self.issues
            .iter()
            .filter(|i| i.severity == IssueSeverity::Info)
            .collect()
    }
}

/// Media asset availability record in a [`ProjectSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectMediaAsset {
    pub media_id: u32,
    pub path: String,
    pub online: bool,
    pub proxy_active: bool,
    pub native_fps: Option<FrameRate>,
}

/// Effect render status attached to a [`HealthClip`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipEffectStatus {
    pub name: String,
    pub heavy: bool,
    pub rendered: bool,
}

/// Clip descriptor audited by [`ProjectHealthChecker`].
#[derive(Clone, Debug, PartialEq)]
pub struct HealthClip {
    pub id: ClipId,
    pub media_id: u32,
    /// Inclusive timeline start frame.
    pub start_frame: i64,
    /// Exclusive timeline end frame (`end_frame <= start_frame` triggers an invalid duration blocker).
    pub end_frame: i64,
    /// Clip native frame rate (if omitted, falls back to the asset's `native_fps`).
    pub source_fps: Option<FrameRate>,
    /// Optional measured true peak in dBTP for this clip's audio.
    pub measured_true_peak_dbtp: Option<f32>,
    /// Attached effects and their render cache state.
    pub effects: Vec<ClipEffectStatus>,
}

impl HealthClip {
    /// Signed duration in frames (`end_frame - start_frame`).
    #[inline]
    pub const fn duration_frames(&self) -> i64 {
        self.end_frame.saturating_sub(self.start_frame)
    }
}

/// Track descriptor audited by [`ProjectHealthChecker`].
#[derive(Clone, Debug, PartialEq)]
pub struct HealthTrack {
    pub id: TrackId,
    pub kind: EditTrackKind,
    pub name: String,
    pub muted: bool,
    pub clips: Vec<HealthClip>,
    /// Optional measured bus/track true peak in dBTP.
    pub measured_true_peak_dbtp: Option<f32>,
}

/// Immutable snapshot of project state passed to [`ProjectHealthChecker::inspect`].
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSnapshot {
    pub project_fps: FrameRate,
    pub assets: Vec<ProjectMediaAsset>,
    pub tracks: Vec<HealthTrack>,
}

/// Configuration thresholds for [`ProjectHealthChecker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectHealthConfig {
    /// Maximum allowed audio true peak in dBTP before raising a clipping blocker (default `-1.0`).
    pub true_peak_ceiling_dbtp: f32,
    /// Minimum video gap in frames considered an accidental black flash (default `1`).
    pub black_flash_min_frames: u64,
    /// Maximum video gap in frames considered an accidental black flash (default `3`).
    pub black_flash_max_frames: u64,
}

impl Default for ProjectHealthConfig {
    fn default() -> Self {
        Self {
            true_peak_ceiling_dbtp: HEALTH_TRUE_PEAK_CEILING_DBTP,
            black_flash_min_frames: DEFAULT_BLACK_FLASH_MIN_FRAMES,
            black_flash_max_frames: DEFAULT_BLACK_FLASH_MAX_FRAMES,
        }
    }
}

/// Pre-export project health auditor.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectHealthChecker {
    pub config: ProjectHealthConfig,
}

impl ProjectHealthChecker {
    pub const fn new(config: ProjectHealthConfig) -> Self {
        Self { config }
    }

    /// Measure true peak in dBTP from stereo PCM frames (`-inf` for silence).
    pub fn measure_pcm_true_peak_dbtp(samples: &[[f32; 2]]) -> f32 {
        measure_true_peak_dbtp(samples)
    }

    /// Run all pre-export health checks on `project` and return a deterministic [`HealthReport`].
    pub fn inspect(&self, project: &ProjectSnapshot) -> HealthReport {
        let mut issues = Vec::new();
        let mut reported_offline_assets: Vec<u32> = Vec::new();
        let mut reported_proxy_assets: Vec<u32> = Vec::new();

        // 1. Audit asset catalog for offline media and active proxies.
        for asset in &project.assets {
            if !asset.online {
                reported_offline_assets.push(asset.media_id);
                issues.push(HealthIssue {
                    severity: IssueSeverity::Blocker,
                    kind: HealthIssueKind::OfflineMedia {
                        media_id: asset.media_id,
                        path: asset.path.clone(),
                    },
                    message: format!(
                        "Media asset #{} ('{}') is offline and cannot be decoded for export.",
                        asset.media_id, asset.path
                    ),
                    auto_fix_suggestion: format!(
                        "Relink offline media '{}' or replace with an online source before export.",
                        asset.path
                    ),
                    auto_fix_action: AutoFixAction::RelinkMedia {
                        media_id: asset.media_id,
                    },
                });
            } else if asset.proxy_active {
                reported_proxy_assets.push(asset.media_id);
                issues.push(HealthIssue {
                    severity: IssueSeverity::Info,
                    kind: HealthIssueKind::ProxyPlaybackActive {
                        media_id: asset.media_id,
                        path: asset.path.clone(),
                    },
                    message: format!(
                        "Media asset #{} ('{}') is currently using proxy playback.",
                        asset.media_id, asset.path
                    ),
                    auto_fix_suggestion:
                        "Export will automatically switch to the full-resolution original asset."
                            .to_string(),
                    auto_fix_action: AutoFixAction::SwitchToFullResOnExport {
                        media_id: asset.media_id,
                    },
                });
            }
        }

        // 2. Audit every track and its clips.
        for track in &project.tracks {
            // 2a. Track-level audio true-peak clipping (skip muted tracks).
            if !track.muted {
                if let Some(peak_dbtp) = track.measured_true_peak_dbtp {
                    if peak_dbtp.is_finite() && peak_dbtp > self.config.true_peak_ceiling_dbtp {
                        issues.push(HealthIssue {
                            severity: IssueSeverity::Blocker,
                            kind: HealthIssueKind::AudioTruePeakClipping {
                                track_id: track.id,
                                clip_id: None,
                                measured_dbtp: peak_dbtp,
                                ceiling_dbtp: self.config.true_peak_ceiling_dbtp,
                            },
                            message: format!(
                                "Track '{}' (#{}) clips at {:.2} dBTP (ceiling {:.1} dBTP).",
                                track.name,
                                track.id,
                                peak_dbtp,
                                self.config.true_peak_ceiling_dbtp
                            ),
                            auto_fix_suggestion: format!(
                                "Apply true-peak limiter to '{}' to cap peaks at {:.1} dBTP.",
                                track.name, self.config.true_peak_ceiling_dbtp
                            ),
                            auto_fix_action: AutoFixAction::ApplyTruePeakLimiter {
                                track_id: track.id,
                                clip_id: None,
                                ceiling_dbtp: self.config.true_peak_ceiling_dbtp,
                            },
                        });
                    }
                }
            }

            // 2b. Per-clip checks.
            for clip in &track.clips {
                let asset = project
                    .assets
                    .iter()
                    .find(|a| a.media_id == clip.media_id);

                // Missing media reference (not present in asset catalog at all).
                if asset.is_none() && !reported_offline_assets.contains(&clip.media_id) {
                    issues.push(HealthIssue {
                        severity: IssueSeverity::Blocker,
                        kind: HealthIssueKind::MissingMediaAsset {
                            media_id: clip.media_id,
                            clip_id: clip.id,
                        },
                        message: format!(
                            "Clip #{} on track '{}' references missing media asset #{}.",
                            clip.id, track.name, clip.media_id
                        ),
                        auto_fix_suggestion: format!(
                            "Relink media asset #{} or remove clip #{} from track '{}'.",
                            clip.media_id, clip.id, track.name
                        ),
                        auto_fix_action: AutoFixAction::RelinkMedia {
                            media_id: clip.media_id,
                        },
                    });
                }

                // Zero-length or negative-duration clip.
                let dur = clip.duration_frames();
                if dur <= 0 {
                    issues.push(HealthIssue {
                        severity: IssueSeverity::Blocker,
                        kind: HealthIssueKind::InvalidClipDuration {
                            track_id: track.id,
                            clip_id: clip.id,
                            duration_frames: dur,
                        },
                        message: format!(
                            "Clip #{} on track '{}' has invalid duration ({} frames).",
                            clip.id, track.name, dur
                        ),
                        auto_fix_suggestion: format!(
                            "Remove zero/negative-duration clip #{} or restore valid trim handles.",
                            clip.id
                        ),
                        auto_fix_action: AutoFixAction::RemoveInvalidClip {
                            track_id: track.id,
                            clip_id: clip.id,
                        },
                    });
                }

                // Mixed frame-rate clip on video tracks.
                if track.kind == EditTrackKind::Video {
                    let clip_fps = clip
                        .source_fps
                        .or_else(|| asset.and_then(|a| a.native_fps));
                    if let Some(fps) = clip_fps {
                        if fps != project.project_fps {
                            issues.push(HealthIssue {
                                severity: IssueSeverity::Warning,
                                kind: HealthIssueKind::MixedFrameRate {
                                    clip_id: clip.id,
                                    clip_fps: fps,
                                    project_fps: project.project_fps,
                                },
                                message: format!(
                                    "Clip #{} frame rate ({}/{}) differs from project rate ({}/{}).",
                                    clip.id,
                                    fps.num,
                                    fps.den,
                                    project.project_fps.num,
                                    project.project_fps.den
                                ),
                                auto_fix_suggestion: format!(
                                    "Conform clip #{} to {}/{} fps using FrameRateConformer or optical-flow retiming.",
                                    clip.id, project.project_fps.num, project.project_fps.den
                                ),
                                auto_fix_action: AutoFixAction::ConformFrameRate {
                                    clip_id: clip.id,
                                    target_fps: project.project_fps,
                                },
                            });
                        }
                    }
                }

                // Clip-level audio true-peak clipping (skip muted tracks).
                if !track.muted {
                    if let Some(peak_dbtp) = clip.measured_true_peak_dbtp {
                        if peak_dbtp.is_finite() && peak_dbtp > self.config.true_peak_ceiling_dbtp {
                            issues.push(HealthIssue {
                                severity: IssueSeverity::Blocker,
                                kind: HealthIssueKind::AudioTruePeakClipping {
                                    track_id: track.id,
                                    clip_id: Some(clip.id),
                                    measured_dbtp: peak_dbtp,
                                    ceiling_dbtp: self.config.true_peak_ceiling_dbtp,
                                },
                                message: format!(
                                    "Clip #{} on track '{}' clips at {:.2} dBTP (ceiling {:.1} dBTP).",
                                    clip.id,
                                    track.name,
                                    peak_dbtp,
                                    self.config.true_peak_ceiling_dbtp
                                ),
                                auto_fix_suggestion: format!(
                                    "Normalize clip #{} and apply a {:.1} dBTP true-peak limiter.",
                                    clip.id, self.config.true_peak_ceiling_dbtp
                                ),
                                auto_fix_action: AutoFixAction::ApplyTruePeakLimiter {
                                    track_id: track.id,
                                    clip_id: Some(clip.id),
                                    ceiling_dbtp: self.config.true_peak_ceiling_dbtp,
                                },
                            });
                        }
                    }
                }

                // Unrendered heavy effects.
                for effect in &clip.effects {
                    if effect.heavy && !effect.rendered {
                        issues.push(HealthIssue {
                            severity: IssueSeverity::Warning,
                            kind: HealthIssueKind::UnrenderedHeavyEffect {
                                track_id: track.id,
                                clip_id: clip.id,
                                effect_name: effect.name.clone(),
                            },
                            message: format!(
                                "Heavy effect '{}' on clip #{} is unrendered and will slow export.",
                                effect.name, clip.id
                            ),
                            auto_fix_suggestion: format!(
                                "Pre-render '{}' on clip #{} into RenderFrameCache before export.",
                                effect.name, clip.id
                            ),
                            auto_fix_action: AutoFixAction::PreRenderEffect {
                                clip_id: clip.id,
                                effect_name: effect.name.clone(),
                            },
                        });
                    }
                }
            }

            // 2c. Accidental single-to-three-frame black-flash gaps between adjacent video clips.
            if track.kind == EditTrackKind::Video {
                let mut valid_clips: Vec<&HealthClip> = track
                    .clips
                    .iter()
                    .filter(|c| c.duration_frames() > 0)
                    .collect();
                valid_clips.sort_by_key(|c| (c.start_frame, c.end_frame, c.id));

                for pair in valid_clips.windows(2) {
                    let left = pair[0];
                    let right = pair[1];
                    if right.start_frame > left.end_frame {
                        let gap_frames = (right.start_frame - left.end_frame) as u64;
                        if gap_frames >= self.config.black_flash_min_frames
                            && gap_frames <= self.config.black_flash_max_frames
                        {
                            issues.push(HealthIssue {
                                severity: IssueSeverity::Warning,
                                kind: HealthIssueKind::BlackFlashGap {
                                    track_id: track.id,
                                    left_clip_id: left.id,
                                    right_clip_id: right.id,
                                    gap_start_frame: left.end_frame,
                                    gap_frames,
                                },
                                message: format!(
                                    "Accidental {}-frame black flash gap on '{}' between clip #{} and clip #{} at frame {}.",
                                    gap_frames, track.name, left.id, right.id, left.end_frame
                                ),
                                auto_fix_suggestion: format!(
                                    "Ripple-close the {}-frame gap or extend clip #{} out-point by {} frame(s).",
                                    gap_frames, left.id, gap_frames
                                ),
                                auto_fix_action: AutoFixAction::CloseBlackFlashGap {
                                    track_id: track.id,
                                    left_clip_id: left.id,
                                    right_clip_id: right.id,
                                    gap_frames,
                                },
                            });
                        }
                    }
                }
            }
        }

        // Keep unused tracking vec clean (already used for deduping).
        let _ = reported_proxy_assets;

        // Deterministic severity ordering: Blocker -> Warning -> Info.
        issues.sort_by_key(|i| i.severity);

        HealthReport { issues }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn clean_project() -> ProjectSnapshot {
        ProjectSnapshot {
            project_fps: FrameRate::FPS_60,
            assets: vec![
                ProjectMediaAsset {
                    media_id: 1,
                    path: "media/a_roll.mov".to_string(),
                    online: true,
                    proxy_active: false,
                    native_fps: Some(FrameRate::FPS_60),
                },
                ProjectMediaAsset {
                    media_id: 2,
                    path: "media/b_roll.mov".to_string(),
                    online: true,
                    proxy_active: false,
                    native_fps: Some(FrameRate::FPS_60),
                },
            ],
            tracks: vec![
                HealthTrack {
                    id: 1,
                    kind: EditTrackKind::Video,
                    name: "V1".to_string(),
                    muted: false,
                    measured_true_peak_dbtp: None,
                    clips: vec![
                        HealthClip {
                            id: 10,
                            media_id: 1,
                            start_frame: 0,
                            end_frame: 300,
                            source_fps: Some(FrameRate::FPS_60),
                            measured_true_peak_dbtp: None,
                            effects: vec![ClipEffectStatus {
                                name: "OpticalFlowRetime".to_string(),
                                heavy: true,
                                rendered: true,
                            }],
                        },
                        HealthClip {
                            id: 11,
                            media_id: 2,
                            start_frame: 300,
                            end_frame: 600,
                            source_fps: Some(FrameRate::FPS_60),
                            measured_true_peak_dbtp: None,
                            effects: Vec::new(),
                        },
                    ],
                },
                HealthTrack {
                    id: 2,
                    kind: EditTrackKind::Audio,
                    name: "A1 Dialogue".to_string(),
                    muted: false,
                    measured_true_peak_dbtp: Some(-1.4),
                    clips: vec![HealthClip {
                        id: 20,
                        media_id: 1,
                        start_frame: 0,
                        end_frame: 600,
                        source_fps: None,
                        measured_true_peak_dbtp: Some(-1.8),
                        effects: Vec::new(),
                    }],
                },
            ],
        }
    }

    #[test]
    fn clean_project_produces_green_report_with_zero_issues() {
        let checker = ProjectHealthChecker::default();
        let report = checker.inspect(&clean_project());

        assert_eq!(report.status(), HealthStatus::Green);
        assert!(report.is_green());
        assert!(report.can_export());
        assert_eq!(report.blocker_count(), 0);
        assert_eq!(report.warning_count(), 0);
        assert_eq!(report.info_count(), 0);
        assert!(report.issues.is_empty());
    }

    #[test]
    fn detects_black_flash_gaps_1_to_3_frames_and_ignores_intentional_longer_gaps() {
        let mut project = clean_project();
        project.tracks[0].clips = vec![
            HealthClip {
                id: 10,
                media_id: 1,
                start_frame: 0,
                end_frame: 100,
                source_fps: Some(FrameRate::FPS_60),
                measured_true_peak_dbtp: None,
                effects: Vec::new(),
            },
            // 1-frame black flash gap (100..101)
            HealthClip {
                id: 11,
                media_id: 2,
                start_frame: 101,
                end_frame: 200,
                source_fps: Some(FrameRate::FPS_60),
                measured_true_peak_dbtp: None,
                effects: Vec::new(),
            },
            // 3-frame black flash gap (200..203)
            HealthClip {
                id: 12,
                media_id: 1,
                start_frame: 203,
                end_frame: 300,
                source_fps: Some(FrameRate::FPS_60),
                measured_true_peak_dbtp: None,
                effects: Vec::new(),
            },
            // Intentional 30-frame fade-to-black gap (300..330) -> should NOT be flagged
            HealthClip {
                id: 13,
                media_id: 2,
                start_frame: 330,
                end_frame: 400,
                source_fps: Some(FrameRate::FPS_60),
                measured_true_peak_dbtp: None,
                effects: Vec::new(),
            },
        ];

        let report = ProjectHealthChecker::default().inspect(&project);
        assert_eq!(report.status(), HealthStatus::Yellow);
        assert!(report.can_export());
        assert_eq!(report.warning_count(), 2);

        let gap_sizes: Vec<u64> = report
            .warnings()
            .iter()
            .filter_map(|i| match i.kind {
                HealthIssueKind::BlackFlashGap { gap_frames, .. } => Some(gap_frames),
                _ => None,
            })
            .collect();
        assert_eq!(gap_sizes, vec![1, 3]);
    }

    #[test]
    fn detects_offline_missing_media_clipping_and_invalid_duration_blockers() {
        let mut project = clean_project();
        // Mark asset #1 offline.
        project.assets[0].online = false;
        // Reference completely missing asset #99 and make clip zero-length.
        project.tracks[0].clips.push(HealthClip {
            id: 12,
            media_id: 99,
            start_frame: 600,
            end_frame: 600, // zero-length
            source_fps: Some(FrameRate::FPS_60),
            measured_true_peak_dbtp: None,
            effects: Vec::new(),
        });
        // Negative-duration clip.
        project.tracks[0].clips.push(HealthClip {
            id: 13,
            media_id: 2,
            start_frame: 700,
            end_frame: 690, // negative duration (-10)
            source_fps: Some(FrameRate::FPS_60),
            measured_true_peak_dbtp: None,
            effects: Vec::new(),
        });
        // True-peak clipping above -1.0 dBTP via stereo PCM measurement.
        let hot_pcm = [[0.0f32, 0.0], [0.99, 0.99], [-0.99, -0.99], [0.95, 0.95]];
        let measured = ProjectHealthChecker::measure_pcm_true_peak_dbtp(&hot_pcm);
        assert!(measured > -1.0);
        project.tracks[1].measured_true_peak_dbtp = Some(measured);

        let report = ProjectHealthChecker::default().inspect(&project);
        assert_eq!(report.status(), HealthStatus::Red);
        assert!(!report.can_export());
        // 1 offline media + 1 missing media + 1 zero-length + 1 negative-duration + 1 clipping = 5 blockers.
        assert_eq!(report.blocker_count(), 5);
        assert!(report
            .blockers()
            .iter()
            .any(|i| matches!(i.kind, HealthIssueKind::OfflineMedia { media_id: 1, .. })));
        assert!(report.blockers().iter().any(|i| matches!(
            i.kind,
            HealthIssueKind::MissingMediaAsset { media_id: 99, .. }
        )));
        assert!(report.blockers().iter().any(|i| matches!(
            i.kind,
            HealthIssueKind::AudioTruePeakClipping { track_id: 2, .. }
        )));
        assert_eq!(
            report
                .blockers()
                .iter()
                .filter(|i| matches!(i.kind, HealthIssueKind::InvalidClipDuration { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn detects_mixed_frame_rate_unrendered_heavy_effects_and_proxy_info() {
        let mut project = clean_project();
        project.assets[0].proxy_active = true;
        project.tracks[0].clips[0].source_fps = Some(FrameRate::FPS_23_976);
        project.tracks[0].clips[0].effects = vec![
            ClipEffectStatus {
                name: "PlanarMotionTrack".to_string(),
                heavy: true,
                rendered: false,
            },
            ClipEffectStatus {
                name: "BasicColorLut".to_string(),
                heavy: false,
                rendered: false,
            },
        ];

        let report = ProjectHealthChecker::default().inspect(&project);
        assert_eq!(report.status(), HealthStatus::Yellow);
        assert!(report.can_export());
        assert_eq!(report.blocker_count(), 0);
        assert_eq!(report.warning_count(), 2);
        assert_eq!(report.info_count(), 1);

        assert!(report.warnings().iter().any(|i| matches!(
            i.kind,
            HealthIssueKind::MixedFrameRate {
                clip_id: 10,
                clip_fps: FrameRate::FPS_23_976,
                project_fps: FrameRate::FPS_60,
            }
        )));
        assert!(report.warnings().iter().any(|i| matches!(
            &i.kind,
            HealthIssueKind::UnrenderedHeavyEffect {
                clip_id: 10,
                effect_name,
                ..
            } if effect_name == "PlanarMotionTrack"
        )));
        assert!(report.infos().iter().any(|i| matches!(
            i.kind,
            HealthIssueKind::ProxyPlaybackActive { media_id: 1, .. }
        )));
    }
}
