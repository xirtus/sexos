// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust, zero-panic RFC 6716 Opus packet parser, RFC 7845 Ogg/WebM
//! `OpusHead`/`OpusTags` header parser, and PCM frame timing calculator.
//!
//! Pure `#![no_std]` + `alloc` implementation wired cleanly into
//! [`crate::webcodecs_api::AudioDecoder`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::webcodecs_api::{AudioDecoder, AudioDecoderConfig, WebCodecsError};

/// Native Opus internal sample rate (48 kHz per RFC 6716).
pub const OPUS_SAMPLE_RATE: u32 = 48_000;

/// Maximum total audio duration permitted in a single RFC 6716 Opus packet (120 ms).
pub const OPUS_MAX_PACKET_DURATION_US: u32 = 120_000;

/// Maximum number of frames permitted in a single Code 3 Opus packet (48 x 2.5 ms).
pub const OPUS_MAX_FRAMES_PER_PACKET: usize = 48;

/// Maximum comment count accepted in `OpusTags` to prevent unbounded allocation.
pub const OPUS_MAX_COMMENT_COUNT: usize = 1024;

/// Maximum single string byte length accepted in `OpusTags`.
pub const OPUS_MAX_STRING_BYTES: usize = 64 * 1024;

/// Errors produced by RFC 6716 Opus packet parsing and RFC 7845 header parsing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusError {
    /// Input packet slice is empty.
    EmptyPacket,
    /// Input packet or header ended before required bytes were available.
    TruncatedPacket,
    /// Code 1 (2 equal CBR frames) had an odd payload byte length.
    InvalidCode1Length,
    /// Code 3 frame count `M` was `0` or greater than `48`.
    InvalidFrameCount,
    /// Total packet duration (`M * frame_duration`) exceeded 120 ms.
    PacketDurationExceeds120Ms,
    /// Code 3 CBR payload byte length was not evenly divisible by `M`.
    InvalidCbrLength,
    /// Code 3 padding length exceeded available packet bytes.
    InvalidPadding,
    /// Declared VBR frame length exceeded remaining payload bytes.
    FrameLengthOutOfBounds,
    /// `OpusHead` header syntax or semantics were invalid.
    InvalidOpusHead(&'static str),
    /// `OpusTags` header syntax or bounds were invalid.
    InvalidOpusTags(&'static str),
    /// `OpusTags` contained invalid UTF-8 text.
    InvalidUtf8,
    /// Checked integer arithmetic overflowed.
    ArithmeticOverflow,
}

impl fmt::Display for OpusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPacket => write!(f, "empty Opus packet"),
            Self::TruncatedPacket => write!(f, "truncated Opus packet or header"),
            Self::InvalidCode1Length => write!(f, "Opus code 1 payload length must be even"),
            Self::InvalidFrameCount => write!(f, "Opus code 3 frame count out of range (1..=48)"),
            Self::PacketDurationExceeds120Ms => write!(f, "Opus packet duration exceeds 120 ms"),
            Self::InvalidCbrLength => write!(f, "Opus code 3 CBR payload not divisible by frame count"),
            Self::InvalidPadding => write!(f, "Opus code 3 padding exceeds packet length"),
            Self::FrameLengthOutOfBounds => write!(f, "Opus VBR frame length exceeds remaining payload"),
            Self::InvalidOpusHead(msg) => write!(f, "invalid OpusHead: {msg}"),
            Self::InvalidOpusTags(msg) => write!(f, "invalid OpusTags: {msg}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in OpusTags"),
            Self::ArithmeticOverflow => write!(f, "checked arithmetic overflow"),
        }
    }
}

impl core::error::Error for OpusError {}

/// RFC 6716 §3.1 Opus coding mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusMode {
    /// Linear prediction speech mode (configs `0..=11`).
    SilkOnly,
    /// Combined SILK low-band + CELT high-band mode (configs `12..=15`).
    Hybrid,
    /// MDCT music / low-delay mode (configs `16..=31`).
    CeltOnly,
}

/// RFC 6716 §2 Audio bandwidth classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpusBandwidth {
    /// 4 kHz passband (8 kHz effective sample rate).
    Narrowband,
    /// 6 kHz passband (12 kHz effective sample rate).
    Mediumband,
    /// 8 kHz passband (16 kHz effective sample rate).
    Wideband,
    /// 12 kHz passband (24 kHz effective sample rate).
    Superwideband,
    /// 20 kHz passband (48 kHz effective sample rate).
    Fullband,
}

impl OpusBandwidth {
    /// Returns the effective Nyquist sample rate in Hz for this bandwidth.
    #[inline]
    pub const fn sample_rate_hz(self) -> u32 {
        match self {
            Self::Narrowband => 8_000,
            Self::Mediumband => 12_000,
            Self::Wideband => 16_000,
            Self::Superwideband => 24_000,
            Self::Fullband => 48_000,
        }
    }
}

/// Decoded RFC 6716 §3.1 Table-of-Contents (TOC) byte.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusToc {
    /// Raw TOC byte.
    pub raw: u8,
    /// 5-bit configuration number (`0..=31`).
    pub config: u8,
    /// Coding mode (`SilkOnly`, `Hybrid`, `CeltOnly`).
    pub mode: OpusMode,
    /// Audio bandwidth (`Narrowband..=Fullband`).
    pub bandwidth: OpusBandwidth,
    /// Single-frame duration in microseconds (`2_500..=60_000`, i.e. `2.5..=60 ms`).
    pub frame_duration_us: u32,
    /// Single-frame PCM sample count at 48 kHz (`120..=2_880`).
    pub frame_samples_48k: u32,
    /// Stereo flag (`s` bit): `false` = mono, `true` = stereo.
    pub stereo: bool,
    /// 2-bit frame count code (`c` bits, `0..=3`).
    pub frame_count_code: u8,
}

impl OpusToc {
    /// Decodes an RFC 6716 TOC byte into structured mode, bandwidth, duration,
    /// stereo, and frame-packing code fields.
    pub const fn from_byte(toc: u8) -> Self {
        let config = toc >> 3;
        let stereo = (toc & 0x04) != 0;
        let frame_count_code = toc & 0x03;

        let (mode, bandwidth, frame_duration_us) = match config {
            // SILK-only Narrowband: 10, 20, 40, 60 ms
            0 => (OpusMode::SilkOnly, OpusBandwidth::Narrowband, 10_000),
            1 => (OpusMode::SilkOnly, OpusBandwidth::Narrowband, 20_000),
            2 => (OpusMode::SilkOnly, OpusBandwidth::Narrowband, 40_000),
            3 => (OpusMode::SilkOnly, OpusBandwidth::Narrowband, 60_000),
            // SILK-only Mediumband: 10, 20, 40, 60 ms
            4 => (OpusMode::SilkOnly, OpusBandwidth::Mediumband, 10_000),
            5 => (OpusMode::SilkOnly, OpusBandwidth::Mediumband, 20_000),
            6 => (OpusMode::SilkOnly, OpusBandwidth::Mediumband, 40_000),
            7 => (OpusMode::SilkOnly, OpusBandwidth::Mediumband, 60_000),
            // SILK-only Wideband: 10, 20, 40, 60 ms
            8 => (OpusMode::SilkOnly, OpusBandwidth::Wideband, 10_000),
            9 => (OpusMode::SilkOnly, OpusBandwidth::Wideband, 20_000),
            10 => (OpusMode::SilkOnly, OpusBandwidth::Wideband, 40_000),
            11 => (OpusMode::SilkOnly, OpusBandwidth::Wideband, 60_000),
            // Hybrid Superwideband: 10, 20 ms
            12 => (OpusMode::Hybrid, OpusBandwidth::Superwideband, 10_000),
            13 => (OpusMode::Hybrid, OpusBandwidth::Superwideband, 20_000),
            // Hybrid Fullband: 10, 20 ms
            14 => (OpusMode::Hybrid, OpusBandwidth::Fullband, 10_000),
            15 => (OpusMode::Hybrid, OpusBandwidth::Fullband, 20_000),
            // CELT-only Narrowband: 2.5, 5, 10, 20 ms
            16 => (OpusMode::CeltOnly, OpusBandwidth::Narrowband, 2_500),
            17 => (OpusMode::CeltOnly, OpusBandwidth::Narrowband, 5_000),
            18 => (OpusMode::CeltOnly, OpusBandwidth::Narrowband, 10_000),
            19 => (OpusMode::CeltOnly, OpusBandwidth::Narrowband, 20_000),
            // CELT-only Wideband: 2.5, 5, 10, 20 ms
            20 => (OpusMode::CeltOnly, OpusBandwidth::Wideband, 2_500),
            21 => (OpusMode::CeltOnly, OpusBandwidth::Wideband, 5_000),
            22 => (OpusMode::CeltOnly, OpusBandwidth::Wideband, 10_000),
            23 => (OpusMode::CeltOnly, OpusBandwidth::Wideband, 20_000),
            // CELT-only Superwideband: 2.5, 5, 10, 20 ms
            24 => (OpusMode::CeltOnly, OpusBandwidth::Superwideband, 2_500),
            25 => (OpusMode::CeltOnly, OpusBandwidth::Superwideband, 5_000),
            26 => (OpusMode::CeltOnly, OpusBandwidth::Superwideband, 10_000),
            27 => (OpusMode::CeltOnly, OpusBandwidth::Superwideband, 20_000),
            // CELT-only Fullband: 2.5, 5, 10, 20 ms
            28 => (OpusMode::CeltOnly, OpusBandwidth::Fullband, 2_500),
            29 => (OpusMode::CeltOnly, OpusBandwidth::Fullband, 5_000),
            30 => (OpusMode::CeltOnly, OpusBandwidth::Fullband, 10_000),
            _ => (OpusMode::CeltOnly, OpusBandwidth::Fullband, 20_000),
        };

        // 48 samples per millisecond: duration_us * 48 / 1000
        let frame_samples_48k = (frame_duration_us / 500) * 24;

        Self {
            raw: toc,
            config,
            mode,
            bandwidth,
            frame_duration_us,
            frame_samples_48k,
            stereo,
            frame_count_code,
        }
    }

    /// Returns `2` if stereo, `1` if mono.
    #[inline]
    pub const fn channel_count(&self) -> u16 {
        if self.stereo { 2 } else { 1 }
    }
}

/// Parsed RFC 6716 Opus packet with extracted frame slices.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusPacket<'a> {
    /// Decoded TOC byte.
    pub toc: OpusToc,
    /// True if variable-bitrate framing was used (Code 2 or Code 3 with `v == 1`).
    pub is_vbr: bool,
    /// Trailing padding byte count stripped from Code 3 packets (`0` for Codes 0..=2).
    pub padding_bytes: usize,
    /// Individual compressed Opus frame payloads in order.
    pub frames: Vec<&'a [u8]>,
}

impl<'a> OpusPacket<'a> {
    /// Returns the number of Opus frames contained in this packet.
    #[inline]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Total audio duration of all frames in this packet, in microseconds.
    #[inline]
    pub fn total_duration_us(&self) -> u32 {
        (self.frames.len() as u32).saturating_mul(self.toc.frame_duration_us)
    }

    /// Total PCM samples at 48 kHz represented by all frames in this packet.
    #[inline]
    pub fn total_samples_48k(&self) -> u32 {
        (self.frames.len() as u32).saturating_mul(self.toc.frame_samples_48k)
    }
}

/// Parses an RFC 6716 §3.2.1 1-or-2-byte Opus frame length field.
fn parse_opus_frame_length(data: &[u8], cursor: &mut usize) -> Result<usize, OpusError> {
    let b0 = *data.get(*cursor).ok_or(OpusError::TruncatedPacket)?;
    *cursor = cursor.checked_add(1).ok_or(OpusError::ArithmeticOverflow)?;
    if b0 < 252 {
        Ok(usize::from(b0))
    } else {
        let b1 = *data.get(*cursor).ok_or(OpusError::TruncatedPacket)?;
        *cursor = cursor.checked_add(1).ok_or(OpusError::ArithmeticOverflow)?;
        Ok(usize::from(b0) + 4 * usize::from(b1))
    }
}

/// Parses an RFC 6716 Opus packet and extracts all constituent frames.
///
/// Supports all four frame-packing codes:
/// - **Code 0**: 1 frame
/// - **Code 1**: 2 equal-sized frames (CBR)
/// - **Code 2**: 2 frames of different sizes (VBR)
/// - **Code 3**: Arbitrary number of frames (`1..=48`, CBR or VBR) + optional padding
pub fn parse_opus_packet(data: &[u8]) -> Result<OpusPacket<'_>, OpusError> {
    let first = *data.first().ok_or(OpusError::EmptyPacket)?;
    let toc = OpusToc::from_byte(first);

    match toc.frame_count_code {
        0 => {
            // Code 0: 1 frame, remainder of packet.
            Ok(OpusPacket {
                toc,
                is_vbr: false,
                padding_bytes: 0,
                frames: vec![&data[1..]],
            })
        }
        1 => {
            // Code 1: 2 equal-sized frames (CBR).
            let payload = &data[1..];
            if payload.len() % 2 != 0 {
                return Err(OpusError::InvalidCode1Length);
            }
            let half = payload.len() / 2;
            Ok(OpusPacket {
                toc,
                is_vbr: false,
                padding_bytes: 0,
                frames: vec![&payload[..half], &payload[half..]],
            })
        }
        2 => {
            // Code 2: 2 frames of different sizes (VBR).
            let mut cursor = 1usize;
            let len1 = parse_opus_frame_length(data, &mut cursor)?;
            let frame1_end = cursor
                .checked_add(len1)
                .ok_or(OpusError::ArithmeticOverflow)?;
            if frame1_end > data.len() {
                return Err(OpusError::FrameLengthOutOfBounds);
            }
            Ok(OpusPacket {
                toc,
                is_vbr: true,
                padding_bytes: 0,
                frames: vec![&data[cursor..frame1_end], &data[frame1_end..]],
            })
        }
        _ => {
            // Code 3: Arbitrary number of frames (1..=48), CBR or VBR, with optional padding.
            let count_byte = *data.get(1).ok_or(OpusError::TruncatedPacket)?;
            let is_vbr = (count_byte & 0x80) != 0;
            let has_padding = (count_byte & 0x40) != 0;
            let frame_count = usize::from(count_byte & 0x3F);

            if frame_count == 0 || frame_count > OPUS_MAX_FRAMES_PER_PACKET {
                return Err(OpusError::InvalidFrameCount);
            }

            let total_us = (frame_count as u32)
                .checked_mul(toc.frame_duration_us)
                .ok_or(OpusError::ArithmeticOverflow)?;
            if total_us > OPUS_MAX_PACKET_DURATION_US {
                return Err(OpusError::PacketDurationExceeds120Ms);
            }

            let mut cursor = 2usize;
            let mut padding_bytes = 0usize;

            if has_padding {
                loop {
                    let b = *data.get(cursor).ok_or(OpusError::TruncatedPacket)?;
                    cursor = cursor.checked_add(1).ok_or(OpusError::ArithmeticOverflow)?;
                    if b == 255 {
                        padding_bytes = padding_bytes
                            .checked_add(254)
                            .ok_or(OpusError::InvalidPadding)?;
                    } else {
                        padding_bytes = padding_bytes
                            .checked_add(usize::from(b))
                            .ok_or(OpusError::InvalidPadding)?;
                        break;
                    }
                    // Bail early if padding already exceeds total packet size.
                    if padding_bytes > data.len() {
                        return Err(OpusError::InvalidPadding);
                    }
                }
            }

            let payload_end = data
                .len()
                .checked_sub(padding_bytes)
                .ok_or(OpusError::InvalidPadding)?;
            if payload_end < cursor {
                return Err(OpusError::InvalidPadding);
            }

            let mut frames = Vec::with_capacity(frame_count);

            if !is_vbr {
                let payload_len = payload_end - cursor;
                if payload_len % frame_count != 0 {
                    return Err(OpusError::InvalidCbrLength);
                }
                let frame_len = payload_len / frame_count;
                let mut pos = cursor;
                for _ in 0..frame_count {
                    let next = pos + frame_len;
                    frames.push(&data[pos..next]);
                    pos = next;
                }
            } else {
                let mut lengths = Vec::with_capacity(frame_count - 1);
                let mut sum_lengths = 0usize;
                for _ in 0..(frame_count - 1) {
                    let len = parse_opus_frame_length(data, &mut cursor)?;
                    sum_lengths = sum_lengths
                        .checked_add(len)
                        .ok_or(OpusError::FrameLengthOutOfBounds)?;
                    lengths.push(len);
                }
                if cursor > payload_end || sum_lengths > payload_end - cursor {
                    return Err(OpusError::FrameLengthOutOfBounds);
                }
                let mut pos = cursor;
                for len in lengths {
                    let next = pos + len;
                    frames.push(&data[pos..next]);
                    pos = next;
                }
                frames.push(&data[pos..payload_end]);
            }

            Ok(OpusPacket {
                toc,
                is_vbr,
                padding_bytes,
                frames,
            })
        }
    }
}

/// Parsed RFC 7845 §5.1 `OpusHead` identification header (Ogg/WebM).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusHead {
    /// Format version (`(version & 0xF0) == 0`, typically `1`).
    pub version: u8,
    /// Output channel count (`1..=255`).
    pub channel_count: u8,
    /// Number of samples at 48 kHz to discard from the start of decoded output.
    pub pre_skip: u16,
    /// Original input sample rate in Hz (informational; `0` = unspecified).
    pub input_sample_rate: u32,
    /// Output gain in Q7.8 dB (signed 16-bit fixed-point).
    pub output_gain_q7_8: i16,
    /// Channel mapping family (`0` = mono/stereo RTP, `1` = Vorbis, `255` = discrete).
    pub channel_mapping_family: u8,
    /// Number of Opus streams in each packet (`N`).
    pub stream_count: u8,
    /// Number of coupled stereo streams (`M <= N`).
    pub coupled_count: u8,
    /// Output channel mapping table (length == `channel_count`).
    pub channel_mapping: Vec<u8>,
}

impl OpusHead {
    /// Parses an RFC 7845 `OpusHead` byte buffer.
    pub fn parse(data: &[u8]) -> Result<Self, OpusError> {
        parse_opus_head(data)
    }

    /// Serializes this `OpusHead` back into RFC 7845 wire format.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(19 + if self.channel_mapping_family == 0 { 0 } else { 2 + self.channel_mapping.len() });
        out.extend_from_slice(b"OpusHead");
        out.push(self.version);
        out.push(self.channel_count);
        out.extend_from_slice(&self.pre_skip.to_le_bytes());
        out.extend_from_slice(&self.input_sample_rate.to_le_bytes());
        out.extend_from_slice(&self.output_gain_q7_8.to_le_bytes());
        out.push(self.channel_mapping_family);
        if self.channel_mapping_family != 0 {
            out.push(self.stream_count);
            out.push(self.coupled_count);
            out.extend_from_slice(&self.channel_mapping);
        }
        out
    }

    /// Returns output gain in millidecibels (`gain_q7_8 * 1000 / 256`).
    #[inline]
    pub const fn output_gain_millidb(&self) -> i32 {
        (self.output_gain_q7_8 as i32 * 1000) / 256
    }
}

/// Parses an RFC 7845 §5.1 `OpusHead` Ogg/WebM identification header.
pub fn parse_opus_head(data: &[u8]) -> Result<OpusHead, OpusError> {
    if data.len() < 19 {
        return Err(OpusError::TruncatedPacket);
    }
    if &data[0..8] != b"OpusHead" {
        return Err(OpusError::InvalidOpusHead("missing OpusHead magic"));
    }
    let version = data[8];
    if (version & 0xF0) != 0 {
        return Err(OpusError::InvalidOpusHead("unsupported major version"));
    }
    let channel_count = data[9];
    if channel_count == 0 {
        return Err(OpusError::InvalidOpusHead("channel_count must be >= 1"));
    }
    let pre_skip = u16::from_le_bytes([data[10], data[11]]);
    let input_sample_rate = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);
    let output_gain_q7_8 = i16::from_le_bytes([data[16], data[17]]);
    let channel_mapping_family = data[18];

    let (stream_count, coupled_count, channel_mapping) = if channel_mapping_family == 0 {
        if channel_count > 2 {
            return Err(OpusError::InvalidOpusHead(
                "mapping family 0 supports at most 2 channels",
            ));
        }
        let coupled = if channel_count == 2 { 1 } else { 0 };
        let map = if channel_count == 2 {
            vec![0, 1]
        } else {
            vec![0]
        };
        (1, coupled, map)
    } else {
        let needed = 21usize
            .checked_add(usize::from(channel_count))
            .ok_or(OpusError::ArithmeticOverflow)?;
        if data.len() < needed {
            return Err(OpusError::TruncatedPacket);
        }
        let stream_count = data[19];
        let coupled_count = data[20];
        if stream_count == 0 || coupled_count > stream_count {
            return Err(OpusError::InvalidOpusHead(
                "invalid stream_count or coupled_count",
            ));
        }
        let map = data[21..needed].to_vec();
        (stream_count, coupled_count, map)
    };

    Ok(OpusHead {
        version,
        channel_count,
        pre_skip,
        input_sample_rate,
        output_gain_q7_8,
        channel_mapping_family,
        stream_count,
        coupled_count,
        channel_mapping,
    })
}

/// Parsed RFC 7845 §5.2 `OpusTags` metadata header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpusTags {
    /// Encoder vendor identification string.
    pub vendor: String,
    /// User comments (typically `"KEY=VALUE"` pairs).
    pub comments: Vec<String>,
}

/// Parses an RFC 7845 §5.2 `OpusTags` Ogg/WebM comment header.
pub fn parse_opus_tags(data: &[u8]) -> Result<OpusTags, OpusError> {
    if data.len() < 16 {
        return Err(OpusError::TruncatedPacket);
    }
    if &data[0..8] != b"OpusTags" {
        return Err(OpusError::InvalidOpusTags("missing OpusTags magic"));
    }

    let vendor_len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    if vendor_len > OPUS_MAX_STRING_BYTES {
        return Err(OpusError::InvalidOpusTags("vendor string exceeds limit"));
    }
    let vendor_end = 12usize
        .checked_add(vendor_len)
        .ok_or(OpusError::ArithmeticOverflow)?;
    let vendor_bytes = data
        .get(12..vendor_end)
        .ok_or(OpusError::TruncatedPacket)?;
    let vendor = core::str::from_utf8(vendor_bytes)
        .map_err(|_| OpusError::InvalidUtf8)?
        .into();

    let count_end = vendor_end
        .checked_add(4)
        .ok_or(OpusError::ArithmeticOverflow)?;
    let count_slice = data
        .get(vendor_end..count_end)
        .ok_or(OpusError::TruncatedPacket)?;
    let comment_count = u32::from_le_bytes([
        count_slice[0],
        count_slice[1],
        count_slice[2],
        count_slice[3],
    ]) as usize;
    if comment_count > OPUS_MAX_COMMENT_COUNT {
        return Err(OpusError::InvalidOpusTags("comment count exceeds limit"));
    }

    let mut comments = Vec::with_capacity(comment_count);
    let mut cursor = count_end;

    for _ in 0..comment_count {
        let len_end = cursor
            .checked_add(4)
            .ok_or(OpusError::ArithmeticOverflow)?;
        let len_slice = data.get(cursor..len_end).ok_or(OpusError::TruncatedPacket)?;
        let len = u32::from_le_bytes([len_slice[0], len_slice[1], len_slice[2], len_slice[3]])
            as usize;
        if len > OPUS_MAX_STRING_BYTES {
            return Err(OpusError::InvalidOpusTags("comment string exceeds limit"));
        }
        let str_end = len_end
            .checked_add(len)
            .ok_or(OpusError::ArithmeticOverflow)?;
        let str_bytes = data.get(len_end..str_end).ok_or(OpusError::TruncatedPacket)?;
        let s = core::str::from_utf8(str_bytes)
            .map_err(|_| OpusError::InvalidUtf8)?
            .into();
        comments.push(s);
        cursor = str_end;
    }

    Ok(OpusTags { vendor, comments })
}

/// Computed PCM timing for a decoded Opus packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusFrameTiming {
    /// Presentation timestamp in microseconds of the first emitted sample.
    pub timestamp_us: i64,
    /// Duration of emitted samples in microseconds (after `pre_skip` trimming).
    pub duration_us: u64,
    /// Total 48 kHz samples decoded from the packet before `pre_skip` trimming.
    pub raw_samples_48k: u32,
    /// Number of 48 kHz samples discarded for `pre_skip` on this packet.
    pub trimmed_pre_skip: u32,
    /// Number of 48 kHz samples emitted after `pre_skip` trimming.
    pub emitted_samples_48k: u32,
    /// Number of output PCM sample frames at the configured `output_sample_rate`.
    pub emitted_pcm_frames: usize,
    /// Cumulative 48 kHz granule position after this packet.
    pub granule_position: u64,
}

/// Tracks Opus 48 kHz granule position, `pre_skip` trimming, and PCM frame
/// timing across a stream of packets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusTimingCalculator {
    pre_skip_remaining: u32,
    total_decoded_48k: u64,
    total_emitted_48k: u64,
    output_sample_rate: u32,
}

impl OpusTimingCalculator {
    /// Creates a new timing calculator with `pre_skip` samples (at 48 kHz)
    /// and target `output_sample_rate` (typically `48_000`).
    pub const fn new(pre_skip: u16, output_sample_rate: u32) -> Self {
        let rate = if output_sample_rate == 0 {
            OPUS_SAMPLE_RATE
        } else {
            output_sample_rate
        };
        Self {
            pre_skip_remaining: pre_skip as u32,
            total_decoded_48k: 0,
            total_emitted_48k: 0,
            output_sample_rate: rate,
        }
    }

    /// Creates a timing calculator directly from a parsed [`OpusHead`].
    pub const fn from_opus_head(head: &OpusHead) -> Self {
        Self::new(head.pre_skip, OPUS_SAMPLE_RATE)
    }

    /// Remaining `pre_skip` samples at 48 kHz yet to be trimmed.
    #[inline]
    pub const fn pre_skip_remaining(&self) -> u32 {
        self.pre_skip_remaining
    }

    /// Cumulative 48 kHz granule position decoded so far.
    #[inline]
    pub const fn granule_position(&self) -> u64 {
        self.total_decoded_48k
    }

    /// Advances the timing state by one parsed [`OpusPacket`] and returns its
    /// exact PCM frame timing.
    pub fn advance_packet(&mut self, packet: &OpusPacket<'_>) -> Result<OpusFrameTiming, OpusError> {
        let raw_samples_48k = packet.total_samples_48k();
        let trimmed = raw_samples_48k.min(self.pre_skip_remaining);
        let emitted_48k = raw_samples_48k - trimmed;

        let timestamp_us = samples_48k_to_us(self.total_emitted_48k)?;
        let duration_us = samples_48k_to_us_u64(u64::from(emitted_48k));

        self.pre_skip_remaining -= trimmed;
        self.total_decoded_48k = self
            .total_decoded_48k
            .checked_add(u64::from(raw_samples_48k))
            .ok_or(OpusError::ArithmeticOverflow)?;
        self.total_emitted_48k = self
            .total_emitted_48k
            .checked_add(u64::from(emitted_48k))
            .ok_or(OpusError::ArithmeticOverflow)?;

        let emitted_pcm_frames = if self.output_sample_rate == OPUS_SAMPLE_RATE {
            emitted_48k as usize
        } else {
            let scaled = (u128::from(emitted_48k) * u128::from(self.output_sample_rate))
                / u128::from(OPUS_SAMPLE_RATE);
            usize::try_from(scaled).map_err(|_| OpusError::ArithmeticOverflow)?
        };

        Ok(OpusFrameTiming {
            timestamp_us,
            duration_us,
            raw_samples_48k,
            trimmed_pre_skip: trimmed,
            emitted_samples_48k: emitted_48k,
            emitted_pcm_frames,
            granule_position: self.total_decoded_48k,
        })
    }
}

fn samples_48k_to_us(samples: u64) -> Result<i64, OpusError> {
    let us = samples_48k_to_us_u64(samples);
    i64::try_from(us).map_err(|_| OpusError::ArithmeticOverflow)
}

#[inline]
fn samples_48k_to_us_u64(samples: u64) -> u64 {
    let num = u128::from(samples).saturating_mul(1_000_000);
    let us = num / u128::from(OPUS_SAMPLE_RATE);
    u64::try_from(us).unwrap_or(u64::MAX)
}

/// Builds a WebCodecs [`AudioDecoderConfig`] from an RFC 7845 [`OpusHead`].
pub fn audio_decoder_config_from_opus_head(head: &OpusHead) -> AudioDecoderConfig {
    let mut cfg = AudioDecoderConfig::new("opus", OPUS_SAMPLE_RATE, u16::from(head.channel_count));
    cfg.description = Some(head.to_bytes());
    cfg
}

/// Configures a WebCodecs [`AudioDecoder`] directly from a parsed [`OpusHead`].
pub fn configure_audio_decoder_from_opus_head(
    decoder: &mut AudioDecoder,
    head: &OpusHead,
) -> Result<(), WebCodecsError> {
    decoder.configure(audio_decoder_config_from_opus_head(head))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webcodecs_api::{EncodedAudioChunk, EncodedAudioChunkType};

    #[test]
    fn toc_covers_all_32_configs_modes_bandwidths_and_durations() {
        // SILK-only NB 10/20/40/60 ms (configs 0..=3)
        let expected_silk_durations = [10_000u32, 20_000, 40_000, 60_000];
        for c in 0u8..=3 {
            let toc = OpusToc::from_byte((c << 3) | 0x04); // stereo, code 0
            assert_eq!(toc.config, c);
            assert_eq!(toc.mode, OpusMode::SilkOnly);
            assert_eq!(toc.bandwidth, OpusBandwidth::Narrowband);
            assert_eq!(toc.frame_duration_us, expected_silk_durations[c as usize]);
            assert!(toc.stereo);
            assert_eq!(toc.channel_count(), 2);
        }

        // SILK-only MB (4..=7) and WB (8..=11)
        assert_eq!(OpusToc::from_byte(5 << 3).bandwidth, OpusBandwidth::Mediumband);
        assert_eq!(OpusToc::from_byte(9 << 3).bandwidth, OpusBandwidth::Wideband);
        assert_eq!(OpusToc::from_byte(11 << 3).frame_duration_us, 60_000);
        assert_eq!(OpusToc::from_byte(11 << 3).frame_samples_48k, 2_880);

        // Hybrid SWB (12..=13) and FB (14..=15)
        let hyb_swb = OpusToc::from_byte(12 << 3);
        assert_eq!(hyb_swb.mode, OpusMode::Hybrid);
        assert_eq!(hyb_swb.bandwidth, OpusBandwidth::Superwideband);
        assert_eq!(hyb_swb.frame_duration_us, 10_000);

        let hyb_fb = OpusToc::from_byte((15 << 3) | 0x04);
        assert_eq!(hyb_fb.mode, OpusMode::Hybrid);
        assert_eq!(hyb_fb.bandwidth, OpusBandwidth::Fullband);
        assert_eq!(hyb_fb.frame_duration_us, 20_000);
        assert_eq!(hyb_fb.frame_samples_48k, 960);

        // CELT-only NB/WB/SWB/FB: 2.5, 5, 10, 20 ms (configs 16..=31)
        let celt_fb_2_5 = OpusToc::from_byte((28 << 3) | 0x04);
        assert_eq!(celt_fb_2_5.mode, OpusMode::CeltOnly);
        assert_eq!(celt_fb_2_5.bandwidth, OpusBandwidth::Fullband);
        assert_eq!(celt_fb_2_5.frame_duration_us, 2_500);
        assert_eq!(celt_fb_2_5.frame_samples_48k, 120);

        let celt_fb_20 = OpusToc::from_byte((31 << 3) | 0x04);
        assert_eq!(celt_fb_20.mode, OpusMode::CeltOnly);
        assert_eq!(celt_fb_20.bandwidth, OpusBandwidth::Fullband);
        assert_eq!(celt_fb_20.frame_duration_us, 20_000);
        assert_eq!(celt_fb_20.frame_samples_48k, 960);
    }

    #[test]
    fn opus_packet_codes_0_1_2_3_cbr_vbr_and_padding() {
        // Code 0: 1 frame, CELT FB 20 ms stereo (config 31, s=1, c=0 -> 0xFC)
        let pkt0 = parse_opus_packet(&[0xFC, 0x11, 0x22, 0x33]).expect("code 0");
        assert_eq!(pkt0.frame_count(), 1);
        assert!(!pkt0.is_vbr);
        assert_eq!(pkt0.frames[0], &[0x11, 0x22, 0x33]);
        assert_eq!(pkt0.total_duration_us(), 20_000);

        // Code 1: 2 equal CBR frames (config 31, s=1, c=1 -> 0xFD)
        let pkt1 = parse_opus_packet(&[0xFD, 0xAA, 0xBB, 0xCC, 0xDD]).expect("code 1");
        assert_eq!(pkt1.frame_count(), 2);
        assert!(!pkt1.is_vbr);
        assert_eq!(pkt1.frames[0], &[0xAA, 0xBB]);
        assert_eq!(pkt1.frames[1], &[0xCC, 0xDD]);
        assert_eq!(pkt1.total_duration_us(), 40_000);

        // Code 2: 2 VBR frames (config 31, s=1, c=2 -> 0xFE), len1 = 3, len2 = 2
        let pkt2 = parse_opus_packet(&[0xFE, 3, 1, 2, 3, 4, 5]).expect("code 2");
        assert_eq!(pkt2.frame_count(), 2);
        assert!(pkt2.is_vbr);
        assert_eq!(pkt2.frames[0], &[1, 2, 3]);
        assert_eq!(pkt2.frames[1], &[4, 5]);

        // Code 3 CBR with padding: 3 frames of 2 bytes each + 4 bytes padding
        // TOC: config 31, s=1, c=3 -> 0xFF
        // Count byte: v=0, p=1, M=3 -> 0x43
        // Padding length byte: 4
        let pkt3_cbr = parse_opus_packet(&[
            0xFF, 0x43, 4, // header + padding len
            0xA1, 0xA2, 0xB1, 0xB2, 0xC1, 0xC2, // 3 CBR frames
            0x00, 0x00, 0x00, 0x00, // 4 bytes padding
        ])
        .expect("code 3 CBR + pad");
        assert_eq!(pkt3_cbr.frame_count(), 3);
        assert!(!pkt3_cbr.is_vbr);
        assert_eq!(pkt3_cbr.padding_bytes, 4);
        assert_eq!(pkt3_cbr.frames[0], &[0xA1, 0xA2]);
        assert_eq!(pkt3_cbr.frames[1], &[0xB1, 0xB2]);
        assert_eq!(pkt3_cbr.frames[2], &[0xC1, 0xC2]);
        assert_eq!(pkt3_cbr.total_duration_us(), 60_000);

        // Code 3 VBR with multi-byte (255 + 2) padding = 256 bytes padding:
        // TOC: config 30 (10 ms CELT FB), s=1, c=3 -> 0xF7
        // Count byte: v=1, p=1, M=3 -> 0xC3
        let mut pkt3_vbr_bytes = vec![0xF7, 0xC3, 255, 2, 2, 1]; // len0=2, len1=1, len2=remainder(3)
        pkt3_vbr_bytes.extend_from_slice(&[0x10, 0x11, 0x20, 0x30, 0x31, 0x32]);
        pkt3_vbr_bytes.extend(core::iter::repeat_n(0u8, 256));
        let pkt3_vbr = parse_opus_packet(&pkt3_vbr_bytes).expect("code 3 VBR + 256B pad");
        assert_eq!(pkt3_vbr.frame_count(), 3);
        assert!(pkt3_vbr.is_vbr);
        assert_eq!(pkt3_vbr.padding_bytes, 256);
        assert_eq!(pkt3_vbr.frames[0], &[0x10, 0x11]);
        assert_eq!(pkt3_vbr.frames[1], &[0x20]);
        assert_eq!(pkt3_vbr.frames[2], &[0x30, 0x31, 0x32]);
        assert_eq!(pkt3_vbr.total_duration_us(), 30_000);
    }

    #[test]
    fn opus_head_and_opus_tags_parsing_and_roundtrip() {
        // Stereo OpusHead with pre_skip = 312, input_rate = 48000, gain = -256 (-1.0 dB)
        let mut head_bytes = Vec::new();
        head_bytes.extend_from_slice(b"OpusHead");
        head_bytes.push(1); // version
        head_bytes.push(2); // stereo
        head_bytes.extend_from_slice(&312u16.to_le_bytes());
        head_bytes.extend_from_slice(&48_000u32.to_le_bytes());
        head_bytes.extend_from_slice(&(-256i16).to_le_bytes());
        head_bytes.push(0); // channel mapping family 0

        let head = parse_opus_head(&head_bytes).expect("parse OpusHead");
        assert_eq!(head.version, 1);
        assert_eq!(head.channel_count, 2);
        assert_eq!(head.pre_skip, 312);
        assert_eq!(head.input_sample_rate, 48_000);
        assert_eq!(head.output_gain_q7_8, -256);
        assert_eq!(head.output_gain_millidb(), -1_000);
        assert_eq!(head.stream_count, 1);
        assert_eq!(head.coupled_count, 1);
        assert_eq!(head.to_bytes(), head_bytes);

        // OpusTags with vendor + 2 comments
        let vendor = b"sex-codecs-opus";
        let c0 = b"TITLE=Test Track";
        let c1 = b"ARTIST=SexOS";
        let mut tags_bytes = Vec::new();
        tags_bytes.extend_from_slice(b"OpusTags");
        tags_bytes.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags_bytes.extend_from_slice(vendor);
        tags_bytes.extend_from_slice(&2u32.to_le_bytes());
        tags_bytes.extend_from_slice(&(c0.len() as u32).to_le_bytes());
        tags_bytes.extend_from_slice(c0);
        tags_bytes.extend_from_slice(&(c1.len() as u32).to_le_bytes());
        tags_bytes.extend_from_slice(c1);

        let tags = parse_opus_tags(&tags_bytes).expect("parse OpusTags");
        assert_eq!(tags.vendor, "sex-codecs-opus");
        assert_eq!(tags.comments, vec!["TITLE=Test Track", "ARTIST=SexOS"]);
    }

    #[test]
    fn opus_timing_calculator_and_webcodecs_audio_decoder_wiring() {
        let head = OpusHead {
            version: 1,
            channel_count: 2,
            pre_skip: 312,
            input_sample_rate: 48_000,
            output_gain_q7_8: 0,
            channel_mapping_family: 0,
            stream_count: 1,
            coupled_count: 1,
            channel_mapping: vec![0, 1],
        };

        let mut dec = AudioDecoder::new();
        configure_audio_decoder_from_opus_head(&mut dec, &head).expect("configure from OpusHead");

        // Submit two 20 ms CELT FB stereo packets (TOC = 0xFC -> 960 samples @ 48 kHz each)
        dec.decode(EncodedAudioChunk {
            chunk_type: EncodedAudioChunkType::Key,
            timestamp_us: 0,
            duration_us: None,
            data: vec![0xFC, 0x01, 0x02, 0x03],
        })
        .expect("enqueue packet 0");

        dec.decode(EncodedAudioChunk {
            chunk_type: EncodedAudioChunkType::Delta,
            timestamp_us: 13_500,
            duration_us: None,
            data: vec![0xFC, 0x04, 0x05, 0x06],
        })
        .expect("enqueue packet 1");

        let out = dec.flush().expect("flush opus");
        assert_eq!(out.len(), 2);
        // First packet trims 312 pre-skip samples: 960 - 312 = 648 samples (13_500 us)
        assert_eq!(out[0].number_of_frames, 648);
        assert_eq!(out[0].duration_us, Some(13_500));
        // Second packet emits full 960 samples (20_000 us)
        assert_eq!(out[1].number_of_frames, 960);
        assert_eq!(out[1].duration_us, Some(20_000));
    }

    #[test]
    fn malformed_and_truncated_opus_inputs_never_panic() {
        assert_eq!(parse_opus_packet(&[]), Err(OpusError::EmptyPacket));
        // Code 1 with odd payload length (3 bytes)
        assert_eq!(
            parse_opus_packet(&[0xFD, 1, 2, 3]),
            Err(OpusError::InvalidCode1Length)
        );
        // Code 2 truncated length / out of bounds
        assert_eq!(parse_opus_packet(&[0xFE]), Err(OpusError::TruncatedPacket));
        assert_eq!(
            parse_opus_packet(&[0xFE, 50, 1, 2]),
            Err(OpusError::FrameLengthOutOfBounds)
        );
        // Code 3 M = 0
        assert_eq!(
            parse_opus_packet(&[0xFF, 0x00]),
            Err(OpusError::InvalidFrameCount)
        );
        // Code 3 duration > 120 ms (7 x 20 ms = 140 ms)
        assert_eq!(
            parse_opus_packet(&[0xFF, 0x07, 0, 0, 0, 0, 0, 0, 0]),
            Err(OpusError::PacketDurationExceeds120Ms)
        );
        // Code 3 CBR indivisible
        assert_eq!(
            parse_opus_packet(&[0xFF, 0x03, 1, 2, 3, 4]),
            Err(OpusError::InvalidCbrLength)
        );
        // Code 3 padding exceeds packet
        assert_eq!(
            parse_opus_packet(&[0xFF, 0x41, 100, 1, 2]),
            Err(OpusError::InvalidPadding)
        );
        // Truncated / bad OpusHead & OpusTags
        assert_eq!(parse_opus_head(b"OpusHead"), Err(OpusError::TruncatedPacket));
        assert!(matches!(
            parse_opus_head(&[0u8; 19]),
            Err(OpusError::InvalidOpusHead(_))
        ));
        assert_eq!(parse_opus_tags(b"OpusTags"), Err(OpusError::TruncatedPacket));
    }
}
