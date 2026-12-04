// SPDX-License-Identifier: GPL-3.0-only
//! Splicy, the SexOS video editor: what the window edits, apart from the window.
//!
//! [`Editor`] holds one clip's edit: its timeline history, its transcript and the
//! suggestions waiting for the editor. Words are picked with a caret and a selection, and
//! deleting them cuts their pictures and sound from every track at once (sex-splice's
//! ripple delete), so the transcript is the way to edit, as in Scarlet. Nothing here
//! touches a file or the screen: [`words`] reads and writes the transcript beside the
//! clip, [`view`] paints, and the program in `main.rs` does the rest. So all of it is
//! tested on the host.
#![cfg_attr(feature = "sexos", no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod ai_index;
pub mod ai_router;
pub mod audio_duck;
pub mod brand_style;
pub mod cache;
pub mod canvas;
pub mod color_grade;
pub mod compositor;
pub mod dub_lipsync;
pub mod editorial;
pub mod export_presets;
pub mod keyframe_curves;
pub mod local_ai_captions;
pub mod media;
pub mod motion_import;
pub mod motion_track;
pub mod node_color_grade;
pub mod optical_retime;
pub mod project_health;
pub mod proxy;
pub mod render_dag;
pub mod shorts;
pub mod smart_ingest;
pub mod stem_roundtrip;
pub mod studio_color_ui;
pub mod studio_pipeline;
pub mod subtitles;
pub mod timeline_edit;
pub mod video_scopes;
pub mod view;
pub mod vu;
pub mod waveform;
pub mod words;

pub use ai_index::{
    detect_filler_words, detect_retakes, detect_scene_cuts, detect_silence_from_rms_db,
    detect_silence_spans, normalize_token, CutReason, EditCut, EditCutList, FillerMatch,
    IndexedWord, LumaHistogram, MultimodalIndex, RetakeMatch, SceneCut, SilenceDetectorConfig,
    SilenceSpan, TranscriptSegment, DEFAULT_INDEX_WINDOW_MS, LUMA_HIST_BINS,
    MAX_INDEX_DURATION_MS,
};
pub use ai_router::{
    parse_markdown_skill, AiJobSession, AiModelRouter, EditJob, JobRoute, JobSessionStatus,
    MarkdownSkill, ModelEndpoint, ModelProvider, RedirectDirective, SkillParseError,
    SkillRegistry, BUILTIN_DIALOGUE_PASS_MD, BUILTIN_SHORTS_PACK_MD,
};
pub use brand_style::{
    BrandApplicationReport, BrandPalette, BrandStyle, BrandStyleError, CaptionPosition,
    CaptionStyle, FontSpec, ProjectStyleState, RgbaColor, SfxStingerRef, TransitionKind,
    TransitionSpec,
};
pub use editorial::{
    format_chapter_timestamp, generate_split_screen_layout, generate_youtube_chapters,
    ChapterMarker, Easing, FootageNote, FootageNoteBook, MotionGraphicSpec, NoteCategory,
    PaneRect, RemoteEditOp, SampledGraphicState, SplitLayoutKind, SplitScreenLayout,
    TitleKeyframe, X9EditDeltaPacket, X9PacketError, YouTubeChapterError, SXP9_MAGIC,
    SXP9_VERSION, YOUTUBE_MIN_CHAPTER_GAP_MS,
};
pub use export_presets::{
    estimate_output_file_size, format_bytes_human, validate_youtube_chapters, AudioCodec,
    ChapterValidationError, ColorTransfer, ContainerFormat, DeliveryLoudness, DeliveryPreset,
    ExportSpec, ExportSpecError, FileSizeEstimate, Resolution, ValidatedYouTubeChapters,
    VideoCodec, DELIVERY_LOUDNESS_BROADCAST_LUFS, DELIVERY_LOUDNESS_PODCAST_LUFS,
    DELIVERY_LOUDNESS_YOUTUBE_LUFS, DELIVERY_TRUE_PEAK_CEILING_DBTP, YOUTUBE_MIN_CHAPTER_COUNT,
};
pub use project_health::{
    AutoFixAction, ClipEffectStatus, HealthClip, HealthIssue, HealthIssueKind, HealthReport,
    HealthStatus, HealthTrack, IssueSeverity, ProjectHealthChecker, ProjectHealthConfig,
    ProjectMediaAsset, ProjectSnapshot, DEFAULT_BLACK_FLASH_MAX_FRAMES,
    DEFAULT_BLACK_FLASH_MIN_FRAMES, HEALTH_TRUE_PEAK_CEILING_DBTP,
};
pub use shorts::{
    extract_top_shorts, CropRect, ReframeConfig, ShortCandidate, ShortsConfig, SmartReframer,
    SubjectAnchor,
};

pub use audio_duck::{
    db_to_linear, linear_to_db, measure_integrated_lufs, measure_true_peak_dbtp,
    normalize_to_lufs, stereo_rms, AutoDucker, AutoDuckerConfig, NormalizationResult,
    DEFAULT_TRUE_PEAK_CEILING_DBTP, YOUTUBE_TARGET_LUFS,
};
pub use cache::{CacheConfig, CachedFrame, FrameCache};
pub use color_grade::{ClippingTelemetry, ColorGrade, GradeLut1D, RgbHistogram};
pub use proxy::{
    align_macroblock_16, compute_proxy_dimensions, estimate_bitrate_bps, estimate_storage_bytes,
    ConformMode, ConformedFrame, FrameRate, FrameRateConformer, MediaSource, ProxyClipPlan,
    ProxyCodec, ProxyPlanner, ProxyScale, ProxyStatus, RenderPurpose, MACROBLOCK_ALIGN,
};
pub use render_dag::{
    hash_effect_stack, hash_frame_key, schedule_horizontal_tiles, FrameDescriptor,
    FrameDisposition, FrameKey, RenderCacheConfig, RenderFrameCache, RenderPlan, RenderedFrame,
    TileJob,
};
pub use waveform::{
    PeakBucket, PeakMipLevel, WaveformCacheConfig, WaveformMipmap, WaveformPeakCache,
    DEFAULT_BASE_BUCKET_SAMPLES, MAX_MIP_LEVELS,
};
pub use compositor::{
    composite_cpu, fit_anamorphic_rect, sample_ken_burns_q16, BlendMode, CompositeOutput,
    LayerInput, LayerTransform, QualityMode,
};
pub use subtitles::{
    format_srt_timecode, format_vtt_timecode, parse_timecode, QaIssue, QaIssueKind, SubtitleCue,
    SubtitleError, SubtitleTrack, DEFAULT_MAX_CPS,
};
pub use keyframe_curves::{
    evaluate_cubic_bezier, evaluate_curve, AnimProperty, BezierHandles, ClipKeyframes,
    CurveInterpolation, EvaluatedProperties, Keyframe, KeyframeTrack,
};
pub use local_ai_captions::{
    detect_auto_chapters, format_auto_chapters_youtube, is_filler_word, ActiveWordSpan,
    AutoChapter, CaptionEngineConfig, CaptionGenerationOutput, CaptionLayoutStyle,
    LocalCaptionEngine, SpeakerChangeBehavior, StyledCaptionCue, TextTilingConfig, TimedWord,
    DEFAULT_MAX_PAUSE_MS, DEFAULT_MIN_DEPTH_SCORE, DEFAULT_TILING_BLOCK_WORDS,
};
pub use timeline_edit::{
    solve_three_column_layout, ClipId, EditTool, EditTrackKind, EditorCommand, KeyCode,
    LayoutRect, LinkGroupId, MagneticTimeline, Modifiers, ShortcutDecoder, ThreeColumnConfig,
    ThreeColumnLayout, TimelineClip, TimelineEditError, TimelineTrack, TrackId, TrimMode,
    TrimOutcome, WorkspacePane,
};
pub use motion_track::{
    compute_stabilization_offsets, parabolic_peak_offset, rgba8_to_luma, smooth_track_path,
    LumaFrame, PinAttachment, PlanarTracker, SmoothingMode, StabilizationOffset, TrackBox,
    TrackError, TrackPoint, TrackStatus, TrackerConfig,
};
pub use dub_lipsync::{
    align_dub_segment, map_phoneme_to_viseme, AlignedSegment, CoarticulationConfig, DubError,
    DubProject, DubSegment, DubSubtitleCue, DubTrack, PhonemeEvent, VisemeCurve, VisemeId,
    VisemeSample, MAX_TEMPO_RATIO, MIN_TEMPO_RATIO, VISEME_COUNT,
};
pub use optical_retime::{
    FrameBuffer, InterpolatedFrame, MotionField, MotionVector, OpticalFlowConfig,
    OpticalFlowRetimer, RetimeError, RetimeSample, SceneCutAnalysis, SpeedKeyframe,
    SpeedRampCurve, SpeedRampEasing, DEFAULT_BLOCK_SIZE, DEFAULT_SCENE_CUT_THRESHOLD,
    DEFAULT_SEARCH_RADIUS, MAX_SPEED, MIN_SPEED,
};
pub use smart_ingest::{
    format_sha256_hex, sha256, CameraColorSpace, IngestConfig, IngestDecision, IngestPipeline,
    IngestStatus, IngestSummary, LutRecommendation, MediaAssetMeta, ProxyPriority,
    ProxyTranscodeJob, Sha256Hasher, SmartBin, DEFAULT_AROLL_MIN_DURATION_MS,
    DEFAULT_BROLL_HIGH_FPS, DEFAULT_PROXY_MIN_BITRATE_BPS, DEFAULT_PROXY_MIN_HEIGHT,
    DEFAULT_PROXY_MIN_WIDTH,
};
pub use stem_roundtrip::{
    export_timeline_stems, frames_to_samples, relink_mastered_stems, revert_relink,
    samples_to_frames, BackupClipRecord, LoudnessTarget, MasteredStemReturn, RelinkPolicy,
    RelinkReport, RelinkStatus, RelinkWarning, SmpteTimecode, StemEntry, StemMarker, StemPack,
    StemRelinkOutcome, StemRoundTripError, StemTrackKind, TimelineStemExportSpec,
    DEFAULT_SAMPLE_RATE_HZ, DEFAULT_STEM_TRUE_PEAK_DBTP, LOUDNESS_BROADCAST_LUFS,
    LOUDNESS_YOUTUBE_LUFS, SXST_MAGIC, SXST_VERSION,
};
pub use motion_import::{
    encode_sxmg_package, parse_sxmg_header, premultiplied_to_straight_pixel,
    straight_to_premultiplied_pixel, ColorSlotOverride, MotionImportError, MotionOverlayClip,
    MotionRenderLayer, ResolvedTextSlot, RgbaFrame, SxmgColorSlot, SxmgHeader, SxmgPackage,
    SxmgTextSlot, TextSlotOverride, ZDepthCompositeOp, ZDepthCompositeStats, ZDepthMode,
    SXMG_FLAG_HAS_Z_BUFFER, SXMG_FLAG_LOWER_THIRD_PRESET, SXMG_FLAG_PREMULTIPLIED_ALPHA,
    SXMG_MAGIC, SXMG_VERSION,
};
pub use studio_color_ui::{
    ColorUiAction, ColorUiError, ColorUiResponse, GamutAlertBadge, GamutAlertSeverity,
    GradeSnapshot, RenderedColorFrame, ScopeConfig, ScopeFrameData, ScopeViewMode, StudioColorUi,
    DEFAULT_MAX_HISTORY, DEFAULT_MAX_SAFE_CHROMA,
};
pub use studio_pipeline::{
    ClipRetimeBinding, DeliveryRequest, DeliveryTarget, ExecutionBackend, ExportedStemBundle,
    IngestAssetOutcome, LocalRenderSummary, PlaceAndTrimRequest, PlacedClipOutcome,
    SplicyStudioSession, StudioAsset, StudioExportPlan, StudioPipelineError, X9OffloadManifest,
    X9RenderChunk, MAX_LOCAL_PLAN_FRAMES,
};
pub use view::LayoutMode;
pub use vu::{TrackMeter, VuStrip, VU_STRIP_H};

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use sex_splice::history::History;
use sex_splice::suggest::{Author, Status, Suggestions};
use sex_splice::edges::Levels;
use sex_splice::transcript::{ripple_ops, SourceCut, Transcript};
use sex_splice::{EditError, MediaKind, Micros, Op, Range, Timeline, TrackKind, SECOND};

/// How far either side of a join `\` plays, as in Scarlet's "hear the cut".
pub const JOIN_CONTEXT: Micros = 2 * SECOND;
/// The clean-up pass shortens pauses longer than this...
pub const LONG_PAUSE: Micros = SECOND;
/// ...down to this.
pub const KEEP_PAUSE: Micros = 300_000;

/// Audition mode for `\`: hear the cut itself or hear what was removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditionMode {
    HearJoin,
    HearRemoved,
}

/// Active timeline/editing tool (FCP + Premiere parity).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolKind {
    #[default]
    Select,
    Blade,
    Trim,
    Range,
    Hand,
}

impl ToolKind {
    pub const fn label(self) -> &'static str {
        match self {
            ToolKind::Select => "Select",
            ToolKind::Blade => "Blade",
            ToolKind::Trim => "Trim",
            ToolKind::Range => "Range",
            ToolKind::Hand => "Hand",
        }
    }
}

pub struct Editor {
    pub history: History,
    pub transcript: Transcript,
    pub suggestions: Suggestions,
    /// The word the caret is on.
    pub caret: usize,
    /// The other end of the selection, when there is one.
    pub anchor: Option<usize>,
    /// Which pending suggestion card has the focus.
    pub card: usize,
    pub audition: AuditionMode,
    /// Optional In/Out range marks on the timeline.
    pub in_point: Option<Micros>,
    pub out_point: Option<Micros>,
    /// J/K/L shuttle speed: `0` paused, `1, 2, 4` forward (`L`), `-1, -2, -4` reverse (`J`).
    pub shuttle_rate: i8,
    pub active_tool: ToolKind,
}

impl Editor {
    /// One clip on a picture track and its sound on a sound track, both playing all of it.
    /// `transcript.media` is set to the clip.
    pub fn open(path: &str, duration: Micros, fps: (u32, u32), sound: bool, mut transcript: Transcript) -> Editor {
        let (num, den) = if fps.0 == 0 || fps.1 == 0 { (30, 1) } else { fps };
        let mut tl = Timeline::new(num, den);
        let media = tl.add_media(MediaKind::Video, path, duration.max(1));
        let mut ops = Vec::new();
        let source = Range::new(0, duration.max(1));
        let v = tl.add_track(TrackKind::Video, "Picture");
        ops.push(Op::AddClip { track: v, media, at: 0, source });
        if sound {
            let a = tl.add_track(TrackKind::Audio, "Sound");
            ops.push(Op::AddClip { track: a, media, at: 0, source });
        }
        let tl = tl.apply_all(&ops).unwrap_or(tl);
        transcript.media = media;
        Editor {
            history: History::new(tl),
            transcript,
            suggestions: Suggestions::default(),
            caret: 0,
            anchor: None,
            card: 0,
            audition: AuditionMode::HearJoin,
            in_point: None,
            out_point: None,
            shuttle_rate: 0,
            active_tool: ToolKind::Select,
        }
    }

    pub fn timeline(&self) -> &Timeline {
        self.history.current()
    }

    /// For each word, whether it still plays.
    pub fn playing(&self) -> Vec<bool> {
        let mut out = alloc::vec![false; self.transcript.words.len()];
        for (i, _) in self.transcript.playing(self.timeline()) {
            out[i] = true;
        }
        out
    }

    /// The selected words, first to last; the caret's word when nothing is selected.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let n = self.transcript.words.len();
        if n == 0 {
            return None;
        }
        let c = self.caret.min(n - 1);
        let a = self.anchor.unwrap_or(c).min(n - 1);
        Some((a.min(c), a.max(c)))
    }

    /// Move the caret by `delta` words; `extend` grows the selection instead of dropping it.
    pub fn move_caret(&mut self, delta: isize, extend: bool) {
        let n = self.transcript.words.len();
        if n == 0 {
            return;
        }
        if extend && self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        if !extend {
            self.anchor = None;
        }
        self.caret = (self.caret as isize + delta).clamp(0, n as isize - 1) as usize;
    }

    /// Put the caret on word `i`, as a click does; `extend` selects up to it.
    pub fn place(&mut self, i: usize, extend: bool) {
        if i >= self.transcript.words.len() {
            return;
        }
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = i;
    }

    /// Select the sentence the caret is in: back to the word after the last one ending in
    /// `.`, `?` or `!`, and on to the next one that does.
    pub fn select_sentence(&mut self) {
        let w = &self.transcript.words;
        if w.is_empty() {
            return;
        }
        let ends = |i: usize| w[i].text.trim_end_matches(['"', '\'', ')']).ends_with(['.', '?', '!']);
        let c = self.caret.min(w.len() - 1);
        let mut first = c;
        while first > 0 && !ends(first - 1) {
            first -= 1;
        }
        let mut last = c;
        while last + 1 < w.len() && !ends(last) {
            last += 1;
        }
        self.anchor = Some(first);
        self.caret = last;
    }

    /// Cut the selected words (or the caret's word) from the edit. False when they no
    /// longer play, so there is nothing to cut.
    pub fn delete(&mut self) -> Result<bool, EditError> {
        let Some((first, last)) = self.selection() else { return Ok(false) };
        let Some(cut) = self.transcript.cut_words(first, last) else { return Ok(false) };
        let ops = ripple_ops(self.timeline(), &[cut]);
        if ops.is_empty() {
            return Ok(false);
        }
        let next = self.timeline().apply_all(&ops)?;
        let summary = format!("Cut \"{}\"", self.quote(first, last));
        self.history.commit(&summary, next);
        self.anchor = None;
        self.caret = (last + 1).min(self.transcript.words.len() - 1);
        Ok(true)
    }

    /// Words `first..=last`, shortened to about 40 characters for a summary.
    pub fn quote(&self, first: usize, last: usize) -> String {
        let mut s = String::new();
        for w in &self.transcript.words[first..=last] {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&w.text);
            if s.chars().count() > 40 {
                let mut t: String = s.chars().take(40).collect();
                t.push_str("...");
                return t;
            }
        }
        s
    }

    pub fn undo(&mut self) -> bool {
        self.history.undo()
    }

    pub fn redo(&mut self) -> bool {
        self.history.redo()
    }

    /// Stage the clean-up pass as suggestions for the editor to take or skip: earlier
    /// takes of a repeated phrase, doubled words, filler words, and long pauses. Returns how many cards
    /// were added. Nothing changes until one is accepted.
    pub fn suggest_cleanup(&mut self) -> usize {
        self.suggest_cleanup_with(None)
    }

    /// [`Editor::suggest_cleanup`], placing each cut's edges against the sound's `levels`
    /// where words run together, so no cut clips a kept word. A card whose edge found no
    /// quiet place says so, for the editor to listen before taking it.
    pub fn suggest_cleanup_with(&mut self, levels: Option<&Levels>) -> usize {
        let before = self.suggestions.items.len();
        let t = &self.transcript;
        let bars = levels.map(|l| l.bars());
        let place = |first: usize, last: usize| -> Option<(SourceCut, bool)> {
            match (levels, &bars) {
                (Some(l), Some(b)) => t.placed_cut_in(first, last, l, b).map(|p| (p.cut, p.clean())),
                _ => t.cut_words(first, last).map(|c| (c, true)),
            }
        };
        let listen = |clean: bool| if clean { "" } else { " (listen to the join first)" };
        for r in t.restarts() {
            let (first, last) = r.first_take();
            if let Some((cut, clean)) = place(first, last) {
                let summary = format!("Remove the first take of \"{}\"{}", self.quote(first, last), listen(clean));
                self.suggestions.stage(Author::Rule, &summary, alloc::vec![cut]);
            }
        }
        let doubled: Vec<(SourceCut, bool)> = t.doubled_words().into_iter().filter_map(|i| place(i, i)).collect();
        if !doubled.is_empty() {
            let clean = doubled.iter().all(|p| p.1);
            let cuts: Vec<SourceCut> = doubled.into_iter().map(|p| p.0).collect();
            let summary = format!("Remove {} doubled word{}{}", cuts.len(), if cuts.len() == 1 { "" } else { "s" }, listen(clean));
            self.suggestions.stage(Author::Rule, &summary, cuts);
        }
        let placed: Vec<(SourceCut, bool)> = (0..t.words.len()).filter(|i| t.is_filler(*i)).filter_map(|i| place(i, i)).collect();
        if !placed.is_empty() {
            let clean = placed.iter().all(|p| p.1);
            let fillers: Vec<SourceCut> = placed.into_iter().map(|p| p.0).collect();
            let summary = format!("Remove {} filler word{}{}", fillers.len(), if fillers.len() == 1 { "" } else { "s" }, listen(clean));
            self.suggestions.stage(Author::Rule, &summary, fillers);
        }
        let pauses = t.pause_cuts(LONG_PAUSE, KEEP_PAUSE);
        if !pauses.is_empty() {
            let summary = format!("Shorten {} long pause{}", pauses.len(), if pauses.len() == 1 { "" } else { "s" });
            self.suggestions.stage(Author::Rule, &summary, pauses);
        }
        self.card = 0;
        self.suggestions.items.len() - before
    }

    /// The pending suggestions, in the order their cards show.
    pub fn pending(&self) -> Vec<u32> {
        self.suggestions.pending().map(|s| s.id).collect()
    }

    pub fn next_card(&mut self) {
        let n = self.pending().len();
        self.card = if n == 0 { 0 } else { (self.card + 1) % n };
    }

    /// Apply the focused card's cuts to the edit as it is now.
    pub fn accept(&mut self) -> Result<bool, EditError> {
        let Some(&id) = self.pending().get(self.card) else { return Ok(false) };
        let tl = self.timeline().clone();
        let summary = self.suggestions.get(id).map(|s| s.summary.clone()).unwrap_or_default();
        match self.suggestions.apply(id, &tl)? {
            Some(next) => {
                self.history.commit(&summary, next);
                self.card = self.card.min(self.pending().len().saturating_sub(1));
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub fn skip(&mut self) -> bool {
        let Some(&id) = self.pending().get(self.card) else { return false };
        let done = self.suggestions.skip(id);
        self.card = self.card.min(self.pending().len().saturating_sub(1));
        done
    }

    /// Where the caret's word plays now; for a cut word, where the next playing word does.
    pub fn caret_time(&self) -> Option<Micros> {
        let playing = self.transcript.playing(self.timeline());
        playing.iter().find(|(i, _)| *i >= self.caret).or(playing.last()).map(|(_, t)| *t)
    }

    /// The word playing at timeline time `t`, or the last one that started before it.
    pub fn word_at_time(&self, t: Micros) -> Option<usize> {
        let playing = self.transcript.playing(self.timeline());
        let i = playing.partition_point(|(_, at)| *at <= t);
        playing.get(i.checked_sub(1)?).map(|(w, _)| *w)
    }

    /// The timeline times where two pieces of the source meet because something between
    /// them was cut.
    pub fn joins(&self) -> Vec<Micros> {
        let tl = self.timeline();
        let Some(track) = tl.tracks.iter().find(|t| t.kind == TrackKind::Video) else { return Vec::new() };
        track
            .clips
            .windows(2)
            .filter(|w| w[0].end() == w[1].at && (w[0].media != w[1].media || w[0].source.end != w[1].source.start))
            .map(|w| w[1].at)
            .collect()
    }

    /// What `\` plays: two seconds either side of the join nearest the caret.
    pub fn join_preview(&self) -> Option<Range> {
        let at = self.caret_time().unwrap_or(0);
        let join = self.joins().into_iter().min_by_key(|j| (j - at).abs())?;
        Some(Range::new((join - JOIN_CONTEXT).max(0), (join + JOIN_CONTEXT).min(self.timeline().duration())))
    }

    /// Finds the nearest join on the video track where `w[0].media == w[1].media && w[0].source.end < w[1].source.start`
    /// and returns `Some((w[0].media, Range::new(w[0].source.end, w[1].source.start)))`.
    pub fn removed_at_nearest_join(&self) -> Option<(u32, Range)> {
        let tl = self.timeline();
        let track = tl.tracks.iter().find(|t| t.kind == TrackKind::Video)?;
        let at = self.caret_time().unwrap_or(0);
        let candidate = track
            .clips
            .windows(2)
            .filter(|w| w[0].end() == w[1].at && w[0].media == w[1].media && w[0].source.end < w[1].source.start)
            .min_by_key(|w| (w[1].at - at).abs())?;
        Some((candidate[0].media, Range::new(candidate[0].source.end, candidate[1].source.start)))
    }

    /// A J cut (negative `shift`) or L cut (positive) at the picture join nearest the caret:
    /// the sound cuts `shift` from the picture, so the next voice leads in early or the last
    /// one carries on (after Scarlet's split edits). Returns the join's time, or why not.
    pub fn split_edit(&mut self, shift: Micros) -> Result<Micros, sex_splice::split_edit::SplitEditError> {
        let tl = self.timeline();
        let at = self.caret_time().unwrap_or(0);
        let join = tl
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .and_then(|t| t.clips.windows(2).filter(|w| w[0].end() == w[1].at).map(|w| w[1].at).min_by_key(|j| (j - at).abs()))
            .ok_or(sex_splice::split_edit::SplitEditError::NoJoin)?;
        let ops = sex_splice::split_edit::split_edit_ops(tl, join, shift)?;
        let next = tl.apply_all(&ops).map_err(sex_splice::split_edit::SplitEditError::Edit)?;
        let summary = format!("{} cut at {} ms", if shift < 0 { "J" } else { "L" }, join / 1000);
        self.history.commit(&summary, next);
        Ok(join)
    }

    /// Toggles audition mode between `HearJoin` and `HearRemoved`.
    pub fn cycle_audition(&mut self) -> AuditionMode {
        self.audition = match self.audition {
            AuditionMode::HearJoin => AuditionMode::HearRemoved,
            AuditionMode::HearRemoved => AuditionMode::HearJoin,
        };
        self.audition
    }

    /// How many suggestions were applied and skipped, for the status line.
    pub fn decided(&self) -> (usize, usize) {
        let s = &self.suggestions.items;
        (s.iter().filter(|s| s.status == Status::Applied).count(), s.iter().filter(|s| s.status == Status::Skipped).count())
    }

    /// Set the In mark at timeline time `t` (clamped to `[0, duration]`).
    pub fn mark_in(&mut self, t: Micros) {
        let clamped = t.clamp(0, self.timeline().duration());
        self.in_point = Some(clamped);
        if self.out_point.is_some_and(|out| out < clamped) {
            self.out_point = None;
        }
    }

    /// Set the Out mark at timeline time `t` (clamped to `[0, duration]`).
    pub fn mark_out(&mut self, t: Micros) {
        let clamped = t.clamp(0, self.timeline().duration());
        self.out_point = Some(clamped);
        if self.in_point.is_some_and(|inp| inp > clamped) {
            self.in_point = None;
        }
    }

    /// Clear both In and Out marks (`X` / `Alt+X`).
    pub fn clear_in_out(&mut self) {
        self.in_point = None;
        self.out_point = None;
    }

    /// Step J/K/L shuttle forward (`L`: 1 -> 2 -> 4).
    pub fn shuttle_forward(&mut self) -> i8 {
        self.shuttle_rate = match self.shuttle_rate {
            1 => 2,
            2 | 4 => 4,
            _ => 1,
        };
        self.shuttle_rate
    }

    /// Step J/K/L shuttle backward (`J`: -1 -> -2 -> -4).
    pub fn shuttle_reverse(&mut self) -> i8 {
        self.shuttle_rate = match self.shuttle_rate {
            -1 => -2,
            -2 | -4 => -4,
            _ => -1,
        };
        self.shuttle_rate
    }

    /// Pause J/K/L shuttle (`K` resets speed to `0`).
    pub fn shuttle_pause(&mut self) {
        self.shuttle_rate = 0;
    }

    /// Toggle standard `1x` forward playback and pause (`Space` or Play button).
    pub fn toggle_play(&mut self) -> i8 {
        if self.shuttle_rate == 0 {
            self.shuttle_rate = 1;
        } else {
            self.shuttle_rate = 0;
        }
        self.shuttle_rate
    }

    /// Toggle `muted` on track `track_idx` and commit to undo history.
    pub fn toggle_track_muted(&mut self, track_idx: usize) -> bool {
        let mut next = self.timeline().clone();
        let Some(track) = next.tracks.get_mut(track_idx) else {
            return false;
        };
        track.muted = !track.muted;
        let muted = track.muted;
        let summary = if muted {
            format!("Mute {}", track.name)
        } else {
            format!("Unmute {}", track.name)
        };
        self.history.commit(&summary, next);
        muted
    }

    /// Toggle `enabled` on all clips of track `track_idx` (video `eye` switch).
    pub fn toggle_track_enabled(&mut self, track_idx: usize) -> Result<bool, EditError> {
        let tl = self.timeline();
        let Some(track) = tl.tracks.get(track_idx) else {
            return Ok(false);
        };
        let Some(first) = track.clips.first() else {
            return Ok(false);
        };
        let target = !first.enabled;
        let ops: Vec<Op> = track
            .clips
            .iter()
            .map(|c| Op::SetEnabled { clip: c.id, enabled: target })
            .collect();
        let next = tl.apply_all(&ops)?;
        let summary = if target {
            format!("Show {}", track.name)
        } else {
            format!("Hide {}", track.name)
        };
        self.history.commit(&summary, next);
        Ok(target)
    }

    /// Split all clips spanning `at` across video and audio tracks and commit `"Blade cut"`.
    pub fn blade_at(&mut self, at: Micros) -> Result<bool, EditError> {
        let tl = self.timeline();
        let ops: Vec<Op> = tl
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.at < at && at < c.end())
            .map(|c| Op::Split { clip: c.id, at })
            .collect();
        if ops.is_empty() {
            return Ok(false);
        }
        let next = tl.apply_all(&ops)?;
        self.history.commit("Blade cut", next);
        Ok(true)
    }

    /// Toggle enabled state (`V` / `Shift+V` in FCP) for all clips under `at`.
    pub fn toggle_clip_enabled_at(&mut self, at: Micros) -> Result<bool, EditError> {
        let tl = self.timeline();
        let clips: Vec<_> = tl
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.at <= at && at < c.end())
            .collect();
        let Some(first) = clips.first() else {
            return Ok(false);
        };
        let target = !first.enabled;
        let ops: Vec<Op> = clips
            .into_iter()
            .map(|c| Op::SetEnabled { clip: c.id, enabled: target })
            .collect();
        let next = tl.apply_all(&ops)?;
        let summary = if target { "Enable clip" } else { "Disable clip" };
        self.history.commit(summary, next);
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
pub mod multicam;
pub mod beat_voice;
pub mod hdr_log;
