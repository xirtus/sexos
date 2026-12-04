// SPDX-License-Identifier: GPL-3.0-only
//! Splicy <-> Moan `SXST` v1 Multi-Track Audio Stem Exchange & Round-Trip Linker.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` implementation:
//! - **SXST v1 Binary Manifest Codec** ([`StemPack::encode_sxst`] / [`StemPack::decode_sxst`]):
//!   serializes and verifies multi-track audio stem exchange manifests with a trailing
//!   FIPS 180-4 SHA-256 integrity digest.
//! - **Sample-Accurate SMPTE Timecode** ([`SmpteTimecode`]): converts between 64-bit sample
//!   offsets and SMPTE `HH:MM:SS:FF` / drop-frame `HH:MM:SS;FF` + subframe sample residuals
//!   with zero cumulative drift across integer and NTSC fractional frame rates.
//! - **Loudness Targets** ([`LoudnessTarget`]): supports YouTube (`-14.0 LUFS`), Broadcast
//!   EBU R128 (`-23.0 LUFS`), and custom loudness/true-peak targets.
//! - **Non-Destructive Timeline Re-Link** ([`relink_mastered_stems`]): verifies sample-rate
//!   and duration match on mastered stems returned from Moan, guards against duration drift,
//!   preserves original clips on muted backup tracks, and emits a structured [`RelinkReport`].

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::audio_duck::{DEFAULT_TRUE_PEAK_CEILING_DBTP, YOUTUBE_TARGET_LUFS};
use crate::smart_ingest::{format_sha256_hex, sha256};
use crate::timeline_edit::{ClipId, EditTrackKind, MagneticTimeline, TimelineClip, TrackId};

/// 4-byte magic header for Splicy <-> Moan audio stem exchange manifests (`"SXST"`).
pub const SXST_MAGIC: [u8; 4] = *b"SXST";
/// Current binary manifest version.
pub const SXST_VERSION: u16 = 1;
/// Standard YouTube / streaming integrated loudness target (`-14.0 LUFS`).
pub const LOUDNESS_YOUTUBE_LUFS: f32 = YOUTUBE_TARGET_LUFS;
/// Standard EBU R128 / ITU-R BS.1770-4 Broadcast integrated loudness target (`-23.0 LUFS`).
pub const LOUDNESS_BROADCAST_LUFS: f32 = -23.0;
/// Default true-peak ceiling (`-1.0 dBTP`).
pub const DEFAULT_STEM_TRUE_PEAK_DBTP: f32 = DEFAULT_TRUE_PEAK_CEILING_DBTP;
/// Default project audio sample rate (`48 kHz`).
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;

const FLAG_DROP_FRAME: u16 = 1 << 0;
const STEM_FLAG_MASTERED_BY_MOAN: u8 = 1 << 0;
const STEM_FLAG_HAS_LUFS: u8 = 1 << 1;
const STEM_FLAG_HAS_TRUE_PEAK: u8 = 1 << 2;

/// Errors produced during `SXST` encoding, decoding, export, or relinking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StemRoundTripError {
    InvalidMagic,
    UnsupportedVersion(u16),
    TruncatedPayload,
    IntegrityCheckFailed,
    InvalidUtf8,
    InvalidTrackKind(u8),
    InvalidLoudnessTag(u8),
    InvalidSampleRate(u32),
    InvalidFrameRate { fps_num: u32, fps_den: u32 },
    TrackNotFound(TrackId),
    NotAudioTrack(TrackId),
    EmptyStemTrack(TrackId),
    EmptyStemPack,
}

/// Integrated loudness delivery target for Moan stem mastering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoudnessTarget {
    /// YouTube / web streaming (`-14.0 LUFS`, `-1.0 dBTP`).
    YouTube,
    /// Broadcast EBU R128 (`-23.0 LUFS`, `-1.0 dBTP`).
    Broadcast,
    /// User-specified target loudness and true-peak ceiling.
    Custom {
        target_lufs: f32,
        true_peak_dbtp: f32,
    },
}

impl LoudnessTarget {
    /// Returns the integrated target loudness in LUFS.
    #[inline]
    pub const fn target_lufs(self) -> f32 {
        match self {
            LoudnessTarget::YouTube => LOUDNESS_YOUTUBE_LUFS,
            LoudnessTarget::Broadcast => LOUDNESS_BROADCAST_LUFS,
            LoudnessTarget::Custom { target_lufs, .. } => target_lufs,
        }
    }

    /// Returns the maximum true-peak ceiling in dBTP.
    #[inline]
    pub const fn true_peak_dbtp(self) -> f32 {
        match self {
            LoudnessTarget::YouTube | LoudnessTarget::Broadcast => DEFAULT_STEM_TRUE_PEAK_DBTP,
            LoudnessTarget::Custom { true_peak_dbtp, .. } => true_peak_dbtp,
        }
    }

    #[inline]
    const fn to_tag(self) -> u8 {
        match self {
            LoudnessTarget::YouTube => 0,
            LoudnessTarget::Broadcast => 1,
            LoudnessTarget::Custom { .. } => 2,
        }
    }

    fn from_tag(tag: u8, target_lufs: f32, true_peak_dbtp: f32) -> Result<Self, StemRoundTripError> {
        match tag {
            0 => Ok(LoudnessTarget::YouTube),
            1 => Ok(LoudnessTarget::Broadcast),
            2 => Ok(LoudnessTarget::Custom {
                target_lufs,
                true_peak_dbtp,
            }),
            other => Err(StemRoundTripError::InvalidLoudnessTag(other)),
        }
    }
}

/// Semantic stem bus role exchanged between Splicy and Moan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StemTrackKind {
    Dialogue,
    Music,
    Sfx,
    Ambience,
    Voiceover,
}

impl StemTrackKind {
    /// Canonical lowercase bus label.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            StemTrackKind::Dialogue => "dialogue",
            StemTrackKind::Music => "music",
            StemTrackKind::Sfx => "sfx",
            StemTrackKind::Ambience => "ambience",
            StemTrackKind::Voiceover => "voiceover",
        }
    }

    #[inline]
    const fn to_tag(self) -> u8 {
        match self {
            StemTrackKind::Dialogue => 0,
            StemTrackKind::Music => 1,
            StemTrackKind::Sfx => 2,
            StemTrackKind::Ambience => 3,
            StemTrackKind::Voiceover => 4,
        }
    }

    fn from_tag(tag: u8) -> Result<Self, StemRoundTripError> {
        match tag {
            0 => Ok(StemTrackKind::Dialogue),
            1 => Ok(StemTrackKind::Music),
            2 => Ok(StemTrackKind::Sfx),
            3 => Ok(StemTrackKind::Ambience),
            4 => Ok(StemTrackKind::Voiceover),
            other => Err(StemRoundTripError::InvalidTrackKind(other)),
        }
    }

    /// Infers a stem role from a timeline audio track's display name.
    pub fn infer_from_track_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("vo") || lower.contains("voiceover") || lower.contains("narration") {
            StemTrackKind::Voiceover
        } else if lower.contains("music") || lower.contains("score") || lower.contains("bgm") {
            StemTrackKind::Music
        } else if lower.contains("sfx") || lower.contains("foley") || lower.contains("effect") {
            StemTrackKind::Sfx
        } else if lower.contains("amb") || lower.contains("atmos") || lower.contains("room") {
            StemTrackKind::Ambience
        } else {
            StemTrackKind::Dialogue
        }
    }
}

/// Sample-accurate SMPTE timecode with subframe sample residual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmpteTimecode {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    /// Exact sample residual within the current video frame for 0-sample round-trip drift.
    pub subframe_samples: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub drop_frame: bool,
}

impl SmpteTimecode {
    /// Converts a sample offset at `sample_rate_hz` into a sample-accurate SMPTE timecode.
    pub fn from_sample_offset(
        sample_offset: u64,
        sample_rate_hz: u32,
        fps_num: u32,
        fps_den: u32,
        drop_frame: bool,
    ) -> Result<Self, StemRoundTripError> {
        if sample_rate_hz == 0 {
            return Err(StemRoundTripError::InvalidSampleRate(sample_rate_hz));
        }
        if fps_num == 0 || fps_den == 0 {
            return Err(StemRoundTripError::InvalidFrameRate { fps_num, fps_den });
        }

        let nominal_fps = ((fps_num as u64 + (fps_den as u64 / 2)) / fps_den as u64).max(1);
        let sr_den = (sample_rate_hz as u128) * (fps_den as u128);
        let total_frames = ((sample_offset as u128) * (fps_num as u128)) / sr_den;
        let frame_start_sample = (total_frames * sr_den) / (fps_num as u128);
        let subframe_samples = (sample_offset as u128).saturating_sub(frame_start_sample) as u32;

        let total_frames_u64 = total_frames as u64;
        let frames = (total_frames_u64 % nominal_fps) as u8;
        let total_seconds = total_frames_u64 / nominal_fps;
        let seconds = (total_seconds % 60) as u8;
        let total_minutes = total_seconds / 60;
        let minutes = (total_minutes % 60) as u8;
        let hours = ((total_minutes / 60) % 24) as u8;

        Ok(Self {
            hours,
            minutes,
            seconds,
            frames,
            subframe_samples,
            fps_num,
            fps_den,
            drop_frame,
        })
    }

    /// Reconstructs the exact 64-bit sample offset at `sample_rate_hz`.
    pub fn to_sample_offset(&self, sample_rate_hz: u32) -> Result<u64, StemRoundTripError> {
        if sample_rate_hz == 0 {
            return Err(StemRoundTripError::InvalidSampleRate(sample_rate_hz));
        }
        if self.fps_num == 0 || self.fps_den == 0 {
            return Err(StemRoundTripError::InvalidFrameRate {
                fps_num: self.fps_num,
                fps_den: self.fps_den,
            });
        }
        let nominal_fps =
            ((self.fps_num as u64 + (self.fps_den as u64 / 2)) / self.fps_den as u64).max(1);
        let total_seconds = (self.hours as u64) * 3600
            + (self.minutes as u64) * 60
            + (self.seconds as u64);
        let total_frames = total_seconds * nominal_fps + (self.frames as u64);
        let sr_den = (sample_rate_hz as u128) * (self.fps_den as u128);
        let frame_start_sample = ((total_frames as u128) * sr_den) / (self.fps_num as u128);
        Ok((frame_start_sample as u64).saturating_add(self.subframe_samples as u64))
    }

    /// Formats the timecode as `HH:MM:SS:FF` (or `HH:MM:SS;FF` when `drop_frame` is set).
    pub fn format_smpte(&self) -> String {
        let sep = if self.drop_frame { ';' } else { ':' };
        format!(
            "{:02}:{:02}:{:02}{}{:02}",
            self.hours, self.minutes, self.seconds, sep, self.frames
        )
    }
}

/// Editorial cue / sync marker exported alongside stems so Moan sees cut points and notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemMarker {
    pub id: u32,
    pub name: String,
    pub sample_offset: u64,
    pub timecode: SmpteTimecode,
    pub note: String,
}

impl StemMarker {
    /// Creates a marker positioned at `sample_offset` with a computed SMPTE timecode.
    pub fn at_sample(
        id: u32,
        name: &str,
        note: &str,
        sample_offset: u64,
        sample_rate_hz: u32,
        fps_num: u32,
        fps_den: u32,
        drop_frame: bool,
    ) -> Result<Self, StemRoundTripError> {
        let timecode = SmpteTimecode::from_sample_offset(
            sample_offset,
            sample_rate_hz,
            fps_num,
            fps_den,
            drop_frame,
        )?;
        Ok(Self {
            id,
            name: name.to_string(),
            sample_offset,
            timecode,
            note: note.to_string(),
        })
    }
}

/// One exported (or Moan-mastered) audio stem entry inside a [`StemPack`].
#[derive(Clone, Debug, PartialEq)]
pub struct StemEntry {
    pub stem_id: u32,
    pub source_track_id: TrackId,
    pub source_clip_ids: Vec<ClipId>,
    pub kind: StemTrackKind,
    pub name: String,
    pub file_path: String,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bit_depth: u16,
    pub start_sample: u64,
    pub duration_samples: u64,
    pub start_timecode: SmpteTimecode,
    pub sha256_fingerprint: [u8; 32],
    pub measured_lufs: Option<f32>,
    pub measured_true_peak_dbtp: Option<f32>,
    pub mastered_by_moan: bool,
}

impl StemEntry {
    /// Returns the lowercase hexadecimal SHA-256 fingerprint of this stem.
    pub fn fingerprint_hex(&self) -> String {
        format_sha256_hex(&self.sha256_fingerprint)
    }
}

/// `SXST` v1 Multi-Track Audio Stem Exchange manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct StemPack {
    pub version: u16,
    pub project_name: String,
    pub pack_id: u64,
    pub sample_rate_hz: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub drop_frame: bool,
    pub loudness_target: LoudnessTarget,
    pub stems: Vec<StemEntry>,
    pub markers: Vec<StemMarker>,
}

impl StemPack {
    /// Encodes the manifest into the binary `SXST` v1 format with trailing SHA-256 integrity hash.
    pub fn encode_sxst(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256 + self.stems.len() * 128 + self.markers.len() * 64);
        out.extend_from_slice(&SXST_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        let flags = if self.drop_frame { FLAG_DROP_FRAME } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&self.pack_id.to_le_bytes());
        out.extend_from_slice(&self.sample_rate_hz.to_le_bytes());
        out.extend_from_slice(&self.fps_num.to_le_bytes());
        out.extend_from_slice(&self.fps_den.to_le_bytes());
        out.push(self.loudness_target.to_tag());
        out.extend_from_slice(&self.loudness_target.target_lufs().to_bits().to_le_bytes());
        out.extend_from_slice(&self.loudness_target.true_peak_dbtp().to_bits().to_le_bytes());
        write_str(&mut out, &self.project_name);

        out.extend_from_slice(&(self.stems.len() as u32).to_le_bytes());
        for stem in &self.stems {
            out.extend_from_slice(&stem.stem_id.to_le_bytes());
            out.extend_from_slice(&stem.source_track_id.to_le_bytes());
            out.extend_from_slice(&(stem.source_clip_ids.len() as u32).to_le_bytes());
            for &cid in &stem.source_clip_ids {
                out.extend_from_slice(&cid.to_le_bytes());
            }
            out.push(stem.kind.to_tag());
            write_str(&mut out, &stem.name);
            write_str(&mut out, &stem.file_path);
            out.extend_from_slice(&stem.sample_rate_hz.to_le_bytes());
            out.extend_from_slice(&stem.channels.to_le_bytes());
            out.extend_from_slice(&stem.bit_depth.to_le_bytes());
            out.extend_from_slice(&stem.start_sample.to_le_bytes());
            out.extend_from_slice(&stem.duration_samples.to_le_bytes());
            write_timecode(&mut out, &stem.start_timecode);
            out.extend_from_slice(&stem.sha256_fingerprint);

            let mut sflags = 0u8;
            if stem.mastered_by_moan {
                sflags |= STEM_FLAG_MASTERED_BY_MOAN;
            }
            if stem.measured_lufs.is_some() {
                sflags |= STEM_FLAG_HAS_LUFS;
            }
            if stem.measured_true_peak_dbtp.is_some() {
                sflags |= STEM_FLAG_HAS_TRUE_PEAK;
            }
            out.push(sflags);
            if let Some(lufs) = stem.measured_lufs {
                out.extend_from_slice(&lufs.to_bits().to_le_bytes());
            }
            if let Some(tp) = stem.measured_true_peak_dbtp {
                out.extend_from_slice(&tp.to_bits().to_le_bytes());
            }
        }

        out.extend_from_slice(&(self.markers.len() as u32).to_le_bytes());
        for m in &self.markers {
            out.extend_from_slice(&m.id.to_le_bytes());
            write_str(&mut out, &m.name);
            out.extend_from_slice(&m.sample_offset.to_le_bytes());
            write_timecode(&mut out, &m.timecode);
            write_str(&mut out, &m.note);
        }

        let digest = sha256(&out);
        out.extend_from_slice(&digest);
        out
    }

    /// Decodes and integrity-checks a binary `SXST` v1 manifest.
    pub fn decode_sxst(bytes: &[u8]) -> Result<Self, StemRoundTripError> {
        if bytes.len() < 4 + 2 + 32 {
            return Err(StemRoundTripError::TruncatedPayload);
        }
        let payload_len = bytes.len() - 32;
        let expected_digest = &bytes[payload_len..];
        let actual_digest = sha256(&bytes[..payload_len]);
        if actual_digest.as_slice() != expected_digest {
            return Err(StemRoundTripError::IntegrityCheckFailed);
        }

        let mut rd = ByteReader::new(&bytes[..payload_len]);
        let magic = rd.read_bytes::<4>()?;
        if magic != SXST_MAGIC {
            return Err(StemRoundTripError::InvalidMagic);
        }
        let version = rd.read_u16()?;
        if version != SXST_VERSION {
            return Err(StemRoundTripError::UnsupportedVersion(version));
        }
        let flags = rd.read_u16()?;
        let drop_frame = (flags & FLAG_DROP_FRAME) != 0;
        let pack_id = rd.read_u64()?;
        let sample_rate_hz = rd.read_u32()?;
        if sample_rate_hz == 0 {
            return Err(StemRoundTripError::InvalidSampleRate(sample_rate_hz));
        }
        let fps_num = rd.read_u32()?;
        let fps_den = rd.read_u32()?;
        if fps_num == 0 || fps_den == 0 {
            return Err(StemRoundTripError::InvalidFrameRate { fps_num, fps_den });
        }
        let loudness_tag = rd.read_u8()?;
        let target_lufs = f32::from_bits(rd.read_u32()?);
        let true_peak_dbtp = f32::from_bits(rd.read_u32()?);
        let loudness_target = LoudnessTarget::from_tag(loudness_tag, target_lufs, true_peak_dbtp)?;
        let project_name = rd.read_str()?;

        let stem_count = rd.read_u32()? as usize;
        let mut stems = Vec::with_capacity(stem_count.min(256));
        for _ in 0..stem_count {
            let stem_id = rd.read_u32()?;
            let source_track_id = rd.read_u32()?;
            let clip_count = rd.read_u32()? as usize;
            let mut source_clip_ids = Vec::with_capacity(clip_count.min(1024));
            for _ in 0..clip_count {
                source_clip_ids.push(rd.read_u64()?);
            }
            let kind = StemTrackKind::from_tag(rd.read_u8()?)?;
            let name = rd.read_str()?;
            let file_path = rd.read_str()?;
            let stem_sr = rd.read_u32()?;
            if stem_sr == 0 {
                return Err(StemRoundTripError::InvalidSampleRate(stem_sr));
            }
            let channels = rd.read_u16()?;
            let bit_depth = rd.read_u16()?;
            let start_sample = rd.read_u64()?;
            let duration_samples = rd.read_u64()?;
            let start_timecode = read_timecode(&mut rd)?;
            let sha256_fingerprint = rd.read_bytes::<32>()?;
            let sflags = rd.read_u8()?;
            let mastered_by_moan = (sflags & STEM_FLAG_MASTERED_BY_MOAN) != 0;
            let measured_lufs = if (sflags & STEM_FLAG_HAS_LUFS) != 0 {
                Some(f32::from_bits(rd.read_u32()?))
            } else {
                None
            };
            let measured_true_peak_dbtp = if (sflags & STEM_FLAG_HAS_TRUE_PEAK) != 0 {
                Some(f32::from_bits(rd.read_u32()?))
            } else {
                None
            };
            stems.push(StemEntry {
                stem_id,
                source_track_id,
                source_clip_ids,
                kind,
                name,
                file_path,
                sample_rate_hz: stem_sr,
                channels,
                bit_depth,
                start_sample,
                duration_samples,
                start_timecode,
                sha256_fingerprint,
                measured_lufs,
                measured_true_peak_dbtp,
                mastered_by_moan,
            });
        }

        let marker_count = rd.read_u32()? as usize;
        let mut markers = Vec::with_capacity(marker_count.min(1024));
        for _ in 0..marker_count {
            let id = rd.read_u32()?;
            let name = rd.read_str()?;
            let sample_offset = rd.read_u64()?;
            let timecode = read_timecode(&mut rd)?;
            let note = rd.read_str()?;
            markers.push(StemMarker {
                id,
                name,
                sample_offset,
                timecode,
                note,
            });
        }

        Ok(Self {
            version,
            project_name,
            pack_id,
            sample_rate_hz,
            fps_num,
            fps_den,
            drop_frame,
            loudness_target,
            stems,
            markers,
        })
    }
}

/// Descriptor for one audio track on a [`MagneticTimeline`] to export as a stem.
#[derive(Clone, Debug)]
pub struct TimelineStemExportSpec<'a> {
    pub track_id: TrackId,
    pub kind: StemTrackKind,
    pub export_path: String,
    pub channels: u16,
    pub bit_depth: u16,
    /// Rendered stem PCM bytes hashed with SHA-256 to fingerprint the exported audio.
    pub pcm_bytes: &'a [u8],
    pub measured_lufs: Option<f32>,
    pub measured_true_peak_dbtp: Option<f32>,
}

/// Converts a timeline frame index to an exact sample offset at `sample_rate_hz`.
#[inline]
pub fn frames_to_samples(frames: u64, sample_rate_hz: u32, fps_num: u32, fps_den: u32) -> u64 {
    let num = (frames as u128) * (sample_rate_hz as u128) * (fps_den as u128);
    (num / (fps_num.max(1) as u128)) as u64
}

/// Converts a sample count back to whole timeline frames (rounding to nearest frame).
#[inline]
pub fn samples_to_frames(samples: u64, sample_rate_hz: u32, fps_num: u32, fps_den: u32) -> u64 {
    let den = (sample_rate_hz.max(1) as u128) * (fps_den.max(1) as u128);
    let num = (samples as u128) * (fps_num as u128) + (den / 2);
    (num / den) as u64
}

/// Exports selected audio tracks from a Splicy [`MagneticTimeline`] into an `SXST` v1 [`StemPack`].
pub fn export_timeline_stems(
    timeline: &MagneticTimeline,
    project_name: &str,
    pack_id: u64,
    sample_rate_hz: u32,
    drop_frame: bool,
    loudness_target: LoudnessTarget,
    specs: &[TimelineStemExportSpec<'_>],
    markers: Vec<StemMarker>,
) -> Result<StemPack, StemRoundTripError> {
    if sample_rate_hz == 0 {
        return Err(StemRoundTripError::InvalidSampleRate(sample_rate_hz));
    }
    if timeline.fps_num == 0 || timeline.fps_den == 0 {
        return Err(StemRoundTripError::InvalidFrameRate {
            fps_num: timeline.fps_num,
            fps_den: timeline.fps_den,
        });
    }
    if specs.is_empty() {
        return Err(StemRoundTripError::EmptyStemPack);
    }

    let mut stems = Vec::with_capacity(specs.len());
    for (idx, spec) in specs.iter().enumerate() {
        let track = timeline
            .tracks
            .iter()
            .find(|t| t.id == spec.track_id)
            .ok_or(StemRoundTripError::TrackNotFound(spec.track_id))?;
        if track.kind != EditTrackKind::Audio {
            return Err(StemRoundTripError::NotAudioTrack(spec.track_id));
        }
        if track.clips.is_empty() {
            return Err(StemRoundTripError::EmptyStemTrack(spec.track_id));
        }

        let start_frame = track
            .clips
            .iter()
            .map(|c| c.timeline_start)
            .min()
            .unwrap_or(0);
        let end_frame = track
            .clips
            .iter()
            .map(TimelineClip::timeline_end)
            .max()
            .unwrap_or(start_frame);
        let duration_frames = end_frame.saturating_sub(start_frame);

        let start_sample = frames_to_samples(
            start_frame,
            sample_rate_hz,
            timeline.fps_num,
            timeline.fps_den,
        );
        let duration_samples = frames_to_samples(
            duration_frames,
            sample_rate_hz,
            timeline.fps_num,
            timeline.fps_den,
        );
        let start_timecode = SmpteTimecode::from_sample_offset(
            start_sample,
            sample_rate_hz,
            timeline.fps_num,
            timeline.fps_den,
            drop_frame,
        )?;
        let fingerprint = sha256(spec.pcm_bytes);
        let clip_ids: Vec<ClipId> = track.clips.iter().map(|c| c.id).collect();

        stems.push(StemEntry {
            stem_id: (idx as u32) + 1,
            source_track_id: track.id,
            source_clip_ids: clip_ids,
            kind: spec.kind,
            name: track.name.clone(),
            file_path: spec.export_path.clone(),
            sample_rate_hz,
            channels: spec.channels.max(1),
            bit_depth: spec.bit_depth.max(16),
            start_sample,
            duration_samples,
            start_timecode,
            sha256_fingerprint: fingerprint,
            measured_lufs: spec.measured_lufs,
            measured_true_peak_dbtp: spec.measured_true_peak_dbtp,
            mastered_by_moan: false,
        });
    }

    Ok(StemPack {
        version: SXST_VERSION,
        project_name: project_name.to_string(),
        pack_id,
        sample_rate_hz,
        fps_num: timeline.fps_num,
        fps_den: timeline.fps_den,
        drop_frame,
        loudness_target,
        stems,
        markers,
    })
}

/// Mastered stem payload returned from Moan for re-linking onto the Splicy timeline.
#[derive(Clone, Debug)]
pub struct MasteredStemReturn {
    pub stem_id: u32,
    pub mastered_path: String,
    pub mastered_media_id: u32,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub duration_samples: u64,
    pub sha256_fingerprint: [u8; 32],
    pub measured_lufs: Option<f32>,
    pub measured_true_peak_dbtp: Option<f32>,
}

impl MasteredStemReturn {
    /// Builds a mastered return descriptor, computing its SHA-256 fingerprint from `pcm_bytes`.
    pub fn from_pcm(
        stem_id: u32,
        mastered_path: &str,
        mastered_media_id: u32,
        sample_rate_hz: u32,
        channels: u16,
        duration_samples: u64,
        pcm_bytes: &[u8],
        measured_lufs: Option<f32>,
        measured_true_peak_dbtp: Option<f32>,
    ) -> Self {
        Self {
            stem_id,
            mastered_path: mastered_path.to_string(),
            mastered_media_id,
            sample_rate_hz,
            channels,
            duration_samples,
            sha256_fingerprint: sha256(pcm_bytes),
            measured_lufs,
            measured_true_peak_dbtp,
        }
    }
}

/// Guardrails governing non-destructive re-linking of mastered stems.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelinkPolicy {
    /// Maximum allowed sample difference between exported and mastered stem durations.
    pub max_duration_drift_samples: u64,
    /// When `false` (default), duration mismatch rejects the stem instead of linking it.
    /// When `true`, emits a warning and links the stem clamped/matched to its returned duration.
    pub allow_duration_mismatch_with_warning: bool,
    /// Allowed deviation in LU from the pack's [`LoudnessTarget`] before emitting a warning.
    pub loudness_tolerance_lu: f32,
}

impl Default for RelinkPolicy {
    fn default() -> Self {
        Self {
            max_duration_drift_samples: 0,
            allow_duration_mismatch_with_warning: false,
            loudness_tolerance_lu: 1.0,
        }
    }
}

/// Preserved backup of original unmastered clips on the timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupClipRecord {
    pub stem_id: u32,
    pub original_track_id: TrackId,
    pub original_was_muted: bool,
    pub original_clips: Vec<TimelineClip>,
    pub original_sha256: [u8; 32],
}

/// Warning emitted during mastered stem verification and re-linking.
#[derive(Clone, Debug, PartialEq)]
pub enum RelinkWarning {
    DurationMismatch {
        stem_id: u32,
        expected_samples: u64,
        actual_samples: u64,
        delta_samples: u64,
    },
    SampleRateMismatch {
        stem_id: u32,
        expected_hz: u32,
        actual_hz: u32,
    },
    LoudnessOutOfTolerance {
        stem_id: u32,
        target_lufs: f32,
        measured_lufs: f32,
    },
    UnchangedFingerprint {
        stem_id: u32,
    },
    MissingMasteredStem {
        stem_id: u32,
    },
}

/// Per-stem outcome of [`relink_mastered_stems`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelinkStatus {
    Relinked,
    RejectedDurationMismatch,
    RejectedSampleRateMismatch,
    SkippedMissing,
}

/// Detailed result for a single stem in a [`RelinkReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemRelinkOutcome {
    pub stem_id: u32,
    pub status: RelinkStatus,
    pub backup_track_id: TrackId,
    pub mastered_track_id: Option<TrackId>,
    pub mastered_clip_id: Option<ClipId>,
    pub mastered_sha256: Option<[u8; 32]>,
}

/// Summary report returned after non-destructively re-linking mastered Moan stems.
#[derive(Clone, Debug, PartialEq)]
pub struct RelinkReport {
    pub pack_id: u64,
    pub relinked_count: usize,
    pub rejected_count: usize,
    pub skipped_count: usize,
    pub outcomes: Vec<StemRelinkOutcome>,
    pub backups: Vec<BackupClipRecord>,
    pub warnings: Vec<RelinkWarning>,
}

impl RelinkReport {
    /// Returns `true` if any warning was emitted.
    #[inline]
    pub fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// Returns `true` if any stem was rejected by sample-rate or duration guardrails.
    #[inline]
    pub fn has_rejections(&self) -> bool {
        self.rejected_count > 0
    }

    /// Returns `true` if every stem in the pack was re-linked cleanly with zero rejections/skips.
    #[inline]
    pub fn all_relinked(&self) -> bool {
        self.rejected_count == 0 && self.skipped_count == 0 && self.relinked_count == self.outcomes.len()
    }
}

/// Non-destructively re-links mastered stems returned from Moan back onto `timeline`.
///
/// For each verified stem:
/// 1. Snapshots the original clips into [`RelinkReport::backups`].
/// 2. Preserves the original track and all its clips untouched, muting it as a backup track.
/// 3. Adds a new active audio track `"{name} [Mastered]"` containing the mastered stem clip
///    aligned to the exact exported start timecode.
///
/// Any stem failing sample-rate or strict duration checks is rejected without modifying its
/// original track.
pub fn relink_mastered_stems(
    timeline: &mut MagneticTimeline,
    exported: &StemPack,
    returns: &[MasteredStemReturn],
    policy: &RelinkPolicy,
) -> Result<RelinkReport, StemRoundTripError> {
    let mut report = RelinkReport {
        pack_id: exported.pack_id,
        relinked_count: 0,
        rejected_count: 0,
        skipped_count: 0,
        outcomes: Vec::with_capacity(exported.stems.len()),
        backups: Vec::new(),
        warnings: Vec::new(),
    };

    for stem in &exported.stems {
        let Some(ret) = returns.iter().find(|r| r.stem_id == stem.stem_id) else {
            report.skipped_count += 1;
            report
                .warnings
                .push(RelinkWarning::MissingMasteredStem { stem_id: stem.stem_id });
            report.outcomes.push(StemRelinkOutcome {
                stem_id: stem.stem_id,
                status: RelinkStatus::SkippedMissing,
                backup_track_id: stem.source_track_id,
                mastered_track_id: None,
                mastered_clip_id: None,
                mastered_sha256: None,
            });
            continue;
        };

        if ret.sample_rate_hz != stem.sample_rate_hz {
            report.rejected_count += 1;
            report.warnings.push(RelinkWarning::SampleRateMismatch {
                stem_id: stem.stem_id,
                expected_hz: stem.sample_rate_hz,
                actual_hz: ret.sample_rate_hz,
            });
            report.outcomes.push(StemRelinkOutcome {
                stem_id: stem.stem_id,
                status: RelinkStatus::RejectedSampleRateMismatch,
                backup_track_id: stem.source_track_id,
                mastered_track_id: None,
                mastered_clip_id: None,
                mastered_sha256: None,
            });
            continue;
        }

        let delta_samples = ret.duration_samples.abs_diff(stem.duration_samples);
        if delta_samples > policy.max_duration_drift_samples {
            report.warnings.push(RelinkWarning::DurationMismatch {
                stem_id: stem.stem_id,
                expected_samples: stem.duration_samples,
                actual_samples: ret.duration_samples,
                delta_samples,
            });
            if !policy.allow_duration_mismatch_with_warning {
                report.rejected_count += 1;
                report.outcomes.push(StemRelinkOutcome {
                    stem_id: stem.stem_id,
                    status: RelinkStatus::RejectedDurationMismatch,
                    backup_track_id: stem.source_track_id,
                    mastered_track_id: None,
                    mastered_clip_id: None,
                    mastered_sha256: None,
                });
                continue;
            }
        }

        if let Some(measured_lufs) = ret.measured_lufs {
            let target = exported.loudness_target.target_lufs();
            if abs_f32(measured_lufs - target) > policy.loudness_tolerance_lu {
                report.warnings.push(RelinkWarning::LoudnessOutOfTolerance {
                    stem_id: stem.stem_id,
                    target_lufs: target,
                    measured_lufs,
                });
            }
        }

        if ret.sha256_fingerprint == stem.sha256_fingerprint {
            report
                .warnings
                .push(RelinkWarning::UnchangedFingerprint { stem_id: stem.stem_id });
        }

        let orig_track_idx = timeline
            .tracks
            .iter()
            .position(|t| t.id == stem.source_track_id)
            .ok_or(StemRoundTripError::TrackNotFound(stem.source_track_id))?;

        let original_was_muted = timeline.tracks[orig_track_idx].muted;
        let original_clips = timeline.tracks[orig_track_idx].clips.clone();
        // Preserve original clips non-destructively by muting the original backup track.
        timeline.tracks[orig_track_idx].muted = true;

        let mastered_track_name = format!("{} [Mastered]", stem.name);
        let mastered_track_id =
            timeline.add_track(EditTrackKind::Audio, &mastered_track_name, false);

        let start_frame = samples_to_frames(
            stem.start_sample,
            stem.sample_rate_hz,
            exported.fps_num,
            exported.fps_den,
        );
        let duration_frames = samples_to_frames(
            ret.duration_samples,
            ret.sample_rate_hz,
            exported.fps_num,
            exported.fps_den,
        )
        .max(1);

        let clip_id = timeline
            .add_clip(
                mastered_track_id,
                ret.mastered_media_id,
                start_frame,
                0,
                duration_frames,
                duration_frames,
                None,
            )
            .map_err(|_| StemRoundTripError::TrackNotFound(mastered_track_id))?;

        report.backups.push(BackupClipRecord {
            stem_id: stem.stem_id,
            original_track_id: stem.source_track_id,
            original_was_muted,
            original_clips,
            original_sha256: stem.sha256_fingerprint,
        });
        report.relinked_count += 1;
        report.outcomes.push(StemRelinkOutcome {
            stem_id: stem.stem_id,
            status: RelinkStatus::Relinked,
            backup_track_id: stem.source_track_id,
            mastered_track_id: Some(mastered_track_id),
            mastered_clip_id: Some(clip_id),
            mastered_sha256: Some(ret.sha256_fingerprint),
        });
    }

    Ok(report)
}

/// Reverts a previous [`relink_mastered_stems`] operation, restoring original track mute states
/// and muting the mastered tracks for non-destructive A/B comparison or rollback.
pub fn revert_relink(timeline: &mut MagneticTimeline, report: &RelinkReport) {
    for backup in &report.backups {
        if let Some(orig) = timeline
            .tracks
            .iter_mut()
            .find(|t| t.id == backup.original_track_id)
        {
            orig.muted = backup.original_was_muted;
        }
    }
    for outcome in &report.outcomes {
        if let Some(mid) = outcome.mastered_track_id {
            if let Some(mt) = timeline.tracks.iter_mut().find(|t| t.id == mid) {
                mt.muted = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal binary codec helpers
// ---------------------------------------------------------------------------

#[inline]
const fn abs_f32(v: f32) -> f32 {
    f32::from_bits(v.to_bits() & 0x7fff_ffff)
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn write_timecode(out: &mut Vec<u8>, tc: &SmpteTimecode) {
    out.push(tc.hours);
    out.push(tc.minutes);
    out.push(tc.seconds);
    out.push(tc.frames);
    out.extend_from_slice(&tc.subframe_samples.to_le_bytes());
    out.extend_from_slice(&tc.fps_num.to_le_bytes());
    out.extend_from_slice(&tc.fps_den.to_le_bytes());
    out.push(u8::from(tc.drop_frame));
}

fn read_timecode(rd: &mut ByteReader<'_>) -> Result<SmpteTimecode, StemRoundTripError> {
    let hours = rd.read_u8()?;
    let minutes = rd.read_u8()?;
    let seconds = rd.read_u8()?;
    let frames = rd.read_u8()?;
    let subframe_samples = rd.read_u32()?;
    let fps_num = rd.read_u32()?;
    let fps_den = rd.read_u32()?;
    if fps_num == 0 || fps_den == 0 {
        return Err(StemRoundTripError::InvalidFrameRate { fps_num, fps_den });
    }
    let drop_frame = rd.read_u8()? != 0;
    Ok(SmpteTimecode {
        hours,
        minutes,
        seconds,
        frames,
        subframe_samples,
        fps_num,
        fps_den,
        drop_frame,
    })
}

struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_bytes<const N: usize>(&mut self) -> Result<[u8; N], StemRoundTripError> {
        let end = self
            .pos
            .checked_add(N)
            .ok_or(StemRoundTripError::TruncatedPayload)?;
        if end > self.buf.len() {
            return Err(StemRoundTripError::TruncatedPayload);
        }
        let mut arr = [0u8; N];
        arr.copy_from_slice(&self.buf[self.pos..end]);
        self.pos = end;
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, StemRoundTripError> {
        Ok(self.read_bytes::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, StemRoundTripError> {
        Ok(u16::from_le_bytes(self.read_bytes::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, StemRoundTripError> {
        Ok(u32::from_le_bytes(self.read_bytes::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, StemRoundTripError> {
        Ok(u64::from_le_bytes(self.read_bytes::<8>()?))
    }

    fn read_str(&mut self) -> Result<String, StemRoundTripError> {
        let len = self.read_u32()? as usize;
        let end = self
            .pos
            .checked_add(len)
            .ok_or(StemRoundTripError::TruncatedPayload)?;
        if end > self.buf.len() {
            return Err(StemRoundTripError::TruncatedPayload);
        }
        let s = core::str::from_utf8(&self.buf[self.pos..end])
            .map_err(|_| StemRoundTripError::InvalidUtf8)?;
        self.pos = end;
        Ok(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn build_demo_timeline() -> (MagneticTimeline, TrackId, TrackId) {
        let mut tl = MagneticTimeline::new(30, 1);
        let dlg = tl.add_track(EditTrackKind::Audio, "Dialogue A1", false);
        let mus = tl.add_track(EditTrackKind::Audio, "Music Bed A2", false);
        // 30 fps: 300 frames = 10 seconds = 480_000 samples @ 48 kHz
        tl.add_clip(dlg, 101, 30, 0, 300, 600, None).unwrap();
        tl.add_clip(mus, 102, 0, 0, 360, 600, None).unwrap();
        (tl, dlg, mus)
    }

    #[test]
    fn smpte_timecode_is_sample_accurate_across_integer_and_ntsc_rates() {
        let rates = [
            (48_000u32, 30u32, 1u32, false),
            (48_000, 24, 1, false),
            (48_000, 30_000, 1001, true),
            (44_100, 25, 1, false),
        ];
        let offsets = [0u64, 1, 799, 1_600, 48_000, 172_800_123];
        for (sr, num, den, df) in rates {
            for &sample in &offsets {
                let tc = SmpteTimecode::from_sample_offset(sample, sr, num, den, df).unwrap();
                let roundtrip = tc.to_sample_offset(sr).unwrap();
                assert_eq!(roundtrip, sample, "drift at sr={sr} fps={num}/{den} sample={sample}");
            }
        }
        let tc = SmpteTimecode::from_sample_offset(48_000 * 65, 48_000, 30, 1, false).unwrap();
        assert_eq!(tc.format_smpte(), "00:01:05:00");
        let tc_df = SmpteTimecode::from_sample_offset(48_000, 48_000, 30_000, 1001, true).unwrap();
        assert!(tc_df.format_smpte().contains(';'));
    }

    #[test]
    fn sxst_stem_export_encode_decode_and_nondestructive_relink_round_trip() {
        let (mut tl, dlg_track, mus_track) = build_demo_timeline();
        let dlg_pcm = vec![0x11u8; 4096];
        let mus_pcm = vec![0x22u8; 4096];

        let marker = StemMarker::at_sample(
            1,
            "Intro Hit",
            "Duck music -6 dB under intro",
            48_000,
            48_000,
            30,
            1,
            false,
        )
        .unwrap();

        let pack = export_timeline_stems(
            &tl,
            "Episode 17 Cut",
            0x517_0001,
            48_000,
            false,
            LoudnessTarget::YouTube,
            &[
                TimelineStemExportSpec {
                    track_id: dlg_track,
                    kind: StemTrackKind::Dialogue,
                    export_path: "stems/dialogue_raw.wav".to_string(),
                    channels: 1,
                    bit_depth: 24,
                    pcm_bytes: &dlg_pcm,
                    measured_lufs: Some(-19.5),
                    measured_true_peak_dbtp: Some(-3.2),
                },
                TimelineStemExportSpec {
                    track_id: mus_track,
                    kind: StemTrackKind::Music,
                    export_path: "stems/music_raw.wav".to_string(),
                    channels: 2,
                    bit_depth: 24,
                    pcm_bytes: &mus_pcm,
                    measured_lufs: Some(-16.0),
                    measured_true_peak_dbtp: Some(-2.0),
                },
            ],
            vec![marker],
        )
        .unwrap();

        assert_eq!(pack.loudness_target.target_lufs(), -14.0);
        assert_eq!(pack.stems.len(), 2);
        assert_eq!(pack.stems[0].start_sample, 48_000);
        assert_eq!(pack.stems[0].duration_samples, 480_000);
        assert_eq!(pack.stems[0].start_timecode.format_smpte(), "00:00:01:00");

        // Binary SXST v1 encode -> decode round-trip + corruption detection.
        let encoded = pack.encode_sxst();
        assert_eq!(&encoded[0..4], b"SXST");
        let decoded = StemPack::decode_sxst(&encoded).unwrap();
        assert_eq!(decoded, pack);

        let mut tampered = encoded.clone();
        tampered[20] ^= 0xFF;
        assert_eq!(
            StemPack::decode_sxst(&tampered),
            Err(StemRoundTripError::IntegrityCheckFailed)
        );

        // Simulate Moan returning mastered stems with matching sample rate & duration.
        let mastered_dlg_pcm = vec![0x99u8; 4096];
        let mastered_mus_pcm = vec![0x88u8; 4096];
        let returns = vec![
            MasteredStemReturn::from_pcm(
                1,
                "stems/dialogue_mastered.wav",
                501,
                48_000,
                1,
                decoded.stems[0].duration_samples,
                &mastered_dlg_pcm,
                Some(-14.1),
                Some(-1.2),
            ),
            MasteredStemReturn::from_pcm(
                2,
                "stems/music_mastered.wav",
                502,
                48_000,
                2,
                decoded.stems[1].duration_samples,
                &mastered_mus_pcm,
                Some(-14.0),
                Some(-1.1),
            ),
        ];

        let report =
            relink_mastered_stems(&mut tl, &decoded, &returns, &RelinkPolicy::default()).unwrap();
        assert!(report.all_relinked());
        assert!(!report.has_warnings());
        assert_eq!(report.relinked_count, 2);
        assert_eq!(report.backups.len(), 2);

        // Original tracks are preserved with their original clips intact and muted as backups.
        let orig_dlg = tl.tracks.iter().find(|t| t.id == dlg_track).unwrap();
        assert!(orig_dlg.muted);
        assert_eq!(orig_dlg.clips.len(), 1);
        assert_eq!(orig_dlg.clips[0].media_id, 101);

        // New active mastered tracks exist at the exact exported timeline offset.
        let mastered_id = report.outcomes[0].mastered_track_id.unwrap();
        let mastered_track = tl.tracks.iter().find(|t| t.id == mastered_id).unwrap();
        assert!(!mastered_track.muted);
        assert_eq!(mastered_track.clips[0].media_id, 501);
        assert_eq!(mastered_track.clips[0].timeline_start, 30);
        assert_eq!(mastered_track.clips[0].duration(), 300);

        // Non-destructive revert restores original unmuted state and mutes mastered tracks.
        revert_relink(&mut tl, &report);
        assert!(!tl.tracks.iter().find(|t| t.id == dlg_track).unwrap().muted);
        assert!(tl.tracks.iter().find(|t| t.id == mastered_id).unwrap().muted);
    }

    #[test]
    fn duration_and_sample_rate_mismatch_guards_protect_timeline_and_emit_warnings() {
        let (mut tl, dlg_track, mus_track) = build_demo_timeline();
        let pack = export_timeline_stems(
            &tl,
            "Broadcast Spot",
            0x517_0002,
            48_000,
            false,
            LoudnessTarget::Broadcast,
            &[
                TimelineStemExportSpec {
                    track_id: dlg_track,
                    kind: StemTrackKind::Voiceover,
                    export_path: "stems/vo_raw.wav".to_string(),
                    channels: 1,
                    bit_depth: 24,
                    pcm_bytes: &[1, 2, 3, 4],
                    measured_lufs: Some(-24.0),
                    measured_true_peak_dbtp: Some(-2.0),
                },
                TimelineStemExportSpec {
                    track_id: mus_track,
                    kind: StemTrackKind::Ambience,
                    export_path: "stems/amb_raw.wav".to_string(),
                    channels: 2,
                    bit_depth: 24,
                    pcm_bytes: &[5, 6, 7, 8],
                    measured_lufs: Some(-26.0),
                    measured_true_peak_dbtp: Some(-3.0),
                },
            ],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(pack.loudness_target.target_lufs(), -23.0);

        let returns = vec![
            // Stem 1: duration off by 2400 samples (50 ms)
            MasteredStemReturn::from_pcm(
                1,
                "stems/vo_mastered.wav",
                601,
                48_000,
                1,
                pack.stems[0].duration_samples + 2_400,
                &[9, 9, 9, 9],
                Some(-23.0),
                Some(-1.5),
            ),
            // Stem 2: wrong sample rate (44.1 kHz instead of 48 kHz)
            MasteredStemReturn::from_pcm(
                2,
                "stems/amb_mastered.wav",
                602,
                44_100,
                2,
                pack.stems[1].duration_samples,
                &[8, 8, 8, 8],
                Some(-23.0),
                Some(-1.5),
            ),
        ];

        // Strict policy rejects both mismatches and leaves original tracks untouched & unmuted.
        let strict_report =
            relink_mastered_stems(&mut tl, &pack, &returns, &RelinkPolicy::default()).unwrap();
        assert_eq!(strict_report.relinked_count, 0);
        assert_eq!(strict_report.rejected_count, 2);
        assert_eq!(
            strict_report.outcomes[0].status,
            RelinkStatus::RejectedDurationMismatch
        );
        assert_eq!(
            strict_report.outcomes[1].status,
            RelinkStatus::RejectedSampleRateMismatch
        );
        assert!(strict_report.warnings.iter().any(|w| matches!(
            w,
            RelinkWarning::DurationMismatch {
                stem_id: 1,
                delta_samples: 2_400,
                ..
            }
        )));
        assert!(strict_report.warnings.iter().any(|w| matches!(
            w,
            RelinkWarning::SampleRateMismatch {
                stem_id: 2,
                expected_hz: 48_000,
                actual_hz: 44_100,
            }
        )));
        assert_eq!(tl.tracks.len(), 2);
        assert!(!tl.tracks[0].muted);
        assert!(!tl.tracks[1].muted);

        // Permissive duration policy warns on stem 1 and links it, while still rejecting sample-rate mismatch on stem 2.
        let permissive = RelinkPolicy {
            max_duration_drift_samples: 0,
            allow_duration_mismatch_with_warning: true,
            loudness_tolerance_lu: 1.0,
        };
        let warn_report = relink_mastered_stems(&mut tl, &pack, &returns, &permissive).unwrap();
        assert_eq!(warn_report.relinked_count, 1);
        assert_eq!(warn_report.rejected_count, 1);
        assert_eq!(warn_report.outcomes[0].status, RelinkStatus::Relinked);
        assert_eq!(
            warn_report.outcomes[1].status,
            RelinkStatus::RejectedSampleRateMismatch
        );
        assert!(warn_report.warnings.iter().any(|w| matches!(
            w,
            RelinkWarning::DurationMismatch { stem_id: 1, .. }
        )));
    }
}
