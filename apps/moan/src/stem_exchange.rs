// SPDX-License-Identifier: GPL-3.0-only
//! `SXST` v1 Splicy <-> Moan Stem-Pack Importer, Loudness-Normalized Masterer & Exporter.
//!
//! Pure-Rust `#![no_std]` + `alloc` implementation that:
//! - Decodes and encodes `SXST` v1 multi-stem packages exchanged with Splicy.
//! - Measures integrated loudness (LUFS) and 4x oversampled true-peak (dBTP) using
//!   [`crate::spectral_fft::LufsMeter`] (ITU-R BS.1770-4).
//! - Applies integrated loudness gain normalization targeting [`LoudnessStandard`]
//!   (`YouTubeNeg14`, `BroadcastNeg23`, `AppleNeg16`, or `Custom(f32)`) followed by a
//!   stereo-linked ceiling limiter and 4x true-peak verification pass.
//! - Preserves exact SMPTE [`SmpteTimecode`], [`FrameRate`], sample rate, and
//!   [`TimelineMarker`] entries verbatim for zero-friction return to Splicy.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::smpte_sync::{FrameRate, SmpteTimecode};
use crate::spectral_fft::{exp2_f64, exp_f64, log10_f64, LufsMeter, LufsReading, SILENCE_DB};

/// 4-byte magic header for `SXST` stem exchange packages.
pub const SXST_MAGIC: [u8; 4] = *b"SXST";

/// Supported `SXST` container version.
pub const SXST_VERSION: u16 = 1;

/// Flag bit indicating the `SXST` payload contains a mastered mix.
pub const SXST_FLAG_MASTERED: u16 = 1 << 0;

/// Flag bit indicating integrated loudness normalization was applied.
pub const SXST_FLAG_LOUDNESS_NORMALIZED: u16 = 1 << 1;

/// Default true-peak ceiling in dBTP (`-1.0 dBTP` per ITU-R BS.1770 / EBU R128 / YouTube).
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f32 = -1.0;

#[inline]
fn db_to_linear(db: f32) -> f32 {
    exp2_f64((db as f64) * core::f64::consts::LOG2_10 / 20.0) as f32
}

#[inline]
fn linear_to_db(lin: f32) -> f32 {
    let a = lin.abs();
    if !a.is_finite() || a <= 1e-6 {
        return SILENCE_DB;
    }
    ((20.0 * log10_f64(a as f64)) as f32).max(SILENCE_DB)
}

/// Target delivery loudness standard for mastered `SXST` exports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoudnessStandard {
    /// YouTube / streaming reference (`-14.0 LUFS`, `-1.0 dBTP` ceiling).
    YouTubeNeg14,
    /// EBU R128 / ITU broadcast reference (`-23.0 LUFS`, `-1.0 dBTP` ceiling).
    BroadcastNeg23,
    /// Apple Music / Sound Check reference (`-16.0 LUFS`, `-1.0 dBTP` ceiling).
    AppleNeg16,
    /// Custom integrated loudness target in LUFS (clamped to `-60.0..=-1.0`).
    Custom(f32),
}

impl LoudnessStandard {
    /// Target integrated loudness in LUFS.
    #[inline]
    pub fn target_lufs(self) -> f32 {
        match self {
            LoudnessStandard::YouTubeNeg14 => -14.0,
            LoudnessStandard::BroadcastNeg23 => -23.0,
            LoudnessStandard::AppleNeg16 => -16.0,
            LoudnessStandard::Custom(lufs) => {
                if lufs.is_finite() {
                    lufs.clamp(-60.0, -1.0)
                } else {
                    -14.0
                }
            }
        }
    }

    /// Default true-peak ceiling in dBTP for this standard.
    #[inline]
    pub const fn default_ceiling_dbtp(self) -> f32 {
        DEFAULT_TRUE_PEAK_CEILING_DBTP
    }

    /// Human-readable standard identifier for `SXST` manifests.
    #[inline]
    pub const fn as_tag(self) -> &'static str {
        match self {
            LoudnessStandard::YouTubeNeg14 => "youtube-14",
            LoudnessStandard::BroadcastNeg23 => "broadcast-23",
            LoudnessStandard::AppleNeg16 => "apple-16",
            LoudnessStandard::Custom(_) => "custom",
        }
    }

    /// Infer a [`LoudnessStandard`] from a target LUFS value stored in `SXST` wire headers.
    pub fn from_target_lufs(lufs: f32) -> Self {
        if (lufs - (-14.0)).abs() < 0.05 {
            LoudnessStandard::YouTubeNeg14
        } else if (lufs - (-23.0)).abs() < 0.05 {
            LoudnessStandard::BroadcastNeg23
        } else if (lufs - (-16.0)).abs() < 0.05 {
            LoudnessStandard::AppleNeg16
        } else {
            LoudnessStandard::Custom(lufs)
        }
    }
}

/// Semantic role of a stem track exchanged between Splicy and Moan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StemRole {
    Dialogue,
    Music,
    Sfx,
    Ambience,
    Foley,
    Narration,
    Master,
    Custom(String),
}

impl StemRole {
    fn to_wire_code(&self) -> u8 {
        match self {
            StemRole::Dialogue => 0,
            StemRole::Music => 1,
            StemRole::Sfx => 2,
            StemRole::Ambience => 3,
            StemRole::Foley => 4,
            StemRole::Narration => 5,
            StemRole::Master => 6,
            StemRole::Custom(_) => 255,
        }
    }

    /// Short textual label for manifests.
    pub fn as_str(&self) -> &str {
        match self {
            StemRole::Dialogue => "dialogue",
            StemRole::Music => "music",
            StemRole::Sfx => "sfx",
            StemRole::Ambience => "ambience",
            StemRole::Foley => "foley",
            StemRole::Narration => "narration",
            StemRole::Master => "master",
            StemRole::Custom(s) => s.as_str(),
        }
    }
}

/// Timeline marker preserved across Splicy <-> Moan round-trips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineMarker {
    pub id: u32,
    pub name: String,
    pub timecode: SmpteTimecode,
    pub sample_offset: u64,
    pub color_hex: u32,
}

/// Individual stereo audio stem in a [`MoanStemSession`].
#[derive(Clone, Debug, PartialEq)]
pub struct StemTrack {
    pub id: u32,
    pub name: String,
    pub role: StemRole,
    pub start_tc: SmpteTimecode,
    pub gain_db: f32,
    /// Stereo balance in `-1.0..=1.0` (`0.0` = center unity).
    pub pan: f32,
    pub muted: bool,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl StemTrack {
    /// Construct a new unmuted unity-gain stereo stem.
    pub fn new(
        id: u32,
        name: impl Into<String>,
        role: StemRole,
        start_tc: SmpteTimecode,
        left: Vec<f32>,
        right: Vec<f32>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            role,
            start_tc,
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            left,
            right,
        }
    }

    /// Number of stereo sample frames in this stem.
    #[inline]
    pub fn frame_count(&self) -> usize {
        self.left.len().min(self.right.len())
    }
}

/// Errors produced during `SXST` import, validation, or export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StemExchangeError {
    /// Missing or invalid `SXST` magic bytes.
    InvalidMagic,
    /// Unsupported `SXST` container version.
    UnsupportedVersion(u16),
    /// Input byte slice ended prematurely.
    UnexpectedEof,
    /// Invalid UTF-8 string in header, marker, or stem metadata.
    InvalidUtf8,
    /// Unknown frame-rate wire code.
    InvalidFrameRate,
    /// Invalid SMPTE timecode components in header or stem.
    InvalidTimecode,
    /// Invalid audio sample rate (`< 8000 Hz`).
    InvalidSampleRate,
    /// Stem left/right channel lengths do not match.
    ChannelLengthMismatch,
    /// String field exceeds `u16::MAX` bytes.
    StringTooLong,
}

/// Multi-stem audio session imported from or exported to Splicy via `SXST` v1.
#[derive(Clone, Debug, PartialEq)]
pub struct MoanStemSession {
    pub session_name: String,
    pub sample_rate: u32,
    pub frame_rate: FrameRate,
    pub start_tc: SmpteTimecode,
    pub stems: Vec<StemTrack>,
    pub markers: Vec<TimelineMarker>,
    pub target_standard: LoudnessStandard,
    pub true_peak_ceiling_dbtp: f32,
    pub flags: u16,
    pub measured_lufs: f32,
    pub measured_true_peak_dbtp: f32,
    pub applied_gain_db: f32,
}

impl MoanStemSession {
    /// Create a new empty stem session anchored at `start_tc`.
    pub fn new(
        session_name: impl Into<String>,
        sample_rate: u32,
        start_tc: SmpteTimecode,
        target_standard: LoudnessStandard,
    ) -> Self {
        Self {
            session_name: session_name.into(),
            sample_rate: sample_rate.max(8_000),
            frame_rate: start_tc.rate,
            start_tc,
            stems: Vec::new(),
            markers: Vec::new(),
            target_standard,
            true_peak_ceiling_dbtp: target_standard.default_ceiling_dbtp(),
            flags: 0,
            measured_lufs: SILENCE_DB,
            measured_true_peak_dbtp: SILENCE_DB,
            applied_gain_db: 0.0,
        }
    }

    /// Add a stem track to the session.
    pub fn add_stem(&mut self, stem: StemTrack) {
        self.stems.push(stem);
    }

    /// Add a timeline marker to the session.
    pub fn add_marker(&mut self, marker: TimelineMarker) {
        self.markers.push(marker);
    }

    /// Serialize this session into an `SXST` v1 binary package.
    pub fn encode_sxst(&self) -> Result<Vec<u8>, StemExchangeError> {
        if self.sample_rate < 8_000 {
            return Err(StemExchangeError::InvalidSampleRate);
        }
        for stem in &self.stems {
            if stem.left.len() != stem.right.len() {
                return Err(StemExchangeError::ChannelLengthMismatch);
            }
        }

        let mut out = Vec::new();
        out.extend_from_slice(&SXST_MAGIC);
        out.extend_from_slice(&SXST_VERSION.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.push(self.frame_rate.to_wire_code());
        out.extend_from_slice(&[
            self.start_tc.hours,
            self.start_tc.minutes,
            self.start_tc.seconds,
            self.start_tc.frames,
        ]);
        out.extend_from_slice(&self.target_standard.target_lufs().to_le_bytes());
        out.extend_from_slice(&self.measured_lufs.to_le_bytes());
        out.extend_from_slice(&self.measured_true_peak_dbtp.to_le_bytes());
        out.extend_from_slice(&self.applied_gain_db.to_le_bytes());
        out.extend_from_slice(&self.true_peak_ceiling_dbtp.to_le_bytes());

        write_str(&mut out, &self.session_name)?;

        out.extend_from_slice(&(self.markers.len() as u32).to_le_bytes());
        for m in &self.markers {
            out.extend_from_slice(&m.id.to_le_bytes());
            out.extend_from_slice(&m.sample_offset.to_le_bytes());
            out.extend_from_slice(&[
                m.timecode.hours,
                m.timecode.minutes,
                m.timecode.seconds,
                m.timecode.frames,
            ]);
            out.extend_from_slice(&m.color_hex.to_le_bytes());
            write_str(&mut out, &m.name)?;
        }

        out.extend_from_slice(&(self.stems.len() as u32).to_le_bytes());
        for s in &self.stems {
            out.extend_from_slice(&s.id.to_le_bytes());
            let role_code = s.role.to_wire_code();
            out.push(role_code);
            if let StemRole::Custom(custom_name) = &s.role {
                write_str(&mut out, custom_name)?;
            }
            write_str(&mut out, &s.name)?;
            out.extend_from_slice(&[
                s.start_tc.hours,
                s.start_tc.minutes,
                s.start_tc.seconds,
                s.start_tc.frames,
            ]);
            out.extend_from_slice(&s.gain_db.to_le_bytes());
            out.extend_from_slice(&s.pan.to_le_bytes());
            out.push(if s.muted { 1 } else { 0 });
            let count = s.left.len() as u32;
            out.extend_from_slice(&count.to_le_bytes());
            for i in 0..s.left.len() {
                out.extend_from_slice(&s.left[i].to_le_bytes());
                out.extend_from_slice(&s.right[i].to_le_bytes());
            }
        }

        Ok(out)
    }

    /// Import a multi-stem session from an `SXST` v1 binary package emitted by Splicy (or Moan).
    pub fn import_sxst(bytes: &[u8]) -> Result<Self, StemExchangeError> {
        let mut r = ByteReader::new(bytes);
        let magic = r.read_exact::<4>()?;
        if magic != SXST_MAGIC {
            return Err(StemExchangeError::InvalidMagic);
        }
        let version = r.read_u16()?;
        if version != SXST_VERSION {
            return Err(StemExchangeError::UnsupportedVersion(version));
        }
        let flags = r.read_u16()?;
        let sample_rate = r.read_u32()?;
        if sample_rate < 8_000 {
            return Err(StemExchangeError::InvalidSampleRate);
        }
        let fr_code = r.read_u8()?;
        let frame_rate =
            FrameRate::from_wire_code(fr_code).ok_or(StemExchangeError::InvalidFrameRate)?;
        let tc_bytes = r.read_exact::<4>()?;
        let start_tc =
            SmpteTimecode::new(tc_bytes[0], tc_bytes[1], tc_bytes[2], tc_bytes[3], frame_rate)
                .map_err(|_| StemExchangeError::InvalidTimecode)?;

        let target_lufs = r.read_f32()?;
        let measured_lufs = r.read_f32()?;
        let measured_true_peak_dbtp = r.read_f32()?;
        let applied_gain_db = r.read_f32()?;
        let true_peak_ceiling_dbtp = r.read_f32()?;
        let session_name = r.read_str()?;

        let marker_count = r.read_u32()? as usize;
        let mut markers = Vec::with_capacity(marker_count.min(4096));
        for _ in 0..marker_count {
            let id = r.read_u32()?;
            let sample_offset = r.read_u64()?;
            let mtc = r.read_exact::<4>()?;
            let timecode =
                SmpteTimecode::new(mtc[0], mtc[1], mtc[2], mtc[3], frame_rate)
                    .map_err(|_| StemExchangeError::InvalidTimecode)?;
            let color_hex = r.read_u32()?;
            let name = r.read_str()?;
            markers.push(TimelineMarker {
                id,
                name,
                timecode,
                sample_offset,
                color_hex,
            });
        }

        let stem_count = r.read_u32()? as usize;
        let mut stems = Vec::with_capacity(stem_count.min(256));
        for _ in 0..stem_count {
            let id = r.read_u32()?;
            let role_code = r.read_u8()?;
            let role = match role_code {
                0 => StemRole::Dialogue,
                1 => StemRole::Music,
                2 => StemRole::Sfx,
                3 => StemRole::Ambience,
                4 => StemRole::Foley,
                5 => StemRole::Narration,
                6 => StemRole::Master,
                255 => StemRole::Custom(r.read_str()?),
                _ => StemRole::Custom(format!("role-{role_code}")),
            };
            let name = r.read_str()?;
            let stc = r.read_exact::<4>()?;
            let stem_start_tc =
                SmpteTimecode::new(stc[0], stc[1], stc[2], stc[3], frame_rate)
                    .map_err(|_| StemExchangeError::InvalidTimecode)?;
            let gain_db = r.read_f32()?;
            let pan = r.read_f32()?;
            let muted = r.read_u8()? != 0;
            let frame_count = r.read_u32()? as usize;
            if frame_count > r.remaining() / 8 {
                return Err(StemExchangeError::UnexpectedEof);
            }
            let mut left = Vec::with_capacity(frame_count);
            let mut right = Vec::with_capacity(frame_count);
            for _ in 0..frame_count {
                left.push(r.read_f32()?);
                right.push(r.read_f32()?);
            }
            stems.push(StemTrack {
                id,
                name,
                role,
                start_tc: stem_start_tc,
                gain_db,
                pan,
                muted,
                left,
                right,
            });
        }

        Ok(Self {
            session_name,
            sample_rate,
            frame_rate,
            start_tc,
            stems,
            markers,
            target_standard: LoudnessStandard::from_target_lufs(target_lufs),
            true_peak_ceiling_dbtp,
            flags,
            measured_lufs,
            measured_true_peak_dbtp,
            applied_gain_db,
        })
    }

    /// Sum all unmuted stems (aligned by SMPTE start timecode) into a stereo master buffer.
    pub fn render_stereo_mix(&self) -> Result<(Vec<f32>, Vec<f32>), StemExchangeError> {
        if self.sample_rate < 8_000 {
            return Err(StemExchangeError::InvalidSampleRate);
        }
        let session_origin = self
            .start_tc
            .to_audio_sample(self.sample_rate)
            .map_err(|_| StemExchangeError::InvalidTimecode)?;

        let mut total_len = 0usize;
        for stem in &self.stems {
            if stem.left.len() != stem.right.len() {
                return Err(StemExchangeError::ChannelLengthMismatch);
            }
            if stem.muted {
                continue;
            }
            let stem_origin = stem
                .start_tc
                .to_audio_sample(self.sample_rate)
                .map_err(|_| StemExchangeError::InvalidTimecode)?;
            let offset = stem_origin.saturating_sub(session_origin) as usize;
            let end = offset.saturating_add(stem.frame_count());
            if end > total_len {
                total_len = end;
            }
        }

        let mut mix_l = vec![0.0f32; total_len];
        let mut mix_r = vec![0.0f32; total_len];

        for stem in &self.stems {
            if stem.muted {
                continue;
            }
            let stem_origin = stem
                .start_tc
                .to_audio_sample(self.sample_rate)
                .map_err(|_| StemExchangeError::InvalidTimecode)?;
            let offset = stem_origin.saturating_sub(session_origin) as usize;
            let gain = db_to_linear(stem.gain_db);
            let pan = stem.pan.clamp(-1.0, 1.0);
            let pan_l = if pan <= 0.0 { 1.0 } else { 1.0 - pan };
            let pan_r = if pan >= 0.0 { 1.0 } else { 1.0 + pan };
            let gl = gain * pan_l;
            let gr = gain * pan_r;

            for i in 0..stem.frame_count() {
                mix_l[offset + i] += stem.left[i] * gl;
                mix_r[offset + i] += stem.right[i] * gr;
            }
        }

        Ok((mix_l, mix_r))
    }

    /// Mix all stems, apply true-peak-safe integrated loudness normalization with a
    /// stereo-linked ceiling limiter, verify 4x oversampled true-peak compliance, and
    /// emit a mastered `SXST` v1 package + [`SxstManifest`] ready for Splicy import.
    pub fn export_mastered_sxst(&self) -> Result<MasteredSxstExport, StemExchangeError> {
        let (mut master_l, mut master_r) = self.render_stereo_mix()?;

        let mut pre_meter = LufsMeter::new(self.sample_rate as f32);
        pre_meter.process_stereo(&master_l, &master_r);
        let pre_reading = pre_meter.reading();

        let target_lufs = self.target_standard.target_lufs();
        let ceiling_dbtp = self.true_peak_ceiling_dbtp.clamp(-12.0, -0.1);
        let ceiling_lin = db_to_linear(ceiling_dbtp);

        // Compute integrated loudness gain (do not amplify pure silence).
        let mut applied_gain_db = if pre_reading.integrated_lufs > SILENCE_DB + 0.5 {
            (target_lufs - pre_reading.integrated_lufs).clamp(-48.0, 48.0)
        } else {
            0.0
        };
        let gain_lin = db_to_linear(applied_gain_db);
        for i in 0..master_l.len() {
            master_l[i] *= gain_lin;
            master_r[i] *= gain_lin;
        }

        // Stereo-linked brickwall ceiling limiter with instant attack & 50 ms smooth release.
        let limiter_peak_reduction_db =
            apply_stereo_ceiling_limiter(&mut master_l, &mut master_r, ceiling_lin, self.sample_rate);

        // 4x oversampled ITU-R BS.1770-4 true-peak verification pass.
        let mut post_meter = LufsMeter::new(self.sample_rate as f32);
        post_meter.process_stereo(&master_l, &master_r);
        let mut post_reading = post_meter.reading();

        if post_reading.true_peak_dbtp > ceiling_dbtp {
            let trim_db = ceiling_dbtp - post_reading.true_peak_dbtp - 0.05;
            let trim_lin = db_to_linear(trim_db);
            for i in 0..master_l.len() {
                master_l[i] *= trim_lin;
                master_r[i] *= trim_lin;
            }
            applied_gain_db += trim_db;
            post_meter.reset();
            post_meter.process_stereo(&master_l, &master_r);
            post_reading = post_meter.reading();
        }

        // Build mastered SXST session preserving timecode, frame rate, sample rate, and markers.
        let mut mastered_session = MoanStemSession {
            session_name: self.session_name.clone(),
            sample_rate: self.sample_rate,
            frame_rate: self.frame_rate,
            start_tc: self.start_tc,
            stems: vec![StemTrack::new(
                0,
                format!("{} (Master)", self.session_name),
                StemRole::Master,
                self.start_tc,
                master_l.clone(),
                master_r.clone(),
            )],
            markers: self.markers.clone(),
            target_standard: self.target_standard,
            true_peak_ceiling_dbtp: ceiling_dbtp,
            flags: SXST_FLAG_MASTERED | SXST_FLAG_LOUDNESS_NORMALIZED,
            measured_lufs: post_reading.integrated_lufs,
            measured_true_peak_dbtp: post_reading.true_peak_dbtp,
            applied_gain_db,
        };

        let sxst_bytes = mastered_session.encode_sxst()?;

        let source_stems = self
            .stems
            .iter()
            .map(|s| StemManifestEntry {
                id: s.id,
                name: s.name.clone(),
                role: s.role.as_str().to_string(),
                start_tc: s.start_tc,
                frame_count: s.frame_count(),
                muted: s.muted,
            })
            .collect();

        let manifest = SxstManifest {
            format_version: SXST_VERSION,
            session_name: self.session_name.clone(),
            sample_rate: self.sample_rate,
            frame_rate: self.frame_rate,
            start_tc: self.start_tc,
            duration_samples: master_l.len() as u64,
            target_standard: self.target_standard,
            true_peak_ceiling_dbtp: ceiling_dbtp,
            pre_integrated_lufs: pre_reading.integrated_lufs,
            post_integrated_lufs: post_reading.integrated_lufs,
            post_true_peak_dbtp: post_reading.true_peak_dbtp,
            applied_gain_db,
            limiter_peak_reduction_db,
            source_stems,
            markers: self.markers.clone(),
        };

        // Keep mastered_session cleanly dropped after encoding.
        let _ = &mut mastered_session;

        Ok(MasteredSxstExport {
            sxst_bytes,
            manifest,
            master_left: master_l,
            master_right: master_r,
            pre_reading,
            post_reading,
            applied_gain_db,
            limiter_peak_reduction_db,
        })
    }
}

/// Stereo-linked ceiling limiter with instant attack and smooth 50 ms release.
/// Returns the maximum peak gain reduction applied in positive dB (`0.0` if untouched).
fn apply_stereo_ceiling_limiter(
    left: &mut [f32],
    right: &mut [f32],
    ceiling_lin: f32,
    sample_rate: u32,
) -> f32 {
    let sr = (sample_rate.max(8_000)) as f64;
    let release_coeff = exp_f64(-1.0 / (0.050 * sr)) as f32;
    let mut gain_env = 1.0f32;
    let mut min_gain_env = 1.0f32;
    let len = left.len().min(right.len());

    for i in 0..len {
        let peak = left[i].abs().max(right[i].abs());
        let needed = if peak > ceiling_lin && peak > 0.0 {
            ceiling_lin / peak
        } else {
            1.0
        };
        if needed < gain_env {
            gain_env = needed;
        } else {
            gain_env = release_coeff * gain_env + (1.0 - release_coeff);
            if gain_env > 1.0 {
                gain_env = 1.0;
            }
        }
        if gain_env < min_gain_env {
            min_gain_env = gain_env;
        }
        left[i] = (left[i] * gain_env).clamp(-ceiling_lin, ceiling_lin);
        right[i] = (right[i] * gain_env).clamp(-ceiling_lin, ceiling_lin);
    }

    if min_gain_env >= 0.99999 {
        0.0
    } else {
        (-linear_to_db(min_gain_env)).max(0.0)
    }
}

/// Summary of an input stem included in a mastered [`SxstManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StemManifestEntry {
    pub id: u32,
    pub name: String,
    pub role: String,
    pub start_tc: SmpteTimecode,
    pub frame_count: usize,
    pub muted: bool,
}

/// Structured manifest emitted alongside mastered `SXST` bytes for Splicy re-ingest.
#[derive(Clone, Debug, PartialEq)]
pub struct SxstManifest {
    pub format_version: u16,
    pub session_name: String,
    pub sample_rate: u32,
    pub frame_rate: FrameRate,
    pub start_tc: SmpteTimecode,
    pub duration_samples: u64,
    pub target_standard: LoudnessStandard,
    pub true_peak_ceiling_dbtp: f32,
    pub pre_integrated_lufs: f32,
    pub post_integrated_lufs: f32,
    pub post_true_peak_dbtp: f32,
    pub applied_gain_db: f32,
    pub limiter_peak_reduction_db: f32,
    pub source_stems: Vec<StemManifestEntry>,
    pub markers: Vec<TimelineMarker>,
}

impl SxstManifest {
    /// Render a deterministic key=value `SXST` v1 manifest text suitable for Splicy handoff.
    pub fn to_manifest_text(&self) -> String {
        let mut s = format!(
            "SXST v{}\nsession={}\nsample_rate={}\nframe_rate={}\nstart_tc={}\nduration_samples={}\nstandard={}\ntarget_lufs={:.2}\nceiling_dbtp={:.2}\npre_lufs={:.2}\npost_lufs={:.2}\npost_true_peak_dbtp={:.2}\napplied_gain_db={:.2}\nlimiter_reduction_db={:.2}\n",
            self.format_version,
            self.session_name,
            self.sample_rate,
            self.frame_rate.as_tag(),
            self.start_tc,
            self.duration_samples,
            self.target_standard.as_tag(),
            self.target_standard.target_lufs(),
            self.true_peak_ceiling_dbtp,
            self.pre_integrated_lufs,
            self.post_integrated_lufs,
            self.post_true_peak_dbtp,
            self.applied_gain_db,
            self.limiter_peak_reduction_db,
        );
        for st in &self.source_stems {
            s.push_str(&format!(
                "stem.{}.name={}\nstem.{}.role={}\nstem.{}.start_tc={}\nstem.{}.frames={}\nstem.{}.muted={}\n",
                st.id, st.name, st.id, st.role, st.id, st.start_tc, st.id, st.frame_count, st.id, st.muted
            ));
        }
        for m in &self.markers {
            s.push_str(&format!(
                "marker.{}.name={}\nmarker.{}.tc={}\nmarker.{}.sample={}\nmarker.{}.color=#{:06x}\n",
                m.id, m.name, m.id, m.timecode, m.id, m.sample_offset, m.id, m.color_hex
            ));
        }
        s
    }
}

/// Complete output of [`MoanStemSession::export_mastered_sxst`].
#[derive(Clone, Debug)]
pub struct MasteredSxstExport {
    pub sxst_bytes: Vec<u8>,
    pub manifest: SxstManifest,
    pub master_left: Vec<f32>,
    pub master_right: Vec<f32>,
    pub pre_reading: LufsReading,
    pub post_reading: LufsReading,
    pub applied_gain_db: f32,
    pub limiter_peak_reduction_db: f32,
}

// ---------------------------------------------------------------------------
// Minimal `no_std` Binary Reader / Writer Helpers
// ---------------------------------------------------------------------------

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), StemExchangeError> {
    let bytes = s.as_bytes();
    if bytes.len() > u16::MAX as usize {
        return Err(StemExchangeError::StringTooLong);
    }
    out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_exact<const N: usize>(&mut self) -> Result<[u8; N], StemExchangeError> {
        if self.pos + N > self.buf.len() {
            return Err(StemExchangeError::UnexpectedEof);
        }
        let mut arr = [0u8; N];
        arr.copy_from_slice(&self.buf[self.pos..self.pos + N]);
        self.pos += N;
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, StemExchangeError> {
        Ok(self.read_exact::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, StemExchangeError> {
        Ok(u16::from_le_bytes(self.read_exact::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, StemExchangeError> {
        Ok(u32::from_le_bytes(self.read_exact::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, StemExchangeError> {
        Ok(u64::from_le_bytes(self.read_exact::<8>()?))
    }

    fn read_f32(&mut self) -> Result<f32, StemExchangeError> {
        Ok(f32::from_le_bytes(self.read_exact::<4>()?))
    }

    fn read_str(&mut self) -> Result<String, StemExchangeError> {
        let len = self.read_u16()? as usize;
        if self.pos + len > self.buf.len() {
            return Err(StemExchangeError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        let text = core::str::from_utf8(slice).map_err(|_| StemExchangeError::InvalidUtf8)?;
        Ok(text.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectral_fft::sin_f64;

    fn sine_wave(sample_rate: u32, freq_hz: f64, amplitude: f32, num_samples: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(num_samples);
        let sr = sample_rate as f64;
        for n in 0..num_samples {
            let phase = core::f64::consts::TAU * freq_hz * (n as f64) / sr;
            out.push((sin_f64(phase) as f32) * amplitude);
        }
        out
    }

    #[test]
    fn sxst_v1_import_export_preserves_timecode_markers_and_normalizes_youtube_neg14() {
        let sr = 48_000u32;
        let start_tc = SmpteTimecode::new(1, 0, 0, 0, FrameRate::Fps2997Drop).unwrap();
        let mut session = MoanStemSession::new(
            "Episode_04_Cut",
            sr,
            start_tc,
            LoudnessStandard::YouTubeNeg14,
        );

        // Two quiet stems (1.2 s each) that sum well below -14 LUFS.
        let n = (sr as usize) * 6 / 5;
        let dlg = sine_wave(sr, 1000.0, 0.04, n);
        let mus = sine_wave(sr, 440.0, 0.03, n);
        session.add_stem(StemTrack::new(
            1,
            "Dialogue",
            StemRole::Dialogue,
            start_tc,
            dlg.clone(),
            dlg,
        ));
        session.add_stem(StemTrack::new(
            2,
            "Music Bed",
            StemRole::Music,
            start_tc,
            mus.clone(),
            mus,
        ));

        let m_tc = SmpteTimecode::new(1, 0, 0, 15, FrameRate::Fps2997Drop).unwrap();
        session.add_marker(TimelineMarker {
            id: 10,
            name: "Title Card".to_string(),
            timecode: m_tc,
            sample_offset: m_tc.to_audio_sample(sr).unwrap(),
            color_hex: 0x2d7aff,
        });

        // Round-trip through SXST v1 wire bytes (simulating Splicy -> Moan import).
        let incoming_bytes = session.encode_sxst().unwrap();
        let imported = MoanStemSession::import_sxst(&incoming_bytes).unwrap();
        assert_eq!(imported.session_name, "Episode_04_Cut");
        assert_eq!(imported.start_tc, start_tc);
        assert_eq!(imported.frame_rate, FrameRate::Fps2997Drop);
        assert_eq!(imported.stems.len(), 2);
        assert_eq!(imported.markers.len(), 1);
        assert_eq!(imported.markers[0].name, "Title Card");

        // Master and export back to Splicy.
        let export = imported.export_mastered_sxst().unwrap();
        assert!(
            (export.post_reading.integrated_lufs - (-14.0)).abs() < 0.35,
            "expected ~-14.0 LUFS, got {} LUFS",
            export.post_reading.integrated_lufs
        );
        assert!(
            export.post_reading.true_peak_dbtp <= -1.0 + 0.01,
            "true peak exceeded ceiling: {} dBTP",
            export.post_reading.true_peak_dbtp
        );
        assert!(export.applied_gain_db > 5.0);

        // Re-import the mastered SXST bytes as Splicy would and verify metadata & markers.
        let returned = MoanStemSession::import_sxst(&export.sxst_bytes).unwrap();
        assert_eq!(returned.flags & SXST_FLAG_MASTERED, SXST_FLAG_MASTERED);
        assert_eq!(
            returned.flags & SXST_FLAG_LOUDNESS_NORMALIZED,
            SXST_FLAG_LOUDNESS_NORMALIZED
        );
        assert_eq!(returned.start_tc, start_tc);
        assert_eq!(returned.markers, session.markers);
        assert_eq!(returned.stems.len(), 1);
        assert_eq!(returned.stems[0].role, StemRole::Master);

        let manifest_text = export.manifest.to_manifest_text();
        assert!(manifest_text.contains("SXST v1"));
        assert!(manifest_text.contains("start_tc=01:00:00;00"));
        assert!(manifest_text.contains("standard=youtube-14"));
        assert!(manifest_text.contains("marker.10.name=Title Card"));
    }

    #[test]
    fn sxst_loudness_ceiling_limiter_clamps_hot_transients_safely() {
        let sr = 48_000u32;
        let start_tc = SmpteTimecode::zero(FrameRate::Fps24);
        let mut session = MoanStemSession::new(
            "Broadcast_Spot",
            sr,
            start_tc,
            LoudnessStandard::BroadcastNeg23,
        );

        // 1.0 s base tone + sharp full-scale transient spikes to force limiter engagement.
        let n = sr as usize;
        let mut sig = sine_wave(sr, 1000.0, 0.02, n);
        for spike_idx in [10_000usize, 20_000, 30_000, 40_000] {
            for k in 0..8 {
                sig[spike_idx + k] = if k % 2 == 0 { 0.95 } else { -0.95 };
            }
        }
        session.add_stem(StemTrack::new(
            1,
            "SFX",
            StemRole::Sfx,
            start_tc,
            sig.clone(),
            sig,
        ));

        let export = session.export_mastered_sxst().unwrap();
        assert!(
            export.post_reading.true_peak_dbtp <= session.true_peak_ceiling_dbtp + 0.01,
            "limiter failed to hold true-peak ceiling: {} dBTP",
            export.post_reading.true_peak_dbtp
        );
        assert!(
            export.limiter_peak_reduction_db > 0.0 || export.post_reading.true_peak_dbtp <= -1.0
        );
    }

    #[test]
    fn sxst_supports_apple_neg16_and_custom_loudness_standards() {
        let sr = 48_000u32;
        let start_tc = SmpteTimecode::zero(FrameRate::Fps25);
        let n = sr as usize;
        let sig = sine_wave(sr, 1000.0, 0.1, n);

        for (std, expected_lufs) in [
            (LoudnessStandard::AppleNeg16, -16.0f32),
            (LoudnessStandard::Custom(-18.5), -18.5f32),
        ] {
            let mut session = MoanStemSession::new("Master_Test", sr, start_tc, std);
            session.add_stem(StemTrack::new(
                1,
                "Mix",
                StemRole::Music,
                start_tc,
                sig.clone(),
                sig.clone(),
            ));
            let export = session.export_mastered_sxst().unwrap();
            assert!(
                (export.post_reading.integrated_lufs - expected_lufs).abs() < 0.35,
                "standard {std:?}: expected ~{expected_lufs} LUFS, got {}",
                export.post_reading.integrated_lufs
            );
            assert!(export.post_reading.true_peak_dbtp <= -1.0 + 0.01);
        }
    }

    #[test]
    fn sxst_rejects_corrupted_magic_and_unsupported_version() {
        assert_eq!(
            MoanStemSession::import_sxst(b"BAD!"),
            Err(StemExchangeError::InvalidMagic)
        );
        let mut bad_ver = Vec::new();
        bad_ver.extend_from_slice(&SXST_MAGIC);
        bad_ver.extend_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            MoanStemSession::import_sxst(&bad_ver),
            Err(StemExchangeError::UnsupportedVersion(99))
        );
    }
}
