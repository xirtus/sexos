// SPDX-License-Identifier: GPL-3.0-only
//! Zero-panic ISO-BMFF / fMP4 box parser and streaming demuxer.
//!
//! Pure `#![no_std]` + `alloc` implementation with strict bounds checking and
//! checked arithmetic on all box headers (including 64-bit `largesize`),
//! initialization segments (`ftyp` + `moov`), and media fragments (`moof` + `mdat`).

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::fmt;

/// Default maximum internal reassembly buffer size for streaming pushes (16 MiB).
pub const DEFAULT_MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum samples permitted in a single `trun` box.
pub const DEFAULT_MAX_SAMPLES_PER_TRUN: usize = 65_536;

/// Maximum container nesting depth to guard against maliciously nested boxes.
pub const MAX_BOX_DEPTH: usize = 16;

// `tfhd` flags (ISO/IEC 14496-12 §8.8.7).
const TFHD_BASE_DATA_OFFSET_PRESENT: u32 = 0x0000_0001;
const TFHD_SAMPLE_DESC_INDEX_PRESENT: u32 = 0x0000_0002;
const TFHD_DEFAULT_SAMPLE_DURATION_PRESENT: u32 = 0x0000_0008;
const TFHD_DEFAULT_SAMPLE_SIZE_PRESENT: u32 = 0x0000_0010;
const TFHD_DEFAULT_SAMPLE_FLAGS_PRESENT: u32 = 0x0000_0020;
const TFHD_DURATION_IS_EMPTY: u32 = 0x0001_0000;
const TFHD_DEFAULT_BASE_IS_MOOF: u32 = 0x0002_0000;

// `trun` flags (ISO/IEC 14496-12 §8.8.8).
const TRUN_DATA_OFFSET_PRESENT: u32 = 0x0000_0001;
const TRUN_FIRST_SAMPLE_FLAGS_PRESENT: u32 = 0x0000_0004;
const TRUN_SAMPLE_DURATION_PRESENT: u32 = 0x0000_0100;
const TRUN_SAMPLE_SIZE_PRESENT: u32 = 0x0000_0200;
const TRUN_SAMPLE_FLAGS_PRESENT: u32 = 0x0000_0400;
const TRUN_SAMPLE_CTS_PRESENT: u32 = 0x0000_0800;

/// Errors produced by ISO-BMFF / fMP4 parsing and demuxing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemuxError {
    /// Box header or payload is truncated before its declared end.
    TruncatedBox,
    /// Box size is invalid (e.g., `2..=7` or `largesize < 16`).
    InvalidBoxSize,
    /// Box or streaming buffer exceeds configured byte quota.
    BoxTooLarge,
    /// Container nesting exceeded [`MAX_BOX_DEPTH`].
    NestingTooDeep,
    /// Box payload syntax is malformed.
    MalformedBox(&'static str),
    /// Sample byte range in `trun` falls outside the accompanying `mdat` payload.
    InvalidSampleOffset,
    /// `trun` sample count exceeds configured safety limit.
    TooManySamples,
    /// A `moof` or `mdat` arrived before any `moov` initialization segment.
    MissingMoov,
    /// An `mdat` box arrived without a preceding `moof` fragment header.
    MissingMoof,
    /// Stream finished with a pending `moof` that never received its `mdat`.
    MissingMdat,
    /// A `traf` referenced a `track_id` not declared in `moov`.
    UnknownTrack(u32),
    /// Checked integer arithmetic overflowed.
    ArithmeticOverflow,
}

impl fmt::Display for DemuxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedBox => write!(f, "truncated ISO-BMFF box"),
            Self::InvalidBoxSize => write!(f, "invalid ISO-BMFF box size"),
            Self::BoxTooLarge => write!(f, "ISO-BMFF box exceeds buffer limit"),
            Self::NestingTooDeep => write!(f, "ISO-BMFF box nesting too deep"),
            Self::MalformedBox(name) => write!(f, "malformed ISO-BMFF box: {name}"),
            Self::InvalidSampleOffset => write!(f, "sample offset/size out of mdat bounds"),
            Self::TooManySamples => write!(f, "trun sample count exceeds limit"),
            Self::MissingMoov => write!(f, "media fragment received before moov"),
            Self::MissingMoof => write!(f, "mdat received without preceding moof"),
            Self::MissingMdat => write!(f, "stream ended with pending moof missing mdat"),
            Self::UnknownTrack(id) => write!(f, "unknown track_id {id}"),
            Self::ArithmeticOverflow => write!(f, "checked arithmetic overflow"),
        }
    }
}

impl core::error::Error for DemuxError {}

/// Parsed ISO-BMFF box header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp4BoxHeader {
    /// Four-character box type code (e.g., `*b"ftyp"`, `*b"moov"`).
    pub box_type: [u8; 4],
    /// Header length in bytes (`8`, `16` for `largesize`, plus `16` for `uuid`).
    pub header_size: u64,
    /// Total box length in bytes (header + payload).
    pub total_size: u64,
    /// True when the 64-bit `largesize` extension (`size == 1`) was used.
    pub is_largesize: bool,
    /// True when raw `size == 0` (box extends to end of enclosing buffer/stream).
    pub extends_to_eof: bool,
}

impl Mp4BoxHeader {
    /// Parses a single box header from the beginning of `data`.
    pub fn parse(data: &[u8]) -> Result<Self, DemuxError> {
        parse_box_header(data)
    }

    /// Returns the payload size in bytes (`total_size - header_size`).
    #[inline]
    pub const fn payload_size(&self) -> u64 {
        self.total_size.saturating_sub(self.header_size)
    }
}

/// Parses an ISO-BMFF box header from `data` without panicking.
///
/// Handles 32-bit `size`, 64-bit `largesize` (`size == 1`), `size == 0`
/// (extends to end of `data`), and `uuid` extended box headers.
pub fn parse_box_header(data: &[u8]) -> Result<Mp4BoxHeader, DemuxError> {
    if data.len() < 8 {
        return Err(DemuxError::TruncatedBox);
    }
    let raw_size = read_u32_be(data, 0)?;
    let box_type = [data[4], data[5], data[6], data[7]];

    let (mut header_size, total_size, is_largesize, extends_to_eof) = match raw_size {
        0 => (8u64, data.len() as u64, false, true),
        1 => {
            if data.len() < 16 {
                return Err(DemuxError::TruncatedBox);
            }
            let large = read_u64_be(data, 8)?;
            if large < 16 {
                return Err(DemuxError::InvalidBoxSize);
            }
            (16u64, large, true, false)
        }
        2..=7 => return Err(DemuxError::InvalidBoxSize),
        n => (8u64, u64::from(n), false, false),
    };

    if box_type == *b"uuid" {
        header_size = header_size
            .checked_add(16)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        if total_size < header_size {
            return Err(DemuxError::InvalidBoxSize);
        }
        if (data.len() as u64) < header_size {
            return Err(DemuxError::TruncatedBox);
        }
    }

    Ok(Mp4BoxHeader {
        box_type,
        header_size,
        total_size,
        is_largesize,
        extends_to_eof,
    })
}

/// Recognized codec FourCC identifiers in `stsd`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecId {
    /// AV1 (`av01`).
    Av1,
    /// VP9 (`vp09`).
    Vp9,
    /// H.264 / AVC (`avc1`).
    Avc,
    /// H.265 / HEVC (`hev1` or `hvc1`).
    Hevc,
    /// MPEG-4 Audio / AAC (`mp4a`).
    Aac,
    /// Opus (`Opus`).
    Opus,
    /// Any other FourCC preserved verbatim.
    Unknown([u8; 4]),
}

impl CodecId {
    /// Classifies a 4-byte `stsd` sample entry FourCC.
    pub const fn from_fourcc(fourcc: [u8; 4]) -> Self {
        match &fourcc {
            b"av01" => Self::Av1,
            b"vp09" => Self::Vp9,
            b"avc1" => Self::Avc,
            b"hev1" | b"hvc1" => Self::Hevc,
            b"mp4a" => Self::Aac,
            b"Opus" => Self::Opus,
            _ => Self::Unknown(fourcc),
        }
    }

    /// Returns the canonical 4-byte FourCC for this codec.
    pub const fn fourcc(self) -> [u8; 4] {
        match self {
            Self::Av1 => *b"av01",
            Self::Vp9 => *b"vp09",
            Self::Avc => *b"avc1",
            Self::Hevc => *b"hev1",
            Self::Aac => *b"mp4a",
            Self::Opus => *b"Opus",
            Self::Unknown(cc) => cc,
        }
    }

    /// Returns true if this is a recognized video codec.
    pub const fn is_video(self) -> bool {
        matches!(self, Self::Av1 | Self::Vp9 | Self::Avc | Self::Hevc)
    }

    /// Returns true if this is a recognized audio codec.
    pub const fn is_audio(self) -> bool {
        matches!(self, Self::Aac | Self::Opus)
    }
}

/// Parsed `ftyp` file-type box.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FtypBox {
    /// Major brand FourCC (e.g., `*b"isom"`, `*b"iso5"`).
    pub major_brand: [u8; 4],
    /// Minor version number.
    pub minor_version: u32,
    /// Compatible brands list.
    pub compatible_brands: Vec<[u8; 4]>,
}

/// Parsed `mvhd` movie header metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MovieHeader {
    /// Movie timescale in ticks per second.
    pub timescale: u32,
    /// Movie duration in `timescale` units.
    pub duration: u64,
}

/// Track initialization metadata extracted from `moov/trak` (and `mvex/trex`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackInitInfo {
    /// Track identifier from `tkhd`.
    pub track_id: u32,
    /// Media timescale from `mdhd` (ticks per second).
    pub timescale: u32,
    /// Media duration from `mdhd`.
    pub duration: u64,
    /// Handler FourCC from `hdlr` (e.g. `*b"vide"`, `*b"soun"`), or `[0; 4]` if omitted.
    pub handler_type: [u8; 4],
    /// Parsed codec identifier from `stsd`.
    pub codec: CodecId,
    /// Raw codec FourCC from `stsd`.
    pub codec_fourcc: [u8; 4],
    /// Video coded width (from `stsd` visual entry or `tkhd` 16.16 fixed-point).
    pub width: u32,
    /// Video coded height (from `stsd` visual entry or `tkhd` 16.16 fixed-point).
    pub height: u32,
    /// Audio channel count from `stsd` audio entry.
    pub channel_count: u16,
    /// Audio sample rate (Hz) from `stsd` audio entry.
    pub sample_rate: u32,
    /// Codec-specific configuration payload (`av1C`, `vpcC`, `avcC`, `hvcC`, `esds`, `dOps`).
    pub codec_config: Vec<u8>,
    /// Default sample duration from `mvex/trex` (0 if absent).
    pub default_sample_duration: u32,
    /// Default sample size from `mvex/trex` (0 if absent).
    pub default_sample_size: u32,
    /// Default sample flags from `mvex/trex` (0 if absent).
    pub default_sample_flags: u32,
}

/// A demuxed elementary media sample extracted from a `moof` + `mdat` pair.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaSample {
    /// Track identifier this sample belongs to.
    pub track_id: u32,
    /// Fragment sequence number from `mfhd`.
    pub sequence_number: u32,
    /// Decode timestamp in `timescale` ticks.
    pub dts: i64,
    /// Presentation timestamp in `timescale` ticks (`dts + cts_offset`).
    pub pts: i64,
    /// Sample duration in `timescale` ticks.
    pub duration: u32,
    /// Track media timescale in ticks per second.
    pub timescale: u32,
    /// True if this sample is a random-access sync sample (keyframe).
    pub is_keyframe: bool,
    /// Raw encoded sample bytes sliced from `mdat`.
    pub data: Vec<u8>,
}

impl MediaSample {
    /// Converts `pts` to microseconds using saturating `i128` arithmetic.
    pub fn pts_us(&self) -> i64 {
        ticks_to_us_signed(self.pts, self.timescale)
    }

    /// Converts `dts` to microseconds using saturating `i128` arithmetic.
    pub fn dts_us(&self) -> i64 {
        ticks_to_us_signed(self.dts, self.timescale)
    }

    /// Converts `duration` to microseconds using saturating `u128` arithmetic.
    pub fn duration_us(&self) -> u64 {
        if self.timescale == 0 {
            return 0;
        }
        let num = u128::from(self.duration).saturating_mul(1_000_000);
        let us = num / u128::from(self.timescale);
        u64::try_from(us).unwrap_or(u64::MAX)
    }
}

fn ticks_to_us_signed(ticks: i64, timescale: u32) -> i64 {
    if timescale == 0 {
        return 0;
    }
    let num = i128::from(ticks).saturating_mul(1_000_000);
    let us = num / i128::from(timescale);
    i64::try_from(us).unwrap_or(if us < 0 { i64::MIN } else { i64::MAX })
}

#[derive(Clone, Copy, Debug)]
struct TrexDefaults {
    track_id: u32,
    default_sample_duration: u32,
    default_sample_size: u32,
    default_sample_flags: u32,
}

#[derive(Clone, Debug)]
struct PendingMoof {
    moof_stream_offset: u64,
    sequence_number: u32,
    trafs: Vec<ParsedTraf>,
}

#[derive(Clone, Debug)]
struct ParsedTraf {
    track_id: u32,
    base_data_offset: Option<u64>,
    default_base_is_moof: bool,
    default_sample_duration: Option<u32>,
    default_sample_size: Option<u32>,
    default_sample_flags: Option<u32>,
    duration_is_empty: bool,
    base_media_decode_time: Option<u64>,
    truns: Vec<ParsedTrun>,
}

#[derive(Clone, Debug)]
struct ParsedTrun {
    data_offset: Option<i32>,
    first_sample_flags: Option<u32>,
    samples: Vec<TrunSampleEntry>,
}

#[derive(Clone, Copy, Debug)]
struct TrunSampleEntry {
    duration: Option<u32>,
    size: Option<u32>,
    flags: Option<u32>,
    cts_offset: i64,
}

struct DemuxState {
    max_samples_per_trun: usize,
    ftyp: Option<FtypBox>,
    movie_header: Option<MovieHeader>,
    tracks: Vec<TrackInitInfo>,
    track_dts_cursor: Vec<(u32, u64)>,
    pending_moof: Option<PendingMoof>,
    samples: VecDeque<MediaSample>,
}

/// Streaming ISO-BMFF / fMP4 demuxer.
///
/// Feed arbitrary byte chunks via [`Fmp4Demuxer::push`], inspect discovered
/// tracks via [`Fmp4Demuxer::tracks`], and pull extracted [`MediaSample`]s via
/// [`Fmp4Demuxer::next_sample`] or [`Fmp4Demuxer::drain_samples`].
pub struct Fmp4Demuxer {
    max_buffer_bytes: usize,
    buffer: Vec<u8>,
    stream_offset: u64,
    state: DemuxState,
}

impl Default for Fmp4Demuxer {
    fn default() -> Self {
        Self::new()
    }
}

impl Fmp4Demuxer {
    /// Creates a new demuxer with default buffer and sample limits.
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_BUFFER_BYTES, DEFAULT_MAX_SAMPLES_PER_TRUN)
    }

    /// Creates a new demuxer with custom buffer and per-`trun` sample quotas.
    pub fn with_limits(max_buffer_bytes: usize, max_samples_per_trun: usize) -> Self {
        Self {
            max_buffer_bytes,
            buffer: Vec::new(),
            stream_offset: 0,
            state: DemuxState {
                max_samples_per_trun,
                ftyp: None,
                movie_header: None,
                tracks: Vec::new(),
                track_dts_cursor: Vec::new(),
                pending_moof: None,
                samples: VecDeque::new(),
            },
        }
    }

    /// Returns the parsed `ftyp` box, if seen.
    pub fn ftyp(&self) -> Option<&FtypBox> {
        self.state.ftyp.as_ref()
    }

    /// Returns the parsed `mvhd` header, if seen.
    pub fn movie_header(&self) -> Option<MovieHeader> {
        self.state.movie_header
    }

    /// Returns all tracks discovered from `moov`.
    pub fn tracks(&self) -> &[TrackInitInfo] {
        &self.state.tracks
    }

    /// Looks up a track by its `track_id`.
    pub fn track(&self, track_id: u32) -> Option<&TrackInitInfo> {
        self.state.tracks.iter().find(|t| t.track_id == track_id)
    }

    /// Returns true once a `moov` box with at least one track has been parsed.
    pub fn has_init_segment(&self) -> bool {
        self.state.has_init_segment()
    }

    /// Pops the next demuxed sample in FIFO order.
    pub fn next_sample(&mut self) -> Option<MediaSample> {
        self.state.samples.pop_front()
    }

    /// Drains all currently queued demuxed samples.
    pub fn drain_samples(&mut self) -> Vec<MediaSample> {
        self.state.samples.drain(..).collect()
    }

    /// Number of demuxed samples waiting to be consumed.
    pub fn pending_sample_count(&self) -> usize {
        self.state.samples.len()
    }

    /// Number of unparsed bytes currently buffered awaiting completion of a box.
    pub fn buffered_bytes(&self) -> usize {
        self.buffer.len()
    }

    /// Clears all state, buffered bytes, tracks, and pending samples.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.stream_offset = 0;
        self.state.ftyp = None;
        self.state.movie_header = None;
        self.state.tracks.clear();
        self.state.track_dts_cursor.clear();
        self.state.pending_moof = None;
        self.state.samples.clear();
    }

    /// Appends `bytes` to the streaming demuxer and parses all complete top-level boxes.
    ///
    /// Returns the number of newly extracted [`MediaSample`]s produced by this call.
    pub fn push(&mut self, bytes: &[u8]) -> Result<usize, DemuxError> {
        let new_len = self
            .buffer
            .len()
            .checked_add(bytes.len())
            .ok_or(DemuxError::BoxTooLarge)?;
        if new_len > self.max_buffer_bytes {
            return Err(DemuxError::BoxTooLarge);
        }
        self.buffer.extend_from_slice(bytes);

        let before = self.state.samples.len();
        self.process_buffer(false)?;
        Ok(self.state.samples.len().saturating_sub(before))
    }

    /// Signals end-of-stream. Resolves any `size == 0` trailing box and validates
    /// that no truncated box or orphan `moof` remains.
    pub fn finish(&mut self) -> Result<(), DemuxError> {
        self.process_buffer(true)?;
        if !self.buffer.is_empty() {
            return Err(DemuxError::TruncatedBox);
        }
        if self.state.pending_moof.is_some() {
            return Err(DemuxError::MissingMdat);
        }
        Ok(())
    }

    fn process_buffer(&mut self, is_eof: bool) -> Result<(), DemuxError> {
        let mut consumed: usize = 0;

        loop {
            let remaining = match self.buffer.get(consumed..) {
                Some(slice) if !slice.is_empty() => slice,
                _ => break,
            };

            if remaining.len() < 8 {
                if is_eof {
                    return Err(DemuxError::TruncatedBox);
                }
                break;
            }

            let header = match parse_box_header(remaining) {
                Ok(h) => h,
                Err(DemuxError::TruncatedBox) if !is_eof => break,
                Err(e) => return Err(e),
            };

            if header.extends_to_eof && !is_eof {
                break;
            }

            let box_size_usize =
                usize::try_from(header.total_size).map_err(|_| DemuxError::BoxTooLarge)?;
            if box_size_usize > self.max_buffer_bytes {
                return Err(DemuxError::BoxTooLarge);
            }
            if remaining.len() < box_size_usize {
                if is_eof {
                    return Err(DemuxError::TruncatedBox);
                }
                break;
            }

            let box_stream_offset = self
                .stream_offset
                .checked_add(consumed as u64)
                .ok_or(DemuxError::ArithmeticOverflow)?;
            let header_usize =
                usize::try_from(header.header_size).map_err(|_| DemuxError::InvalidBoxSize)?;
            let payload = remaining
                .get(header_usize..box_size_usize)
                .ok_or(DemuxError::TruncatedBox)?;

            self.state
                .handle_top_level_box(header, payload, box_stream_offset)?;

            consumed = consumed
                .checked_add(box_size_usize)
                .ok_or(DemuxError::ArithmeticOverflow)?;
        }

        if consumed > 0 {
            self.buffer.drain(..consumed);
            self.stream_offset = self
                .stream_offset
                .checked_add(consumed as u64)
                .ok_or(DemuxError::ArithmeticOverflow)?;
        }

        Ok(())
    }
}

impl DemuxState {
    fn has_init_segment(&self) -> bool {
        self.movie_header.is_some() && !self.tracks.is_empty()
    }

    fn handle_top_level_box(
        &mut self,
        header: Mp4BoxHeader,
        payload: &[u8],
        box_stream_offset: u64,
    ) -> Result<(), DemuxError> {
        match &header.box_type {
            b"ftyp" => {
                self.ftyp = Some(parse_ftyp(payload)?);
            }
            b"moov" => {
                let (mvhd, tracks) = parse_moov(payload, 1)?;
                self.movie_header = Some(mvhd);
                self.tracks = tracks;
                self.track_dts_cursor.clear();
                for t in &self.tracks {
                    self.track_dts_cursor.push((t.track_id, 0));
                }
                self.pending_moof = None;
            }
            b"moof" => {
                if !self.has_init_segment() {
                    return Err(DemuxError::MissingMoov);
                }
                let moof = parse_moof(
                    payload,
                    box_stream_offset,
                    self.max_samples_per_trun,
                    1,
                )?;
                self.pending_moof = Some(moof);
            }
            b"mdat" => {
                let moof = self.pending_moof.take().ok_or(DemuxError::MissingMoof)?;
                let mdat_payload_offset = box_stream_offset
                    .checked_add(header.header_size)
                    .ok_or(DemuxError::ArithmeticOverflow)?;
                self.extract_samples_from_mdat(&moof, payload, mdat_payload_offset)?;
            }
            // Ignored top-level boxes (e.g., `styp`, `sidx`, `free`, `skip`, `mfra`, `udta`).
            _ => {}
        }
        Ok(())
    }

    fn extract_samples_from_mdat(
        &mut self,
        moof: &PendingMoof,
        mdat_payload: &[u8],
        mdat_payload_offset: u64,
    ) -> Result<(), DemuxError> {
        let mdat_end_offset = mdat_payload_offset
            .checked_add(mdat_payload.len() as u64)
            .ok_or(DemuxError::ArithmeticOverflow)?;

        for traf in &moof.trafs {
            let track = self
                .tracks
                .iter()
                .find(|t| t.track_id == traf.track_id)
                .cloned()
                .ok_or(DemuxError::UnknownTrack(traf.track_id))?;

            let default_duration = traf
                .default_sample_duration
                .unwrap_or(track.default_sample_duration);
            let default_size = traf.default_sample_size.unwrap_or(track.default_sample_size);
            let default_flags = traf
                .default_sample_flags
                .unwrap_or(track.default_sample_flags);

            let mut dts: u64 = match traf.base_media_decode_time {
                Some(t) => t,
                None => self
                    .track_dts_cursor
                    .iter()
                    .find(|(id, _)| *id == traf.track_id)
                    .map(|(_, cur)| *cur)
                    .unwrap_or(0),
            };

            if traf.duration_is_empty && traf.truns.is_empty() {
                continue;
            }

            let base_offset: u64 = if let Some(bdo) = traf.base_data_offset {
                bdo
            } else if traf.default_base_is_moof {
                moof.moof_stream_offset
            } else {
                moof.moof_stream_offset
            };

            let mut implicit_cursor = mdat_payload_offset;

            for trun in &traf.truns {
                let mut sample_cursor: u64 = match trun.data_offset {
                    Some(rel) => checked_add_i32(base_offset, rel)?,
                    None => implicit_cursor,
                };

                for (idx, entry) in trun.samples.iter().enumerate() {
                    let duration = entry.duration.unwrap_or(default_duration);
                    let size = entry.size.unwrap_or(default_size);
                    let flags = if idx == 0 {
                        trun.first_sample_flags
                            .or(entry.flags)
                            .unwrap_or(default_flags)
                    } else {
                        entry.flags.unwrap_or(default_flags)
                    };

                    let sample_end = sample_cursor
                        .checked_add(u64::from(size))
                        .ok_or(DemuxError::InvalidSampleOffset)?;

                    if sample_cursor < mdat_payload_offset || sample_end > mdat_end_offset {
                        return Err(DemuxError::InvalidSampleOffset);
                    }

                    let rel_start = usize::try_from(sample_cursor - mdat_payload_offset)
                        .map_err(|_| DemuxError::InvalidSampleOffset)?;
                    let rel_end = usize::try_from(sample_end - mdat_payload_offset)
                        .map_err(|_| DemuxError::InvalidSampleOffset)?;

                    let sample_bytes = mdat_payload
                        .get(rel_start..rel_end)
                        .ok_or(DemuxError::InvalidSampleOffset)?;

                    let dts_i64 = i64::try_from(dts).map_err(|_| DemuxError::ArithmeticOverflow)?;
                    let pts_i64 = dts_i64
                        .checked_add(entry.cts_offset)
                        .ok_or(DemuxError::ArithmeticOverflow)?;

                    self.samples.push_back(MediaSample {
                        track_id: traf.track_id,
                        sequence_number: moof.sequence_number,
                        dts: dts_i64,
                        pts: pts_i64,
                        duration,
                        timescale: track.timescale,
                        is_keyframe: sample_flags_is_keyframe(flags),
                        data: sample_bytes.to_vec(),
                    });

                    sample_cursor = sample_end;
                    dts = dts
                        .checked_add(u64::from(duration))
                        .ok_or(DemuxError::ArithmeticOverflow)?;
                }

                implicit_cursor = sample_cursor;
            }

            if let Some((_, cur)) = self
                .track_dts_cursor
                .iter_mut()
                .find(|(id, _)| *id == traf.track_id)
            {
                *cur = dts;
            }
        }

        Ok(())
    }
}

/// Evaluates ISO-BMFF sample flags (ISO/IEC 14496-12 §8.8.3.1) for keyframe status.
///
/// A sample is treated as a sync/keyframe when `sample_is_non_sync_sample` (bit 16)
/// is `0` and `sample_depends_on` (bits 25..24) is not `1` (depends on other samples).
#[inline]
pub const fn sample_flags_is_keyframe(flags: u32) -> bool {
    let is_non_sync = ((flags >> 16) & 0x1) != 0;
    let depends_on = (flags >> 24) & 0x3;
    !is_non_sync && depends_on != 1
}

fn parse_ftyp(payload: &[u8]) -> Result<FtypBox, DemuxError> {
    if payload.len() < 8 || (payload.len() - 8) % 4 != 0 {
        return Err(DemuxError::MalformedBox("ftyp"));
    }
    let major_brand = [payload[0], payload[1], payload[2], payload[3]];
    let minor_version = read_u32_be(payload, 4)?;
    let brand_count = (payload.len() - 8) / 4;
    let mut compatible_brands = Vec::with_capacity(brand_count);
    let mut off = 8usize;
    while off < payload.len() {
        let b = payload
            .get(off..off + 4)
            .ok_or(DemuxError::MalformedBox("ftyp"))?;
        compatible_brands.push([b[0], b[1], b[2], b[3]]);
        off += 4;
    }
    Ok(FtypBox {
        major_brand,
        minor_version,
        compatible_brands,
    })
}

fn parse_moov(
    payload: &[u8],
    depth: usize,
) -> Result<(MovieHeader, Vec<TrackInitInfo>), DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    let mut mvhd: Option<MovieHeader> = None;
    let mut tracks: Vec<TrackInitInfo> = Vec::new();
    let mut trex_list: Vec<TrexDefaults> = Vec::new();

    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        match &hdr.box_type {
            b"mvhd" => {
                mvhd = Some(parse_mvhd(body)?);
            }
            b"trak" => {
                tracks.push(parse_trak(body, depth + 1)?);
            }
            b"mvex" => {
                parse_mvex(body, depth + 1, &mut trex_list)?;
            }
            _ => {}
        }
    }

    let mvhd = mvhd.ok_or(DemuxError::MalformedBox("moov: missing mvhd"))?;
    if tracks.is_empty() {
        return Err(DemuxError::MalformedBox("moov: no tracks"));
    }

    for trex in trex_list {
        if let Some(track) = tracks.iter_mut().find(|t| t.track_id == trex.track_id) {
            track.default_sample_duration = trex.default_sample_duration;
            track.default_sample_size = trex.default_sample_size;
            track.default_sample_flags = trex.default_sample_flags;
        }
    }

    Ok((mvhd, tracks))
}

fn parse_mvhd(payload: &[u8]) -> Result<MovieHeader, DemuxError> {
    if payload.len() < 4 {
        return Err(DemuxError::MalformedBox("mvhd"));
    }
    let version = payload[0];
    match version {
        0 => {
            if payload.len() < 20 {
                return Err(DemuxError::MalformedBox("mvhd"));
            }
            let timescale = read_u32_be(payload, 12)?;
            let duration = u64::from(read_u32_be(payload, 16)?);
            Ok(MovieHeader {
                timescale,
                duration,
            })
        }
        1 => {
            if payload.len() < 32 {
                return Err(DemuxError::MalformedBox("mvhd"));
            }
            let timescale = read_u32_be(payload, 20)?;
            let duration = read_u64_be(payload, 24)?;
            Ok(MovieHeader {
                timescale,
                duration,
            })
        }
        _ => Err(DemuxError::MalformedBox("mvhd: unsupported version")),
    }
}

fn parse_mvex(
    payload: &[u8],
    depth: usize,
    out: &mut Vec<TrexDefaults>,
) -> Result<(), DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        if &hdr.box_type == b"trex" {
            if body.len() < 24 {
                return Err(DemuxError::MalformedBox("trex"));
            }
            out.push(TrexDefaults {
                track_id: read_u32_be(body, 4)?,
                default_sample_duration: read_u32_be(body, 12)?,
                default_sample_size: read_u32_be(body, 16)?,
                default_sample_flags: read_u32_be(body, 20)?,
            });
        }
    }
    Ok(())
}

fn parse_trak(payload: &[u8], depth: usize) -> Result<TrackInitInfo, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    let mut track_id: Option<u32> = None;
    let mut tkhd_width: u32 = 0;
    let mut tkhd_height: u32 = 0;
    let mut mdia_info: Option<MdiaInfo> = None;

    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        match &hdr.box_type {
            b"tkhd" => {
                let (id, w, h) = parse_tkhd(body)?;
                track_id = Some(id);
                tkhd_width = w;
                tkhd_height = h;
            }
            b"mdia" => {
                mdia_info = Some(parse_mdia(body, depth + 1)?);
            }
            _ => {}
        }
    }

    let track_id = track_id.ok_or(DemuxError::MalformedBox("trak: missing tkhd"))?;
    let mdia = mdia_info.ok_or(DemuxError::MalformedBox("trak: missing mdia"))?;

    Ok(TrackInitInfo {
        track_id,
        timescale: mdia.timescale,
        duration: mdia.duration,
        handler_type: mdia.handler_type,
        codec: mdia.stsd.codec,
        codec_fourcc: mdia.stsd.codec_fourcc,
        width: if mdia.stsd.width > 0 {
            mdia.stsd.width
        } else {
            tkhd_width
        },
        height: if mdia.stsd.height > 0 {
            mdia.stsd.height
        } else {
            tkhd_height
        },
        channel_count: mdia.stsd.channel_count,
        sample_rate: mdia.stsd.sample_rate,
        codec_config: mdia.stsd.codec_config,
        default_sample_duration: 0,
        default_sample_size: 0,
        default_sample_flags: 0,
    })
}

fn parse_tkhd(payload: &[u8]) -> Result<(u32, u32, u32), DemuxError> {
    if payload.len() < 4 {
        return Err(DemuxError::MalformedBox("tkhd"));
    }
    let version = payload[0];
    match version {
        0 => {
            if payload.len() < 84 {
                return Err(DemuxError::MalformedBox("tkhd"));
            }
            let track_id = read_u32_be(payload, 12)?;
            let width = read_u32_be(payload, 76)? >> 16;
            let height = read_u32_be(payload, 80)? >> 16;
            Ok((track_id, width, height))
        }
        1 => {
            if payload.len() < 96 {
                return Err(DemuxError::MalformedBox("tkhd"));
            }
            let track_id = read_u32_be(payload, 20)?;
            let width = read_u32_be(payload, 88)? >> 16;
            let height = read_u32_be(payload, 92)? >> 16;
            Ok((track_id, width, height))
        }
        _ => Err(DemuxError::MalformedBox("tkhd: unsupported version")),
    }
}

struct MdiaInfo {
    timescale: u32,
    duration: u64,
    handler_type: [u8; 4],
    stsd: StsdInfo,
}

struct StsdInfo {
    codec: CodecId,
    codec_fourcc: [u8; 4],
    width: u32,
    height: u32,
    channel_count: u16,
    sample_rate: u32,
    codec_config: Vec<u8>,
}

fn parse_mdia(payload: &[u8], depth: usize) -> Result<MdiaInfo, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    let mut mdhd: Option<(u32, u64)> = None;
    let mut handler_type = [0u8; 4];
    let mut stsd: Option<StsdInfo> = None;

    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        match &hdr.box_type {
            b"mdhd" => {
                mdhd = Some(parse_mdhd(body)?);
            }
            b"hdlr" => {
                if body.len() >= 12 {
                    handler_type = [body[8], body[9], body[10], body[11]];
                }
            }
            b"minf" => {
                stsd = parse_minf_for_stsd(body, depth + 1, handler_type)?;
            }
            b"stsd" => {
                // Support direct `stsd` child for compact synthetic streams as well.
                stsd = Some(parse_stsd(body, handler_type)?);
            }
            _ => {}
        }
    }

    let (timescale, duration) = mdhd.ok_or(DemuxError::MalformedBox("mdia: missing mdhd"))?;
    let stsd = stsd.ok_or(DemuxError::MalformedBox("mdia: missing stsd"))?;

    Ok(MdiaInfo {
        timescale,
        duration,
        handler_type,
        stsd,
    })
}

fn parse_mdhd(payload: &[u8]) -> Result<(u32, u64), DemuxError> {
    if payload.len() < 4 {
        return Err(DemuxError::MalformedBox("mdhd"));
    }
    let version = payload[0];
    match version {
        0 => {
            if payload.len() < 20 {
                return Err(DemuxError::MalformedBox("mdhd"));
            }
            let timescale = read_u32_be(payload, 12)?;
            let duration = u64::from(read_u32_be(payload, 16)?);
            Ok((timescale, duration))
        }
        1 => {
            if payload.len() < 32 {
                return Err(DemuxError::MalformedBox("mdhd"));
            }
            let timescale = read_u32_be(payload, 20)?;
            let duration = read_u64_be(payload, 24)?;
            Ok((timescale, duration))
        }
        _ => Err(DemuxError::MalformedBox("mdhd: unsupported version")),
    }
}

fn parse_minf_for_stsd(
    payload: &[u8],
    depth: usize,
    handler_type: [u8; 4],
) -> Result<Option<StsdInfo>, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        if &hdr.box_type == b"stbl" {
            return parse_stbl_for_stsd(body, depth + 1, handler_type);
        }
    }
    Ok(None)
}

fn parse_stbl_for_stsd(
    payload: &[u8],
    depth: usize,
    handler_type: [u8; 4],
) -> Result<Option<StsdInfo>, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        if &hdr.box_type == b"stsd" {
            return Ok(Some(parse_stsd(body, handler_type)?));
        }
    }
    Ok(None)
}

fn parse_stsd(payload: &[u8], handler_type: [u8; 4]) -> Result<StsdInfo, DemuxError> {
    if payload.len() < 8 {
        return Err(DemuxError::MalformedBox("stsd"));
    }
    let entry_count = read_u32_be(payload, 4)?;
    if entry_count == 0 {
        return Err(DemuxError::MalformedBox("stsd: empty"));
    }
    let entries_slice = payload.get(8..).ok_or(DemuxError::MalformedBox("stsd"))?;
    let mut iter = BoxIter::new(entries_slice);
    let first = iter
        .next()
        .ok_or(DemuxError::MalformedBox("stsd: missing entry"))??;
    let (entry_hdr, entry_body) = first;
    let codec_fourcc = entry_hdr.box_type;
    let codec = CodecId::from_fourcc(codec_fourcc);

    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut channel_count: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut codec_config = Vec::new();

    let is_video = codec.is_video() || handler_type == *b"vide";
    let is_audio = codec.is_audio() || handler_type == *b"soun";

    if is_video {
        if entry_body.len() >= 28 {
            width = u32::from(read_u16_be(entry_body, 24)?);
            height = u32::from(read_u16_be(entry_body, 26)?);
        }
        if let Some(children) = entry_body.get(78..) {
            extract_codec_config(children, &mut codec_config);
        }
    } else if is_audio {
        if entry_body.len() >= 28 {
            channel_count = read_u16_be(entry_body, 16)?;
            sample_rate = read_u32_be(entry_body, 24)? >> 16;
        }
        if let Some(children) = entry_body.get(28..) {
            extract_codec_config(children, &mut codec_config);
        }
    }

    Ok(StsdInfo {
        codec,
        codec_fourcc,
        width,
        height,
        channel_count,
        sample_rate,
        codec_config,
    })
}

fn extract_codec_config(children: &[u8], out: &mut Vec<u8>) {
    for child in BoxIter::new(children) {
        let Ok((hdr, body)) = child else {
            break;
        };
        if matches!(
            &hdr.box_type,
            b"av1C" | b"vpcC" | b"avcC" | b"hvcC" | b"esds" | b"dOps"
        ) {
            out.clear();
            out.extend_from_slice(body);
            break;
        }
    }
}

fn parse_moof(
    payload: &[u8],
    moof_stream_offset: u64,
    max_samples_per_trun: usize,
    depth: usize,
) -> Result<PendingMoof, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    let mut sequence_number: Option<u32> = None;
    let mut trafs: Vec<ParsedTraf> = Vec::new();

    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        match &hdr.box_type {
            b"mfhd" => {
                if body.len() < 8 {
                    return Err(DemuxError::MalformedBox("mfhd"));
                }
                sequence_number = Some(read_u32_be(body, 4)?);
            }
            b"traf" => {
                trafs.push(parse_traf(body, max_samples_per_trun, depth + 1)?);
            }
            _ => {}
        }
    }

    let sequence_number = sequence_number.ok_or(DemuxError::MalformedBox("moof: missing mfhd"))?;
    Ok(PendingMoof {
        moof_stream_offset,
        sequence_number,
        trafs,
    })
}

fn parse_traf(
    payload: &[u8],
    max_samples_per_trun: usize,
    depth: usize,
) -> Result<ParsedTraf, DemuxError> {
    if depth > MAX_BOX_DEPTH {
        return Err(DemuxError::NestingTooDeep);
    }
    let mut tfhd: Option<TfhdParsed> = None;
    let mut base_media_decode_time: Option<u64> = None;
    let mut truns: Vec<ParsedTrun> = Vec::new();

    for child in BoxIter::new(payload) {
        let (hdr, body) = child?;
        match &hdr.box_type {
            b"tfhd" => {
                tfhd = Some(parse_tfhd(body)?);
            }
            b"tfdt" => {
                base_media_decode_time = Some(parse_tfdt(body)?);
            }
            b"trun" => {
                truns.push(parse_trun(body, max_samples_per_trun)?);
            }
            _ => {}
        }
    }

    let tfhd = tfhd.ok_or(DemuxError::MalformedBox("traf: missing tfhd"))?;
    Ok(ParsedTraf {
        track_id: tfhd.track_id,
        base_data_offset: tfhd.base_data_offset,
        default_base_is_moof: tfhd.default_base_is_moof,
        default_sample_duration: tfhd.default_sample_duration,
        default_sample_size: tfhd.default_sample_size,
        default_sample_flags: tfhd.default_sample_flags,
        duration_is_empty: tfhd.duration_is_empty,
        base_media_decode_time,
        truns,
    })
}

struct TfhdParsed {
    track_id: u32,
    base_data_offset: Option<u64>,
    default_base_is_moof: bool,
    default_sample_duration: Option<u32>,
    default_sample_size: Option<u32>,
    default_sample_flags: Option<u32>,
    duration_is_empty: bool,
}

fn parse_tfhd(payload: &[u8]) -> Result<TfhdParsed, DemuxError> {
    if payload.len() < 8 {
        return Err(DemuxError::MalformedBox("tfhd"));
    }
    let flags = read_u24_be(payload, 1)?;
    let track_id = read_u32_be(payload, 4)?;
    let mut cursor = 8usize;

    let base_data_offset = if (flags & TFHD_BASE_DATA_OFFSET_PRESENT) != 0 {
        let val = read_u64_be(payload, cursor)?;
        cursor = cursor
            .checked_add(8)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        Some(val)
    } else {
        None
    };

    if (flags & TFHD_SAMPLE_DESC_INDEX_PRESENT) != 0 {
        let _ = read_u32_be(payload, cursor)?;
        cursor = cursor
            .checked_add(4)
            .ok_or(DemuxError::ArithmeticOverflow)?;
    }

    let default_sample_duration = if (flags & TFHD_DEFAULT_SAMPLE_DURATION_PRESENT) != 0 {
        let val = read_u32_be(payload, cursor)?;
        cursor = cursor
            .checked_add(4)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        Some(val)
    } else {
        None
    };

    let default_sample_size = if (flags & TFHD_DEFAULT_SAMPLE_SIZE_PRESENT) != 0 {
        let val = read_u32_be(payload, cursor)?;
        cursor = cursor
            .checked_add(4)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        Some(val)
    } else {
        None
    };

    let default_sample_flags = if (flags & TFHD_DEFAULT_SAMPLE_FLAGS_PRESENT) != 0 {
        let val = read_u32_be(payload, cursor)?;
        Some(val)
    } else {
        None
    };

    Ok(TfhdParsed {
        track_id,
        base_data_offset,
        default_base_is_moof: (flags & TFHD_DEFAULT_BASE_IS_MOOF) != 0,
        default_sample_duration,
        default_sample_size,
        default_sample_flags,
        duration_is_empty: (flags & TFHD_DURATION_IS_EMPTY) != 0,
    })
}

fn parse_tfdt(payload: &[u8]) -> Result<u64, DemuxError> {
    if payload.len() < 4 {
        return Err(DemuxError::MalformedBox("tfdt"));
    }
    match payload[0] {
        0 => Ok(u64::from(read_u32_be(payload, 4)?)),
        1 => read_u64_be(payload, 4),
        _ => Err(DemuxError::MalformedBox("tfdt: unsupported version")),
    }
}

fn parse_trun(payload: &[u8], max_samples_per_trun: usize) -> Result<ParsedTrun, DemuxError> {
    if payload.len() < 8 {
        return Err(DemuxError::MalformedBox("trun"));
    }
    let version = payload[0];
    let flags = read_u24_be(payload, 1)?;
    let sample_count = read_u32_be(payload, 4)? as usize;
    if sample_count > max_samples_per_trun {
        return Err(DemuxError::TooManySamples);
    }

    let mut cursor = 8usize;
    let data_offset = if (flags & TRUN_DATA_OFFSET_PRESENT) != 0 {
        let raw = read_u32_be(payload, cursor)?;
        cursor = cursor
            .checked_add(4)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        Some(raw as i32)
    } else {
        None
    };

    let first_sample_flags = if (flags & TRUN_FIRST_SAMPLE_FLAGS_PRESENT) != 0 {
        let raw = read_u32_be(payload, cursor)?;
        cursor = cursor
            .checked_add(4)
            .ok_or(DemuxError::ArithmeticOverflow)?;
        Some(raw)
    } else {
        None
    };

    let per_sample_bytes = (usize::from((flags & TRUN_SAMPLE_DURATION_PRESENT) != 0)
        + usize::from((flags & TRUN_SAMPLE_SIZE_PRESENT) != 0)
        + usize::from((flags & TRUN_SAMPLE_FLAGS_PRESENT) != 0)
        + usize::from((flags & TRUN_SAMPLE_CTS_PRESENT) != 0))
        * 4;

    let required_bytes = sample_count
        .checked_mul(per_sample_bytes)
        .and_then(|n| n.checked_add(cursor))
        .ok_or(DemuxError::ArithmeticOverflow)?;
    if payload.len() < required_bytes {
        return Err(DemuxError::TruncatedBox);
    }

    let mut samples = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let duration = if (flags & TRUN_SAMPLE_DURATION_PRESENT) != 0 {
            let v = read_u32_be(payload, cursor)?;
            cursor += 4;
            Some(v)
        } else {
            None
        };
        let size = if (flags & TRUN_SAMPLE_SIZE_PRESENT) != 0 {
            let v = read_u32_be(payload, cursor)?;
            cursor += 4;
            Some(v)
        } else {
            None
        };
        let sample_flags = if (flags & TRUN_SAMPLE_FLAGS_PRESENT) != 0 {
            let v = read_u32_be(payload, cursor)?;
            cursor += 4;
            Some(v)
        } else {
            None
        };
        let cts_offset = if (flags & TRUN_SAMPLE_CTS_PRESENT) != 0 {
            let raw = read_u32_be(payload, cursor)?;
            cursor += 4;
            if version == 0 {
                i64::from(raw)
            } else {
                i64::from(raw as i32)
            }
        } else {
            0
        };

        samples.push(TrunSampleEntry {
            duration,
            size,
            flags: sample_flags,
            cts_offset,
        });
    }

    Ok(ParsedTrun {
        data_offset,
        first_sample_flags,
        samples,
    })
}

/// Zero-panic iterator over sibling boxes inside a container payload.
struct BoxIter<'a> {
    data: &'a [u8],
    offset: usize,
    failed: bool,
}

impl<'a> BoxIter<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            offset: 0,
            failed: false,
        }
    }
}

impl<'a> Iterator for BoxIter<'a> {
    type Item = Result<(Mp4BoxHeader, &'a [u8]), DemuxError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.offset >= self.data.len() {
            return None;
        }
        let rem = match self.data.get(self.offset..) {
            Some(s) if !s.is_empty() => s,
            _ => return None,
        };
        let hdr = match parse_box_header(rem) {
            Ok(h) => h,
            Err(e) => {
                self.failed = true;
                return Some(Err(e));
            }
        };
        let total = match usize::try_from(hdr.total_size) {
            Ok(n) => n,
            Err(_) => {
                self.failed = true;
                return Some(Err(DemuxError::TruncatedBox));
            }
        };
        let header_len = match usize::try_from(hdr.header_size) {
            Ok(n) => n,
            Err(_) => {
                self.failed = true;
                return Some(Err(DemuxError::InvalidBoxSize));
            }
        };
        if total > rem.len() || header_len > total {
            self.failed = true;
            return Some(Err(DemuxError::TruncatedBox));
        }
        let body = match rem.get(header_len..total) {
            Some(b) => b,
            None => {
                self.failed = true;
                return Some(Err(DemuxError::TruncatedBox));
            }
        };
        self.offset = match self.offset.checked_add(total) {
            Some(next) => next,
            None => {
                self.failed = true;
                return Some(Err(DemuxError::ArithmeticOverflow));
            }
        };
        Some(Ok((hdr, body)))
    }
}

fn read_u16_be(data: &[u8], offset: usize) -> Result<u16, DemuxError> {
    let bytes = data
        .get(offset..offset.checked_add(2).ok_or(DemuxError::ArithmeticOverflow)?)
        .ok_or(DemuxError::TruncatedBox)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_u24_be(data: &[u8], offset: usize) -> Result<u32, DemuxError> {
    let bytes = data
        .get(offset..offset.checked_add(3).ok_or(DemuxError::ArithmeticOverflow)?)
        .ok_or(DemuxError::TruncatedBox)?;
    Ok(u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]))
}

fn read_u32_be(data: &[u8], offset: usize) -> Result<u32, DemuxError> {
    let bytes = data
        .get(offset..offset.checked_add(4).ok_or(DemuxError::ArithmeticOverflow)?)
        .ok_or(DemuxError::TruncatedBox)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64_be(data: &[u8], offset: usize) -> Result<u64, DemuxError> {
    let bytes = data
        .get(offset..offset.checked_add(8).ok_or(DemuxError::ArithmeticOverflow)?)
        .ok_or(DemuxError::TruncatedBox)?;
    Ok(u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn checked_add_i32(base: u64, delta: i32) -> Result<u64, DemuxError> {
    if delta >= 0 {
        base.checked_add(delta as u64)
            .ok_or(DemuxError::InvalidSampleOffset)
    } else {
        base.checked_sub(delta.unsigned_abs() as u64)
            .ok_or(DemuxError::InvalidSampleOffset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (8 + payload.len()) as u32;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn make_largesize_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let total = (16 + payload.len()) as u64;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn make_ftyp() -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(b"isom");
        p.extend_from_slice(&512u32.to_be_bytes());
        p.extend_from_slice(b"iso5");
        p.extend_from_slice(b"av01");
        make_box(b"ftyp", &p)
    }

    fn make_mvhd(timescale: u32, duration: u32) -> Vec<u8> {
        let mut p = vec![0u8; 20];
        p[12..16].copy_from_slice(&timescale.to_be_bytes());
        p[16..20].copy_from_slice(&duration.to_be_bytes());
        make_box(b"mvhd", &p)
    }

    fn make_tkhd(track_id: u32, width: u32, height: u32) -> Vec<u8> {
        let mut p = vec![0u8; 84];
        p[12..16].copy_from_slice(&track_id.to_be_bytes());
        p[76..80].copy_from_slice(&(width << 16).to_be_bytes());
        p[80..84].copy_from_slice(&(height << 16).to_be_bytes());
        make_box(b"tkhd", &p)
    }

    fn make_mdhd(timescale: u32, duration: u32) -> Vec<u8> {
        let mut p = vec![0u8; 20];
        p[12..16].copy_from_slice(&timescale.to_be_bytes());
        p[16..20].copy_from_slice(&duration.to_be_bytes());
        make_box(b"mdhd", &p)
    }

    fn make_hdlr(handler: &[u8; 4]) -> Vec<u8> {
        let mut p = vec![0u8; 16];
        p[8..12].copy_from_slice(handler);
        make_box(b"hdlr", &p)
    }

    fn make_video_stsd(codec: &[u8; 4], width: u16, height: u16, config_box: Option<(&[u8; 4], &[u8])>) -> Vec<u8> {
        let mut entry_payload = vec![0u8; 78];
        entry_payload[24..26].copy_from_slice(&width.to_be_bytes());
        entry_payload[26..28].copy_from_slice(&height.to_be_bytes());
        if let Some((cfg_cc, cfg_data)) = config_box {
            entry_payload.extend_from_slice(&make_box(cfg_cc, cfg_data));
        }
        let entry = make_box(codec, &entry_payload);
        let mut stsd_payload = Vec::new();
        stsd_payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
        stsd_payload.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
        stsd_payload.extend_from_slice(&entry);
        make_box(b"stsd", &stsd_payload)
    }

    fn make_audio_stsd(codec: &[u8; 4], channels: u16, sample_rate: u32) -> Vec<u8> {
        let mut entry_payload = vec![0u8; 28];
        entry_payload[16..18].copy_from_slice(&channels.to_be_bytes());
        entry_payload[24..28].copy_from_slice(&(sample_rate << 16).to_be_bytes());
        let entry = make_box(codec, &entry_payload);
        let mut stsd_payload = Vec::new();
        stsd_payload.extend_from_slice(&0u32.to_be_bytes());
        stsd_payload.extend_from_slice(&1u32.to_be_bytes());
        stsd_payload.extend_from_slice(&entry);
        make_box(b"stsd", &stsd_payload)
    }

    fn make_trak_video(track_id: u32, timescale: u32, codec: &[u8; 4], width: u16, height: u16) -> Vec<u8> {
        let stsd = make_video_stsd(codec, width, height, Some((b"av1C", &[0x81, 0x04, 0x0c, 0x00])));
        let stbl = make_box(b"stbl", &stsd);
        let minf = make_box(b"minf", &stbl);
        let mut mdia_body = Vec::new();
        mdia_body.extend_from_slice(&make_mdhd(timescale, 90_000));
        mdia_body.extend_from_slice(&make_hdlr(b"vide"));
        mdia_body.extend_from_slice(&minf);
        let mdia = make_box(b"mdia", &mdia_body);
        let mut trak_body = Vec::new();
        trak_body.extend_from_slice(&make_tkhd(track_id, u32::from(width), u32::from(height)));
        trak_body.extend_from_slice(&mdia);
        make_box(b"trak", &trak_body)
    }

    fn make_trak_audio(track_id: u32, timescale: u32, codec: &[u8; 4], channels: u16, sample_rate: u32) -> Vec<u8> {
        let stsd = make_audio_stsd(codec, channels, sample_rate);
        let stbl = make_box(b"stbl", &stsd);
        let minf = make_box(b"minf", &stbl);
        let mut mdia_body = Vec::new();
        mdia_body.extend_from_slice(&make_mdhd(timescale, 48_000));
        mdia_body.extend_from_slice(&make_hdlr(b"soun"));
        mdia_body.extend_from_slice(&minf);
        let mdia = make_box(b"mdia", &mdia_body);
        let mut trak_body = Vec::new();
        trak_body.extend_from_slice(&make_tkhd(track_id, 0, 0));
        trak_body.extend_from_slice(&mdia);
        make_box(b"trak", &trak_body)
    }

    fn make_moof_mdat(
        seq: u32,
        track_id: u32,
        base_decode_time: u64,
        samples: &[(&[u8], u32, u32, i32)], // (bytes, duration, flags, cts_offset)
    ) -> Vec<u8> {
        let mut mdat_payload = Vec::new();
        for (bytes, _, _, _) in samples {
            mdat_payload.extend_from_slice(bytes);
        }
        let mdat = make_box(b"mdat", &mdat_payload);

        // Build moof with a placeholder data_offset, then patch it to moof.len() + 8.
        let build_moof = |data_offset: i32| -> Vec<u8> {
            let mut mfhd_body = Vec::new();
            mfhd_body.extend_from_slice(&0u32.to_be_bytes());
            mfhd_body.extend_from_slice(&seq.to_be_bytes());
            let mfhd = make_box(b"mfhd", &mfhd_body);

            let mut tfhd_body = Vec::new();
            let tfhd_flags: u32 = TFHD_DEFAULT_BASE_IS_MOOF;
            tfhd_body.extend_from_slice(&tfhd_flags.to_be_bytes());
            tfhd_body.extend_from_slice(&track_id.to_be_bytes());
            let tfhd = make_box(b"tfhd", &tfhd_body);

            let mut tfdt_body = Vec::new();
            tfdt_body.push(1u8); // version 1 (64-bit)
            tfdt_body.extend_from_slice(&[0, 0, 0]);
            tfdt_body.extend_from_slice(&base_decode_time.to_be_bytes());
            let tfdt = make_box(b"tfdt", &tfdt_body);

            let trun_flags: u32 = TRUN_DATA_OFFSET_PRESENT
                | TRUN_SAMPLE_DURATION_PRESENT
                | TRUN_SAMPLE_SIZE_PRESENT
                | TRUN_SAMPLE_FLAGS_PRESENT
                | TRUN_SAMPLE_CTS_PRESENT;
            let mut trun_body = Vec::new();
            // version 1 (signed CTS) + flags
            trun_body.push(1u8);
            trun_body.extend_from_slice(&trun_flags.to_be_bytes()[1..4]);
            trun_body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
            trun_body.extend_from_slice(&data_offset.to_be_bytes());
            for (bytes, dur, flags, cts) in samples {
                trun_body.extend_from_slice(&dur.to_be_bytes());
                trun_body.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
                trun_body.extend_from_slice(&flags.to_be_bytes());
                trun_body.extend_from_slice(&cts.to_be_bytes());
            }
            let trun = make_box(b"trun", &trun_body);

            let mut traf_body = Vec::new();
            traf_body.extend_from_slice(&tfhd);
            traf_body.extend_from_slice(&tfdt);
            traf_body.extend_from_slice(&trun);
            let traf = make_box(b"traf", &traf_body);

            let mut moof_body = Vec::new();
            moof_body.extend_from_slice(&mfhd);
            moof_body.extend_from_slice(&traf);
            make_box(b"moof", &moof_body)
        };

        let probe_moof = build_moof(0);
        let actual_offset = (probe_moof.len() + 8) as i32;
        let moof = build_moof(actual_offset);

        let mut segment = Vec::with_capacity(moof.len() + mdat.len());
        segment.extend_from_slice(&moof);
        segment.extend_from_slice(&mdat);
        segment
    }

    #[test]
    fn synthetic_ftyp_moov_moof_mdat_streaming_demux() {
        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&make_mvhd(90_000, 180_000));
        moov_body.extend_from_slice(&make_trak_video(1, 90_000, b"av01", 1920, 1080));
        moov_body.extend_from_slice(&make_trak_audio(2, 48_000, b"Opus", 2, 48_000));
        let moov = make_box(b"moov", &moov_body);

        let frag = make_moof_mdat(
            1,
            1,
            90_000,
            &[
                (b"KEYFRAME_PAYLOAD", 3000, 0x0200_0000, 0),
                (b"P_FRAME_PAYLOAD", 3000, 0x0101_0000, 6000),
                (b"B_FRAME_PAYLOAD", 3000, 0x0101_0000, -3000),
            ],
        );

        let mut stream = Vec::new();
        stream.extend_from_slice(&make_ftyp());
        stream.extend_from_slice(&moov);
        stream.extend_from_slice(&frag);

        // Feed in small arbitrary chunks to exercise streaming reassembly.
        let mut demux = Fmp4Demuxer::new();
        let mut total_emitted = 0usize;
        for chunk in stream.chunks(17) {
            total_emitted += demux.push(chunk).expect("valid fMP4 chunk");
        }
        demux.finish().expect("clean EOF");
        assert_eq!(total_emitted, 3);

        let ftyp = demux.ftyp().expect("ftyp parsed");
        assert_eq!(ftyp.major_brand, *b"isom");
        assert_eq!(ftyp.compatible_brands, vec![*b"iso5", *b"av01"]);

        let vtrack = demux.track(1).expect("video track");
        assert_eq!(vtrack.codec, CodecId::Av1);
        assert_eq!(vtrack.width, 1920);
        assert_eq!(vtrack.height, 1080);
        assert_eq!(vtrack.codec_config, vec![0x81, 0x04, 0x0c, 0x00]);

        let atrack = demux.track(2).expect("audio track");
        assert_eq!(atrack.codec, CodecId::Opus);
        assert_eq!(atrack.channel_count, 2);
        assert_eq!(atrack.sample_rate, 48_000);

        let samples = demux.drain_samples();
        assert_eq!(samples.len(), 3);
        assert!(samples[0].is_keyframe);
        assert_eq!(samples[0].dts, 90_000);
        assert_eq!(samples[0].pts, 90_000);
        assert_eq!(samples[0].pts_us(), 1_000_000);
        assert_eq!(samples[0].data, b"KEYFRAME_PAYLOAD");

        assert!(!samples[1].is_keyframe);
        assert_eq!(samples[1].dts, 93_000);
        assert_eq!(samples[1].pts, 99_000);
        assert_eq!(samples[1].data, b"P_FRAME_PAYLOAD");

        assert!(!samples[2].is_keyframe);
        assert_eq!(samples[2].dts, 96_000);
        assert_eq!(samples[2].pts, 93_000);
        assert_eq!(samples[2].data, b"B_FRAME_PAYLOAD");
    }

    #[test]
    fn recognizes_all_target_codec_fourccs() {
        for (cc, expected) in [
            (*b"av01", CodecId::Av1),
            (*b"vp09", CodecId::Vp9),
            (*b"avc1", CodecId::Avc),
            (*b"hev1", CodecId::Hevc),
            (*b"mp4a", CodecId::Aac),
            (*b"Opus", CodecId::Opus),
        ] {
            assert_eq!(CodecId::from_fourcc(cc), expected);
            assert_eq!(expected.fourcc(), cc);
        }
    }

    #[test]
    fn largesize_64bit_box_header_and_mdat() {
        let large_ftyp = make_largesize_box(b"ftyp", b"isom\x00\x00\x02\x00iso6");
        let hdr = parse_box_header(&large_ftyp).expect("valid largesize");
        assert!(hdr.is_largesize);
        assert_eq!(hdr.header_size, 16);
        assert_eq!(hdr.total_size, large_ftyp.len() as u64);

        let mut demux = Fmp4Demuxer::new();
        demux.push(&large_ftyp).expect("accepts largesize ftyp");
        demux.finish().expect("clean finish");
        assert_eq!(demux.ftyp().unwrap().major_brand, *b"isom");
    }

    #[test]
    fn rejects_truncated_and_malformed_boxes_without_panicking() {
        // Too short for header
        assert_eq!(parse_box_header(&[0, 0, 0]), Err(DemuxError::TruncatedBox));
        // Invalid box size 2..=7
        assert_eq!(
            parse_box_header(&[0, 0, 0, 5, b'f', b't', b'y', b'p']),
            Err(DemuxError::InvalidBoxSize)
        );
        // Largesize < 16
        let mut bad_large = vec![0, 0, 0, 1, b'f', b't', b'y', b'p'];
        bad_large.extend_from_slice(&12u64.to_be_bytes());
        assert_eq!(parse_box_header(&bad_large), Err(DemuxError::InvalidBoxSize));

        // Truncated box at EOF
        let mut demux = Fmp4Demuxer::new();
        demux
            .push(&[0, 0, 0, 32, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm'])
            .expect("buffers partial box");
        assert_eq!(demux.finish(), Err(DemuxError::TruncatedBox));

        // Invalid sample offset pointing past mdat end
        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&make_mvhd(90_000, 90_000));
        moov_body.extend_from_slice(&make_trak_video(1, 90_000, b"avc1", 640, 360));
        let moov = make_box(b"moov", &moov_body);

        let mut bad_frag = make_moof_mdat(1, 1, 0, &[(b"12345678", 3000, 0, 0)]);
        // Shrink mdat by truncating its declared size & payload to 4 bytes
        let mdat_pos = bad_frag.len() - 16;
        bad_frag.truncate(mdat_pos + 12);
        bad_frag[mdat_pos..mdat_pos + 4].copy_from_slice(&12u32.to_be_bytes());

        let mut demux2 = Fmp4Demuxer::new();
        demux2.push(&moov).expect("moov ok");
        assert_eq!(demux2.push(&bad_frag), Err(DemuxError::InvalidSampleOffset));
    }

    #[test]
    fn rejects_moof_before_moov_and_orphan_moof_at_eof() {
        let mut demux = Fmp4Demuxer::new();
        let moof = make_box(b"moof", &make_box(b"mfhd", &[0, 0, 0, 0, 0, 0, 0, 1]));
        assert_eq!(demux.push(&moof), Err(DemuxError::MissingMoov));
        demux.reset();

        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&make_mvhd(90_000, 90_000));
        moov_body.extend_from_slice(&make_trak_video(1, 90_000, b"vp09", 1280, 720));
        demux.push(&make_box(b"moov", &moov_body)).expect("moov ok");
        demux.push(&moof).expect("moof buffered");
        assert_eq!(demux.finish(), Err(DemuxError::MissingMdat));
    }

    #[test]
    fn every_prefix_truncation_never_panics() {
        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&make_mvhd(90_000, 90_000));
        moov_body.extend_from_slice(&make_trak_video(1, 90_000, b"hev1", 1920, 1080));
        let moov = make_box(b"moov", &moov_body);
        let frag = make_moof_mdat(
            1,
            1,
            0,
            &[
                (b"IDR_SAMPLE", 3000, 0x0200_0000, 0),
                (b"DELTA_SAMPLE", 3000, 0x0101_0000, 3000),
            ],
        );

        let mut stream = Vec::new();
        stream.extend_from_slice(&make_ftyp());
        stream.extend_from_slice(&moov);
        stream.extend_from_slice(&frag);

        for cut in 0..stream.len() {
            let mut demux = Fmp4Demuxer::new();
            let _ = demux.push(&stream[..cut]);
            let _ = demux.finish();
        }
    }
}
