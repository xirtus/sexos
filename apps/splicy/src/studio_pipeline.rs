// SPDX-License-Identifier: GPL-3.0-only
//! Splicy Studio Live Pipeline Orchestrator.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` end-to-end video editing orchestrator
//! unifying Splicy's ingest, magnetic timeline editing, optical-flow speed ramping, Polyamour
//! `SXMG` 3D motion-graphics overlays, Moan `SXST` v1 audio stem round-trip, pre-export project
//! health auditing, AI model routing, and local or X9 remote render-offload delivery planning.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ai_router::{AiModelRouter, EditJob, ModelEndpoint};
use crate::editorial::ChapterMarker;
use crate::export_presets::{
    validate_youtube_chapters, ChapterValidationError, DeliveryPreset, ExportSpec,
    ExportSpecError, FileSizeEstimate, ValidatedYouTubeChapters,
};
use crate::motion_import::{
    ColorSlotOverride, MotionImportError, MotionOverlayClip, TextSlotOverride,
};
use crate::optical_retime::{RetimeSample, SpeedRampCurve};
use crate::project_health::{
    ClipEffectStatus, HealthClip, HealthReport, HealthTrack, ProjectHealthChecker,
    ProjectHealthConfig, ProjectMediaAsset, ProjectSnapshot,
};
use crate::proxy::FrameRate;
use crate::render_dag::{
    hash_effect_stack, FrameDescriptor, RenderCacheConfig, RenderFrameCache, RenderPlan,
};
use crate::smart_ingest::{
    IngestConfig, IngestDecision, IngestPipeline, IngestStatus, LutRecommendation, MediaAssetMeta,
    ProxyTranscodeJob, Sha256Hasher, SmartBin,
};
use crate::stem_roundtrip::{
    export_timeline_stems, relink_mastered_stems, LoudnessTarget, MasteredStemReturn, RelinkPolicy,
    RelinkReport, RelinkStatus, StemMarker, StemPack, StemRoundTripError, TimelineStemExportSpec,
};
use crate::timeline_edit::{
    ClipId, EditTrackKind, LinkGroupId, MagneticTimeline, TimelineEditError, TrackId, TrimMode,
    TrimOutcome,
};

/// Upper bound on individual frame descriptors expanded for a single local [`RenderPlan`] pass.
/// Timelines longer than this threshold automatically stride to avoid quadratic cache-planning work.
pub const MAX_LOCAL_PLAN_FRAMES: u64 = 2_048;

/// Errors returned by [`SplicyStudioSession`] pipeline operations.
#[derive(Clone, Debug, PartialEq)]
pub enum StudioPipelineError {
    AssetNotFound(u64),
    ClipNotFound(ClipId),
    Timeline(TimelineEditError),
    MotionImport(MotionImportError),
    StemRoundTrip(StemRoundTripError),
    ExportSpec(ExportSpecError),
    ChapterValidation(ChapterValidationError),
    NoActiveStemPack,
    EmptyTimeline,
    InvalidRenderChunkFrames,
    HealthBlockers { report: HealthReport },
}

impl From<TimelineEditError> for StudioPipelineError {
    fn from(err: TimelineEditError) -> Self {
        Self::Timeline(err)
    }
}

impl From<MotionImportError> for StudioPipelineError {
    fn from(err: MotionImportError) -> Self {
        Self::MotionImport(err)
    }
}

impl From<StemRoundTripError> for StudioPipelineError {
    fn from(err: StemRoundTripError) -> Self {
        Self::StemRoundTrip(err)
    }
}

impl From<ExportSpecError> for StudioPipelineError {
    fn from(err: ExportSpecError) -> Self {
        Self::ExportSpec(err)
    }
}

impl From<ChapterValidationError> for StudioPipelineError {
    fn from(err: ChapterValidationError) -> Self {
        Self::ChapterValidation(err)
    }
}

/// Media asset tracked inside a [`SplicyStudioSession`] after smart ingest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudioAsset {
    pub asset_id: u64,
    pub media_id: u32,
    pub meta: MediaAssetMeta,
    pub content_hash: [u8; 32],
    pub bin: SmartBin,
    pub lut: LutRecommendation,
    pub proxy_job: Option<ProxyTranscodeJob>,
    pub online: bool,
    pub proxy_active: bool,
}

/// Result returned by [`SplicyStudioSession::ingest_asset`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngestAssetOutcome {
    pub decision: IngestDecision,
    pub asset_id: u64,
    pub media_id: u32,
    pub is_duplicate: bool,
}

/// Parameters for [`SplicyStudioSession::place_and_trim`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceAndTrimRequest {
    pub asset_id: u64,
    pub video_track: TrackId,
    /// When `Some`, and the ingested asset has audio, places a synchronized linked A/V clip pair.
    pub audio_track: Option<TrackId>,
    pub timeline_start: u64,
    pub source_in: u64,
    pub source_out: u64,
    pub source_duration: u64,
    /// Optional incoming-edge drag trim (`delta_frames`, `TrimMode`).
    pub trim_in: Option<(i64, TrimMode)>,
    /// Optional outgoing-edge drag trim (`delta_frames`, `TrimMode`).
    pub trim_out: Option<(i64, TrimMode)>,
    /// Optional variable speed-ramp curve attached to the placed video clip.
    pub speed_ramp: Option<SpeedRampCurve>,
}

/// Summary returned by [`SplicyStudioSession::place_and_trim`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedClipOutcome {
    pub video_clip_id: ClipId,
    pub audio_clip_id: Option<ClipId>,
    pub link_group: Option<LinkGroupId>,
    pub in_trim: Option<TrimOutcome>,
    pub out_trim: Option<TrimOutcome>,
    pub retimed: bool,
    pub effective_duration_frames: u64,
}

/// Retiming curve bound to a specific video clip on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipRetimeBinding {
    pub clip_id: ClipId,
    pub curve: SpeedRampCurve,
    pub source_fps: f64,
    pub total_source_frames: usize,
}

impl ClipRetimeBinding {
    /// Samples the source frame mapping at `local_frame` (relative to clip start) at `timeline_fps`.
    pub fn sample_at_local_frame(&self, local_frame: u64, timeline_fps: f64) -> RetimeSample {
        let fps = if timeline_fps.is_finite() && timeline_fps > 0.0 {
            timeline_fps
        } else {
            30.0
        };
        let timeline_s = (local_frame as f64) / fps;
        self.curve
            .sample_frame(timeline_s, self.source_fps, self.total_source_frames)
    }
}

/// Exported `SXST` v1 stem pack and its encoded binary wire payload for Moan.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportedStemBundle {
    pub pack: StemPack,
    pub sxst_bytes: Vec<u8>,
}

/// Execution backend selected during [`SplicyStudioSession::prepare_delivery`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryTarget {
    /// Render locally using Splicy's content-hashed dirty-frame cache and horizontal tile workers.
    Local { worker_count: usize },
    /// Offload render chunks over X9 to a remote SexOS workstation / GPU render node.
    X9RemoteOffload {
        node_id: String,
        chunk_frames: u64,
        max_parallel_chunks: usize,
    },
}

/// Request passed to [`SplicyStudioSession::prepare_delivery`].
#[derive(Clone, Debug, PartialEq)]
pub struct DeliveryRequest {
    pub preset: DeliveryPreset,
    pub target: DeliveryTarget,
    /// Optional YouTube chapter markers; validated when non-empty.
    pub chapters: Vec<ChapterMarker>,
    /// When `false`, any [`IssueSeverity::Blocker`] in the health report halts delivery.
    pub override_blockers: bool,
    /// Optional AI editorial job to resolve via [`AiModelRouter`] for delivery metadata.
    pub ai_job_hint: Option<EditJob>,
}

/// Single contiguous frame-range chunk inside an [`X9OffloadManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X9RenderChunk {
    pub chunk_index: u32,
    pub start_frame: u64,
    pub end_frame: u64,
    pub frame_count: u64,
    pub assigned_node: String,
    pub worker_slot: usize,
    pub content_hash: [u8; 32],
}

/// X9 remote render-offload chunk manifest for distributed/workstation rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X9OffloadManifest {
    pub node_id: String,
    pub total_frames: u64,
    pub chunk_frames: u64,
    pub chunks: Vec<X9RenderChunk>,
    pub manifest_sha256: [u8; 32],
}

/// Local render-DAG summary produced for [`DeliveryTarget::Local`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRenderSummary {
    pub worker_count: usize,
    pub total_frames: u64,
    pub planned_frame_stride: u64,
    pub render_plan: RenderPlan,
}

/// Concrete render execution plan attached to a [`StudioExportPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionBackend {
    Local(LocalRenderSummary),
    X9RemoteOffload(X9OffloadManifest),
}

/// Validated end-to-end delivery plan returned by [`SplicyStudioSession::prepare_delivery`].
#[derive(Clone, Debug, PartialEq)]
pub struct StudioExportPlan {
    pub project_name: String,
    pub preset: DeliveryPreset,
    pub spec: ExportSpec,
    pub total_frames: u64,
    pub duration_ms: u64,
    pub estimated_size: FileSizeEstimate,
    pub health_report: HealthReport,
    pub blockers_overridden: bool,
    pub validated_chapters: Option<ValidatedYouTubeChapters>,
    pub active_motion_overlays: usize,
    pub mastered_stems_linked: usize,
    pub routed_ai_endpoint: Option<ModelEndpoint>,
    pub backend: ExecutionBackend,
}

/// Unified Splicy Studio live pipeline session orchestrating ingest, timeline editing,
/// speed-ramp retiming, Polyamour `SXMG` 3D overlays, Moan `SXST` v1 stem round-trip,
/// pre-export project health auditing, and local/X9 delivery planning.
#[derive(Clone, Debug)]
pub struct SplicyStudioSession {
    pub project_name: String,
    pub ingest: IngestPipeline,
    pub timeline: MagneticTimeline,
    pub ai_router: AiModelRouter,
    pub health_checker: ProjectHealthChecker,
    pub render_cache: RenderFrameCache,
    assets: BTreeMap<u64, StudioAsset>,
    retime_curves: BTreeMap<ClipId, ClipRetimeBinding>,
    motion_overlays: Vec<MotionOverlayClip>,
    next_overlay_id: u64,
    next_stem_pack_id: u64,
    active_stem_pack: Option<StemPack>,
    last_relink_report: Option<RelinkReport>,
    track_true_peaks_dbtp: BTreeMap<TrackId, f32>,
    clip_true_peaks_dbtp: BTreeMap<ClipId, f32>,
    clip_effects: BTreeMap<ClipId, Vec<ClipEffectStatus>>,
    mastered_media_paths: BTreeMap<u32, String>,
}

impl SplicyStudioSession {
    /// Creates a new studio session with default ingest, AI routing, health, and render-cache configs.
    pub fn new(project_name: &str, fps_num: u32, fps_den: u32) -> Self {
        Self::with_configs(
            project_name,
            fps_num,
            fps_den,
            IngestConfig::default(),
            ProjectHealthConfig::default(),
            RenderCacheConfig::standard(),
        )
    }

    /// Creates a new studio session with explicit subsystem configurations.
    pub fn with_configs(
        project_name: &str,
        fps_num: u32,
        fps_den: u32,
        ingest_config: IngestConfig,
        health_config: ProjectHealthConfig,
        cache_config: RenderCacheConfig,
    ) -> Self {
        Self {
            project_name: project_name.to_string(),
            ingest: IngestPipeline::new(ingest_config),
            timeline: MagneticTimeline::new(fps_num, fps_den),
            ai_router: AiModelRouter::scarlet_default(),
            health_checker: ProjectHealthChecker::new(health_config),
            render_cache: RenderFrameCache::new(cache_config),
            assets: BTreeMap::new(),
            retime_curves: BTreeMap::new(),
            motion_overlays: Vec::new(),
            next_overlay_id: 1,
            next_stem_pack_id: 1,
            active_stem_pack: None,
            last_relink_report: None,
            track_true_peaks_dbtp: BTreeMap::new(),
            clip_true_peaks_dbtp: BTreeMap::new(),
            clip_effects: BTreeMap::new(),
            mastered_media_paths: BTreeMap::new(),
        }
    }

    /// Returns an ingested [`StudioAsset`] by ID.
    pub fn asset(&self, asset_id: u64) -> Option<&StudioAsset> {
        self.assets.get(&asset_id)
    }

    /// Returns all currently attached Polyamour `SXMG` motion overlays.
    pub fn motion_overlays(&self) -> &[MotionOverlayClip] {
        &self.motion_overlays
    }

    /// Returns the speed-ramp retiming binding attached to `clip_id`, if any.
    pub fn retime_binding(&self, clip_id: ClipId) -> Option<&ClipRetimeBinding> {
        self.retime_curves.get(&clip_id)
    }

    /// Returns the most recently exported `SXST` stem pack, if any.
    pub fn active_stem_pack(&self) -> Option<&StemPack> {
        self.active_stem_pack.as_ref()
    }

    /// Returns the most recent Moan stem re-link report, if any.
    pub fn last_relink_report(&self) -> Option<&RelinkReport> {
        self.last_relink_report.as_ref()
    }

    /// Marks an ingested asset online or offline (used for relink flows and health audits).
    pub fn set_asset_online(
        &mut self,
        asset_id: u64,
        online: bool,
    ) -> Result<(), StudioPipelineError> {
        let asset = self
            .assets
            .get_mut(&asset_id)
            .ok_or(StudioPipelineError::AssetNotFound(asset_id))?;
        asset.online = online;
        Ok(())
    }

    /// Sets whether proxy playback is currently active for `asset_id`.
    pub fn set_asset_proxy_active(
        &mut self,
        asset_id: u64,
        proxy_active: bool,
    ) -> Result<(), StudioPipelineError> {
        let asset = self
            .assets
            .get_mut(&asset_id)
            .ok_or(StudioPipelineError::AssetNotFound(asset_id))?;
        asset.proxy_active = proxy_active;
        Ok(())
    }

    /// Records measured true-peak loudness (dBTP) for a timeline track (audited during delivery).
    pub fn set_track_true_peak_dbtp(&mut self, track_id: TrackId, peak_dbtp: f32) {
        self.track_true_peaks_dbtp.insert(track_id, peak_dbtp);
    }

    /// Records measured true-peak loudness (dBTP) for a timeline clip (audited during delivery).
    pub fn set_clip_true_peak_dbtp(&mut self, clip_id: ClipId, peak_dbtp: f32) {
        self.clip_true_peaks_dbtp.insert(clip_id, peak_dbtp);
    }

    /// Registers an effect render-status entry on `clip_id` for health auditing.
    pub fn add_clip_effect_status(&mut self, clip_id: ClipId, effect: ClipEffectStatus) {
        self.clip_effects.entry(clip_id).or_default().push(effect);
    }

    // -----------------------------------------------------------------------
    // 1. Smart Media Ingest
    // -----------------------------------------------------------------------

    /// Deduplicates `content_bytes` via [`IngestPipeline`], auto-assigns smart bin, camera LUT,
    /// and 4K+/high-bitrate proxy transcode job, and registers the asset in the studio catalog.
    pub fn ingest_asset(
        &mut self,
        meta: MediaAssetMeta,
        content_bytes: &[u8],
    ) -> IngestAssetOutcome {
        let decision = self.ingest.ingest(meta.clone(), content_bytes);
        match decision.status {
            IngestStatus::Accepted { asset_id } => {
                let media_id = asset_id as u32;
                let proxy_active = decision.proxy_job.is_some();
                let record = StudioAsset {
                    asset_id,
                    media_id,
                    meta,
                    content_hash: decision.content_hash,
                    bin: decision.bin,
                    lut: decision.lut_recommendation,
                    proxy_job: decision.proxy_job.clone(),
                    online: true,
                    proxy_active,
                };
                self.assets.insert(asset_id, record);
                IngestAssetOutcome {
                    decision,
                    asset_id,
                    media_id,
                    is_duplicate: false,
                }
            }
            IngestStatus::Duplicate { existing_asset_id } => {
                let media_id = self
                    .assets
                    .get(&existing_asset_id)
                    .map(|a| a.media_id)
                    .unwrap_or(existing_asset_id as u32);
                IngestAssetOutcome {
                    decision,
                    asset_id: existing_asset_id,
                    media_id,
                    is_duplicate: true,
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // 2. Magnetic Timeline Placement, Ripple/Roll Trimming & Speed-Ramp Retiming
    // -----------------------------------------------------------------------

    /// Places an ingested asset onto [`Self::timeline`] (linking audio when `audio_track` is
    /// provided and the asset has audio), applies optional ripple/roll/slip/slide/standard trims,
    /// and optionally binds an optical-flow [`SpeedRampCurve`].
    pub fn place_and_trim(
        &mut self,
        req: PlaceAndTrimRequest,
    ) -> Result<PlacedClipOutcome, StudioPipelineError> {
        let asset = self
            .assets
            .get(&req.asset_id)
            .ok_or(StudioPipelineError::AssetNotFound(req.asset_id))?
            .clone();

        let (video_clip_id, audio_clip_id, link_group) = match req.audio_track {
            Some(audio_track) if asset.meta.has_audio => {
                let (v_id, a_id, group) = self.timeline.add_linked_av_clip(
                    req.video_track,
                    audio_track,
                    asset.media_id,
                    req.timeline_start,
                    req.source_in,
                    req.source_out,
                    req.source_duration,
                )?;
                (v_id, Some(a_id), Some(group))
            }
            _ => {
                let v_id = self.timeline.add_clip(
                    req.video_track,
                    asset.media_id,
                    req.timeline_start,
                    req.source_in,
                    req.source_out,
                    req.source_duration,
                    None,
                )?;
                (v_id, None, None)
            }
        };

        let in_trim = if let Some((delta, mode)) = req.trim_in {
            Some(self.timeline.drag_trim_in(video_clip_id, delta, mode)?)
        } else {
            None
        };

        let out_trim = if let Some((delta, mode)) = req.trim_out {
            Some(self.timeline.drag_trim_out(video_clip_id, delta, mode)?)
        } else {
            None
        };

        let final_clip = self
            .timeline
            .clip(video_clip_id)
            .ok_or(StudioPipelineError::ClipNotFound(video_clip_id))?
            .clone();

        let timeline_fps = self.timeline_fps_f64();
        let source_fps = if asset.meta.fps_num > 0 && asset.meta.fps_den > 0 {
            asset.meta.fps_num as f64 / asset.meta.fps_den as f64
        } else {
            timeline_fps
        };

        let (retimed, effective_duration_frames) = if let Some(curve) = req.speed_ramp {
            let source_dur_s = (final_clip.duration() as f64) / source_fps.max(1.0);
            let retimed_s = curve.timeline_time_for_source(source_dur_s);
            let est_frames = ((retimed_s * timeline_fps) + 0.5) as u64;
            self.retime_curves.insert(
                video_clip_id,
                ClipRetimeBinding {
                    clip_id: video_clip_id,
                    curve,
                    source_fps,
                    // Sample within the clip's selected source span, not the whole asset.
                    total_source_frames: (final_clip.duration() as usize).max(1),
                },
            );
            (true, est_frames.max(1))
        } else {
            (false, final_clip.duration())
        };

        Ok(PlacedClipOutcome {
            video_clip_id,
            audio_clip_id,
            link_group,
            in_trim,
            out_trim,
            retimed,
            effective_duration_frames,
        })
    }

    // -----------------------------------------------------------------------
    // 3. Polyamour SXMG 3D Motion-Graphics Overlays
    // -----------------------------------------------------------------------

    /// Imports a Polyamour `SXMG` v1 3D motion-graphics package, applies live text and color
    /// slot overrides, and attaches the overlay at `timeline_start_frame`.
    pub fn attach_motion_overlay(
        &mut self,
        sxmg_bytes: &[u8],
        timeline_start_frame: u64,
        text_overrides: &[TextSlotOverride],
        color_overrides: &[ColorSlotOverride],
    ) -> Result<MotionOverlayClip, StudioPipelineError> {
        let overlay_id = self.next_overlay_id;
        let mut clip =
            MotionOverlayClip::import_from_sxmg(overlay_id, sxmg_bytes, timeline_start_frame)?;
        for ov in text_overrides {
            clip.set_text_override(ov.clone())?;
        }
        for cov in color_overrides {
            clip.set_color_override(&cov.slot_id, cov.color)?;
        }
        self.next_overlay_id = self.next_overlay_id.saturating_add(1);
        self.motion_overlays.push(clip.clone());
        Ok(clip)
    }

    // -----------------------------------------------------------------------
    // 4. Moan SXST v1 Audio Stem Round-Trip
    // -----------------------------------------------------------------------

    /// Exports selected audio tracks from [`Self::timeline`] into a signed `SXST` v1 [`StemPack`]
    /// and its binary wire payload for mastering in Moan.
    pub fn export_stems_for_moan(
        &mut self,
        sample_rate_hz: u32,
        drop_frame: bool,
        loudness_target: LoudnessTarget,
        specs: &[TimelineStemExportSpec<'_>],
        markers: Vec<StemMarker>,
    ) -> Result<ExportedStemBundle, StudioPipelineError> {
        let pack_id = self.next_stem_pack_id;
        let pack = export_timeline_stems(
            &self.timeline,
            &self.project_name,
            pack_id,
            sample_rate_hz,
            drop_frame,
            loudness_target,
            specs,
            markers,
        )?;
        let sxst_bytes = pack.encode_sxst();
        self.next_stem_pack_id = self.next_stem_pack_id.saturating_add(1);
        self.active_stem_pack = Some(pack.clone());
        Ok(ExportedStemBundle { pack, sxst_bytes })
    }

    /// Non-destructively re-links mastered stems returned from Moan against the active stem pack.
    pub fn relink_mastered_stems(
        &mut self,
        returns: &[MasteredStemReturn],
        policy: &RelinkPolicy,
    ) -> Result<RelinkReport, StudioPipelineError> {
        let exported = self
            .active_stem_pack
            .clone()
            .ok_or(StudioPipelineError::NoActiveStemPack)?;
        self.relink_against_pack(&exported, returns, policy)
    }

    /// Decodes a binary `SXST` v1 manifest (verifying SHA-256 integrity) and non-destructively
    /// re-links mastered stems returned from Moan.
    pub fn relink_mastered_stems_from_sxst(
        &mut self,
        sxst_bytes: &[u8],
        returns: &[MasteredStemReturn],
        policy: &RelinkPolicy,
    ) -> Result<RelinkReport, StudioPipelineError> {
        let exported = StemPack::decode_sxst(sxst_bytes)?;
        self.active_stem_pack = Some(exported.clone());
        self.relink_against_pack(&exported, returns, policy)
    }

    fn relink_against_pack(
        &mut self,
        exported: &StemPack,
        returns: &[MasteredStemReturn],
        policy: &RelinkPolicy,
    ) -> Result<RelinkReport, StudioPipelineError> {
        let report = relink_mastered_stems(&mut self.timeline, exported, returns, policy)?;
        for outcome in &report.outcomes {
            if outcome.status == RelinkStatus::Relinked {
                if let Some(ret) = returns.iter().find(|r| r.stem_id == outcome.stem_id) {
                    self.mastered_media_paths
                        .insert(ret.mastered_media_id, ret.mastered_path.clone());
                    if let (Some(track_id), Some(tp)) =
                        (outcome.mastered_track_id, ret.measured_true_peak_dbtp)
                    {
                        self.track_true_peaks_dbtp.insert(track_id, tp);
                    }
                }
            }
        }
        self.last_relink_report = Some(report.clone());
        Ok(report)
    }

    // -----------------------------------------------------------------------
    // 5. Project Health Audit & Delivery Planning (Local or X9 Remote Offload)
    // -----------------------------------------------------------------------

    /// Builds a [`ProjectSnapshot`] from the current studio session state for health auditing.
    pub fn build_project_snapshot(&self) -> ProjectSnapshot {
        let project_fps = self.project_frame_rate();
        let mut assets = Vec::with_capacity(self.assets.len() + self.mastered_media_paths.len());

        for a in self.assets.values() {
            let native_fps = if a.meta.has_video && a.meta.fps_num > 0 && a.meta.fps_den > 0 {
                FrameRate::new(a.meta.fps_num as u64, a.meta.fps_den as u64)
            } else {
                None
            };
            assets.push(ProjectMediaAsset {
                media_id: a.media_id,
                path: a.meta.path.clone(),
                online: a.online,
                proxy_active: a.proxy_active,
                native_fps,
            });
        }

        for (&media_id, path) in &self.mastered_media_paths {
            if !assets.iter().any(|a| a.media_id == media_id) {
                assets.push(ProjectMediaAsset {
                    media_id,
                    path: path.clone(),
                    online: true,
                    proxy_active: false,
                    native_fps: None,
                });
            }
        }

        let mut tracks = Vec::with_capacity(self.timeline.tracks.len());
        for t in &self.timeline.tracks {
            let mut clips = Vec::with_capacity(t.clips.len());
            for c in &t.clips {
                clips.push(HealthClip {
                    id: c.id,
                    media_id: c.media_id,
                    start_frame: c.timeline_start as i64,
                    end_frame: c.timeline_end() as i64,
                    source_fps: None,
                    measured_true_peak_dbtp: self.clip_true_peaks_dbtp.get(&c.id).copied(),
                    effects: self.clip_effects.get(&c.id).cloned().unwrap_or_default(),
                });
            }
            tracks.push(HealthTrack {
                id: t.id,
                kind: t.kind,
                name: t.name.clone(),
                muted: t.muted,
                clips,
                measured_true_peak_dbtp: self.track_true_peaks_dbtp.get(&t.id).copied(),
            });
        }

        ProjectSnapshot {
            project_fps,
            assets,
            tracks,
        }
    }

    /// Runs [`ProjectHealthChecker`] over the current session state.
    pub fn run_health_check(&self) -> HealthReport {
        let snapshot = self.build_project_snapshot();
        self.health_checker.inspect(&snapshot)
    }

    /// Runs pre-export health checks, validates [`DeliveryPreset`] and optional YouTube chapters,
    /// and produces either a local [`RenderPlan`] or an X9 remote render-offload chunk manifest.
    pub fn prepare_delivery(
        &mut self,
        request: DeliveryRequest,
    ) -> Result<StudioExportPlan, StudioPipelineError> {
        let spec = request.preset.spec();
        spec.validate()?;

        let health_report = self.run_health_check();
        if !health_report.can_export() && !request.override_blockers {
            return Err(StudioPipelineError::HealthBlockers {
                report: health_report,
            });
        }

        let total_frames = self.timeline.duration();
        if total_frames == 0 {
            return Err(StudioPipelineError::EmptyTimeline);
        }

        let duration_ms =
            frames_to_duration_ms(total_frames, self.timeline.fps_num, self.timeline.fps_den);

        let validated_chapters = if request.chapters.is_empty() {
            None
        } else {
            Some(validate_youtube_chapters(
                &request.chapters,
                Some(duration_ms),
            )?)
        };

        let estimated_size = spec.estimate_file_size(duration_ms);
        let routed_ai_endpoint = request
            .ai_job_hint
            .and_then(|job| self.ai_router.resolve(job).cloned());

        let backend = match request.target {
            DeliveryTarget::Local { worker_count } => {
                let (width, height) = spec
                    .resolution
                    .map(|r| (r.width, r.height))
                    .unwrap_or((0, 0));
                let stride = if total_frames > MAX_LOCAL_PLAN_FRAMES {
                    (total_frames + MAX_LOCAL_PLAN_FRAMES - 1) / MAX_LOCAL_PLAN_FRAMES
                } else {
                    1
                };
                let descriptors = self.collect_frame_descriptors(total_frames, stride);
                let render_plan = self.render_cache.plan_timeline_render(
                    &descriptors,
                    width,
                    height,
                    worker_count.max(1),
                );
                ExecutionBackend::Local(LocalRenderSummary {
                    worker_count: worker_count.max(1),
                    total_frames,
                    planned_frame_stride: stride,
                    render_plan,
                })
            }
            DeliveryTarget::X9RemoteOffload {
                node_id,
                chunk_frames,
                max_parallel_chunks,
            } => {
                if chunk_frames == 0 {
                    return Err(StudioPipelineError::InvalidRenderChunkFrames);
                }
                let manifest = self.build_x9_offload_manifest(
                    &node_id,
                    total_frames,
                    chunk_frames,
                    max_parallel_chunks.max(1),
                    request.preset,
                );
                ExecutionBackend::X9RemoteOffload(manifest)
            }
        };

        let mastered_stems_linked = self
            .last_relink_report
            .as_ref()
            .map(|r| r.relinked_count)
            .unwrap_or(0);

        Ok(StudioExportPlan {
            project_name: self.project_name.clone(),
            preset: request.preset,
            spec,
            total_frames,
            duration_ms,
            estimated_size,
            blockers_overridden: !health_report.can_export() && request.override_blockers,
            health_report,
            validated_chapters,
            active_motion_overlays: self.motion_overlays.len(),
            mastered_stems_linked,
            routed_ai_endpoint,
            backend,
        })
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn project_frame_rate(&self) -> FrameRate {
        FrameRate::new(self.timeline.fps_num as u64, self.timeline.fps_den as u64)
            .unwrap_or(FrameRate::FPS_30)
    }

    fn timeline_fps_f64(&self) -> f64 {
        if self.timeline.fps_num == 0 || self.timeline.fps_den == 0 {
            30.0
        } else {
            self.timeline.fps_num as f64 / self.timeline.fps_den as f64
        }
    }

    fn collect_frame_descriptors(
        &self,
        total_frames: u64,
        stride: u64,
    ) -> Vec<(u64, FrameDescriptor)> {
        let step = stride.max(1);
        let capacity = ((total_frames + step - 1) / step) as usize;
        let mut out = Vec::with_capacity(capacity);
        let timeline_fps = self.timeline_fps_f64();

        let mut frame = 0u64;
        while frame < total_frames {
            let desc = self.frame_descriptor_at(frame, timeline_fps);
            out.push((frame, desc));
            frame = frame.saturating_add(step);
        }
        out
    }

    fn frame_descriptor_at(&self, timeline_frame: u64, timeline_fps: f64) -> FrameDescriptor {
        let mut active_clip_id = 0u64;
        let mut source_frame = timeline_frame;
        let mut grade_hash = 0u64;
        let mut effect_hashes: Vec<u64> = Vec::new();

        for track in &self.timeline.tracks {
            if track.kind != EditTrackKind::Video || track.muted {
                continue;
            }
            if let Some(ci) = track.clip_index_at(timeline_frame) {
                let clip = &track.clips[ci];
                active_clip_id = clip.id;
                let local_frame = timeline_frame.saturating_sub(clip.timeline_start);
                if let Some(binding) = self.retime_curves.get(&clip.id) {
                    let sample = binding.sample_at_local_frame(local_frame, timeline_fps);
                    source_frame = clip
                        .source_in
                        .saturating_add(sample.frame_a as u64)
                        .min(clip.source_out.saturating_sub(1).max(clip.source_in));
                    effect_hashes.push(
                        0x5245_5449_4d45_0000u64 ^ ((sample.alpha.to_bits() as u64) << 16) ^ clip.id,
                    );
                } else {
                    source_frame = clip.source_in.saturating_add(local_frame);
                }
                if let Some(asset) = self.assets.values().find(|a| a.media_id == clip.media_id) {
                    grade_hash = hash_bytes_u64(asset.lut.lut_id.as_bytes());
                }
                break;
            }
        }

        for ov in &self.motion_overlays {
            if ov.is_active_at(timeline_frame) {
                let ov_local = ov.local_frame(timeline_frame).unwrap_or(0) as u64;
                effect_hashes.push(0x5358_4d47_0000_0000u64 ^ (ov.clip_id << 16) ^ ov_local);
            }
        }

        let effect_stack_hash = hash_effect_stack(&effect_hashes);
        FrameDescriptor::new(active_clip_id, source_frame, effect_stack_hash, grade_hash)
    }

    fn build_x9_offload_manifest(
        &self,
        node_id: &str,
        total_frames: u64,
        chunk_frames: u64,
        max_parallel_chunks: usize,
        preset: DeliveryPreset,
    ) -> X9OffloadManifest {
        let mut chunks = Vec::new();
        let mut manifest_hasher = Sha256Hasher::new();
        manifest_hasher.update(b"SPLICY-X9-OFFLOAD-V1");
        manifest_hasher.update(self.project_name.as_bytes());
        manifest_hasher.update(node_id.as_bytes());
        manifest_hasher.update(preset.label().as_bytes());
        manifest_hasher.update(&total_frames.to_le_bytes());
        manifest_hasher.update(&chunk_frames.to_le_bytes());

        let mut start = 0u64;
        let mut idx = 0u32;
        while start < total_frames {
            let end = start.saturating_add(chunk_frames).min(total_frames);
            let frame_count = end - start;
            let chunk_hash = self.hash_x9_chunk(node_id, preset, start, end);
            let worker_slot = (idx as usize) % max_parallel_chunks;
            let assigned_node = format!("{node_id}:slot-{worker_slot}");
            manifest_hasher.update(&idx.to_le_bytes());
            manifest_hasher.update(&start.to_le_bytes());
            manifest_hasher.update(&end.to_le_bytes());
            manifest_hasher.update(&chunk_hash);
            chunks.push(X9RenderChunk {
                chunk_index: idx,
                start_frame: start,
                end_frame: end,
                frame_count,
                assigned_node,
                worker_slot,
                content_hash: chunk_hash,
            });
            start = end;
            idx = idx.saturating_add(1);
        }

        X9OffloadManifest {
            node_id: node_id.to_string(),
            total_frames,
            chunk_frames,
            chunks,
            manifest_sha256: manifest_hasher.finalize(),
        }
    }

    fn hash_x9_chunk(
        &self,
        node_id: &str,
        preset: DeliveryPreset,
        start_frame: u64,
        end_frame: u64,
    ) -> [u8; 32] {
        let mut h = Sha256Hasher::new();
        h.update(b"X9-CHUNK-V1");
        h.update(self.project_name.as_bytes());
        h.update(node_id.as_bytes());
        h.update(preset.label().as_bytes());
        h.update(&start_frame.to_le_bytes());
        h.update(&end_frame.to_le_bytes());

        for track in &self.timeline.tracks {
            if track.muted {
                continue;
            }
            for clip in &track.clips {
                if clip.timeline_start < end_frame && clip.timeline_end() > start_frame {
                    h.update(&track.id.to_le_bytes());
                    h.update(&clip.id.to_le_bytes());
                    h.update(&clip.media_id.to_le_bytes());
                    h.update(&clip.timeline_start.to_le_bytes());
                    h.update(&clip.source_in.to_le_bytes());
                    h.update(&clip.source_out.to_le_bytes());
                    if let Some(binding) = self.retime_curves.get(&clip.id) {
                        for kf in binding.curve.keyframes() {
                            h.update(&kf.timeline_s.to_bits().to_le_bytes());
                            h.update(&kf.speed.to_bits().to_le_bytes());
                        }
                    }
                }
            }
        }

        for ov in &self.motion_overlays {
            let ov_end = ov.timeline_start_frame.saturating_add(ov.duration_frames);
            if ov.timeline_start_frame < end_frame && ov_end > start_frame {
                h.update(&ov.clip_id.to_le_bytes());
                h.update(ov.package.header.template_name.as_bytes());
                for slot in ov.resolve_text_slots() {
                    h.update(slot.slot_id.as_bytes());
                    h.update(slot.text.as_bytes());
                }
            }
        }

        h.finalize()
    }
}

#[inline]
fn frames_to_duration_ms(frames: u64, fps_num: u32, fps_den: u32) -> u64 {
    if frames == 0 || fps_num == 0 || fps_den == 0 {
        return 0;
    }
    let num = (frames as u128) * (fps_den as u128) * 1_000u128;
    let den = fps_num as u128;
    ((num + (den / 2)) / den) as u64
}

#[inline]
fn hash_bytes_u64(bytes: &[u8]) -> u64 {
    // FNV-1a 64-bit
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    use crate::brand_style::RgbaColor;
    use crate::motion_import::{encode_sxmg_package, SxmgPackage};
    use crate::optical_retime::{SpeedKeyframe, SpeedRampEasing};
    use crate::project_health::{HealthIssueKind, HealthStatus};
    use crate::smart_ingest::CameraColorSpace;
    use crate::stem_roundtrip::{
        frames_to_samples, StemTrackKind, DEFAULT_SAMPLE_RATE_HZ,
    };

    fn make_sony_4k_aroll(path: &str) -> MediaAssetMeta {
        let mut meta = MediaAssetMeta::video(path, 3840, 2160, 45_000);
        meta.fps_num = 30;
        meta.fps_den = 1;
        meta.bitrate_bps = 150_000_000;
        meta.camera_make = Some("Sony".to_string());
        meta.camera_model = Some("FX3".to_string());
        meta.color_transfer = Some("S-Log3".to_string());
        meta.color_primaries = Some("S-Gamut3.Cine".to_string());
        meta.has_speech_track = true;
        meta
    }

    fn make_broll_clip(path: &str) -> MediaAssetMeta {
        let mut meta = MediaAssetMeta::video(path, 1920, 1080, 15_000);
        meta.fps_num = 30;
        meta.fps_den = 1;
        meta.has_audio = false;
        meta.tags.push("b-roll".to_string());
        meta
    }

    fn valid_youtube_chapters() -> Vec<ChapterMarker> {
        vec![
            ChapterMarker {
                timestamp_ms: 0,
                title: "Intro & Studio Setup".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 15_000,
                title: "Speed Ramp & 3D Lower Third".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 30_000,
                title: "Moan Stem Mastering & Export".to_string(),
            },
        ]
    }

    #[test]
    fn retimed_trimmed_clip_samples_stay_inside_its_source_span() {
        let mut session = SplicyStudioSession::new("Retime bounds", 30, 1);
        let ingest = session.ingest_asset(make_broll_clip("/media/b/B9.mp4"), b"B9-BYTES");
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1", true);
        let placed = session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: ingest.asset_id,
                video_track: v1,
                audio_track: None,
                timeline_start: 0,
                source_in: 50,
                source_out: 100,
                source_duration: 100,
                trim_in: None,
                trim_out: None,
                speed_ramp: Some(SpeedRampCurve::constant(2.0)),
            })
            .expect("place_and_trim");
        let clip = session.timeline.clip(placed.video_clip_id).unwrap().clone();
        for f in 0..clip.duration() {
            let d = session.frame_descriptor_at(clip.timeline_start + f, 30.0);
            assert!(
                (50..100).contains(&d.source_frame),
                "local frame {f} mapped to source frame {}",
                d.source_frame
            );
        }
    }

    #[test]
    fn end_to_end_studio_workflow_green_path_local_delivery() {
        let mut session = SplicyStudioSession::new("SexOS Launch Film", 30, 1);

        // 1. Smart Ingest + Deduplication + LUT + Proxy
        let aroll_bytes = b"SONY-FX3-SLOG3-4K-INTERVIEW-RAW-BYTES-001";
        let ingest_a = session.ingest_asset(make_sony_4k_aroll("/media/card_a/A001.mp4"), aroll_bytes);
        assert!(!ingest_a.is_duplicate);
        assert_eq!(ingest_a.decision.bin, SmartBin::ARoll);
        assert_eq!(ingest_a.decision.color_space, CameraColorSpace::SonySLog3);
        assert!(ingest_a.decision.lut_recommendation.requires_transform);
        assert!(ingest_a.decision.proxy_job.is_some());

        // Duplicate card copy with identical content hash must deduplicate.
        let dup_a = session.ingest_asset(make_sony_4k_aroll("/media/backup/A001_copy.mp4"), aroll_bytes);
        assert!(dup_a.is_duplicate);
        assert_eq!(dup_a.asset_id, ingest_a.asset_id);
        assert_eq!(dup_a.media_id, ingest_a.media_id);
        assert!(dup_a.decision.proxy_job.is_none());

        let broll_bytes = b"BROLL-CITY-SKYLINE-CLIP-002";
        let ingest_b = session.ingest_asset(make_broll_clip("/media/card_b/B002.mp4"), broll_bytes);
        assert!(!ingest_b.is_duplicate);
        assert_eq!(ingest_b.decision.bin, SmartBin::BRoll);

        // 2. Magnetic Timeline placement + ripple trim + SpeedRampCurve retiming
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1 Primary", true);
        let a1 = session.timeline.add_track(EditTrackKind::Audio, "Dialogue", true);

        // Place 1350 frames (45s @ 30fps) with 60-frame handles and ripple-trim in by +30 frames,
        // then out by +30 frames so final duration stays 1350 frames (45s).
        let ramp = SpeedRampCurve::new(
            vec![
                SpeedKeyframe::new(0.0, 1.0),
                SpeedKeyframe::new(2.0, 0.5),
                SpeedKeyframe::new(5.0, 2.0),
            ],
            SpeedRampEasing::Smoothstep,
        );
        let placed = session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: ingest_a.asset_id,
                video_track: v1,
                audio_track: Some(a1),
                timeline_start: 0,
                source_in: 60,
                source_out: 1410,
                source_duration: 1500,
                trim_in: Some((30, TrimMode::Ripple)),
                trim_out: Some((30, TrimMode::Ripple)),
                speed_ramp: Some(ramp),
            })
            .expect("place_and_trim should succeed");
        assert!(placed.audio_clip_id.is_some());
        assert!(placed.link_group.is_some());
        assert!(placed.retimed);
        assert_eq!(placed.in_trim.unwrap().applied_delta, 30);
        assert_eq!(placed.out_trim.unwrap().applied_delta, 30);
        assert_eq!(session.timeline.duration(), 1350);

        // Verify speed-ramp binding samples monotonically.
        let binding = session
            .retime_binding(placed.video_clip_id)
            .expect("retime binding should exist");
        let s0 = binding.sample_at_local_frame(15, 30.0);
        let s1 = binding.sample_at_local_frame(90, 30.0);
        assert!(s1.source_time_s > s0.source_time_s);

        // 3. Polyamour SXMG 3D lower-third overlay with live text & color overrides
        let pkg = SxmgPackage::lower_third_preset("StudioLowerThird", 1920, 1080, 30, 1, 150);
        let sxmg_bytes = encode_sxmg_package(&pkg);
        let overlay = session
            .attach_motion_overlay(
                &sxmg_bytes,
                60,
                &[
                    TextSlotOverride::new("title", "DR. ADA LOVELACE", None),
                    TextSlotOverride::new("subtitle", "CHIEF KERNEL ARCHITECT", None),
                ],
                &[ColorSlotOverride {
                    slot_id: "accent_bar".to_string(),
                    color: RgbaColor::rgba(0, 212, 255, 255),
                }],
            )
            .expect("SXMG overlay attach should succeed");
        let slots = overlay.resolve_text_slots();
        assert_eq!(slots[0].text, "DR. ADA LOVELACE");
        assert_eq!(slots[1].text, "CHIEF KERNEL ARCHITECT");
        assert_eq!(session.motion_overlays().len(), 1);

        // 4. Moan SXST v1 stem round-trip (export -> decode -> non-destructive relink)
        let marker = StemMarker::at_sample(
            1,
            "Intro Cut",
            "Tighten dialogue room tone",
            frames_to_samples(60, DEFAULT_SAMPLE_RATE_HZ, 30, 1),
            DEFAULT_SAMPLE_RATE_HZ,
            30,
            1,
            false,
        )
        .expect("marker creation");
        let exported = session
            .export_stems_for_moan(
                DEFAULT_SAMPLE_RATE_HZ,
                false,
                LoudnessTarget::YouTube,
                &[TimelineStemExportSpec {
                    track_id: a1,
                    kind: StemTrackKind::Dialogue,
                    export_path: "/stems/dialogue_raw.wav".to_string(),
                    channels: 2,
                    bit_depth: 24,
                    pcm_bytes: b"RAW-DIALOGUE-STEM-PCM-V1",
                    measured_lufs: Some(-18.4),
                    measured_true_peak_dbtp: Some(-2.1),
                }],
                vec![marker],
            )
            .expect("SXST stem export should succeed");

        let decoded_pack = StemPack::decode_sxst(&exported.sxst_bytes)
            .expect("SXST wire payload must decode cleanly");
        assert_eq!(decoded_pack.stems.len(), 1);
        let expected_samples = decoded_pack.stems[0].duration_samples;

        let mastered = MasteredStemReturn::from_pcm(
            1,
            "/stems/dialogue_mastered_moan.wav",
            9001,
            DEFAULT_SAMPLE_RATE_HZ,
            2,
            expected_samples,
            b"MOAN-MASTERED-DIALOGUE-STEM-PCM-V1",
            Some(-14.0),
            Some(-1.2),
        );
        let relink = session
            .relink_mastered_stems_from_sxst(
                &exported.sxst_bytes,
                &[mastered],
                &RelinkPolicy::default(),
            )
            .expect("relink should succeed");
        assert!(relink.all_relinked());
        assert!(!relink.has_warnings());
        assert!(session.timeline.track(a1).unwrap().muted);

        // 5. Prepare Delivery (Green path + YouTube chapters + Local RenderPlan)
        let plan = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::YouTube4K60Hdr,
                target: DeliveryTarget::Local { worker_count: 4 },
                chapters: valid_youtube_chapters(),
                override_blockers: false,
                ai_job_hint: Some(EditJob::Chapters),
            })
            .expect("green delivery plan should succeed");

        assert_eq!(plan.health_report.status(), HealthStatus::Green);
        assert_eq!(plan.health_report.blocker_count(), 0);
        assert_eq!(plan.health_report.warning_count(), 0);
        // Proxy playback notice is Info-level and preserves Green status.
        assert_eq!(plan.health_report.info_count(), 1);
        assert!(!plan.blockers_overridden);
        assert_eq!(plan.total_frames, 1350);
        assert_eq!(plan.duration_ms, 45_000);
        assert!(plan.estimated_size.total_target_bytes > 0);
        assert_eq!(plan.active_motion_overlays, 1);
        assert_eq!(plan.mastered_stems_linked, 1);
        assert!(plan.routed_ai_endpoint.is_some());

        let chapters = plan.validated_chapters.expect("chapters should be validated");
        assert_eq!(chapters.chapters.len(), 3);
        assert!(chapters.description_block.starts_with("00:00 Intro & Studio Setup"));

        match plan.backend {
            ExecutionBackend::Local(local) => {
                assert_eq!(local.worker_count, 4);
                assert_eq!(local.total_frames, 1350);
                assert_eq!(local.planned_frame_stride, 1);
                assert_eq!(local.render_plan.total_frames(), 1350);
                assert!(!local.render_plan.tiles.is_empty());
            }
            ExecutionBackend::X9RemoteOffload(_) => panic!("expected local render plan"),
        }
    }

    #[test]
    fn x9_remote_render_offload_manifest_partitions_cleanly_and_is_deterministic() {
        let mut session = SplicyStudioSession::new("X9 Offload Feature", 30, 1);
        let a = session.ingest_asset(make_broll_clip("/media/scene1.mp4"), b"SCENE-1-BYTES");
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1", true);

        session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: a.asset_id,
                video_track: v1,
                audio_track: None,
                timeline_start: 0,
                source_in: 0,
                source_out: 1000,
                source_duration: 1000,
                trim_in: None,
                trim_out: None,
                speed_ramp: None,
            })
            .expect("place clip");

        let req = DeliveryRequest {
            preset: DeliveryPreset::ProResMaster,
            target: DeliveryTarget::X9RemoteOffload {
                node_id: "x9-workstation-01".to_string(),
                chunk_frames: 300,
                max_parallel_chunks: 3,
            },
            chapters: Vec::new(),
            override_blockers: false,
            ai_job_hint: None,
        };

        let plan1 = session.prepare_delivery(req.clone()).expect("first X9 plan");
        let plan2 = session.prepare_delivery(req).expect("second X9 plan");

        let (m1, m2) = match (plan1.backend, plan2.backend) {
            (ExecutionBackend::X9RemoteOffload(m1), ExecutionBackend::X9RemoteOffload(m2)) => {
                (m1, m2)
            }
            _ => panic!("expected X9 remote offload manifest"),
        };

        assert_eq!(m1, m2, "X9 manifest must be deterministic");
        assert_eq!(m1.total_frames, 1000);
        assert_eq!(m1.chunks.len(), 4); // 300 + 300 + 300 + 100
        assert_eq!(m1.chunks[0].start_frame, 0);
        assert_eq!(m1.chunks[0].end_frame, 300);
        assert_eq!(m1.chunks[3].start_frame, 900);
        assert_eq!(m1.chunks[3].end_frame, 1000);
        assert_eq!(m1.chunks[3].frame_count, 100);
        assert_eq!(m1.chunks[3].worker_slot, 0);
        assert_eq!(m1.chunks[3].assigned_node, "x9-workstation-01:slot-0");

        // Attaching an SXMG overlay on chunk 0 must change chunk 0's hash and manifest hash,
        // while leaving chunk 3's hash unchanged.
        let pkg = SxmgPackage::lower_third_preset("TitleCard", 1920, 1080, 30, 1, 90);
        session
            .attach_motion_overlay(&encode_sxmg_package(&pkg), 30, &[], &[])
            .expect("attach overlay");

        let plan3 = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::ProResMaster,
                target: DeliveryTarget::X9RemoteOffload {
                    node_id: "x9-workstation-01".to_string(),
                    chunk_frames: 300,
                    max_parallel_chunks: 3,
                },
                chapters: Vec::new(),
                override_blockers: false,
                ai_job_hint: None,
            })
            .expect("third X9 plan");
        let ExecutionBackend::X9RemoteOffload(m3) = plan3.backend else {
            panic!("expected X9 manifest");
        };
        assert_ne!(m3.manifest_sha256, m1.manifest_sha256);
        assert_ne!(m3.chunks[0].content_hash, m1.chunks[0].content_hash);
        assert_eq!(m3.chunks[3].content_hash, m1.chunks[3].content_hash);
    }

    #[test]
    fn delivery_halts_on_health_blockers_unless_explicitly_overridden() {
        let mut session = SplicyStudioSession::new("Blocker Audit", 30, 1);
        let a = session.ingest_asset(make_sony_4k_aroll("/media/interview.mp4"), b"INTERVIEW-01");
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1", true);
        let a1 = session.timeline.add_track(EditTrackKind::Audio, "A1", true);

        session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: a.asset_id,
                video_track: v1,
                audio_track: Some(a1),
                timeline_start: 0,
                source_in: 0,
                source_out: 300,
                source_duration: 300,
                trim_in: None,
                trim_out: None,
                speed_ramp: None,
            })
            .expect("place clip");

        // Trigger two blockers: offline media + audio true-peak clipping above -1.0 dBTP.
        session.set_asset_online(a.asset_id, false).unwrap();
        session.set_track_true_peak_dbtp(a1, 0.4);

        let err = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::WebAv1Compact,
                target: DeliveryTarget::Local { worker_count: 2 },
                chapters: Vec::new(),
                override_blockers: false,
                ai_job_hint: None,
            })
            .expect_err("blockers must halt delivery when override_blockers is false");

        let StudioPipelineError::HealthBlockers { report } = err else {
            panic!("expected HealthBlockers error, got {err:?}");
        };
        assert_eq!(report.status(), HealthStatus::Red);
        assert_eq!(report.blocker_count(), 2);
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i.kind, HealthIssueKind::OfflineMedia { .. })));
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i.kind, HealthIssueKind::AudioTruePeakClipping { .. })));

        // Explicit override allows emergency export while preserving the Red health report.
        let overridden = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::WebAv1Compact,
                target: DeliveryTarget::Local { worker_count: 2 },
                chapters: Vec::new(),
                override_blockers: true,
                ai_job_hint: None,
            })
            .expect("override_blockers = true must permit export");
        assert!(overridden.blockers_overridden);
        assert_eq!(overridden.health_report.status(), HealthStatus::Red);

        // Resolving both blockers restores Green status and allows normal delivery.
        session.set_asset_online(a.asset_id, true).unwrap();
        session.set_track_true_peak_dbtp(a1, -1.5);
        let green = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::WebAv1Compact,
                target: DeliveryTarget::Local { worker_count: 2 },
                chapters: Vec::new(),
                override_blockers: false,
                ai_job_hint: None,
            })
            .expect("resolved project must deliver cleanly");
        assert!(!green.blockers_overridden);
        assert_eq!(green.health_report.status(), HealthStatus::Green);
    }

    #[test]
    fn roll_trim_preserves_duration_and_invalid_chapters_or_local_only_ai_behave_correctly() {
        let mut session = SplicyStudioSession::new("Roll & Chapters", 30, 1);
        session.ai_router.local_only = true;

        let a = session.ingest_asset(make_broll_clip("/media/shot_a.mp4"), b"SHOT-A");
        let b = session.ingest_asset(make_broll_clip("/media/shot_b.mp4"), b"SHOT-B");
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1", true);

        session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: a.asset_id,
                video_track: v1,
                audio_track: None,
                timeline_start: 0,
                source_in: 0,
                source_out: 450,
                source_duration: 600,
                trim_in: None,
                trim_out: None,
                speed_ramp: None,
            })
            .expect("place shot A");

        // Place shot B adjacent to shot A with head handle and roll-trim the shared edit point.
        let placed_b = session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: b.asset_id,
                video_track: v1,
                audio_track: None,
                timeline_start: 450,
                source_in: 60,
                source_out: 510,
                source_duration: 600,
                trim_in: Some((-30, TrimMode::Roll)),
                trim_out: None,
                speed_ramp: None,
            })
            .expect("place & roll-trim shot B");
        assert_eq!(placed_b.in_trim.unwrap().applied_delta, -30);
        // Roll trim moves the edit point without changing total duration (900 frames = 30s).
        assert_eq!(session.timeline.duration(), 900);

        // Invalid chapters (< 3 chapters) must be rejected by prepare_delivery.
        let bad_chapters = vec![
            ChapterMarker {
                timestamp_ms: 0,
                title: "Start".to_string(),
            },
            ChapterMarker {
                timestamp_ms: 15_000,
                title: "End".to_string(),
            },
        ];
        let chap_err = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::ShortsVertical1080p,
                target: DeliveryTarget::Local { worker_count: 2 },
                chapters: bad_chapters,
                override_blockers: false,
                ai_job_hint: Some(EditJob::RoughCut),
            })
            .expect_err("too few chapters must fail validation");
        assert!(matches!(
            chap_err,
            StudioPipelineError::ChapterValidation(ChapterValidationError::TooFewChapters { .. })
        ));

        // With local_only = true, RoughCut (default Claude) must fall back to a local model.
        let plan = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::ShortsVertical1080p,
                target: DeliveryTarget::Local { worker_count: 2 },
                chapters: Vec::new(),
                override_blockers: false,
                ai_job_hint: Some(EditJob::RoughCut),
            })
            .expect("valid shorts delivery");
        let ep = plan.routed_ai_endpoint.expect("local fallback endpoint");
        assert!(ep.is_local());
    }

    #[test]
    fn moan_stem_relink_guards_mismatch_and_propagates_mastered_clipping_blocker() {
        let mut session = SplicyStudioSession::new("Stem Guard Audit", 30, 1);
        let a = session.ingest_asset(make_sony_4k_aroll("/media/host.mp4"), b"HOST-BYTES-99");
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1", true);
        let a1 = session.timeline.add_track(EditTrackKind::Audio, "Dialogue", true);

        session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: a.asset_id,
                video_track: v1,
                audio_track: Some(a1),
                timeline_start: 0,
                source_in: 0,
                source_out: 300,
                source_duration: 300,
                trim_in: None,
                trim_out: None,
                speed_ramp: None,
            })
            .expect("place host clip");

        let exported = session
            .export_stems_for_moan(
                DEFAULT_SAMPLE_RATE_HZ,
                false,
                LoudnessTarget::YouTube,
                &[TimelineStemExportSpec {
                    track_id: a1,
                    kind: StemTrackKind::Dialogue,
                    export_path: "/stems/host_raw.wav".to_string(),
                    channels: 2,
                    bit_depth: 24,
                    pcm_bytes: b"RAW-HOST-STEM",
                    measured_lufs: Some(-17.0),
                    measured_true_peak_dbtp: Some(-2.0),
                }],
                Vec::new(),
            )
            .expect("export stem");
        let expected_samples = exported.pack.stems[0].duration_samples;

        // 1. Sample-rate mismatch (44.1 kHz vs 48 kHz) must be rejected without muting a1.
        let bad_sr = MasteredStemReturn::from_pcm(
            1,
            "/stems/host_44k.wav",
            9100,
            44_100,
            2,
            expected_samples,
            b"BAD-SR-MASTER",
            Some(-14.0),
            Some(-1.2),
        );
        let rej_report = session
            .relink_mastered_stems(&[bad_sr], &RelinkPolicy::default())
            .expect("relink call should return structured rejection report");
        assert!(rej_report.has_rejections());
        assert_eq!(rej_report.relinked_count, 0);
        assert!(!session.timeline.track(a1).unwrap().muted);

        // 2. Matching sample rate & duration but hot +0.3 dBTP peak relinks and triggers a
        //    pre-export AudioTruePeakClipping blocker on the mastered track.
        let hot_master = MasteredStemReturn::from_pcm(
            1,
            "/stems/host_hot_master.wav",
            9101,
            DEFAULT_SAMPLE_RATE_HZ,
            2,
            expected_samples,
            b"HOT-MASTER-STEM",
            Some(-13.8),
            Some(0.3),
        );
        let ok_report = session
            .relink_mastered_stems(&[hot_master], &RelinkPolicy::default())
            .expect("valid sample-rate/duration stem should relink");
        assert!(ok_report.all_relinked());
        assert!(session.timeline.track(a1).unwrap().muted);

        let err = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::PodcastAudioOnly,
                target: DeliveryTarget::Local { worker_count: 1 },
                chapters: Vec::new(),
                override_blockers: false,
                ai_job_hint: None,
            })
            .expect_err("hot mastered stem peak must halt delivery");
        let StudioPipelineError::HealthBlockers { report } = err else {
            panic!("expected HealthBlockers, got {err:?}");
        };
        assert_eq!(report.status(), HealthStatus::Red);
        assert!(report
            .issues
            .iter()
            .any(|i| matches!(i.kind, HealthIssueKind::AudioTruePeakClipping { .. })));
    }
}
