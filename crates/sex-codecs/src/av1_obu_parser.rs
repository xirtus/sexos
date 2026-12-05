// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust, zero-panic AV1 Open Bitstream Unit (OBU) and VP9 Superframe parser.
//!
//! Pure `#![no_std]` + `alloc` implementation with strict bounds checking and
//! checked arithmetic on all LEB128 lengths, bit reads, sequence headers,
//! frame headers, and VP9 superframe indices.

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Maximum number of bytes permitted in an AV1 LEB128 integer (AV1 §4.10.5).
pub const MAX_LEB128_BYTES: usize = 8;

/// Errors produced by AV1 OBU and VP9 superframe parsing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Av1Error {
    /// Input byte slice is empty.
    EmptyInput,
    /// Bitstream ended unexpectedly while reading bits or bytes.
    TruncatedBitstream,
    /// OBU header `obu_forbidden_bit` (MSB) was set to 1.
    ForbiddenBitSet,
    /// LEB128 integer exceeded 8 bytes or overflowed `u32::MAX`.
    InvalidLeb128,
    /// Declared OBU payload size exceeds remaining input bytes.
    ObuSizeExceedsInput,
    /// Sequence header `seq_profile` is greater than 2.
    InvalidProfile(u8),
    /// Frame header requires an active sequence header that was not provided.
    MissingSequenceHeader,
    /// VP9 superframe index is malformed or inconsistent.
    InvalidVp9Superframe(&'static str),
    /// VP9 superframe declared frame sizes exceed available payload bytes.
    TruncatedVp9Superframe,
    /// Checked arithmetic overflow.
    ArithmeticOverflow,
}

impl fmt::Display for Av1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "empty bitstream input"),
            Self::TruncatedBitstream => write!(f, "truncated bitstream"),
            Self::ForbiddenBitSet => write!(f, "AV1 OBU forbidden bit is set"),
            Self::InvalidLeb128 => write!(f, "invalid AV1 LEB128 integer"),
            Self::ObuSizeExceedsInput => write!(f, "AV1 OBU payload size exceeds input"),
            Self::InvalidProfile(p) => write!(f, "invalid AV1 seq_profile {p}"),
            Self::MissingSequenceHeader => write!(f, "missing AV1 sequence header"),
            Self::InvalidVp9Superframe(msg) => write!(f, "invalid VP9 superframe: {msg}"),
            Self::TruncatedVp9Superframe => write!(f, "truncated VP9 superframe payload"),
            Self::ArithmeticOverflow => write!(f, "checked arithmetic overflow"),
        }
    }
}

impl core::error::Error for Av1Error {}

/// Zero-panic MSB-first bitreader over an immutable byte slice.
#[derive(Clone, Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_offset: u8,
}

impl<'a> BitReader<'a> {
    /// Creates a new bitreader positioned at bit 0 of `data`.
    #[inline]
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_offset: 0,
        }
    }

    /// Returns the number of unread bits remaining in the buffer.
    #[inline]
    pub const fn bits_remaining(&self) -> u64 {
        let rem_bytes = self.data.len().saturating_sub(self.byte_pos) as u64;
        rem_bytes
            .saturating_mul(8)
            .saturating_sub(self.bit_offset as u64)
    }

    /// Returns the current bit offset from the start of the buffer.
    #[inline]
    pub const fn bit_position(&self) -> u64 {
        (self.byte_pos as u64)
            .saturating_mul(8)
            .saturating_add(self.bit_offset as u64)
    }

    /// Returns `true` if the reader is currently aligned to a byte boundary.
    #[inline]
    pub const fn is_byte_aligned(&self) -> bool {
        self.bit_offset == 0
    }

    /// Reads a single bit as a `bool`.
    #[inline]
    pub fn read_bit(&mut self) -> Result<bool, Av1Error> {
        let byte = *self
            .data
            .get(self.byte_pos)
            .ok_or(Av1Error::TruncatedBitstream)?;
        let shift = 7 - self.bit_offset;
        let bit = ((byte >> shift) & 1) != 0;
        self.bit_offset += 1;
        if self.bit_offset == 8 {
            self.bit_offset = 0;
            self.byte_pos += 1;
        }
        Ok(bit)
    }

    /// Reads `n` bits (`0..=32`) in MSB-first order into a `u32`.
    pub fn read_bits(&mut self, n: u8) -> Result<u32, Av1Error> {
        if n == 0 {
            return Ok(0);
        }
        if n > 32 || u64::from(n) > self.bits_remaining() {
            return Err(Av1Error::TruncatedBitstream);
        }
        let mut acc: u32 = 0;
        let mut remaining = n;
        while remaining > 0 {
            let byte = *self
                .data
                .get(self.byte_pos)
                .ok_or(Av1Error::TruncatedBitstream)?;
            let avail = 8 - self.bit_offset;
            let take = remaining.min(avail);
            let shift = avail - take;
            let mask: u8 = if take == 8 {
                0xFF
            } else {
                (1u8 << take) - 1
            };
            let chunk = (byte >> shift) & mask;
            acc = (acc << take) | u32::from(chunk);
            self.bit_offset += take;
            if self.bit_offset == 8 {
                self.bit_offset = 0;
                self.byte_pos += 1;
            }
            remaining -= take;
        }
        Ok(acc)
    }

    /// Skips `n` bits without reading their values.
    pub fn skip_bits(&mut self, n: u64) -> Result<(), Av1Error> {
        if n > self.bits_remaining() {
            return Err(Av1Error::TruncatedBitstream);
        }
        let total_bits = u64::from(self.bit_offset)
            .checked_add(n)
            .ok_or(Av1Error::ArithmeticOverflow)?;
        let advance_bytes =
            usize::try_from(total_bits / 8).map_err(|_| Av1Error::ArithmeticOverflow)?;
        self.byte_pos = self
            .byte_pos
            .checked_add(advance_bytes)
            .ok_or(Av1Error::ArithmeticOverflow)?;
        self.bit_offset = (total_bits % 8) as u8;
        Ok(())
    }

    /// Reads an AV1 unsigned variable-length code (`uvlc()`, AV1 §4.10.3).
    pub fn read_uvlc(&mut self) -> Result<u32, Av1Error> {
        let mut leading_zeros: u8 = 0;
        loop {
            let done = self.read_bit()?;
            if done {
                break;
            }
            leading_zeros = leading_zeros.saturating_add(1);
            if leading_zeros >= 32 {
                // Per AV1 §4.10.3, leadingZeros >= 32 returns (1 << 32) - 1.
                return Ok(u32::MAX);
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let value = self.read_bits(leading_zeros)?;
        let base = 1u32 << leading_zeros;
        Ok(value.wrapping_add(base).wrapping_sub(1))
    }
}

/// Decodes an AV1 LEB128 unsigned integer (AV1 §4.10.5).
///
/// Returns `(value, bytes_consumed)`. Rejects encodings longer than 8 bytes
/// or values exceeding `u32::MAX`.
pub fn decode_leb128(data: &[u8]) -> Result<(u32, usize), Av1Error> {
    let mut value: u64 = 0;
    for i in 0..MAX_LEB128_BYTES {
        let byte = *data.get(i).ok_or(Av1Error::TruncatedBitstream)?;
        value |= u64::from(byte & 0x7F) << (i * 7);
        if (byte & 0x80) == 0 {
            if value > u64::from(u32::MAX) {
                return Err(Av1Error::InvalidLeb128);
            }
            return Ok((value as u32, i + 1));
        }
    }
    Err(Av1Error::InvalidLeb128)
}

/// Encodes a `u32` value as minimal AV1 LEB128 bytes.
pub fn encode_leb128(mut value: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
    out
}

/// AV1 Open Bitstream Unit (OBU) type identifier (AV1 §6.2.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObuType {
    /// `OBU_SEQUENCE_HEADER` (1).
    SequenceHeader,
    /// `OBU_TEMPORAL_DELIMITER` (2).
    TemporalDelimiter,
    /// `OBU_FRAME_HEADER` (3).
    FrameHeader,
    /// `OBU_TILE_GROUP` (4).
    TileGroup,
    /// `OBU_METADATA` (5).
    Metadata,
    /// `OBU_FRAME` (6) — combined frame header + tile group.
    Frame,
    /// `OBU_REDUNDANT_FRAME_HEADER` (7).
    RedundantFrameHeader,
    /// `OBU_TILE_LIST` (8).
    TileList,
    /// `OBU_PADDING` (15).
    Padding,
    /// Reserved OBU type (`0`, `9..=14`).
    Reserved(u8),
}

impl ObuType {
    /// Converts a 4-bit raw OBU type code into an [`ObuType`].
    pub const fn from_raw(raw: u8) -> Self {
        match raw & 0x0F {
            1 => Self::SequenceHeader,
            2 => Self::TemporalDelimiter,
            3 => Self::FrameHeader,
            4 => Self::TileGroup,
            5 => Self::Metadata,
            6 => Self::Frame,
            7 => Self::RedundantFrameHeader,
            8 => Self::TileList,
            15 => Self::Padding,
            other => Self::Reserved(other),
        }
    }

    /// Returns the 4-bit raw OBU type code.
    pub const fn as_raw(self) -> u8 {
        match self {
            Self::SequenceHeader => 1,
            Self::TemporalDelimiter => 2,
            Self::FrameHeader => 3,
            Self::TileGroup => 4,
            Self::Metadata => 5,
            Self::Frame => 6,
            Self::RedundantFrameHeader => 7,
            Self::TileList => 8,
            Self::Padding => 15,
            Self::Reserved(v) => v & 0x0F,
        }
    }
}

/// Optional 1-byte AV1 OBU extension header (AV1 §5.3.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObuExtensionHeader {
    /// 3-bit temporal layer identifier (`0..=7`).
    pub temporal_id: u8,
    /// 2-bit spatial layer identifier (`0..=3`).
    pub spatial_id: u8,
    /// 3-bit reserved field.
    pub reserved_3bits: u8,
}

/// Parsed AV1 OBU header (AV1 §5.3.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObuHeader {
    /// OBU type code.
    pub obu_type: ObuType,
    /// True if the 1-byte extension header is present.
    pub has_extension: bool,
    /// True if the LEB128 `obu_size` field is present.
    pub has_size_field: bool,
    /// Parsed extension header when `has_extension == true`.
    pub extension: Option<ObuExtensionHeader>,
    /// Total header length in bytes (1 or 2 bytes plus LEB128 size bytes).
    pub header_size: usize,
    /// Payload size in bytes when `has_size_field == true`; `None` means extends to EOF.
    pub payload_size: Option<u32>,
}

/// A single parsed OBU within an AV1 bitstream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObuUnit<'a> {
    /// Parsed OBU header.
    pub header: ObuHeader,
    /// OBU payload bytes (excluding header and size field).
    pub payload: &'a [u8],
    /// Byte offset of this OBU from the start of the stream.
    pub offset: usize,
    /// Total byte length of this OBU (`header_size + payload.len()`).
    pub total_size: usize,
}

/// Parses a single AV1 OBU header (including optional extension and LEB128 size).
pub fn parse_obu_header(data: &[u8]) -> Result<ObuHeader, Av1Error> {
    let first = *data.first().ok_or(Av1Error::TruncatedBitstream)?;
    if (first & 0x80) != 0 {
        return Err(Av1Error::ForbiddenBitSet);
    }
    let obu_type = ObuType::from_raw((first >> 3) & 0x0F);
    let has_extension = (first & 0x04) != 0;
    let has_size_field = (first & 0x02) != 0;
    let mut header_size: usize = 1;

    let extension = if has_extension {
        let ext = *data.get(1).ok_or(Av1Error::TruncatedBitstream)?;
        header_size = 2;
        Some(ObuExtensionHeader {
            temporal_id: (ext >> 5) & 0x07,
            spatial_id: (ext >> 3) & 0x03,
            reserved_3bits: ext & 0x07,
        })
    } else {
        None
    };

    let payload_size = if has_size_field {
        let rest = data.get(header_size..).ok_or(Av1Error::TruncatedBitstream)?;
        let (size, leb_len) = decode_leb128(rest)?;
        header_size = header_size
            .checked_add(leb_len)
            .ok_or(Av1Error::ArithmeticOverflow)?;
        Some(size)
    } else {
        None
    };

    Ok(ObuHeader {
        obu_type,
        has_extension,
        has_size_field,
        extension,
        header_size,
        payload_size,
    })
}

/// Parses a sequence of AV1 OBUs from a low-overhead bitstream.
pub fn parse_obu_stream(data: &[u8]) -> Result<Vec<ObuUnit<'_>>, Av1Error> {
    if data.is_empty() {
        return Err(Av1Error::EmptyInput);
    }
    let mut units = Vec::new();
    let mut offset: usize = 0;

    while offset < data.len() {
        let slice = data.get(offset..).ok_or(Av1Error::TruncatedBitstream)?;
        let header = parse_obu_header(slice)?;
        let payload_start = header.header_size;
        let payload_end = match header.payload_size {
            Some(sz) => {
                let sz_usize = usize::try_from(sz).map_err(|_| Av1Error::ObuSizeExceedsInput)?;
                let end = payload_start
                    .checked_add(sz_usize)
                    .ok_or(Av1Error::ArithmeticOverflow)?;
                if end > slice.len() {
                    return Err(Av1Error::ObuSizeExceedsInput);
                }
                end
            }
            None => slice.len(),
        };

        let payload = slice
            .get(payload_start..payload_end)
            .ok_or(Av1Error::ObuSizeExceedsInput)?;
        units.push(ObuUnit {
            header,
            payload,
            offset,
            total_size: payload_end,
        });

        offset = offset
            .checked_add(payload_end)
            .ok_or(Av1Error::ArithmeticOverflow)?;
    }

    Ok(units)
}

/// ISO/IEC 23091-4 / AV1 color primaries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColorPrimaries {
    /// ITU-R BT.709 (1).
    Bt709,
    /// Unspecified (2).
    Unspecified,
    /// ITU-R BT.470 System M (4).
    Bt470M,
    /// ITU-R BT.470 System B, G (5).
    Bt470Bg,
    /// ITU-R BT.601 (6).
    Bt601,
    /// SMPTE 240M (7).
    Smpte240,
    /// Generic film (8).
    GenericFilm,
    /// ITU-R BT.2020 / BT.2100 (9).
    Bt2020,
    /// CIE 1931 XYZ (10).
    Xyz,
    /// SMPTE RP 431-2 (11).
    Smpte431,
    /// SMPTE EG 432-1 / Display P3 (12).
    Smpte432,
    /// EBU Tech. 3213-E (22).
    Ebu3213,
    /// Any other raw CICP value.
    Unknown(u8),
}

impl ColorPrimaries {
    /// Converts a raw 8-bit CICP code into [`ColorPrimaries`].
    pub const fn from_raw(v: u8) -> Self {
        match v {
            1 => Self::Bt709,
            2 => Self::Unspecified,
            4 => Self::Bt470M,
            5 => Self::Bt470Bg,
            6 => Self::Bt601,
            7 => Self::Smpte240,
            8 => Self::GenericFilm,
            9 => Self::Bt2020,
            10 => Self::Xyz,
            11 => Self::Smpte431,
            12 => Self::Smpte432,
            22 => Self::Ebu3213,
            other => Self::Unknown(other),
        }
    }
}

/// ISO/IEC 23091-4 / AV1 transfer characteristics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferCharacteristics {
    /// ITU-R BT.709 (1).
    Bt709,
    /// Unspecified (2).
    Unspecified,
    /// ITU-R BT.470 System M (4).
    Bt470M,
    /// ITU-R BT.470 System B, G (5).
    Bt470Bg,
    /// ITU-R BT.601 (6).
    Bt601,
    /// SMPTE 240M (7).
    Smpte240,
    /// Linear (8).
    Linear,
    /// IEC 61966-2-1 sRGB (13).
    Srgb,
    /// ITU-R BT.2020 10-bit (14).
    Bt2020_10Bit,
    /// ITU-R BT.2020 12-bit (15).
    Bt2020_12Bit,
    /// SMPTE ST 2084 / PQ HDR10 (16).
    Smpte2084,
    /// SMPTE ST 428-1 (17).
    Smpte428,
    /// ARIB STD-B67 / HLG (18).
    Hlg,
    /// Any other raw CICP value.
    Unknown(u8),
}

impl TransferCharacteristics {
    /// Converts a raw 8-bit CICP code into [`TransferCharacteristics`].
    pub const fn from_raw(v: u8) -> Self {
        match v {
            1 => Self::Bt709,
            2 => Self::Unspecified,
            4 => Self::Bt470M,
            5 => Self::Bt470Bg,
            6 => Self::Bt601,
            7 => Self::Smpte240,
            8 => Self::Linear,
            13 => Self::Srgb,
            14 => Self::Bt2020_10Bit,
            15 => Self::Bt2020_12Bit,
            16 => Self::Smpte2084,
            17 => Self::Smpte428,
            18 => Self::Hlg,
            other => Self::Unknown(other),
        }
    }
}

/// ISO/IEC 23091-4 / AV1 matrix coefficients.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Av1MatrixCoefficients {
    /// Identity / RGB (0).
    Identity,
    /// ITU-R BT.709 (1).
    Bt709,
    /// Unspecified (2).
    Unspecified,
    /// FCC (4).
    Fcc,
    /// ITU-R BT.470 System B, G (5).
    Bt470Bg,
    /// ITU-R BT.601 (6).
    Bt601,
    /// SMPTE 240M (7).
    Smpte240,
    /// YCgCo (8).
    YCgCo,
    /// ITU-R BT.2020 non-constant luminance (9).
    Bt2020Ncl,
    /// ITU-R BT.2020 constant luminance (10).
    Bt2020Cl,
    /// SMPTE ST 2085 (11).
    Smpte2085,
    /// Chromaticity-derived non-constant luminance (12).
    ChromaNcl,
    /// Chromaticity-derived constant luminance (13).
    ChromaCl,
    /// ITU-R BT.2100 ICtCp (14).
    ICtCp,
    /// Any other raw CICP value.
    Unknown(u8),
}

impl Av1MatrixCoefficients {
    /// Converts a raw 8-bit CICP code into [`Av1MatrixCoefficients`].
    pub const fn from_raw(v: u8) -> Self {
        match v {
            0 => Self::Identity,
            1 => Self::Bt709,
            2 => Self::Unspecified,
            4 => Self::Fcc,
            5 => Self::Bt470Bg,
            6 => Self::Bt601,
            7 => Self::Smpte240,
            8 => Self::YCgCo,
            9 => Self::Bt2020Ncl,
            10 => Self::Bt2020Cl,
            11 => Self::Smpte2085,
            12 => Self::ChromaNcl,
            13 => Self::ChromaCl,
            14 => Self::ICtCp,
            other => Self::Unknown(other),
        }
    }
}

/// AV1 chroma sample position (AV1 §6.4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChromaSamplePosition {
    /// Unknown / unspecified (0).
    Unknown,
    /// Horizontally co-sited with luma, vertically centered (1).
    Vertical,
    /// Co-located with luma (2).
    Colocated,
    /// Reserved (3).
    Reserved,
}

impl ChromaSamplePosition {
    const fn from_raw(v: u8) -> Self {
        match v & 0x03 {
            0 => Self::Unknown,
            1 => Self::Vertical,
            2 => Self::Colocated,
            _ => Self::Reserved,
        }
    }
}

/// Parsed AV1 `color_config()` structure (AV1 §5.5.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Av1ColorConfig {
    /// Bit depth per sample (`8`, `10`, or `12`).
    pub bit_depth: u8,
    /// True for monochrome (4:0:0) streams.
    pub mono_chrome: bool,
    /// True if explicit CICP primaries/transfer/matrix values were coded.
    pub color_description_present: bool,
    /// Color primaries (e.g. BT.709, BT.2020).
    pub color_primaries: ColorPrimaries,
    /// Electro-optical transfer characteristics (e.g. BT.709, PQ HDR10, HLG).
    pub transfer_characteristics: TransferCharacteristics,
    /// Matrix coefficients (e.g. BT.709, BT.2020 NCL).
    pub matrix_coefficients: Av1MatrixCoefficients,
    /// True for full-range (`0..255` / `0..1023`), false for studio/TV range.
    pub full_color_range: bool,
    /// Horizontal chroma subsampling (`true` = 1/2 width).
    pub subsampling_x: bool,
    /// Vertical chroma subsampling (`true` = 1/2 height).
    pub subsampling_y: bool,
    /// Chroma sample position (for 4:2:0).
    pub chroma_sample_position: ChromaSamplePosition,
    /// True if U and V use separate delta quantizers.
    pub separate_uv_delta_q: bool,
}

impl Av1ColorConfig {
    /// Returns `true` for standard SDR BT.709 colorimetry.
    #[inline]
    pub const fn is_bt709(&self) -> bool {
        matches!(self.color_primaries, ColorPrimaries::Bt709)
    }

    /// Returns `true` for wide-gamut BT.2020 / BT.2100 primaries.
    #[inline]
    pub const fn is_bt2020(&self) -> bool {
        matches!(self.color_primaries, ColorPrimaries::Bt2020)
    }

    /// Returns `true` for PQ HDR10 (SMPTE ST 2084 transfer).
    #[inline]
    pub const fn is_pq_hdr10(&self) -> bool {
        matches!(
            self.transfer_characteristics,
            TransferCharacteristics::Smpte2084
        )
    }

    /// Returns `true` for Hybrid Log-Gamma (ARIB STD-B67).
    #[inline]
    pub const fn is_hlg(&self) -> bool {
        matches!(self.transfer_characteristics, TransferCharacteristics::Hlg)
    }

    /// Returns `true` if the stream uses an HDR transfer function (PQ or HLG).
    #[inline]
    pub const fn is_hdr(&self) -> bool {
        self.is_pq_hdr10() || self.is_hlg()
    }
}

/// Parsed AV1 Sequence Header OBU (AV1 §5.5.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Av1SequenceHeader {
    /// Bitstream profile (`0` = Main, `1` = High, `2` = Professional).
    pub seq_profile: u8,
    /// True if stream contains a single still picture.
    pub still_picture: bool,
    /// True if reduced still picture header syntax is used.
    pub reduced_still_picture_header: bool,
    /// True if `timing_info()` is present.
    pub timing_info_present: bool,
    /// True if `decoder_model_info()` is present.
    pub decoder_model_info_present: bool,
    /// True if `equal_picture_interval` is set in `timing_info()`.
    pub equal_picture_interval: bool,
    /// Bit length of `frame_presentation_time` when decoder model is active.
    pub frame_presentation_time_length: u8,
    /// Level index for operating point 0.
    pub seq_level_idx: u8,
    /// Tier for operating point 0 (`0` = Main, `1` = High).
    pub seq_tier: u8,
    /// Maximum coded frame width in pixels.
    pub max_frame_width: u32,
    /// Maximum coded frame height in pixels.
    pub max_frame_height: u32,
    /// True if explicit frame ID numbers are present in frame headers.
    pub frame_id_numbers_present: bool,
    /// `delta_frame_id_length_minus_2` when `frame_id_numbers_present == true`.
    pub delta_frame_id_length_minus_2: u8,
    /// `additional_frame_id_length_minus_1` when `frame_id_numbers_present == true`.
    pub additional_frame_id_length_minus_1: u8,
    /// True if 128x128 superblocks are enabled.
    pub use_128x128_superblock: bool,
    /// True if order hint coding is enabled.
    pub enable_order_hint: bool,
    /// Number of order hint bits (`0` when disabled, otherwise `1..=8`).
    pub order_hint_bits: u8,
    /// Parsed color configuration (bit depth, primaries, transfer, matrix, subsampling).
    pub color_config: Av1ColorConfig,
    /// True if film grain synthesis parameters may appear in frame headers.
    pub film_grain_params_present: bool,
}

impl Av1SequenceHeader {
    /// Returns the bit depth per color component (`8`, `10`, or `12`).
    #[inline]
    pub const fn bit_depth(&self) -> u8 {
        self.color_config.bit_depth
    }

    /// Parses an [`Av1SequenceHeader`] from an `OBU_SEQUENCE_HEADER` payload.
    pub fn parse(payload: &[u8]) -> Result<Self, Av1Error> {
        parse_sequence_header(payload)
    }
}

/// Parses an AV1 `sequence_header_obu()` payload (AV1 §5.5.1).
pub fn parse_sequence_header(payload: &[u8]) -> Result<Av1SequenceHeader, Av1Error> {
    if payload.is_empty() {
        return Err(Av1Error::TruncatedBitstream);
    }
    let mut br = BitReader::new(payload);

    let seq_profile = br.read_bits(3)? as u8;
    if seq_profile > 2 {
        return Err(Av1Error::InvalidProfile(seq_profile));
    }
    let still_picture = br.read_bit()?;
    let reduced_still_picture_header = br.read_bit()?;

    let mut timing_info_present = false;
    let mut decoder_model_info_present = false;
    let mut equal_picture_interval = false;
    let mut frame_presentation_time_length: u8 = 0;
    let seq_level_idx: u8;
    let mut seq_tier: u8 = 0;

    if reduced_still_picture_header {
        seq_level_idx = br.read_bits(5)? as u8;
    } else {
        timing_info_present = br.read_bit()?;
        let mut buffer_delay_length_minus_1: u8 = 0;
        if timing_info_present {
            // timing_info(): num_units_in_display_tick (32), time_scale (32), equal_picture_interval (1)
            br.skip_bits(64)?;
            equal_picture_interval = br.read_bit()?;
            if equal_picture_interval {
                let _num_ticks_per_picture_minus_1 = br.read_uvlc()?;
            }
            decoder_model_info_present = br.read_bit()?;
            if decoder_model_info_present {
                buffer_delay_length_minus_1 = br.read_bits(5)? as u8;
                let _num_units_in_decoding_tick = br.read_bits(32)?;
                let _buffer_removal_time_length_minus_1 = br.read_bits(5)?;
                let fpt_len_minus_1 = br.read_bits(5)? as u8;
                frame_presentation_time_length = fpt_len_minus_1 + 1;
            }
        }

        let initial_display_delay_present = br.read_bit()?;
        let operating_points_cnt_minus_1 = br.read_bits(5)? as usize;

        let mut op0_level_idx: u8 = 0;
        let mut op0_tier: u8 = 0;

        for i in 0..=operating_points_cnt_minus_1 {
            let _operating_point_idc = br.read_bits(12)?;
            let level = br.read_bits(5)? as u8;
            let tier = if level > 7 {
                br.read_bits(1)? as u8
            } else {
                0
            };
            if i == 0 {
                op0_level_idx = level;
                op0_tier = tier;
            }
            if decoder_model_info_present {
                let decoder_model_present_for_this_op = br.read_bit()?;
                if decoder_model_present_for_this_op {
                    // operating_parameters_info():
                    // decoder_buffer_delay (n), encoder_buffer_delay (n), low_delay_mode_flag (1)
                    let n = u64::from(buffer_delay_length_minus_1) + 1;
                    br.skip_bits(n * 2 + 1)?;
                }
            }
            if initial_display_delay_present {
                let present = br.read_bit()?;
                if present {
                    br.skip_bits(4)?;
                }
            }
        }
        seq_level_idx = op0_level_idx;
        seq_tier = op0_tier;
    }

    let frame_width_bits_minus_1 = br.read_bits(4)? as u8;
    let frame_height_bits_minus_1 = br.read_bits(4)? as u8;
    let max_frame_width_minus_1 = br.read_bits(frame_width_bits_minus_1 + 1)?;
    let max_frame_height_minus_1 = br.read_bits(frame_height_bits_minus_1 + 1)?;
    let max_frame_width = max_frame_width_minus_1
        .checked_add(1)
        .ok_or(Av1Error::ArithmeticOverflow)?;
    let max_frame_height = max_frame_height_minus_1
        .checked_add(1)
        .ok_or(Av1Error::ArithmeticOverflow)?;

    let mut frame_id_numbers_present = false;
    let mut delta_frame_id_length_minus_2: u8 = 0;
    let mut additional_frame_id_length_minus_1: u8 = 0;
    if !reduced_still_picture_header {
        frame_id_numbers_present = br.read_bit()?;
        if frame_id_numbers_present {
            delta_frame_id_length_minus_2 = br.read_bits(4)? as u8;
            additional_frame_id_length_minus_1 = br.read_bits(3)? as u8;
        }
    }

    let use_128x128_superblock = br.read_bit()?;
    let _enable_filter_intra = br.read_bit()?;
    let _enable_intra_edge_filter = br.read_bit()?;

    let mut enable_order_hint = false;
    let mut order_hint_bits: u8 = 0;

    if !reduced_still_picture_header {
        let _enable_interintra_compound = br.read_bit()?;
        let _enable_masked_compound = br.read_bit()?;
        let _enable_warped_motion = br.read_bit()?;
        let _enable_dual_filter = br.read_bit()?;
        enable_order_hint = br.read_bit()?;
        if enable_order_hint {
            let _enable_jnt_comp = br.read_bit()?;
            let _enable_ref_frame_mvs = br.read_bit()?;
        }
        let seq_choose_screen_content_tools = br.read_bit()?;
        let seq_force_screen_content_tools = if seq_choose_screen_content_tools {
            2u32 // SELECT_SCREEN_CONTENT_TOOLS
        } else {
            br.read_bits(1)?
        };
        if seq_force_screen_content_tools > 0 {
            let seq_choose_integer_mv = br.read_bit()?;
            if !seq_choose_integer_mv {
                let _seq_force_integer_mv = br.read_bits(1)?;
            }
        }
        if enable_order_hint {
            let order_hint_bits_minus_1 = br.read_bits(3)? as u8;
            order_hint_bits = order_hint_bits_minus_1 + 1;
        }
    }

    let _enable_superres = br.read_bit()?;
    let _enable_cdef = br.read_bit()?;
    let _enable_restoration = br.read_bit()?;

    let color_config = parse_color_config(&mut br, seq_profile)?;
    let film_grain_params_present = br.read_bit()?;

    Ok(Av1SequenceHeader {
        seq_profile,
        still_picture,
        reduced_still_picture_header,
        timing_info_present,
        decoder_model_info_present,
        equal_picture_interval,
        frame_presentation_time_length,
        seq_level_idx,
        seq_tier,
        max_frame_width,
        max_frame_height,
        frame_id_numbers_present,
        delta_frame_id_length_minus_2,
        additional_frame_id_length_minus_1,
        use_128x128_superblock,
        enable_order_hint,
        order_hint_bits,
        color_config,
        film_grain_params_present,
    })
}

fn parse_color_config(br: &mut BitReader<'_>, seq_profile: u8) -> Result<Av1ColorConfig, Av1Error> {
    let high_bitdepth = br.read_bit()?;
    let bit_depth = if seq_profile == 2 && high_bitdepth {
        let twelve_bit = br.read_bit()?;
        if twelve_bit { 12 } else { 10 }
    } else if high_bitdepth {
        10
    } else {
        8
    };

    let mono_chrome = if seq_profile == 1 {
        false
    } else {
        br.read_bit()?
    };

    let color_description_present = br.read_bit()?;
    let (color_primaries, transfer_characteristics, matrix_coefficients) =
        if color_description_present {
            let cp = ColorPrimaries::from_raw(br.read_bits(8)? as u8);
            let tc = TransferCharacteristics::from_raw(br.read_bits(8)? as u8);
            let mc = Av1MatrixCoefficients::from_raw(br.read_bits(8)? as u8);
            (cp, tc, mc)
        } else {
            (
                ColorPrimaries::Unspecified,
                TransferCharacteristics::Unspecified,
                Av1MatrixCoefficients::Unspecified,
            )
        };

    if mono_chrome {
        let full_color_range = br.read_bit()?;
        return Ok(Av1ColorConfig {
            bit_depth,
            mono_chrome: true,
            color_description_present,
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            full_color_range,
            subsampling_x: true,
            subsampling_y: true,
            chroma_sample_position: ChromaSamplePosition::Unknown,
            separate_uv_delta_q: false,
        });
    }

    let full_color_range: bool;
    let subsampling_x: bool;
    let subsampling_y: bool;
    let mut chroma_sample_position = ChromaSamplePosition::Unknown;

    if color_primaries == ColorPrimaries::Bt709
        && transfer_characteristics == TransferCharacteristics::Srgb
        && matrix_coefficients == Av1MatrixCoefficients::Identity
    {
        full_color_range = true;
        subsampling_x = false;
        subsampling_y = false;
    } else {
        full_color_range = br.read_bit()?;
        if seq_profile == 0 {
            subsampling_x = true;
            subsampling_y = true;
        } else if seq_profile == 1 {
            subsampling_x = false;
            subsampling_y = false;
        } else if bit_depth == 12 {
            subsampling_x = br.read_bit()?;
            subsampling_y = if subsampling_x {
                br.read_bit()?
            } else {
                false
            };
        } else {
            subsampling_x = true;
            subsampling_y = false;
        }
        if subsampling_x && subsampling_y {
            chroma_sample_position = ChromaSamplePosition::from_raw(br.read_bits(2)? as u8);
        }
    }

    let separate_uv_delta_q = br.read_bit()?;

    Ok(Av1ColorConfig {
        bit_depth,
        mono_chrome: false,
        color_description_present,
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        full_color_range,
        subsampling_x,
        subsampling_y,
        chroma_sample_position,
        separate_uv_delta_q,
    })
}

/// AV1 frame type (AV1 §6.8.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Av1FrameType {
    /// Keyframe (0).
    KeyFrame,
    /// Inter-predicted frame (1).
    InterFrame,
    /// Intra-only frame (2).
    IntraOnlyFrame,
    /// Switch frame (3).
    SwitchFrame,
}

impl Av1FrameType {
    const fn from_raw(v: u8) -> Self {
        match v & 0x03 {
            0 => Self::KeyFrame,
            1 => Self::InterFrame,
            2 => Self::IntraOnlyFrame,
            _ => Self::SwitchFrame,
        }
    }
}

/// Parsed AV1 Frame Header prefix (AV1 §5.9.2 `uncompressed_header()`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Av1FrameHeader {
    /// True if this OBU displays a previously decoded reference frame.
    pub show_existing_frame: bool,
    /// Reference slot index (`0..=7`) when `show_existing_frame == true`.
    pub frame_to_show_map_idx: Option<u8>,
    /// Coded frame type (`KeyFrame`, `InterFrame`, `IntraOnlyFrame`, `SwitchFrame`).
    pub frame_type: Av1FrameType,
    /// True if this frame should be output immediately upon decode.
    pub show_frame: bool,
    /// True if this frame may be output later via `show_existing_frame`.
    pub showable_frame: bool,
    /// True if error resilient mode is enabled for this frame.
    pub error_resilient_mode: bool,
}

impl Av1FrameHeader {
    /// Returns `true` if this frame is a random-access keyframe.
    #[inline]
    pub const fn is_keyframe(&self) -> bool {
        !self.show_existing_frame && matches!(self.frame_type, Av1FrameType::KeyFrame)
    }
}

/// Parses the prefix of an AV1 `OBU_FRAME_HEADER` or `OBU_FRAME` payload to
/// extract frame type, display flags, and keyframe status (AV1 §5.9.2).
pub fn parse_frame_header(
    payload: &[u8],
    seq: &Av1SequenceHeader,
) -> Result<Av1FrameHeader, Av1Error> {
    if seq.reduced_still_picture_header {
        return Ok(Av1FrameHeader {
            show_existing_frame: false,
            frame_to_show_map_idx: None,
            frame_type: Av1FrameType::KeyFrame,
            show_frame: true,
            showable_frame: false,
            error_resilient_mode: true,
        });
    }
    if payload.is_empty() {
        return Err(Av1Error::TruncatedBitstream);
    }

    let mut br = BitReader::new(payload);
    let show_existing_frame = br.read_bit()?;
    if show_existing_frame {
        let idx = br.read_bits(3)? as u8;
        return Ok(Av1FrameHeader {
            show_existing_frame: true,
            frame_to_show_map_idx: Some(idx),
            frame_type: Av1FrameType::InterFrame,
            show_frame: true,
            showable_frame: false,
            error_resilient_mode: false,
        });
    }

    let frame_type = Av1FrameType::from_raw(br.read_bits(2)? as u8);
    let show_frame = br.read_bit()?;
    if show_frame && seq.decoder_model_info_present && !seq.equal_picture_interval {
        br.skip_bits(u64::from(seq.frame_presentation_time_length))?;
    }
    let showable_frame = if show_frame {
        frame_type != Av1FrameType::KeyFrame
    } else {
        br.read_bit()?
    };
    let error_resilient_mode = if frame_type == Av1FrameType::SwitchFrame
        || (frame_type == Av1FrameType::KeyFrame && show_frame)
    {
        true
    } else {
        br.read_bit()?
    };

    Ok(Av1FrameHeader {
        show_existing_frame: false,
        frame_to_show_map_idx: None,
        frame_type,
        show_frame,
        showable_frame,
        error_resilient_mode,
    })
}

/// Scans an AV1 OBU bitstream for its sequence header and first frame header.
///
/// If an `OBU_SEQUENCE_HEADER` appears in `stream`, it supersedes `active_seq`.
pub fn inspect_av1_stream(
    stream: &[u8],
    active_seq: Option<&Av1SequenceHeader>,
) -> Result<(Option<Av1SequenceHeader>, Option<Av1FrameHeader>), Av1Error> {
    let units = parse_obu_stream(stream)?;
    let mut seq = active_seq.copied();
    let mut frame_hdr = None;

    for unit in units {
        match unit.header.obu_type {
            ObuType::SequenceHeader => {
                seq = Some(parse_sequence_header(unit.payload)?);
            }
            ObuType::FrameHeader | ObuType::Frame => {
                if frame_hdr.is_none() {
                    let s = seq.as_ref().ok_or(Av1Error::MissingSequenceHeader)?;
                    frame_hdr = Some(parse_frame_header(unit.payload, s)?);
                }
            }
            _ => {}
        }
    }

    Ok((seq, frame_hdr))
}

/// Parsed VP9 superframe (or single non-superframe VP9 frame).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Vp9Superframe<'a> {
    /// True if a valid VP9 superframe index (Annex B) was present and split.
    pub is_superframe: bool,
    /// Individual VP9 frame payloads in display/decode order.
    pub frames: Vec<&'a [u8]>,
}

/// Parses a VP9 packet, splitting it into constituent frames if a valid
/// VP9 Annex B superframe index is present.
///
/// Per the VP9 Bitstream Specification (Annex B):
/// - Superframe marker byte has bits `7..=5 == 0b110` (`0xC0`),
///   `bytes_per_framesize_minus_1 = (marker >> 3) & 0x03` (`1..=4` bytes),
///   `frames_in_superframe_minus_1 = marker & 0x07` (`1..=8` frames).
/// - The identical marker byte must appear at both `data[len - 1]` and
///   `data[len - index_size]` where `index_size = 2 + frame_count * bytes_per_size`.
/// - If no matching superframe index is present, returns a single-frame slice.
pub fn parse_vp9_superframe(data: &[u8]) -> Result<Vp9Superframe<'_>, Av1Error> {
    if data.is_empty() {
        return Err(Av1Error::EmptyInput);
    }

    let marker = data[data.len() - 1];
    if (marker & 0xE0) == 0xC0 {
        let bytes_per_size = usize::from((marker >> 3) & 0x03) + 1;
        let frame_count = usize::from(marker & 0x07) + 1;
        let index_size = 2usize
            .checked_add(
                frame_count
                    .checked_mul(bytes_per_size)
                    .ok_or(Av1Error::ArithmeticOverflow)?,
            )
            .ok_or(Av1Error::ArithmeticOverflow)?;

        if data.len() >= index_size && data[data.len() - index_size] == marker {
            let payload_end = data.len() - index_size;
            let index_entries = &data[payload_end + 1..data.len() - 1];

            let mut frames = Vec::with_capacity(frame_count);
            let mut offset: usize = 0;

            for i in 0..frame_count {
                let entry_start = i * bytes_per_size;
                let entry = index_entries
                    .get(entry_start..entry_start + bytes_per_size)
                    .ok_or(Av1Error::TruncatedVp9Superframe)?;
                let mut frame_size: u64 = 0;
                for (b_idx, &b) in entry.iter().enumerate() {
                    frame_size |= u64::from(b) << (b_idx * 8);
                }
                let frame_size_usize =
                    usize::try_from(frame_size).map_err(|_| Av1Error::TruncatedVp9Superframe)?;
                let next_offset = offset
                    .checked_add(frame_size_usize)
                    .ok_or(Av1Error::ArithmeticOverflow)?;
                if next_offset > payload_end {
                    return Err(Av1Error::TruncatedVp9Superframe);
                }
                let frame = data
                    .get(offset..next_offset)
                    .ok_or(Av1Error::TruncatedVp9Superframe)?;
                frames.push(frame);
                offset = next_offset;
            }

            return Ok(Vp9Superframe {
                is_superframe: true,
                frames,
            });
        }
    }

    Ok(Vp9Superframe {
        is_superframe: false,
        frames: vec![data],
    })
}

/// Inspects a single VP9 frame's uncompressed header to determine keyframe status.
pub fn vp9_frame_is_keyframe(frame: &[u8]) -> Result<bool, Av1Error> {
    if frame.is_empty() {
        return Err(Av1Error::EmptyInput);
    }
    let mut br = BitReader::new(frame);
    let frame_marker = br.read_bits(2)?;
    if frame_marker != 0b10 {
        return Err(Av1Error::InvalidVp9Superframe("invalid VP9 frame_marker"));
    }
    let profile_low = br.read_bits(1)?;
    let profile_high = br.read_bits(1)?;
    let profile = (profile_high << 1) | profile_low;
    if profile == 3 {
        let _reserved_zero = br.read_bit()?;
    }
    let show_existing_frame = br.read_bit()?;
    if show_existing_frame {
        return Ok(false);
    }
    let frame_type = br.read_bits(1)?;
    // 0 == KEY_FRAME, 1 == NON_KEY_FRAME
    Ok(frame_type == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple MSB-first bitwriter used exclusively by unit tests to build
    /// spec-exact AV1 SequenceHeader and FrameHeader bitstreams.
    struct BitWriter {
        bytes: Vec<u8>,
        cur: u8,
        used: u8,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                cur: 0,
                used: 0,
            }
        }

        fn write_bit(&mut self, bit: bool) {
            self.cur = (self.cur << 1) | u8::from(bit);
            self.used += 1;
            if self.used == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.used = 0;
            }
        }

        fn write_bits(&mut self, val: u32, n: u8) {
            for i in (0..n).rev() {
                self.write_bit(((val >> i) & 1) != 0);
            }
        }

        fn finish(mut self) -> Vec<u8> {
            if self.used > 0 {
                self.cur <<= 8 - self.used;
                self.bytes.push(self.cur);
            }
            self.bytes
        }
    }

    fn wrap_obu(obu_type: ObuType, payload: &[u8], with_size: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let header_byte = (obu_type.as_raw() << 3) | if with_size { 0x02 } else { 0x00 };
        out.push(header_byte);
        if with_size {
            out.extend_from_slice(&encode_leb128(payload.len() as u32));
        }
        out.extend_from_slice(payload);
        out
    }

    /// Builds a valid AV1 Sequence Header payload with configurable profile,
    /// resolution, bit depth, and CICP colorimetry.
    fn build_seq_header_payload(
        profile: u8,
        width: u32,
        height: u32,
        bit_depth: u8,
        cp: u8,
        tc: u8,
        mc: u8,
        full_range: bool,
    ) -> Vec<u8> {
        let mut bw = BitWriter::new();
        bw.write_bits(u32::from(profile), 3);
        bw.write_bit(false); // still_picture
        bw.write_bit(false); // reduced_still_picture_header
        bw.write_bit(false); // timing_info_present_flag
        bw.write_bit(false); // initial_display_delay_present_flag
        bw.write_bits(0, 5); // operating_points_cnt_minus_1 = 0
        bw.write_bits(0, 12); // operating_point_idc[0]
        bw.write_bits(12, 5); // seq_level_idx[0] = 5.0 (12 > 7)
        bw.write_bit(false); // seq_tier[0] = Main

        // frame_width_bits_minus_1 = 15 (16 bits), frame_height_bits_minus_1 = 15 (16 bits)
        bw.write_bits(15, 4);
        bw.write_bits(15, 4);
        bw.write_bits(width - 1, 16);
        bw.write_bits(height - 1, 16);

        bw.write_bit(false); // frame_id_numbers_present_flag
        bw.write_bit(true); // use_128x128_superblock
        bw.write_bit(true); // enable_filter_intra
        bw.write_bit(true); // enable_intra_edge_filter
        bw.write_bit(true); // enable_interintra_compound
        bw.write_bit(true); // enable_masked_compound
        bw.write_bit(true); // enable_warped_motion
        bw.write_bit(true); // enable_dual_filter
        bw.write_bit(true); // enable_order_hint
        bw.write_bit(true); // enable_jnt_comp
        bw.write_bit(true); // enable_ref_frame_mvs
        bw.write_bit(true); // seq_choose_screen_content_tools
        bw.write_bit(true); // seq_choose_integer_mv
        bw.write_bits(6, 3); // order_hint_bits_minus_1 -> 7 bits
        bw.write_bit(false); // enable_superres
        bw.write_bit(true); // enable_cdef
        bw.write_bit(true); // enable_restoration

        // color_config()
        let high_bitdepth = bit_depth > 8;
        bw.write_bit(high_bitdepth);
        if profile == 2 && high_bitdepth {
            bw.write_bit(bit_depth == 12);
        }
        if profile != 1 {
            bw.write_bit(false); // mono_chrome = false
        }
        bw.write_bit(true); // color_description_present_flag
        bw.write_bits(u32::from(cp), 8);
        bw.write_bits(u32::from(tc), 8);
        bw.write_bits(u32::from(mc), 8);
        bw.write_bit(full_range); // color_range
        if profile == 2 && bit_depth == 12 {
            bw.write_bit(true); // subsampling_x
            bw.write_bit(true); // subsampling_y
        }
        if profile == 0 || (profile == 2 && bit_depth == 12) {
            bw.write_bits(2, 2); // chroma_sample_position = Colocated
        }
        bw.write_bit(false); // separate_uv_delta_q

        bw.write_bit(true); // film_grain_params_present
        bw.finish()
    }

    #[test]
    fn leb128_roundtrip_and_boundary_errors() {
        for &v in &[0u32, 1, 127, 128, 16_383, 16_384, 2_097_151, u32::MAX] {
            let enc = encode_leb128(v);
            let (dec, consumed) = decode_leb128(&enc).expect("decode leb128");
            assert_eq!(dec, v);
            assert_eq!(consumed, enc.len());
        }
        // Truncated continuation byte
        assert_eq!(decode_leb128(&[0x80]), Err(Av1Error::TruncatedBitstream));
        // Overlong (> 8 bytes)
        assert_eq!(decode_leb128(&[0x80; 8]), Err(Av1Error::InvalidLeb128));
        // Overflow > u32::MAX (bit 32 set: 5 bytes where 5th byte has bit 4 set -> 0x10)
        assert_eq!(
            decode_leb128(&[0x80, 0x80, 0x80, 0x80, 0x10]),
            Err(Av1Error::InvalidLeb128)
        );
    }

    #[test]
    fn sequence_header_10bit_bt2020_pq_hdr10_and_frame_headers() {
        // 3840x2160, Profile 0 (Main), 10-bit, BT.2020 primaries (9), PQ SMPTE 2084 (16), BT.2020 NCL (9)
        let seq_payload = build_seq_header_payload(0, 3840, 2160, 10, 9, 16, 9, false);

        // Keyframe header: show_existing_frame=0, frame_type=0 (KeyFrame), show_frame=1
        let mut kf_bw = BitWriter::new();
        kf_bw.write_bit(false);
        kf_bw.write_bits(0, 2);
        kf_bw.write_bit(true);
        let kf_payload = kf_bw.finish();

        // Inter frame header: show_existing_frame=0, frame_type=1 (InterFrame), show_frame=1, error_resilient=0
        let mut inter_bw = BitWriter::new();
        inter_bw.write_bit(false);
        inter_bw.write_bits(1, 2);
        inter_bw.write_bit(true);
        inter_bw.write_bit(false);
        let inter_payload = inter_bw.finish();

        let mut stream = Vec::new();
        stream.extend_from_slice(&wrap_obu(ObuType::TemporalDelimiter, &[], true));
        stream.extend_from_slice(&wrap_obu(ObuType::SequenceHeader, &seq_payload, true));
        stream.extend_from_slice(&wrap_obu(ObuType::Metadata, &[0x01, 0x02], true));
        stream.extend_from_slice(&wrap_obu(ObuType::Frame, &kf_payload, true));
        stream.extend_from_slice(&wrap_obu(ObuType::Padding, &[0x00; 4], true));

        let obus = parse_obu_stream(&stream).expect("parse OBU stream");
        assert_eq!(obus.len(), 5);
        assert_eq!(obus[0].header.obu_type, ObuType::TemporalDelimiter);
        assert_eq!(obus[1].header.obu_type, ObuType::SequenceHeader);
        assert_eq!(obus[2].header.obu_type, ObuType::Metadata);
        assert_eq!(obus[3].header.obu_type, ObuType::Frame);
        assert_eq!(obus[4].header.obu_type, ObuType::Padding);

        let (seq, frame_hdr) = inspect_av1_stream(&stream, None).expect("inspect stream");
        let seq = seq.expect("sequence header present");
        assert_eq!(seq.seq_profile, 0);
        assert_eq!(seq.max_frame_width, 3840);
        assert_eq!(seq.max_frame_height, 2160);
        assert_eq!(seq.bit_depth(), 10);
        assert!(seq.color_config.is_bt2020());
        assert!(seq.color_config.is_pq_hdr10());
        assert!(seq.color_config.is_hdr());
        assert!(!seq.color_config.is_hlg());
        assert!(!seq.color_config.full_color_range);
        assert_eq!(
            seq.color_config.matrix_coefficients,
            Av1MatrixCoefficients::Bt2020Ncl
        );
        assert_eq!(
            seq.color_config.chroma_sample_position,
            ChromaSamplePosition::Colocated
        );
        assert!(seq.film_grain_params_present);

        let kf = frame_hdr.expect("frame header present");
        assert!(kf.is_keyframe());
        assert_eq!(kf.frame_type, Av1FrameType::KeyFrame);
        assert!(kf.show_frame);

        let inter = parse_frame_header(&inter_payload, &seq).expect("inter header");
        assert!(!inter.is_keyframe());
        assert_eq!(inter.frame_type, Av1FrameType::InterFrame);
    }

    #[test]
    fn sequence_header_12bit_hlg_and_8bit_bt709() {
        // Profile 2 (Professional), 12-bit, BT.2020 + HLG (18)
        let hlg_payload = build_seq_header_payload(2, 1920, 1080, 12, 9, 18, 9, false);
        let hlg_seq = parse_sequence_header(&hlg_payload).expect("parse 12-bit HLG");
        assert_eq!(hlg_seq.seq_profile, 2);
        assert_eq!(hlg_seq.bit_depth(), 12);
        assert!(hlg_seq.color_config.is_bt2020());
        assert!(hlg_seq.color_config.is_hlg());
        assert!(hlg_seq.color_config.is_hdr());

        // Profile 0 (Main), 8-bit, BT.709 SDR
        let sdr_payload = build_seq_header_payload(0, 1280, 720, 8, 1, 1, 1, false);
        let sdr_seq = parse_sequence_header(&sdr_payload).expect("parse 8-bit BT.709");
        assert_eq!(sdr_seq.bit_depth(), 8);
        assert!(sdr_seq.color_config.is_bt709());
        assert!(!sdr_seq.color_config.is_hdr());
    }

    #[test]
    fn vp9_superframe_splitting_and_single_frame() {
        // Build a 3-frame VP9 superframe with 2-byte little-endian sizes:
        // frame 0: 4 bytes (keyframe header: marker=0b10, profile=0, show_existing=0, frame_type=0 -> 0x82)
        // frame 1: 7 bytes (inter frame header: 0x86)
        // frame 2: 2 bytes
        let f0 = [0x82u8, 0x49, 0x83, 0x42];
        let f1 = [0x86u8, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let f2 = [0x86u8, 0x99];
        // marker: 0b110_01_010 => 0xCA (bytes_per_size=2, frame_count=3)
        let marker = 0xC0 | (1 << 3) | 2;
        let mut packet = Vec::new();
        packet.extend_from_slice(&f0);
        packet.extend_from_slice(&f1);
        packet.extend_from_slice(&f2);
        packet.push(marker);
        packet.extend_from_slice(&(f0.len() as u16).to_le_bytes());
        packet.extend_from_slice(&(f1.len() as u16).to_le_bytes());
        packet.extend_from_slice(&(f2.len() as u16).to_le_bytes());
        packet.push(marker);

        let sf = parse_vp9_superframe(&packet).expect("parse superframe");
        assert!(sf.is_superframe);
        assert_eq!(sf.frames.len(), 3);
        assert_eq!(sf.frames[0], &f0);
        assert_eq!(sf.frames[1], &f1);
        assert_eq!(sf.frames[2], &f2);
        assert!(vp9_frame_is_keyframe(sf.frames[0]).expect("kf check"));
        assert!(!vp9_frame_is_keyframe(sf.frames[1]).expect("inter check"));

        // Non-superframe single packet
        let single = parse_vp9_superframe(&f0).expect("single frame");
        assert!(!single.is_superframe);
        assert_eq!(single.frames, vec![&f0[..]]);
    }

    #[test]
    fn malformed_and_truncated_bitstreams_never_panic() {
        assert_eq!(parse_obu_stream(&[]), Err(Av1Error::EmptyInput));
        // Forbidden bit set
        assert_eq!(parse_obu_stream(&[0x80]), Err(Av1Error::ForbiddenBitSet));
        // OBU size exceeds remaining input
        assert_eq!(
            parse_obu_stream(&[0x0A, 0x20, 0x01, 0x02]),
            Err(Av1Error::ObuSizeExceedsInput)
        );
        // Truncated sequence header at every prefix length
        let full_seq = build_seq_header_payload(0, 1920, 1080, 10, 9, 16, 9, false);
        for len in 0..full_seq.len() {
            let _ = parse_sequence_header(&full_seq[..len]);
        }
        // Invalid profile = 3 (0b011...)
        assert_eq!(
            parse_sequence_header(&[0x60, 0x00, 0x00]),
            Err(Av1Error::InvalidProfile(3))
        );
        // Truncated VP9 superframe (declared size 500 > payload)
        let marker = 0xC0 | (1 << 3) | 0; // 2-byte size, 1 frame
        let bad_sf = [0x82u8, 0x00, marker, 0xF4, 0x01, marker];
        assert_eq!(
            parse_vp9_superframe(&bad_sf),
            Err(Av1Error::TruncatedVp9Superframe)
        );
        assert_eq!(parse_vp9_superframe(&[]), Err(Av1Error::EmptyInput));
    }
}
