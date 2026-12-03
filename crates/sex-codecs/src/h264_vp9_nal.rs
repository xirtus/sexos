// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust, zero-panic H.264/AVC Bitstream/SPS/PPS Parser, VP9 Uncompressed
//! Header & Superframe Index Parser, and RFC 6381 / MSE `isTypeSupported`
//! Codec Negotiator.
//!
//! * Pure `#![no_std]` + `alloc` compatible with `#![forbid(unsafe_code)]`.
//! * Zero external crate dependencies.
//! * Strict bounds checking and checked arithmetic on all Exp-Golomb reads,
//!   NAL start codes, length prefixes, VP9 headers, and superframe indices.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Maximum Exp-Golomb leading zero bits permitted (`0..=31`, preventing shift overflow).
pub const MAX_EXP_GOLOMB_LEADING_ZEROS: u8 = 31;

/// Maximum `num_ref_frames_in_pic_order_cnt_cycle` permitted by ITU-T H.264 §7.4.2.1.1.
pub const MAX_POC_CYCLE_LENGTH: u32 = 255;

/// Maximum `sps_id` permitted by ITU-T H.264 §7.4.2.1.1.
pub const MAX_SPS_ID: u32 = 31;

/// Maximum `pps_id` permitted by ITU-T H.264 §7.4.2.2.
pub const MAX_PPS_ID: u32 = 255;

/// VP9 keyframe / intra-only 3-byte sync code (`0x49 0x83 0x42`).
pub const VP9_SYNC_CODE: [u8; 3] = [0x49, 0x83, 0x42];

/// Errors produced by H.264, VP9, and codec negotiation parsers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecParseError {
    /// Input byte slice is empty.
    EmptyInput,
    /// Bitstream ended unexpectedly while reading bits or bytes.
    TruncatedBitstream,
    /// Annex-B bitstream did not contain a valid start code (`00 00 01` or `00 00 00 01`).
    InvalidStartCode,
    /// NAL unit header is missing or has `forbidden_zero_bit == 1`.
    InvalidNalHeader,
    /// AVCC NAL length prefix size must be in `1..=4`.
    InvalidLengthSize(u8),
    /// Declared NAL unit length exceeds remaining input bytes.
    LengthExceedsInput,
    /// Exp-Golomb codeword exceeded 32-bit range.
    ExpGolombOverflow,
    /// H.264 Sequence Parameter Set (SPS) syntax or range violation.
    InvalidSps(&'static str),
    /// H.264 Picture Parameter Set (PPS) syntax or range violation.
    InvalidPps(&'static str),
    /// ISO/IEC 14496-15 `avcC` decoder configuration record is malformed.
    InvalidAvcc(&'static str),
    /// VP9 uncompressed header frame marker was not `0b10`.
    InvalidVp9Marker(u8),
    /// VP9 keyframe / intra-only sync code did not match `0x49 0x83 0x42`.
    InvalidVp9SyncCode([u8; 3]),
    /// VP9 uncompressed frame header syntax or profile constraint violation.
    InvalidVp9Header(&'static str),
    /// VP9 Annex-B superframe index is malformed or inconsistent.
    InvalidVp9Superframe(&'static str),
    /// VP9 superframe declared frame sizes exceed available payload bytes.
    TruncatedVp9Superframe,
    /// Checked arithmetic overflow.
    ArithmeticOverflow,
}

impl fmt::Display for CodecParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "empty bitstream input"),
            Self::TruncatedBitstream => write!(f, "truncated bitstream"),
            Self::InvalidStartCode => write!(f, "missing or invalid Annex-B start code"),
            Self::InvalidNalHeader => write!(f, "invalid H.264 NAL unit header"),
            Self::InvalidLengthSize(n) => write!(f, "invalid AVCC length size {n} (expected 1..=4)"),
            Self::LengthExceedsInput => write!(f, "NAL unit length exceeds remaining input"),
            Self::ExpGolombOverflow => write!(f, "Exp-Golomb codeword overflow"),
            Self::InvalidSps(msg) => write!(f, "invalid H.264 SPS: {msg}"),
            Self::InvalidPps(msg) => write!(f, "invalid H.264 PPS: {msg}"),
            Self::InvalidAvcc(msg) => write!(f, "invalid avcC record: {msg}"),
            Self::InvalidVp9Marker(m) => write!(f, "invalid VP9 frame marker 0b{m:02b}"),
            Self::InvalidVp9SyncCode(code) => {
                write!(
                    f,
                    "invalid VP9 sync code {:02X} {:02X} {:02X}",
                    code[0], code[1], code[2]
                )
            }
            Self::InvalidVp9Header(msg) => write!(f, "invalid VP9 frame header: {msg}"),
            Self::InvalidVp9Superframe(msg) => write!(f, "invalid VP9 superframe: {msg}"),
            Self::TruncatedVp9Superframe => write!(f, "truncated VP9 superframe payload"),
            Self::ArithmeticOverflow => write!(f, "checked arithmetic overflow"),
        }
    }
}

impl core::error::Error for CodecParseError {}

// ============================================================================
// MSB-first Bitstream & Exp-Golomb Reader
// ============================================================================

/// Zero-panic MSB-first bitstream reader supporting arbitrary bit reads and
/// ITU-T H.264 unsigned/signed Exp-Golomb decoding (`ue(v)` / `se(v)`).
#[derive(Clone, Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8,
}

impl<'a> BitReader<'a> {
    /// Creates a new bitstream reader positioned at bit 0 of `data`.
    #[inline]
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    /// Returns the total number of bits remaining in the buffer.
    #[inline]
    pub fn bits_remaining(&self) -> usize {
        if self.byte_pos >= self.data.len() {
            return 0;
        }
        let full_bytes = self.data.len() - self.byte_pos;
        full_bytes
            .saturating_mul(8)
            .saturating_sub(self.bit_pos as usize)
    }

    /// Returns the current bit offset from the start of the buffer.
    #[inline]
    pub fn bit_position(&self) -> usize {
        self.byte_pos
            .saturating_mul(8)
            .saturating_add(self.bit_pos as usize)
    }

    /// Returns `true` if the reader is aligned to an 8-bit byte boundary.
    #[inline]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bit_pos == 0
    }

    /// Advances to the next byte boundary if not already byte-aligned.
    #[inline]
    pub fn align_to_byte(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos = self.byte_pos.saturating_add(1).min(self.data.len());
        }
    }

    /// Reads a single bit (`0` or `1`).
    #[inline]
    pub fn read_bit(&mut self) -> Result<u8, CodecParseError> {
        let byte = *self
            .data
            .get(self.byte_pos)
            .ok_or(CodecParseError::TruncatedBitstream)?;
        let bit = (byte >> (7 - self.bit_pos)) & 1;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Ok(bit)
    }

    /// Reads a single boolean flag (`1` -> `true`, `0` -> `false`).
    #[inline]
    pub fn read_bool(&mut self) -> Result<bool, CodecParseError> {
        Ok(self.read_bit()? != 0)
    }

    /// Reads `n` bits (`0..=32`) in big-endian (MSB-first) order.
    pub fn read_bits(&mut self, n: u8) -> Result<u32, CodecParseError> {
        if n == 0 {
            return Ok(0);
        }
        if n > 32 || (n as usize) > self.bits_remaining() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        let mut value: u32 = 0;
        let mut remaining = n;
        while remaining > 0 {
            let byte = *self
                .data
                .get(self.byte_pos)
                .ok_or(CodecParseError::TruncatedBitstream)?;
            let avail = 8 - self.bit_pos;
            let take = remaining.min(avail);
            let shift = avail - take;
            let mask: u8 = if take == 8 {
                0xFF
            } else {
                (1u8 << take) - 1
            };
            let bits = (byte >> shift) & mask;
            value = (value << take) | u32::from(bits);
            self.bit_pos += take;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
            remaining -= take;
        }
        Ok(value)
    }

    /// Skips `n` bits, returning `TruncatedBitstream` if fewer than `n` bits remain.
    pub fn skip_bits(&mut self, n: usize) -> Result<(), CodecParseError> {
        if n > self.bits_remaining() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        let total_bits = (self.bit_pos as usize)
            .checked_add(n)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        self.byte_pos = self
            .byte_pos
            .checked_add(total_bits / 8)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        self.bit_pos = (total_bits % 8) as u8;
        Ok(())
    }

    /// Reads an unsigned 8-bit integer (not necessarily byte-aligned).
    #[inline]
    pub fn read_u8(&mut self) -> Result<u8, CodecParseError> {
        Ok(self.read_bits(8)? as u8)
    }

    /// Reads an unsigned 16-bit big-endian integer (not necessarily byte-aligned).
    #[inline]
    pub fn read_u16(&mut self) -> Result<u16, CodecParseError> {
        Ok(self.read_bits(16)? as u16)
    }

    /// Reads an unsigned Exp-Golomb coded integer `ue(v)` per ITU-T H.264 §9.1.
    pub fn read_ue(&mut self) -> Result<u32, CodecParseError> {
        let mut leading_zeros: u8 = 0;
        loop {
            let bit = self.read_bit()?;
            if bit == 1 {
                break;
            }
            leading_zeros += 1;
            if leading_zeros > MAX_EXP_GOLOMB_LEADING_ZEROS {
                return Err(CodecParseError::ExpGolombOverflow);
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let suffix = u64::from(self.read_bits(leading_zeros)?);
        let base = (1u64 << leading_zeros) - 1;
        let code_num = base
            .checked_add(suffix)
            .ok_or(CodecParseError::ExpGolombOverflow)?;
        u32::try_from(code_num).map_err(|_| CodecParseError::ExpGolombOverflow)
    }

    /// Reads a signed Exp-Golomb coded integer `se(v)` per ITU-T H.264 §9.1.1.
    pub fn read_se(&mut self) -> Result<i32, CodecParseError> {
        let code_num = u64::from(self.read_ue()?);
        if code_num == 0 {
            return Ok(0);
        }
        let signed = if (code_num & 1) == 1 {
            ((code_num + 1) / 2) as i64
        } else {
            -((code_num / 2) as i64)
        };
        i32::try_from(signed).map_err(|_| CodecParseError::ExpGolombOverflow)
    }
}

// ============================================================================
// H.264 / AVC Annex-B & AVCC NAL Parser, SPS, PPS & avcC
// ============================================================================

/// ITU-T H.264 Table 7-1 NAL unit type (`nal_unit_type`, 5-bit field).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NalType {
    Unspecified,
    CodedSliceNonIdr,
    SliceDataPartitionA,
    SliceDataPartitionB,
    SliceDataPartitionC,
    CodedSliceIdr,
    Sei,
    Sps,
    Pps,
    Aud,
    EndOfSequence,
    EndOfStream,
    FillerData,
    SpsExtension,
    PrefixNal,
    SubsetSps,
    Reserved(u8),
}

impl NalType {
    /// Decodes a 5-bit `nal_unit_type` value.
    #[inline]
    pub const fn from_u8(val: u8) -> Self {
        match val & 0x1F {
            0 => Self::Unspecified,
            1 => Self::CodedSliceNonIdr,
            2 => Self::SliceDataPartitionA,
            3 => Self::SliceDataPartitionB,
            4 => Self::SliceDataPartitionC,
            5 => Self::CodedSliceIdr,
            6 => Self::Sei,
            7 => Self::Sps,
            8 => Self::Pps,
            9 => Self::Aud,
            10 => Self::EndOfSequence,
            11 => Self::EndOfStream,
            12 => Self::FillerData,
            13 => Self::SpsExtension,
            14 => Self::PrefixNal,
            15 => Self::SubsetSps,
            other => Self::Reserved(other),
        }
    }

    /// Encodes back to its 5-bit numeric identifier.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Unspecified => 0,
            Self::CodedSliceNonIdr => 1,
            Self::SliceDataPartitionA => 2,
            Self::SliceDataPartitionB => 3,
            Self::SliceDataPartitionC => 4,
            Self::CodedSliceIdr => 5,
            Self::Sei => 6,
            Self::Sps => 7,
            Self::Pps => 8,
            Self::Aud => 9,
            Self::EndOfSequence => 10,
            Self::EndOfStream => 11,
            Self::FillerData => 12,
            Self::SpsExtension => 13,
            Self::PrefixNal => 14,
            Self::SubsetSps => 15,
            Self::Reserved(v) => v & 0x1F,
        }
    }
}

/// Parsed H.264/AVC Network Abstraction Layer (NAL) unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NalUnit<'a> {
    /// `forbidden_zero_bit` (always `false` for valid H.264 NAL units).
    pub forbidden_zero_bit: bool,
    /// Reference priority indicator (`0..=3`).
    pub nal_ref_idc: u8,
    /// 5-bit NAL unit type.
    pub nal_type: NalType,
    /// Full NAL unit bytes starting with the 1-byte NAL header (excluding start code / length prefix).
    pub raw_bytes: &'a [u8],
}

impl<'a> NalUnit<'a> {
    /// Parses a single NAL unit slice (header + EBSP payload).
    pub fn parse(raw_bytes: &'a [u8]) -> Result<Self, CodecParseError> {
        let header = *raw_bytes.first().ok_or(CodecParseError::InvalidNalHeader)?;
        let forbidden_zero_bit = (header & 0x80) != 0;
        if forbidden_zero_bit {
            return Err(CodecParseError::InvalidNalHeader);
        }
        let nal_ref_idc = (header >> 5) & 0x03;
        let nal_type = NalType::from_u8(header & 0x1F);
        Ok(Self {
            forbidden_zero_bit,
            nal_ref_idc,
            nal_type,
            raw_bytes,
        })
    }

    /// Returns the raw EBSP payload following the 1-byte NAL header.
    #[inline]
    pub fn ebsp_payload(&self) -> &'a [u8] {
        if self.raw_bytes.len() > 1 {
            &self.raw_bytes[1..]
        } else {
            &[]
        }
    }

    /// Returns the Raw Byte Sequence Payload (RBSP) with `00 00 03` emulation
    /// prevention bytes removed.
    pub fn rbsp_payload(&self) -> Vec<u8> {
        strip_emulation_prevention(self.ebsp_payload())
    }
}

/// Strips H.264/HEVC emulation prevention bytes (`0x00 0x00 0x03` -> `0x00 0x00`)
/// per ITU-T H.264 §7.3.1.
pub fn strip_emulation_prevention(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zero_count: usize = 0;
    for &byte in data {
        if zero_count >= 2 && byte == 0x03 {
            zero_count = 0;
            continue;
        }
        out.push(byte);
        if byte == 0x00 {
            zero_count += 1;
        } else {
            zero_count = 0;
        }
    }
    out
}

/// Finds the next Annex-B start code (`00 00 01` or `00 00 00 01`) starting at
/// or after `from`. Returns `(start_code_offset, payload_start_offset)`.
fn find_annexb_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    if from >= data.len() || data.len().saturating_sub(from) < 3 {
        return None;
    }
    let mut i = from;
    while i + 2 < data.len() {
        if data[i] == 0x00 && data[i + 1] == 0x00 {
            if data[i + 2] == 0x01 {
                return Some((i, i + 3));
            }
            if i + 3 < data.len() && data[i + 2] == 0x00 && data[i + 3] == 0x01 {
                return Some((i, i + 4));
            }
        }
        i += 1;
    }
    None
}

/// Splits an Annex-B H.264 byte stream into individual [`NalUnit`] slices.
///
/// Handles both 3-byte (`00 00 01`) and 4-byte (`00 00 00 01`) start codes,
/// as well as leading zero-byte padding before start codes.
pub fn split_annexb_nals(data: &[u8]) -> Result<Vec<NalUnit<'_>>, CodecParseError> {
    if data.is_empty() {
        return Err(CodecParseError::EmptyInput);
    }
    let (_, mut nal_start) =
        find_annexb_start_code(data, 0).ok_or(CodecParseError::InvalidStartCode)?;
    let mut nals = Vec::new();

    loop {
        if let Some((next_sc_start, next_nal_start)) = find_annexb_start_code(data, nal_start) {
            // Trim any trailing 0x00 bytes that belong to a 4-byte (or longer zero-padded) start code.
            let mut nal_end = next_sc_start;
            while nal_end > nal_start && data[nal_end - 1] == 0x00 {
                nal_end -= 1;
            }
            if nal_end > nal_start {
                nals.push(NalUnit::parse(&data[nal_start..nal_end])?);
            }
            nal_start = next_nal_start;
        } else {
            if nal_start < data.len() {
                nals.push(NalUnit::parse(&data[nal_start..])?);
            }
            break;
        }
    }

    if nals.is_empty() {
        return Err(CodecParseError::InvalidNalHeader);
    }
    Ok(nals)
}

/// Splits an AVCC length-prefixed H.264 sample into individual [`NalUnit`] slices.
///
/// `length_size` is the big-endian NAL length field size in bytes (`1..=4`,
/// typically `4` as specified by `avcC`).
pub fn split_avcc_nals(data: &[u8], length_size: u8) -> Result<Vec<NalUnit<'_>>, CodecParseError> {
    if !(1..=4).contains(&length_size) {
        return Err(CodecParseError::InvalidLengthSize(length_size));
    }
    if data.is_empty() {
        return Err(CodecParseError::EmptyInput);
    }
    let len_bytes = length_size as usize;
    let mut offset = 0usize;
    let mut nals = Vec::new();

    while offset < data.len() {
        let header_end = offset
            .checked_add(len_bytes)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if header_end > data.len() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        let mut nal_len: usize = 0;
        for &b in &data[offset..header_end] {
            nal_len = (nal_len << 8) | (b as usize);
        }
        offset = header_end;
        if nal_len == 0 {
            return Err(CodecParseError::InvalidNalHeader);
        }
        let nal_end = offset
            .checked_add(nal_len)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if nal_end > data.len() {
            return Err(CodecParseError::LengthExceedsInput);
        }
        nals.push(NalUnit::parse(&data[offset..nal_end])?);
        offset = nal_end;
    }

    Ok(nals)
}

/// H.264 entropy coding mode signaled in PPS (`entropy_coding_mode_flag`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntropyCodingMode {
    /// Context-Adaptive Variable-Length Coding (Baseline profile).
    Cavlc,
    /// Context-Adaptive Binary Arithmetic Coding (Main / High profiles).
    Cabac,
}

/// Parsed H.264 Sequence Parameter Set (SPS) per ITU-T H.264 §7.3.2.1.1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct H264Sps {
    /// `profile_idc` (e.g. `66` = Baseline, `77` = Main, `100` = High).
    pub profile_idc: u8,
    /// Constraint set flags byte (`constraint_set0..5_flag` + 2 reserved bits).
    pub constraint_set_flags: u8,
    /// `level_idc` (e.g. `40` = Level 4.0, `51` = Level 5.1).
    pub level_idc: u8,
    /// `seq_parameter_set_id` (`0..=31`).
    pub sps_id: u32,
    /// `chroma_format_idc` (`0` = Monochrome, `1` = 4:2:0, `2` = 4:2:2, `3` = 4:4:4).
    pub chroma_format_idc: u32,
    /// `separate_colour_plane_flag` (only present when `chroma_format_idc == 3`).
    pub separate_colour_plane_flag: bool,
    /// Luma bit depth (`8 + bit_depth_luma_minus8`).
    pub bit_depth_luma: u8,
    /// Chroma bit depth (`8 + bit_depth_chroma_minus8`).
    pub bit_depth_chroma: u8,
    /// `log2_max_frame_num_minus4` (`0..=12`).
    pub log2_max_frame_num_minus4: u32,
    /// `pic_order_cnt_type` (`0..=2`).
    pub pic_order_cnt_type: u32,
    /// `max_num_ref_frames` (`0..=16`).
    pub max_num_ref_frames: u32,
    /// Picture width in macroblocks (`pic_width_in_mbs_minus1 + 1`).
    pub pic_width_in_mbs: u32,
    /// Picture height in map units (`pic_height_in_map_units_minus1 + 1`).
    pub pic_height_in_map_units: u32,
    /// `frame_mbs_only_flag` (`true` = progressive frames only, `false` = interlaced allowed).
    pub frame_mbs_only_flag: bool,
    /// `mb_adaptive_frame_field_flag`.
    pub mb_adaptive_frame_field_flag: bool,
    /// `direct_8x8_inference_flag`.
    pub direct_8x8_inference_flag: bool,
    /// `frame_cropping_flag`.
    pub frame_cropping_flag: bool,
    /// Raw crop offsets in chroma-subsampled crop units.
    pub frame_crop_left_offset: u32,
    /// Raw right crop offset.
    pub frame_crop_right_offset: u32,
    /// Raw top crop offset.
    pub frame_crop_top_offset: u32,
    /// Raw bottom crop offset.
    pub frame_crop_bottom_offset: u32,
    /// Coded picture width in luma samples (multiple of 16).
    pub coded_width: u32,
    /// Coded picture height in luma samples (multiple of 16 or 32).
    pub coded_height: u32,
    /// Cropped display width in luma samples.
    pub width: u32,
    /// Cropped display height in luma samples.
    pub height: u32,
}

impl H264Sps {
    /// Formats the RFC 6381 `avc1.PPCCLL` codec string for this SPS.
    pub fn codec_string(&self) -> String {
        format!(
            "avc1.{:02X}{:02X}{:02X}",
            self.profile_idc, self.constraint_set_flags, self.level_idc
        )
    }
}

/// Skips an H.264 scaling list (`size` = 16 for 4x4 or 64 for 8x8) per §7.3.2.1.1.1.
fn skip_h264_scaling_list(reader: &mut BitReader<'_>, size: usize) -> Result<(), CodecParseError> {
    let mut last_scale: i32 = 8;
    let mut next_scale: i32 = 8;
    for _ in 0..size {
        if next_scale != 0 {
            let delta_scale = reader.read_se()?;
            next_scale = (last_scale + delta_scale + 256).rem_euclid(256);
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    Ok(())
}

/// Returns `true` if `profile_idc` carries High-profile chroma/bit-depth syntax in SPS.
#[inline]
const fn is_high_profile_idc(profile_idc: u8) -> bool {
    matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    )
}

/// Parses an H.264 SPS from a complete NAL unit (including the 1-byte NAL header).
///
/// Validates that `nal_type == NalType::Sps` and strips emulation prevention bytes.
pub fn parse_h264_sps(nal_bytes: &[u8]) -> Result<H264Sps, CodecParseError> {
    let nal = NalUnit::parse(nal_bytes)?;
    if nal.nal_type != NalType::Sps {
        return Err(CodecParseError::InvalidSps("NAL unit type is not SPS (7)"));
    }
    let rbsp = nal.rbsp_payload();
    parse_h264_sps_rbsp(&rbsp)
}

/// Parses an H.264 SPS directly from an already de-emulated RBSP payload.
pub fn parse_h264_sps_rbsp(rbsp: &[u8]) -> Result<H264Sps, CodecParseError> {
    if rbsp.len() < 4 {
        return Err(CodecParseError::TruncatedBitstream);
    }
    let mut br = BitReader::new(rbsp);
    let profile_idc = br.read_u8()?;
    let constraint_set_flags = br.read_u8()?;
    let level_idc = br.read_u8()?;
    let sps_id = br.read_ue()?;
    if sps_id > MAX_SPS_ID {
        return Err(CodecParseError::InvalidSps("sps_id out of range (0..=31)"));
    }

    let mut chroma_format_idc: u32 = 1;
    let mut separate_colour_plane_flag = false;
    let mut bit_depth_luma_minus8: u32 = 0;
    let mut bit_depth_chroma_minus8: u32 = 0;

    if is_high_profile_idc(profile_idc) {
        chroma_format_idc = br.read_ue()?;
        if chroma_format_idc > 3 {
            return Err(CodecParseError::InvalidSps(
                "chroma_format_idc out of range (0..=3)",
            ));
        }
        if chroma_format_idc == 3 {
            separate_colour_plane_flag = br.read_bool()?;
        }
        bit_depth_luma_minus8 = br.read_ue()?;
        if bit_depth_luma_minus8 > 6 {
            return Err(CodecParseError::InvalidSps(
                "bit_depth_luma_minus8 out of range (0..=6)",
            ));
        }
        bit_depth_chroma_minus8 = br.read_ue()?;
        if bit_depth_chroma_minus8 > 6 {
            return Err(CodecParseError::InvalidSps(
                "bit_depth_chroma_minus8 out of range (0..=6)",
            ));
        }
        let _qpprime_y_zero_transform_bypass_flag = br.read_bool()?;
        let seq_scaling_matrix_present_flag = br.read_bool()?;
        if seq_scaling_matrix_present_flag {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                let present = br.read_bool()?;
                if present {
                    let size = if i < 6 { 16 } else { 64 };
                    skip_h264_scaling_list(&mut br, size)?;
                }
            }
        }
    }

    let log2_max_frame_num_minus4 = br.read_ue()?;
    if log2_max_frame_num_minus4 > 12 {
        return Err(CodecParseError::InvalidSps(
            "log2_max_frame_num_minus4 out of range (0..=12)",
        ));
    }

    let pic_order_cnt_type = br.read_ue()?;
    match pic_order_cnt_type {
        0 => {
            let log2_max_poc_lsb_minus4 = br.read_ue()?;
            if log2_max_poc_lsb_minus4 > 12 {
                return Err(CodecParseError::InvalidSps(
                    "log2_max_pic_order_cnt_lsb_minus4 out of range (0..=12)",
                ));
            }
        }
        1 => {
            let _delta_pic_order_always_zero_flag = br.read_bool()?;
            let _offset_for_non_ref_pic = br.read_se()?;
            let _offset_for_top_to_bottom_field = br.read_se()?;
            let num_ref_frames_in_poc_cycle = br.read_ue()?;
            if num_ref_frames_in_poc_cycle > MAX_POC_CYCLE_LENGTH {
                return Err(CodecParseError::InvalidSps(
                    "num_ref_frames_in_pic_order_cnt_cycle exceeds 255",
                ));
            }
            for _ in 0..num_ref_frames_in_poc_cycle {
                let _offset = br.read_se()?;
            }
        }
        2 => {}
        _ => {
            return Err(CodecParseError::InvalidSps(
                "pic_order_cnt_type out of range (0..=2)",
            ));
        }
    }

    let max_num_ref_frames = br.read_ue()?;
    if max_num_ref_frames > 16 {
        return Err(CodecParseError::InvalidSps(
            "max_num_ref_frames exceeds 16",
        ));
    }
    let _gaps_in_frame_num_value_allowed_flag = br.read_bool()?;

    let pic_width_in_mbs_minus1 = br.read_ue()?;
    let pic_height_in_map_units_minus1 = br.read_ue()?;
    let pic_width_in_mbs = pic_width_in_mbs_minus1
        .checked_add(1)
        .ok_or(CodecParseError::ArithmeticOverflow)?;
    let pic_height_in_map_units = pic_height_in_map_units_minus1
        .checked_add(1)
        .ok_or(CodecParseError::ArithmeticOverflow)?;

    let frame_mbs_only_flag = br.read_bool()?;
    let mb_adaptive_frame_field_flag = if !frame_mbs_only_flag {
        br.read_bool()?
    } else {
        false
    };
    let direct_8x8_inference_flag = br.read_bool()?;

    let frame_cropping_flag = br.read_bool()?;
    let (
        frame_crop_left_offset,
        frame_crop_right_offset,
        frame_crop_top_offset,
        frame_crop_bottom_offset,
    ) = if frame_cropping_flag {
        (br.read_ue()?, br.read_ue()?, br.read_ue()?, br.read_ue()?)
    } else {
        (0, 0, 0, 0)
    };

    // Compute exact coded and cropped dimensions per ITU-T H.264 §7.4.2.1.1.
    let frame_factor: u32 = if frame_mbs_only_flag { 1 } else { 2 };
    let coded_width = pic_width_in_mbs
        .checked_mul(16)
        .ok_or(CodecParseError::ArithmeticOverflow)?;
    let coded_height = pic_height_in_map_units
        .checked_mul(16)
        .and_then(|v| v.checked_mul(frame_factor))
        .ok_or(CodecParseError::ArithmeticOverflow)?;

    let chroma_array_type = if separate_colour_plane_flag {
        0
    } else {
        chroma_format_idc
    };
    let (crop_unit_x, crop_unit_y): (u32, u32) = match chroma_array_type {
        0 => (1, frame_factor),
        1 => (2, 2 * frame_factor),
        2 => (2, frame_factor),
        3 => (1, frame_factor),
        _ => return Err(CodecParseError::InvalidSps("invalid chroma_array_type")),
    };

    let crop_x = frame_crop_left_offset
        .checked_add(frame_crop_right_offset)
        .and_then(|v| v.checked_mul(crop_unit_x))
        .ok_or(CodecParseError::ArithmeticOverflow)?;
    let crop_y = frame_crop_top_offset
        .checked_add(frame_crop_bottom_offset)
        .and_then(|v| v.checked_mul(crop_unit_y))
        .ok_or(CodecParseError::ArithmeticOverflow)?;

    if crop_x >= coded_width || crop_y >= coded_height {
        return Err(CodecParseError::InvalidSps(
            "frame crop offsets exceed coded picture dimensions",
        ));
    }

    let width = coded_width - crop_x;
    let height = coded_height - crop_y;

    Ok(H264Sps {
        profile_idc,
        constraint_set_flags,
        level_idc,
        sps_id,
        chroma_format_idc,
        separate_colour_plane_flag,
        bit_depth_luma: (8 + bit_depth_luma_minus8) as u8,
        bit_depth_chroma: (8 + bit_depth_chroma_minus8) as u8,
        log2_max_frame_num_minus4,
        pic_order_cnt_type,
        max_num_ref_frames,
        pic_width_in_mbs,
        pic_height_in_map_units,
        frame_mbs_only_flag,
        mb_adaptive_frame_field_flag,
        direct_8x8_inference_flag,
        frame_cropping_flag,
        frame_crop_left_offset,
        frame_crop_right_offset,
        frame_crop_top_offset,
        frame_crop_bottom_offset,
        coded_width,
        coded_height,
        width,
        height,
    })
}

/// Parsed H.264 Picture Parameter Set (PPS) per ITU-T H.264 §7.3.2.2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct H264Pps {
    /// `pic_parameter_set_id` (`0..=255`).
    pub pps_id: u32,
    /// Referenced `seq_parameter_set_id` (`0..=31`).
    pub sps_id: u32,
    /// `entropy_coding_mode_flag` (`false` = CAVLC, `true` = CABAC).
    pub entropy_coding_mode_flag: bool,
    /// `bottom_field_pic_order_in_frame_present_flag`.
    pub bottom_field_pic_order_in_frame_present_flag: bool,
    /// `num_slice_groups_minus1` (`0..=7`).
    pub num_slice_groups_minus1: u32,
    /// `num_ref_idx_l0_default_active_minus1` (when `num_slice_groups_minus1 == 0`).
    pub num_ref_idx_l0_default_active_minus1: u32,
    /// `num_ref_idx_l1_default_active_minus1` (when `num_slice_groups_minus1 == 0`).
    pub num_ref_idx_l1_default_active_minus1: u32,
    /// `weighted_pred_flag`.
    pub weighted_pred_flag: bool,
    /// `weighted_bipred_idc` (`0..=2`).
    pub weighted_bipred_idc: u8,
    /// `pic_init_qp_minus26` (`-26..=25` for 8-bit).
    pub pic_init_qp_minus26: i32,
    /// `pic_init_qs_minus26`.
    pub pic_init_qs_minus26: i32,
    /// `chroma_qp_index_offset` (`-12..=12`).
    pub chroma_qp_index_offset: i32,
    /// `deblocking_filter_control_present_flag`.
    pub deblocking_filter_control_present_flag: bool,
    /// `constrained_intra_pred_flag`.
    pub constrained_intra_pred_flag: bool,
    /// `redundant_pic_cnt_present_flag`.
    pub redundant_pic_cnt_present_flag: bool,
}

impl H264Pps {
    /// Returns the decoded [`EntropyCodingMode`] (`Cabac` or `Cavlc`).
    #[inline]
    pub const fn entropy_coding_mode(&self) -> EntropyCodingMode {
        if self.entropy_coding_mode_flag {
            EntropyCodingMode::Cabac
        } else {
            EntropyCodingMode::Cavlc
        }
    }
}

/// Parses an H.264 PPS from a complete NAL unit (including the 1-byte NAL header).
pub fn parse_h264_pps(nal_bytes: &[u8]) -> Result<H264Pps, CodecParseError> {
    let nal = NalUnit::parse(nal_bytes)?;
    if nal.nal_type != NalType::Pps {
        return Err(CodecParseError::InvalidPps("NAL unit type is not PPS (8)"));
    }
    let rbsp = nal.rbsp_payload();
    parse_h264_pps_rbsp(&rbsp)
}

/// Parses an H.264 PPS directly from an already de-emulated RBSP payload.
pub fn parse_h264_pps_rbsp(rbsp: &[u8]) -> Result<H264Pps, CodecParseError> {
    if rbsp.is_empty() {
        return Err(CodecParseError::TruncatedBitstream);
    }
    let mut br = BitReader::new(rbsp);
    let pps_id = br.read_ue()?;
    if pps_id > MAX_PPS_ID {
        return Err(CodecParseError::InvalidPps("pps_id out of range (0..=255)"));
    }
    let sps_id = br.read_ue()?;
    if sps_id > MAX_SPS_ID {
        return Err(CodecParseError::InvalidPps("sps_id out of range (0..=31)"));
    }
    let entropy_coding_mode_flag = br.read_bool()?;
    let bottom_field_pic_order_in_frame_present_flag = br.read_bool()?;
    let num_slice_groups_minus1 = br.read_ue()?;
    if num_slice_groups_minus1 > 7 {
        return Err(CodecParseError::InvalidPps(
            "num_slice_groups_minus1 out of range (0..=7)",
        ));
    }

    if num_slice_groups_minus1 > 0 {
        // Skip FMO slice group map fields only for supported map types or return cleanly.
        return Ok(H264Pps {
            pps_id,
            sps_id,
            entropy_coding_mode_flag,
            bottom_field_pic_order_in_frame_present_flag,
            num_slice_groups_minus1,
            num_ref_idx_l0_default_active_minus1: 0,
            num_ref_idx_l1_default_active_minus1: 0,
            weighted_pred_flag: false,
            weighted_bipred_idc: 0,
            pic_init_qp_minus26: 0,
            pic_init_qs_minus26: 0,
            chroma_qp_index_offset: 0,
            deblocking_filter_control_present_flag: false,
            constrained_intra_pred_flag: false,
            redundant_pic_cnt_present_flag: false,
        });
    }

    let num_ref_idx_l0_default_active_minus1 = br.read_ue()?;
    if num_ref_idx_l0_default_active_minus1 > 31 {
        return Err(CodecParseError::InvalidPps(
            "num_ref_idx_l0_default_active_minus1 exceeds 31",
        ));
    }
    let num_ref_idx_l1_default_active_minus1 = br.read_ue()?;
    if num_ref_idx_l1_default_active_minus1 > 31 {
        return Err(CodecParseError::InvalidPps(
            "num_ref_idx_l1_default_active_minus1 exceeds 31",
        ));
    }
    let weighted_pred_flag = br.read_bool()?;
    let weighted_bipred_idc = br.read_bits(2)? as u8;
    if weighted_bipred_idc > 2 {
        return Err(CodecParseError::InvalidPps(
            "weighted_bipred_idc out of range (0..=2)",
        ));
    }
    let pic_init_qp_minus26 = br.read_se()?;
    let pic_init_qs_minus26 = br.read_se()?;
    let chroma_qp_index_offset = br.read_se()?;
    let deblocking_filter_control_present_flag = br.read_bool()?;
    let constrained_intra_pred_flag = br.read_bool()?;
    let redundant_pic_cnt_present_flag = br.read_bool()?;

    Ok(H264Pps {
        pps_id,
        sps_id,
        entropy_coding_mode_flag,
        bottom_field_pic_order_in_frame_present_flag,
        num_slice_groups_minus1,
        num_ref_idx_l0_default_active_minus1,
        num_ref_idx_l1_default_active_minus1,
        weighted_pred_flag,
        weighted_bipred_idc,
        pic_init_qp_minus26,
        pic_init_qs_minus26,
        chroma_qp_index_offset,
        deblocking_filter_control_present_flag,
        constrained_intra_pred_flag,
        redundant_pic_cnt_present_flag,
    })
}

/// ISO/IEC 14496-15 §5.2.4.1.1 `AVCDecoderConfigurationRecord` (`avcC`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AvccRecord {
    /// Must be `1`.
    pub configuration_version: u8,
    /// `AVCProfileIndication` (matches SPS `profile_idc`).
    pub avc_profile_indication: u8,
    /// `profile_compatibility` (matches SPS `constraint_set_flags`).
    pub profile_compatibility: u8,
    /// `AVCLevelIndication` (matches SPS `level_idc`).
    pub avc_level_indication: u8,
    /// Length in bytes of AVCC NAL length prefixes (`1..=4`).
    pub nal_length_size: u8,
    /// Raw SPS NAL units (each begins with the 1-byte NAL header).
    pub sps_nals: Vec<Vec<u8>>,
    /// Raw PPS NAL units (each begins with the 1-byte NAL header).
    pub pps_nals: Vec<Vec<u8>>,
    /// Optional chroma format extension (High profiles when trailing bytes exist).
    pub chroma_format: Option<u8>,
    /// Optional `bit_depth_luma_minus8` extension.
    pub bit_depth_luma_minus8: Option<u8>,
    /// Optional `bit_depth_chroma_minus8` extension.
    pub bit_depth_chroma_minus8: Option<u8>,
}

impl AvccRecord {
    /// Formats the RFC 6381 `avc1.PPCCLL` codec string from this `avcC` record.
    pub fn codec_string(&self) -> String {
        format!(
            "avc1.{:02X}{:02X}{:02X}",
            self.avc_profile_indication, self.profile_compatibility, self.avc_level_indication
        )
    }
}

/// Parses an ISO/IEC 14496-15 `AVCDecoderConfigurationRecord` (`avcC` box payload).
pub fn parse_avcc_record(data: &[u8]) -> Result<AvccRecord, CodecParseError> {
    if data.len() < 7 {
        return Err(CodecParseError::TruncatedBitstream);
    }
    let configuration_version = data[0];
    if configuration_version != 1 {
        return Err(CodecParseError::InvalidAvcc(
            "configurationVersion must be 1",
        ));
    }
    let avc_profile_indication = data[1];
    let profile_compatibility = data[2];
    let avc_level_indication = data[3];
    let nal_length_size = (data[4] & 0x03) + 1;
    let num_sps = (data[5] & 0x1F) as usize;

    let mut pos = 6usize;
    let mut sps_nals = Vec::with_capacity(num_sps);
    for _ in 0..num_sps {
        let len_end = pos
            .checked_add(2)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if len_end > data.len() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        let sps_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos = len_end;
        if sps_len == 0 {
            return Err(CodecParseError::InvalidAvcc("empty SPS entry in avcC"));
        }
        let sps_end = pos
            .checked_add(sps_len)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if sps_end > data.len() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        sps_nals.push(data[pos..sps_end].to_vec());
        pos = sps_end;
    }

    if pos >= data.len() {
        return Err(CodecParseError::TruncatedBitstream);
    }
    let num_pps = data[pos] as usize;
    pos += 1;

    let mut pps_nals = Vec::with_capacity(num_pps);
    for _ in 0..num_pps {
        let len_end = pos
            .checked_add(2)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if len_end > data.len() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        let pps_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos = len_end;
        if pps_len == 0 {
            return Err(CodecParseError::InvalidAvcc("empty PPS entry in avcC"));
        }
        let pps_end = pos
            .checked_add(pps_len)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if pps_end > data.len() {
            return Err(CodecParseError::TruncatedBitstream);
        }
        pps_nals.push(data[pos..pps_end].to_vec());
        pos = pps_end;
    }

    let mut chroma_format = None;
    let mut bit_depth_luma_minus8 = None;
    let mut bit_depth_chroma_minus8 = None;

    if matches!(avc_profile_indication, 100 | 110 | 122 | 144) && pos + 3 <= data.len() {
        chroma_format = Some(data[pos] & 0x03);
        bit_depth_luma_minus8 = Some(data[pos + 1] & 0x07);
        bit_depth_chroma_minus8 = Some(data[pos + 2] & 0x07);
    }

    Ok(AvccRecord {
        configuration_version,
        avc_profile_indication,
        profile_compatibility,
        avc_level_indication,
        nal_length_size,
        sps_nals,
        pps_nals,
        chroma_format,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
    })
}

// ============================================================================
// VP9 Uncompressed Header & Annex-B Superframe Index Parser
// ============================================================================

/// VP9 color space identifier (VP9 Bitstream Specification §6.2.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Vp9ColorSpace {
    /// 0: Unknown / unspecified.
    Unknown,
    /// 1: ITU-R BT.601.
    Bt601,
    /// 2: ITU-R BT.709.
    Bt709,
    /// 3: SMPTE 170M.
    Smpte170,
    /// 4: SMPTE 240M.
    Smpte240,
    /// 5: ITU-R BT.2020 (HDR / UHD).
    Bt2020,
    /// 6: Reserved.
    Reserved,
    /// 7: sRGB (requires profile 1 or 3).
    Srgb,
}

impl Vp9ColorSpace {
    /// Decodes a 3-bit VP9 `color_space` field.
    #[inline]
    pub const fn from_u8(val: u8) -> Self {
        match val & 0x07 {
            0 => Self::Unknown,
            1 => Self::Bt601,
            2 => Self::Bt709,
            3 => Self::Smpte170,
            4 => Self::Smpte240,
            5 => Self::Bt2020,
            6 => Self::Reserved,
            _ => Self::Srgb,
        }
    }
}

/// VP9 chroma subsampling flags (`subsampling_x`, `subsampling_y`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Vp9Subsampling {
    /// Horizontal chroma subsampling (`true` = halved).
    pub subsampling_x: bool,
    /// Vertical chroma subsampling (`true` = halved).
    pub subsampling_y: bool,
}

impl Vp9Subsampling {
    /// 4:2:0 subsampling (`subsampling_x = true, subsampling_y = true`).
    pub const YUV420: Self = Self {
        subsampling_x: true,
        subsampling_y: true,
    };
    /// 4:2:2 subsampling (`subsampling_x = true, subsampling_y = false`).
    pub const YUV422: Self = Self {
        subsampling_x: true,
        subsampling_y: false,
    };
    /// 4:4:4 subsampling (`subsampling_x = false, subsampling_y = false`).
    pub const YUV444: Self = Self {
        subsampling_x: false,
        subsampling_y: false,
    };
}

/// Parsed VP9 uncompressed frame header (VP9 Bitstream Specification §6.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Vp9FrameHeader {
    /// VP9 profile (`0..=3`): 0 = 8-bit 4:2:0, 1 = 8-bit 4:2:2/4:4:4,
    /// 2 = 10/12-bit 4:2:0, 3 = 10/12-bit 4:2:2/4:4:4.
    pub profile: u8,
    /// `show_existing_frame` flag.
    pub show_existing_frame: bool,
    /// Reference buffer slot (`0..=7`) when `show_existing_frame` is `true`.
    pub frame_to_show_map_idx: Option<u8>,
    /// `true` when `frame_type == 0` (`KEY_FRAME`).
    pub is_keyframe: bool,
    /// `true` when `intra_only` is set on a non-keyframe.
    pub intra_only: bool,
    /// `show_frame` flag.
    pub show_frame: bool,
    /// `error_resilient_mode` flag.
    pub error_resilient_mode: bool,
    /// Sample bit depth (`8`, `10`, or `12`).
    pub bit_depth: u8,
    /// Color space (present on keyframes and intra-only frames).
    pub color_space: Option<Vp9ColorSpace>,
    /// Full-range color flag (`true` = 0..255/1023, `false` = studio swing).
    pub color_range_full: Option<bool>,
    /// Chroma subsampling (present on keyframes and intra-only frames).
    pub subsampling: Option<Vp9Subsampling>,
    /// Coded frame width in pixels (present on keyframes and intra-only frames).
    pub width: Option<u32>,
    /// Coded frame height in pixels (present on keyframes and intra-only frames).
    pub height: Option<u32>,
    /// Display render width in pixels.
    pub render_width: Option<u32>,
    /// Display render height in pixels.
    pub render_height: Option<u32>,
}

/// Parses VP9 `frame_sync_code()` (`0x49 0x83 0x42`).
fn parse_vp9_sync_code(br: &mut BitReader<'_>) -> Result<(), CodecParseError> {
    let b0 = br.read_u8()?;
    let b1 = br.read_u8()?;
    let b2 = br.read_u8()?;
    if [b0, b1, b2] != VP9_SYNC_CODE {
        return Err(CodecParseError::InvalidVp9SyncCode([b0, b1, b2]));
    }
    Ok(())
}

/// Parses VP9 `color_config()` per VP9 §6.2.2.
fn parse_vp9_color_config(
    br: &mut BitReader<'_>,
    profile: u8,
) -> Result<(u8, Vp9ColorSpace, bool, Vp9Subsampling), CodecParseError> {
    let bit_depth = if profile >= 2 {
        let twelve_bit = br.read_bool()?;
        if twelve_bit {
            12
        } else {
            10
        }
    } else {
        8
    };

    let color_space = Vp9ColorSpace::from_u8(br.read_bits(3)? as u8);
    if color_space != Vp9ColorSpace::Srgb {
        let color_range_full = br.read_bool()?;
        let subsampling = if profile == 1 || profile == 3 {
            let subsampling_x = br.read_bool()?;
            let subsampling_y = br.read_bool()?;
            let reserved_zero = br.read_bit()?;
            if reserved_zero != 0 {
                return Err(CodecParseError::InvalidVp9Header(
                    "non-zero reserved bit in color_config",
                ));
            }
            Vp9Subsampling {
                subsampling_x,
                subsampling_y,
            }
        } else {
            Vp9Subsampling::YUV420
        };
        Ok((bit_depth, color_space, color_range_full, subsampling))
    } else {
        if profile == 0 || profile == 2 {
            return Err(CodecParseError::InvalidVp9Header(
                "sRGB color space requires profile 1 or 3",
            ));
        }
        let reserved_zero = br.read_bit()?;
        if reserved_zero != 0 {
            return Err(CodecParseError::InvalidVp9Header(
                "non-zero reserved bit in sRGB color_config",
            ));
        }
        Ok((bit_depth, color_space, true, Vp9Subsampling::YUV444))
    }
}

/// Parses VP9 `frame_size()` + `render_size()` per VP9 §6.2.3 and §6.2.4.
fn parse_vp9_frame_and_render_size(
    br: &mut BitReader<'_>,
) -> Result<(u32, u32, u32, u32), CodecParseError> {
    let width = u32::from(br.read_u16()?) + 1;
    let height = u32::from(br.read_u16()?) + 1;
    let render_diff = br.read_bool()?;
    let (render_width, render_height) = if render_diff {
        (u32::from(br.read_u16()?) + 1, u32::from(br.read_u16()?) + 1)
    } else {
        (width, height)
    };
    Ok((width, height, render_width, render_height))
}

/// Parses a VP9 uncompressed frame header from a single VP9 frame payload.
pub fn parse_vp9_frame_header(data: &[u8]) -> Result<Vp9FrameHeader, CodecParseError> {
    if data.is_empty() {
        return Err(CodecParseError::EmptyInput);
    }
    let mut br = BitReader::new(data);

    let frame_marker = br.read_bits(2)? as u8;
    if frame_marker != 0b10 {
        return Err(CodecParseError::InvalidVp9Marker(frame_marker));
    }

    let profile_low_bit = br.read_bit()?;
    let profile_high_bit = br.read_bit()?;
    let profile = (profile_high_bit << 1) | profile_low_bit;
    if profile == 3 {
        let reserved_zero = br.read_bit()?;
        if reserved_zero != 0 {
            return Err(CodecParseError::InvalidVp9Header(
                "profile 3 reserved_zero bit must be 0",
            ));
        }
    }

    let show_existing_frame = br.read_bool()?;
    if show_existing_frame {
        let idx = br.read_bits(3)? as u8;
        return Ok(Vp9FrameHeader {
            profile,
            show_existing_frame: true,
            frame_to_show_map_idx: Some(idx),
            is_keyframe: false,
            intra_only: false,
            show_frame: true,
            error_resilient_mode: false,
            bit_depth: if profile >= 2 { 10 } else { 8 },
            color_space: None,
            color_range_full: None,
            subsampling: None,
            width: None,
            height: None,
            render_width: None,
            render_height: None,
        });
    }

    let frame_type = br.read_bit()?;
    let is_keyframe = frame_type == 0;
    let show_frame = br.read_bool()?;
    let error_resilient_mode = br.read_bool()?;

    if is_keyframe {
        parse_vp9_sync_code(&mut br)?;
        let (bit_depth, color_space, color_range_full, subsampling) =
            parse_vp9_color_config(&mut br, profile)?;
        let (width, height, render_width, render_height) =
            parse_vp9_frame_and_render_size(&mut br)?;
        return Ok(Vp9FrameHeader {
            profile,
            show_existing_frame: false,
            frame_to_show_map_idx: None,
            is_keyframe: true,
            intra_only: false,
            show_frame,
            error_resilient_mode,
            bit_depth,
            color_space: Some(color_space),
            color_range_full: Some(color_range_full),
            subsampling: Some(subsampling),
            width: Some(width),
            height: Some(height),
            render_width: Some(render_width),
            render_height: Some(render_height),
        });
    }

    // Inter frame or intra-only frame.
    let intra_only = if !show_frame { br.read_bool()? } else { false };
    if !error_resilient_mode {
        let _reset_frame_context = br.read_bits(2)?;
    }

    if intra_only {
        parse_vp9_sync_code(&mut br)?;
        let (bit_depth, color_space, color_range_full, subsampling) = if profile > 0 {
            parse_vp9_color_config(&mut br, profile)?
        } else {
            (8, Vp9ColorSpace::Bt601, false, Vp9Subsampling::YUV420)
        };
        let _refresh_frame_flags = br.read_u8()?;
        let (width, height, render_width, render_height) =
            parse_vp9_frame_and_render_size(&mut br)?;
        return Ok(Vp9FrameHeader {
            profile,
            show_existing_frame: false,
            frame_to_show_map_idx: None,
            is_keyframe: false,
            intra_only: true,
            show_frame,
            error_resilient_mode,
            bit_depth,
            color_space: Some(color_space),
            color_range_full: Some(color_range_full),
            subsampling: Some(subsampling),
            width: Some(width),
            height: Some(height),
            render_width: Some(render_width),
            render_height: Some(render_height),
        });
    }

    Ok(Vp9FrameHeader {
        profile,
        show_existing_frame: false,
        frame_to_show_map_idx: None,
        is_keyframe: false,
        intra_only: false,
        show_frame,
        error_resilient_mode,
        bit_depth: if profile >= 2 { 10 } else { 8 },
        color_space: None,
        color_range_full: None,
        subsampling: None,
        width: None,
        height: None,
        render_width: None,
        render_height: None,
    })
}

/// Parsed VP9 Annex-B superframe (or single non-superframe packet).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Vp9Superframe<'a> {
    /// `true` if a trailing `0xC0..=0xDF` superframe index was present and parsed.
    pub is_superframe: bool,
    /// Individual VP9 frame payloads in decode order.
    pub frames: Vec<&'a [u8]>,
}

/// Parses a VP9 packet, splitting Annex-B superframes (`0xC0..=0xDF` trailing
/// marker) into their constituent frame slices.
///
/// If the packet does not end with a superframe marker (`0xC0..=0xDF`), returns
/// a single-frame [`Vp9Superframe`] with `is_superframe: false`.
pub fn parse_vp9_superframe(data: &[u8]) -> Result<Vp9Superframe<'_>, CodecParseError> {
    if data.is_empty() {
        return Err(CodecParseError::EmptyInput);
    }

    let marker = data[data.len() - 1];
    if (marker & 0xE0) != 0xC0 {
        return Ok(Vp9Superframe {
            is_superframe: false,
            frames: vec![data],
        });
    }

    let bytes_per_framesize = (((marker >> 3) & 0x03) + 1) as usize;
    let frames_in_superframe = ((marker & 0x07) + 1) as usize;
    let index_size = frames_in_superframe
        .checked_mul(bytes_per_framesize)
        .and_then(|v| v.checked_add(2))
        .ok_or(CodecParseError::ArithmeticOverflow)?;

    if data.len() < index_size {
        return Err(CodecParseError::TruncatedVp9Superframe);
    }

    let index_start = data.len() - index_size;
    if data[index_start] != marker {
        return Err(CodecParseError::InvalidVp9Superframe(
            "leading superframe marker does not match trailing marker",
        ));
    }

    let mut frames = Vec::with_capacity(frames_in_superframe);
    let mut payload_offset = 0usize;
    let mut size_cursor = index_start + 1;

    for _ in 0..frames_in_superframe {
        let mut frame_size: usize = 0;
        for b in 0..bytes_per_framesize {
            frame_size |= (data[size_cursor + b] as usize) << (8 * b);
        }
        size_cursor += bytes_per_framesize;

        if frame_size == 0 {
            return Err(CodecParseError::InvalidVp9Superframe(
                "zero-length frame inside VP9 superframe",
            ));
        }

        let frame_end = payload_offset
            .checked_add(frame_size)
            .ok_or(CodecParseError::ArithmeticOverflow)?;
        if frame_end > index_start {
            return Err(CodecParseError::TruncatedVp9Superframe);
        }

        frames.push(&data[payload_offset..frame_end]);
        payload_offset = frame_end;
    }

    Ok(Vp9Superframe {
        is_superframe: true,
        frames,
    })
}

// ============================================================================
// RFC 6381 / MSE `isTypeSupported` Codec Negotiator
// ============================================================================

/// MediaSource / HTMLMediaElement codec support level.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SupportLevel {
    /// Container and all specified codecs (profile, level, bit depth) are supported.
    Probably,
    /// Container is supported, but no explicit `codecs="..."` parameter was supplied.
    Maybe,
    /// Container or one or more codec parameters are unsupported or malformed.
    No,
}

impl SupportLevel {
    /// Returns the HTMLMediaElement `canPlayType` string (`"probably"`, `"maybe"`, or `""`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Probably => "probably",
            Self::Maybe => "maybe",
            Self::No => "",
        }
    }

    /// Returns `true` if `MediaSource.isTypeSupported()` should return `true`.
    #[inline]
    pub const fn is_mse_supported(self) -> bool {
        matches!(self, Self::Probably)
    }
}

/// Validated codec family parsed from an RFC 6381 codec string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecFamily {
    /// H.264 / AVC (`avc1.PPCCLL` / `avc3.PPCCLL`).
    H264 {
        profile_idc: u8,
        constraints: u8,
        level_idc: u8,
    },
    /// VP9 (`vp09.PP.LL.DD` or legacy `vp9`).
    Vp9 {
        profile: u8,
        level: u8,
        bit_depth: u8,
    },
    /// AV1 (`av01.P.LLT.DD`).
    Av1 {
        profile: u8,
        level: u8,
        tier: char,
        bit_depth: u8,
    },
    /// MPEG-4 Audio / AAC (`mp4a.40.2`, `mp4a.40.5`, `mp4a.40.29`, etc.).
    Aac {
        object_type_indication: u8,
        audio_object_type: Option<u8>,
    },
    /// RFC 6716 Opus (`opus`).
    Opus,
    /// VP8 (`vp8` / `vp08`).
    Vp8,
    /// FLAC (`flac`).
    Flac,
    /// Vorbis (`vorbis`).
    Vorbis,
}

impl CodecFamily {
    /// Returns `true` if this codec is a video codec.
    #[inline]
    pub const fn is_video(self) -> bool {
        matches!(
            self,
            Self::H264 { .. } | Self::Vp9 { .. } | Self::Av1 { .. } | Self::Vp8
        )
    }
}

/// Supported container family derived from a MIME type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContainerKind {
    VideoMp4,
    AudioMp4,
    VideoWebm,
    AudioWebm,
    AudioOgg,
}

impl ContainerKind {
    fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "video/mp4" => Some(Self::VideoMp4),
            "audio/mp4" => Some(Self::AudioMp4),
            "video/webm" => Some(Self::VideoWebm),
            "audio/webm" => Some(Self::AudioWebm),
            "audio/ogg" => Some(Self::AudioOgg),
            _ => None,
        }
    }

    fn supports_codec(self, codec: CodecFamily) -> bool {
        match self {
            Self::VideoMp4 => matches!(
                codec,
                CodecFamily::H264 { .. }
                    | CodecFamily::Vp9 { .. }
                    | CodecFamily::Av1 { .. }
                    | CodecFamily::Aac { .. }
                    | CodecFamily::Opus
                    | CodecFamily::Flac
            ),
            Self::AudioMp4 => matches!(
                codec,
                CodecFamily::Aac { .. } | CodecFamily::Opus | CodecFamily::Flac
            ),
            Self::VideoWebm => matches!(
                codec,
                CodecFamily::Vp9 { .. }
                    | CodecFamily::Vp8
                    | CodecFamily::Av1 { .. }
                    | CodecFamily::Opus
                    | CodecFamily::Vorbis
            ),
            Self::AudioWebm => matches!(codec, CodecFamily::Opus | CodecFamily::Vorbis),
            Self::AudioOgg => matches!(
                codec,
                CodecFamily::Opus | CodecFamily::Vorbis | CodecFamily::Flac
            ),
        }
    }
}

/// Parsed MIME type and RFC 6381 `codecs="..."` query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodecQuery {
    /// Lowercased `type/subtype` (e.g. `"video/mp4"`).
    pub mime_type: String,
    /// Raw codec tokens extracted from the `codecs` parameter (empty if omitted).
    pub codecs: Vec<String>,
    /// Whether a `codecs` parameter was explicitly present in the query.
    pub has_codecs_param: bool,
}

impl CodecQuery {
    /// Parses a MIME string with optional `; codecs="..."` parameter.
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.split(';');
        let raw_mime = parts.next()?.trim();
        if !raw_mime.contains('/') {
            return None;
        }
        let mime_type = raw_mime.to_ascii_lowercase();
        let mut codecs = Vec::new();
        let mut has_codecs_param = false;

        for param in parts {
            let param = param.trim();
            if param.is_empty() {
                continue;
            }
            if let Some((key, val)) = param.split_once('=') {
                if key.trim().eq_ignore_ascii_case("codecs") {
                    has_codecs_param = true;
                    let mut val = val.trim();
                    if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
                        || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
                    {
                        val = &val[1..val.len() - 1];
                    }
                    for token in val.split(',') {
                        let tok = token.trim();
                        if !tok.is_empty() {
                            codecs.push(tok.to_string());
                        }
                    }
                }
            }
        }

        Some(Self {
            mime_type,
            codecs,
            has_codecs_param,
        })
    }

    /// Evaluates [`SupportLevel`] for this parsed query.
    pub fn evaluate(&self) -> SupportLevel {
        let container = match ContainerKind::from_mime(&self.mime_type) {
            Some(c) => c,
            None => return SupportLevel::No,
        };

        if !self.has_codecs_param {
            return SupportLevel::Maybe;
        }
        if self.codecs.is_empty() {
            return SupportLevel::No;
        }

        for token in &self.codecs {
            let parsed = match parse_rfc6381_codec(token) {
                Some(c) => c,
                None => return SupportLevel::No,
            };
            if !container.supports_codec(parsed) {
                return SupportLevel::No;
            }
        }

        SupportLevel::Probably
    }
}

/// Evaluates RFC 6381 / MSE `isTypeSupported` for a MIME + `codecs="..."` string.
pub fn is_type_supported(mime_type: &str) -> SupportLevel {
    match CodecQuery::parse(mime_type) {
        Some(query) => query.evaluate(),
        None => SupportLevel::No,
    }
}

/// Parses and validates a single RFC 6381 codec string (e.g. `avc1.640028`,
/// `vp09.00.41.08`, `av01.0.08M.10`, `mp4a.40.2`, `opus`).
pub fn parse_rfc6381_codec(token: &str) -> Option<CodecFamily> {
    let tok = token.trim();
    if tok.is_empty() {
        return None;
    }
    let lower = tok.to_ascii_lowercase();
    if lower == "opus" {
        return Some(CodecFamily::Opus);
    }
    if lower == "vp8" || lower == "vp08" {
        return Some(CodecFamily::Vp8);
    }
    if lower == "vp9" {
        return Some(CodecFamily::Vp9 {
            profile: 0,
            level: 31,
            bit_depth: 8,
        });
    }
    if lower == "vorbis" {
        return Some(CodecFamily::Vorbis);
    }
    if lower == "flac" {
        return Some(CodecFamily::Flac);
    }

    if let Some(rest) = lower
        .strip_prefix("avc1.")
        .or_else(|| lower.strip_prefix("avc3."))
    {
        return parse_avc_codec(rest);
    }
    if let Some(rest) = lower.strip_prefix("vp09.") {
        return parse_vp9_codec(rest);
    }
    if let Some(rest) = tok
        .strip_prefix("av01.")
        .or_else(|| tok.strip_prefix("AV01."))
    {
        return parse_av1_codec(rest);
    }
    if let Some(rest) = lower.strip_prefix("mp4a.") {
        return parse_mp4a_codec(rest);
    }

    None
}

fn parse_hex_u8(s: &str) -> Option<u8> {
    if s.len() != 2 {
        return None;
    }
    u8::from_str_radix(s, 16).ok()
}

fn parse_dec_u8_exact(s: &str, len: usize) -> Option<u8> {
    if s.len() != len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u8>().ok()
}

/// Validates H.264 `PPCCLL` (`avc1.640028` -> High Profile L4.0).
fn parse_avc_codec(hex6: &str) -> Option<CodecFamily> {
    if hex6.len() != 6 || !hex6.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let profile_idc = parse_hex_u8(&hex6[0..2])?;
    let constraints = parse_hex_u8(&hex6[2..4])?;
    let level_idc = parse_hex_u8(&hex6[4..6])?;

    let valid_profile = matches!(profile_idc, 66 | 77 | 88 | 100 | 110 | 122 | 244);
    let valid_level = matches!(
        level_idc,
        10 | 11 | 12 | 13 | 20 | 21 | 22 | 30 | 31 | 32 | 40 | 41 | 42 | 50 | 51 | 52 | 60 | 61 | 62
    );
    if !valid_profile || !valid_level {
        return None;
    }
    Some(CodecFamily::H264 {
        profile_idc,
        constraints,
        level_idc,
    })
}

/// Validates VP9 `PP.LL.DD[.CC[.CP.TC.MC[.FF]]]` (`vp09.00.41.08`).
fn parse_vp9_codec(rest: &str) -> Option<CodecFamily> {
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.len() < 3 || parts.len() > 8 {
        return None;
    }
    let profile = parse_dec_u8_exact(parts[0], 2)?;
    let level = parse_dec_u8_exact(parts[1], 2)?;
    let bit_depth = parse_dec_u8_exact(parts[2], 2)?;

    if profile > 3 {
        return None;
    }
    let valid_level = matches!(
        level,
        10 | 11 | 20 | 21 | 30 | 31 | 40 | 41 | 50 | 51 | 52 | 60 | 61 | 62
    );
    if !valid_level {
        return None;
    }
    let valid_depth = match profile {
        0 | 1 => bit_depth == 8,
        2 | 3 => matches!(bit_depth, 10 | 12),
        _ => false,
    };
    if !valid_depth {
        return None;
    }

    // Validate optional chroma subsampling / color fields if supplied.
    if let Some(&cc) = parts.get(3) {
        let chroma = parse_dec_u8_exact(cc, 2)?;
        if chroma > 3 {
            return None;
        }
    }
    for &opt_field in parts.iter().skip(4) {
        if opt_field.len() != 2 || !opt_field.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }

    Some(CodecFamily::Vp9 {
        profile,
        level,
        bit_depth,
    })
}

/// Validates AV1 `P.LLT.DD[.M[.CCC[.CP.TC.MC[.F]]]]` (`av01.0.08M.10`).
fn parse_av1_codec(rest: &str) -> Option<CodecFamily> {
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.len() < 3 || parts.len() > 9 {
        return None;
    }
    let profile = parse_dec_u8_exact(parts[0], 1)?;
    if profile > 2 {
        return None;
    }

    let level_tier = parts[1];
    if level_tier.len() != 3 {
        return None;
    }
    let level = parse_dec_u8_exact(&level_tier[0..2], 2)?;
    let tier = level_tier.as_bytes()[2] as char;
    if level > 19 || !matches!(tier, 'M' | 'H') {
        return None;
    }
    // AV1 High tier is only defined for level >= 4.0 (index 08).
    if tier == 'H' && level < 8 {
        return None;
    }

    let bit_depth = parse_dec_u8_exact(parts[2], 2)?;
    let valid_depth = match profile {
        0 | 1 => matches!(bit_depth, 8 | 10),
        2 => matches!(bit_depth, 8 | 10 | 12),
        _ => false,
    };
    if !valid_depth {
        return None;
    }

    Some(CodecFamily::Av1 {
        profile,
        level,
        tier,
        bit_depth,
    })
}

/// Validates MPEG-4 Audio `OO[.AOT]` (`mp4a.40.2` -> AAC-LC).
fn parse_mp4a_codec(rest: &str) -> Option<CodecFamily> {
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let oti = parse_hex_u8(parts[0])?;
    if parts.len() == 1 {
        return match oti {
            0x40 | 0x67 | 0x69 | 0x6B => Some(CodecFamily::Aac {
                object_type_indication: oti,
                audio_object_type: None,
            }),
            _ => None,
        };
    }

    if oti != 0x40 {
        return None;
    }
    let aot_str = parts[1];
    if aot_str.is_empty() || !aot_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let aot = aot_str.parse::<u8>().ok()?;
    let valid_aot = matches!(aot, 2 | 5 | 29 | 42);
    if !valid_aot {
        return None;
    }
    Some(CodecFamily::Aac {
        object_type_indication: oti,
        audio_object_type: Some(aot),
    })
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper bit-writer for constructing exact H.264 / VP9 test bitstreams.
    struct BitWriter {
        bytes: Vec<u8>,
        cur: u8,
        bits_used: u8,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                cur: 0,
                bits_used: 0,
            }
        }

        fn write_bit(&mut self, bit: u8) {
            self.cur = (self.cur << 1) | (bit & 1);
            self.bits_used += 1;
            if self.bits_used == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.bits_used = 0;
            }
        }

        fn write_bits(&mut self, val: u32, count: u8) {
            for shift in (0..count).rev() {
                self.write_bit(((val >> shift) & 1) as u8);
            }
        }

        fn write_ue(&mut self, val: u32) {
            let code_num = u64::from(val) + 1;
            let bit_len = 64 - code_num.leading_zeros() as u8;
            let leading_zeros = bit_len - 1;
            for _ in 0..leading_zeros {
                self.write_bit(0);
            }
            self.write_bits(code_num as u32, bit_len);
        }

        fn write_se(&mut self, val: i32) {
            let code_num: u32 = if val <= 0 {
                ((-val) as u32) * 2
            } else {
                (val as u32) * 2 - 1
            };
            self.write_ue(code_num);
        }

        fn finish(mut self) -> Vec<u8> {
            if self.bits_used > 0 {
                self.cur <<= 8 - self.bits_used;
                self.bytes.push(self.cur);
            }
            self.bytes
        }
    }

    /// Builds a real H.264 High Profile L4.0 1920x1080 SPS NAL unit
    /// (coded 1920x1088, bottom crop = 4 -> 1920x1080).
    fn build_1080p_high_sps_nal() -> Vec<u8> {
        let mut bw = BitWriter::new();
        bw.write_bits(100, 8); // profile_idc = High (100)
        bw.write_bits(0x00, 8); // constraint_set_flags
        bw.write_bits(40, 8); // level_idc = 4.0 (0x28)
        bw.write_ue(0); // sps_id = 0
        bw.write_ue(1); // chroma_format_idc = 1 (4:2:0)
        bw.write_ue(0); // bit_depth_luma_minus8 = 0 (8-bit)
        bw.write_ue(0); // bit_depth_chroma_minus8 = 0 (8-bit)
        bw.write_bit(0); // qpprime_y_zero_transform_bypass_flag
        bw.write_bit(0); // seq_scaling_matrix_present_flag
        bw.write_ue(0); // log2_max_frame_num_minus4
        bw.write_ue(0); // pic_order_cnt_type = 0
        bw.write_ue(2); // log2_max_pic_order_cnt_lsb_minus4
        bw.write_ue(4); // max_num_ref_frames = 4
        bw.write_bit(0); // gaps_in_frame_num_value_allowed_flag
        bw.write_ue(119); // pic_width_in_mbs_minus1 = 119 -> 120 * 16 = 1920
        bw.write_ue(67); // pic_height_in_map_units_minus1 = 67 -> 68 * 16 = 1088
        bw.write_bit(1); // frame_mbs_only_flag = 1 (progressive)
        bw.write_bit(1); // direct_8x8_inference_flag = 1
        bw.write_bit(1); // frame_cropping_flag = 1
        bw.write_ue(0); // left
        bw.write_ue(0); // right
        bw.write_ue(0); // top
        bw.write_ue(4); // bottom = 4 * 2 = 8 pixels -> 1088 - 8 = 1080
        bw.write_bit(0); // vui_parameters_present_flag = 0
        bw.write_bit(1); // rbsp_stop_one_bit

        let mut nal = vec![0x67]; // forbidden=0, nal_ref_idc=3, type=7 (SPS)
        nal.extend_from_slice(&bw.finish());
        nal
    }

    /// Builds a real H.264 PPS NAL unit with CABAC enabled.
    fn build_cabac_pps_nal() -> Vec<u8> {
        let mut bw = BitWriter::new();
        bw.write_ue(0); // pps_id = 0
        bw.write_ue(0); // sps_id = 0
        bw.write_bit(1); // entropy_coding_mode_flag = 1 (CABAC)
        bw.write_bit(0); // bottom_field_pic_order_in_frame_present_flag
        bw.write_ue(0); // num_slice_groups_minus1 = 0
        bw.write_ue(0); // num_ref_idx_l0_default_active_minus1
        bw.write_ue(0); // num_ref_idx_l1_default_active_minus1
        bw.write_bit(1); // weighted_pred_flag
        bw.write_bits(2, 2); // weighted_bipred_idc = 2
        bw.write_se(-3); // pic_init_qp_minus26
        bw.write_se(0); // pic_init_qs_minus26
        bw.write_se(-2); // chroma_qp_index_offset
        bw.write_bit(1); // deblocking_filter_control_present_flag
        bw.write_bit(0); // constrained_intra_pred_flag
        bw.write_bit(0); // redundant_pic_cnt_present_flag
        bw.write_bit(1); // rbsp_stop_one_bit

        let mut nal = vec![0x68]; // forbidden=0, nal_ref_idc=3, type=8 (PPS)
        nal.extend_from_slice(&bw.finish());
        nal
    }

    /// Builds a VP9 keyframe header for given profile, bit depth, color space, and dimensions.
    fn build_vp9_keyframe(
        profile: u8,
        bit_depth: u8,
        color_space: u8,
        full_range: bool,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let mut bw = BitWriter::new();
        bw.write_bits(0b10, 2); // frame_marker
        bw.write_bit(profile & 1); // profile_low_bit
        bw.write_bit((profile >> 1) & 1); // profile_high_bit
        if profile == 3 {
            bw.write_bit(0); // reserved_zero
        }
        bw.write_bit(0); // show_existing_frame = 0
        bw.write_bit(0); // frame_type = 0 (KEY_FRAME)
        bw.write_bit(1); // show_frame = 1
        bw.write_bit(0); // error_resilient_mode = 0
        bw.write_bits(0x49, 8); // sync byte 0
        bw.write_bits(0x83, 8); // sync byte 1
        bw.write_bits(0x42, 8); // sync byte 2
        if profile >= 2 {
            bw.write_bit(u8::from(bit_depth == 12)); // ten_or_twelve_bit
        }
        bw.write_bits(u32::from(color_space), 3);
        if color_space != 7 {
            bw.write_bit(u8::from(full_range));
            if profile == 1 || profile == 3 {
                bw.write_bit(1); // subsampling_x
                bw.write_bit(0); // subsampling_y (4:2:2)
                bw.write_bit(0); // reserved_zero
            }
        } else {
            bw.write_bit(0); // reserved_zero
        }
        bw.write_bits(width - 1, 16);
        bw.write_bits(height - 1, 16);
        bw.write_bit(0); // render_and_frame_size_different = 0
        bw.finish()
    }

    #[test]
    fn test_annexb_3byte_and_4byte_start_codes() {
        let sps = build_1080p_high_sps_nal();
        let pps = build_cabac_pps_nal();
        let idr = vec![0x65, 0x88, 0x84, 0x21];

        let mut stream = Vec::new();
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]); // 4-byte start code
        stream.extend_from_slice(&sps);
        stream.extend_from_slice(&[0x00, 0x00, 0x01]); // 3-byte start code
        stream.extend_from_slice(&pps);
        stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]); // 4-byte start code
        stream.extend_from_slice(&idr);

        let nals = split_annexb_nals(&stream).expect("valid Annex-B stream");
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0].nal_type, NalType::Sps);
        assert_eq!(nals[0].nal_ref_idc, 3);
        assert_eq!(nals[0].raw_bytes, sps.as_slice());
        assert_eq!(nals[1].nal_type, NalType::Pps);
        assert_eq!(nals[1].raw_bytes, pps.as_slice());
        assert_eq!(nals[2].nal_type, NalType::CodedSliceIdr);
        assert_eq!(nals[2].raw_bytes, idr.as_slice());
    }

    #[test]
    fn test_emulation_prevention_stripping() {
        let ebsp = [
            0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x03, 0x02, 0x00, 0x00, 0x03,
            0x03, 0xAA,
        ];
        let rbsp = strip_emulation_prevention(&ebsp);
        assert_eq!(
            rbsp,
            vec![0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x03, 0xAA]
        );
    }

    #[test]
    fn test_exp_golomb_ue_and_se_roundtrip() {
        let mut bw = BitWriter::new();
        let ue_vals = [0u32, 1, 2, 7, 15, 119, 1024, 65535];
        let se_vals = [0i32, 1, -1, 2, -2, -26, 42, -512];
        for &v in &ue_vals {
            bw.write_ue(v);
        }
        for &v in &se_vals {
            bw.write_se(v);
        }
        let data = bw.finish();
        let mut br = BitReader::new(&data);
        for &expected in &ue_vals {
            assert_eq!(br.read_ue().unwrap(), expected);
        }
        for &expected in &se_vals {
            assert_eq!(br.read_se().unwrap(), expected);
        }
    }

    #[test]
    fn test_h264_sps_1080p_crop_and_pps_cabac() {
        let sps_nal = build_1080p_high_sps_nal();
        let sps = parse_h264_sps(&sps_nal).expect("valid 1080p High SPS");
        assert_eq!(sps.profile_idc, 100);
        assert_eq!(sps.level_idc, 40);
        assert_eq!(sps.chroma_format_idc, 1);
        assert_eq!(sps.bit_depth_luma, 8);
        assert_eq!(sps.bit_depth_chroma, 8);
        assert_eq!(sps.pic_width_in_mbs, 120);
        assert_eq!(sps.pic_height_in_map_units, 68);
        assert!(sps.frame_mbs_only_flag);
        assert_eq!(sps.coded_width, 1920);
        assert_eq!(sps.coded_height, 1088);
        assert_eq!(sps.width, 1920);
        assert_eq!(sps.height, 1080);
        assert_eq!(sps.codec_string(), "avc1.640028");

        let pps_nal = build_cabac_pps_nal();
        let pps = parse_h264_pps(&pps_nal).expect("valid CABAC PPS");
        assert_eq!(pps.pps_id, 0);
        assert_eq!(pps.sps_id, 0);
        assert!(pps.entropy_coding_mode_flag);
        assert_eq!(pps.entropy_coding_mode(), EntropyCodingMode::Cabac);
        assert_eq!(pps.pic_init_qp_minus26, -3);
        assert_eq!(pps.chroma_qp_index_offset, -2);
        assert!(pps.deblocking_filter_control_present_flag);
    }

    #[test]
    fn test_avcc_record_and_length_prefixed_nals() {
        let sps = build_1080p_high_sps_nal();
        let pps = build_cabac_pps_nal();
        let mut avcc = vec![
            0x01, // configurationVersion
            0x64, // AVCProfileIndication = High (100)
            0x00, // profile_compatibility
            0x28, // AVCLevelIndication = 4.0 (40)
            0xFF, // 6 reserved 1-bits + lengthSizeMinusOne=3 (4-byte lengths)
            0xE1, // 3 reserved 1-bits + numOfSPS=1
        ];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&sps);
        avcc.push(1); // numOfPPS=1
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&pps);
        // High-profile extension bytes
        avcc.extend_from_slice(&[0xFD, 0xF8, 0xF8]); // chroma=1 (4:2:0), luma8, chroma8

        let rec = parse_avcc_record(&avcc).expect("valid avcC record");
        assert_eq!(rec.configuration_version, 1);
        assert_eq!(rec.nal_length_size, 4);
        assert_eq!(rec.codec_string(), "avc1.640028");
        assert_eq!(rec.sps_nals.len(), 1);
        assert_eq!(rec.pps_nals.len(), 1);
        assert_eq!(rec.chroma_format, Some(1));
        assert_eq!(rec.bit_depth_luma_minus8, Some(0));

        let parsed_sps = parse_h264_sps(&rec.sps_nals[0]).expect("SPS inside avcC");
        assert_eq!((parsed_sps.width, parsed_sps.height), (1920, 1080));

        // Build AVCC 4-byte length-prefixed sample containing SPS + PPS.
        let mut sample = Vec::new();
        sample.extend_from_slice(&(sps.len() as u32).to_be_bytes());
        sample.extend_from_slice(&sps);
        sample.extend_from_slice(&(pps.len() as u32).to_be_bytes());
        sample.extend_from_slice(&pps);

        let nals = split_avcc_nals(&sample, rec.nal_length_size).expect("AVCC split");
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0].nal_type, NalType::Sps);
        assert_eq!(nals[1].nal_type, NalType::Pps);
    }

    #[test]
    fn test_vp9_keyframe_profile0_8bit_and_profile2_10bit() {
        // Profile 0, 8-bit, BT.709, 1920x1080
        let kf0 = build_vp9_keyframe(0, 8, 2, false, 1920, 1080);
        let h0 = parse_vp9_frame_header(&kf0).expect("VP9 profile 0 keyframe");
        assert_eq!(h0.profile, 0);
        assert!(!h0.show_existing_frame);
        assert!(h0.is_keyframe);
        assert!(h0.show_frame);
        assert!(!h0.error_resilient_mode);
        assert_eq!(h0.bit_depth, 8);
        assert_eq!(h0.color_space, Some(Vp9ColorSpace::Bt709));
        assert_eq!(h0.color_range_full, Some(false));
        assert_eq!(h0.subsampling, Some(Vp9Subsampling::YUV420));
        assert_eq!(h0.width, Some(1920));
        assert_eq!(h0.height, Some(1080));

        // Profile 2, 10-bit HDR, BT.2020, 3840x2160
        let kf2 = build_vp9_keyframe(2, 10, 5, false, 3840, 2160);
        let h2 = parse_vp9_frame_header(&kf2).expect("VP9 profile 2 10-bit keyframe");
        assert_eq!(h2.profile, 2);
        assert!(h2.is_keyframe);
        assert_eq!(h2.bit_depth, 10);
        assert_eq!(h2.color_space, Some(Vp9ColorSpace::Bt2020));
        assert_eq!(h2.subsampling, Some(Vp9Subsampling::YUV420));
        assert_eq!(h2.width, Some(3840));
        assert_eq!(h2.height, Some(2160));
    }

    #[test]
    fn test_vp9_superframe_two_frame_index() {
        let frame0 = build_vp9_keyframe(0, 8, 2, false, 1280, 720);
        // Second frame: show_existing_frame = true, frame_to_show_map_idx = 0
        let mut bw = BitWriter::new();
        bw.write_bits(0b10, 2); // marker
        bw.write_bits(0b00, 2); // profile 0
        bw.write_bit(1); // show_existing_frame = 1
        bw.write_bits(0, 3); // frame_to_show_map_idx = 0
        let frame1 = bw.finish();

        // Superframe marker: 0xC0 | ((bytes_per_framesize - 1) << 3) | (frames - 1)
        // 2-byte sizes (mag=1), 2 frames (count=1) => 0xC0 | 0x08 | 0x01 = 0xC9
        let marker: u8 = 0xC9;
        let mut packet = Vec::new();
        packet.extend_from_slice(&frame0);
        packet.extend_from_slice(&frame1);
        packet.push(marker);
        packet.extend_from_slice(&(frame0.len() as u16).to_le_bytes());
        packet.extend_from_slice(&(frame1.len() as u16).to_le_bytes());
        packet.push(marker);

        let sf = parse_vp9_superframe(&packet).expect("valid 2-frame VP9 superframe");
        assert!(sf.is_superframe);
        assert_eq!(sf.frames.len(), 2);
        assert_eq!(sf.frames[0], frame0.as_slice());
        assert_eq!(sf.frames[1], frame1.as_slice());

        let h0 = parse_vp9_frame_header(sf.frames[0]).expect("frame 0 header");
        assert!(h0.is_keyframe);
        assert_eq!((h0.width, h0.height), (Some(1280), Some(720)));

        let h1 = parse_vp9_frame_header(sf.frames[1]).expect("frame 1 header");
        assert!(h1.show_existing_frame);
        assert_eq!(h1.frame_to_show_map_idx, Some(0));
    }

    #[test]
    fn test_truncated_and_corrupt_bitstream_errors() {
        assert_eq!(split_annexb_nals(&[]), Err(CodecParseError::EmptyInput));
        assert_eq!(split_avcc_nals(&[], 4), Err(CodecParseError::EmptyInput));
        assert_eq!(parse_vp9_frame_header(&[]), Err(CodecParseError::EmptyInput));
        assert_eq!(parse_vp9_superframe(&[]), Err(CodecParseError::EmptyInput));
        assert_eq!(split_avcc_nals(&[0x00, 0x01], 5), Err(CodecParseError::InvalidLengthSize(5)));
        assert_eq!(split_avcc_nals(&[0x00, 0x00, 0x00, 0x10, 0x67], 4), Err(CodecParseError::LengthExceedsInput));
        assert_eq!(split_annexb_nals(&[0x00, 0x00, 0x01, 0x87, 0x64]), Err(CodecParseError::InvalidNalHeader));

        let zeros = [0u8; 8];
        let mut br = BitReader::new(&zeros);
        assert_eq!(br.read_ue(), Err(CodecParseError::ExpGolombOverflow));

        assert_eq!(parse_h264_sps(&[0x67, 0x64, 0x00]), Err(CodecParseError::TruncatedBitstream));
        assert_eq!(parse_vp9_frame_header(&[0x00, 0x00]), Err(CodecParseError::InvalidVp9Marker(0)));
        assert_eq!(
            parse_vp9_frame_header(&[0x82, 0x00, 0x00, 0x00, 0x00]),
            Err(CodecParseError::InvalidVp9SyncCode([0x00, 0x00, 0x00]))
        );
        assert_eq!(
            parse_vp9_superframe(&[0x82, 0x00, 0xC0, 0x02, 0xC1]),
            Err(CodecParseError::InvalidVp9Superframe(
                "leading superframe marker does not match trailing marker"
            ))
        );
    }

    #[test]
    fn test_is_type_supported_streaming_matrix() {
        // YouTube / Twitch / Netflix / Spotify canonical codecs
        let supported = [
            r#"video/mp4; codecs="avc1.640028""#,
            r#"video/mp4; codecs="avc1.640028, mp4a.40.2""#,
            r#"video/webm; codecs="vp09.00.41.08""#,
            r#"video/webm; codecs="vp09.02.51.10, opus""#,
            r#"video/mp4; codecs="av01.0.08M.10""#,
            r#"audio/mp4; codecs="mp4a.40.2""#,
            r#"audio/webm; codecs="opus""#,
            r#"audio/ogg; codecs="opus""#,
        ];
        for mime in supported {
            assert_eq!(is_type_supported(mime), SupportLevel::Probably, "{mime}");
        }

        // Container without codecs -> Maybe
        assert_eq!(is_type_supported("video/mp4"), SupportLevel::Maybe);
        assert_eq!(SupportLevel::Maybe.as_str(), "maybe");
        assert!(!SupportLevel::Maybe.is_mse_supported());
        assert!(SupportLevel::Probably.is_mse_supported());
    }

    #[test]
    fn test_is_type_supported_rejects_invalid_and_mismatched_codecs() {
        let rejected = [
            r#"video/webm; codecs="avc1.640028""#,   // Container/codec mismatch
            r#"audio/mp4; codecs="avc1.640028""#,    // Video codec in audio container
            r#"audio/webm; codecs="mp4a.40.2""#,     // AAC in WebM
            r#"video/mp4; codecs="avc1.FF0028""#,    // Invalid H.264 profile
            r#"video/webm; codecs="vp09.00.41.10""#, // Profile 0 cannot be 10-bit
            r#"video/mp4; codecs="av01.0.04H.08""#,  // High tier requires level >= 08
            r#"video/mp4; codecs="av01.0.08M.12""#,  // Main profile cannot be 12-bit
            r#"video/mp4; codecs="hev1.1.6.L93.B0""#, // Unsupported codec
            r#"video/x-flv; codecs="avc1.640028""#,  // Unknown container
            r#"video/mp4; codecs="""#,               // Empty codecs param
        ];
        for mime in rejected {
            assert_eq!(is_type_supported(mime), SupportLevel::No, "{mime}");
        }
    }

    #[test]
    fn test_h264_sps_interlaced_and_422_crop_math() {
        // Interlaced 4:2:2 10-bit High 4:2:2 profile (profile_idc = 122)
        let mut bw = BitWriter::new();
        bw.write_bits(122, 8); // profile_idc = High 4:2:2
        bw.write_bits(0x00, 8);
        bw.write_bits(41, 8); // level 4.1
        bw.write_ue(1); // sps_id = 1
        bw.write_ue(2); // chroma_format_idc = 2 (4:2:2)
        bw.write_ue(2); // bit_depth_luma_minus8 = 2 -> 10-bit
        bw.write_ue(2); // bit_depth_chroma_minus8 = 2 -> 10-bit
        bw.write_bit(0); // qpprime_y_zero_transform_bypass_flag
        bw.write_bit(0); // seq_scaling_matrix_present_flag
        bw.write_ue(0); // log2_max_frame_num_minus4
        bw.write_ue(2); // pic_order_cnt_type = 2
        bw.write_ue(2); // max_num_ref_frames
        bw.write_bit(0); // gaps
        bw.write_ue(44); // 45 * 16 = 720
        bw.write_ue(17); // 18 * 16 * 2 (interlaced) = 576
        bw.write_bit(0); // frame_mbs_only_flag = 0 (interlaced)
        bw.write_bit(1); // mb_adaptive_frame_field_flag = 1
        bw.write_bit(1); // direct_8x8_inference_flag
        bw.write_bit(1); // frame_cropping_flag = 1
        bw.write_ue(4); // left = 4 * 2 = 8
        bw.write_ue(4); // right = 4 * 2 = 8 -> width = 720 - 16 = 704
        bw.write_ue(0); // top
        bw.write_ue(0); // bottom
        bw.write_bit(1);

        let mut nal = vec![0x67];
        nal.extend_from_slice(&bw.finish());

        let sps = parse_h264_sps(&nal).expect("valid interlaced 4:2:2 10-bit SPS");
        assert_eq!(sps.sps_id, 1);
        assert_eq!(sps.bit_depth_luma, 10);
        assert_eq!(sps.bit_depth_chroma, 10);
        assert!(!sps.frame_mbs_only_flag);
        assert!(sps.mb_adaptive_frame_field_flag);
        assert_eq!((sps.coded_width, sps.coded_height), (720, 576));
        assert_eq!((sps.width, sps.height), (704, 576));
    }

    #[test]
    fn test_vp9_non_superframe_passthrough_and_inter_frame() {
        // Inter frame: marker=0b10, profile=0, show_existing=0, frame_type=1 (inter),
        // show_frame=1, error_resilient=1
        let mut bw = BitWriter::new();
        bw.write_bits(0b10, 2);
        bw.write_bits(0b00, 2); // profile 0
        bw.write_bit(0); // show_existing = 0
        bw.write_bit(1); // frame_type = 1 (inter)
        bw.write_bit(1); // show_frame = 1
        bw.write_bit(1); // error_resilient = 1
        let inter = bw.finish();

        let sf = parse_vp9_superframe(&inter).expect("non-superframe passthrough");
        assert!(!sf.is_superframe);
        assert_eq!(sf.frames.len(), 1);

        let hdr = parse_vp9_frame_header(sf.frames[0]).expect("VP9 inter header");
        assert!(!hdr.is_keyframe);
        assert!(!hdr.intra_only);
        assert!(hdr.show_frame);
        assert!(hdr.error_resilient_mode);
        assert_eq!(hdr.width, None);
    }
}
