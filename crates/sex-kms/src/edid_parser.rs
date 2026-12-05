// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! VESA EDID 1.4 (128-byte base block) and CTA-861-G extension block parser.
//!
//! Pure `#![no_std]` + `alloc` parser with strict magic and per-block
//! modulo-256 checksum verification, Detailed Timing Descriptor (DTD)
//! decoding, physical DPI calculation, Monitor Range Limits (`0xFD`),
//! CTA-861 HDR Static Metadata (HDR10 PQ / HLG), and VRR/FreeSync
//! capability extraction.

use alloc::string::String;
use alloc::vec::Vec;

use crate::mode::{
    Mode, FLAG_HSYNC_POSITIVE, FLAG_INTERLACED, FLAG_PREFERRED, FLAG_VSYNC_POSITIVE,
};

/// Size of a single EDID block in bytes.
pub const EDID_BLOCK_SIZE: usize = 128;

/// Mandatory 8-byte VESA EDID base block header magic.
pub const EDID_MAGIC: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

/// CTA-861 extension block tag (byte 0 of an extension block).
pub const CTA_EXT_TAG: u8 = 0x02;

/// IEEE OUI for HDMI 1.4 Vendor-Specific Data Block.
pub const OUI_HDMI_14: u32 = 0x00_0C_03;
/// IEEE OUI for HDMI Forum (HDMI 2.0/2.1) Vendor-Specific Data Block.
pub const OUI_HDMI_FORUM: u32 = 0xC4_5D_D8;
/// IEEE OUI for AMD FreeSync Vendor-Specific Data Block.
pub const OUI_AMD_FREESYNC: u32 = 0x00_00_1A;

/// Errors returned by [`parse_edid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdidParseError {
    /// Input buffer is shorter than one 128-byte EDID base block.
    TooShort,
    /// Input buffer length is not a multiple of 128 bytes.
    InvalidLength,
    /// First 8 bytes do not match [`EDID_MAGIC`].
    InvalidMagic,
    /// A 128-byte block failed modulo-256 checksum validation.
    InvalidChecksum { block_index: usize },
    /// Declared extension count exceeds the bytes provided.
    TruncatedExtensions { expected_blocks: usize, actual_blocks: usize },
}

/// Decoded 18-byte VESA Detailed Timing Descriptor (DTD).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DetailedTiming {
    /// Pixel clock in kHz (raw 10 kHz units * 10).
    pub pixel_clock_khz: u32,
    /// Horizontal active pixels.
    pub h_active: u16,
    /// Horizontal blanking pixels (front porch + sync + back porch).
    pub h_blanking: u16,
    /// Horizontal sync offset (front porch) in pixels.
    pub h_sync_offset: u16,
    /// Horizontal sync pulse width in pixels.
    pub h_sync_pulse: u16,
    /// Vertical active lines.
    pub v_active: u16,
    /// Vertical blanking lines (front porch + sync + back porch).
    pub v_blanking: u16,
    /// Vertical sync offset (front porch) in lines.
    pub v_sync_offset: u16,
    /// Vertical sync pulse width in lines.
    pub v_sync_pulse: u16,
    /// Physical image width in millimetres (0 if unspecified).
    pub width_mm: u16,
    /// Physical image height in millimetres (0 if unspecified).
    pub height_mm: u16,
    /// Interlaced scan flag.
    pub interlaced: bool,
    /// Positive horizontal sync polarity.
    pub h_sync_positive: bool,
    /// Positive vertical sync polarity.
    pub v_sync_positive: bool,
    /// Whether this timing is the display's preferred/native DTD.
    pub preferred: bool,
}

impl DetailedTiming {
    /// Total horizontal pixels per scanline (`h_active + h_blanking`).
    pub const fn h_total(&self) -> u16 {
        self.h_active.saturating_add(self.h_blanking)
    }

    /// Total vertical lines per frame (`v_active + v_blanking`).
    pub const fn v_total(&self) -> u16 {
        self.v_active.saturating_add(self.v_blanking)
    }

    /// Refresh rate in millihertz (e.g., 60.000 Hz = `60_000`).
    pub fn refresh_mhz(&self) -> u32 {
        let frame_pixels = self.h_total() as u64 * self.v_total() as u64;
        if frame_pixels == 0 || self.pixel_clock_khz == 0 {
            return 0;
        }
        let mut mhz = (self.pixel_clock_khz as u64 * 1_000_000) / frame_pixels;
        if self.interlaced {
            mhz *= 2;
        }
        mhz as u32
    }

    /// Refresh rate rounded to the nearest whole hertz.
    pub fn refresh_hz(&self) -> u32 {
        (self.refresh_mhz() + 500) / 1000
    }

    /// Convert this DTD into a KMS [`Mode`].
    pub fn to_mode(&self) -> Mode {
        let mut flags = 0u8;
        if self.h_sync_positive {
            flags |= FLAG_HSYNC_POSITIVE;
        }
        if self.v_sync_positive {
            flags |= FLAG_VSYNC_POSITIVE;
        }
        if self.interlaced {
            flags |= FLAG_INTERLACED;
        }
        if self.preferred {
            flags |= FLAG_PREFERRED;
        }
        Mode::new(
            self.pixel_clock_khz,
            [
                self.h_active,
                self.h_active.saturating_add(self.h_sync_offset),
                self.h_active
                    .saturating_add(self.h_sync_offset)
                    .saturating_add(self.h_sync_pulse),
                self.h_total(),
            ],
            [
                self.v_active,
                self.v_active.saturating_add(self.v_sync_offset),
                self.v_active
                    .saturating_add(self.v_sync_offset)
                    .saturating_add(self.v_sync_pulse),
                self.v_total(),
            ],
            flags,
        )
    }
}

/// EDID Display Range Limits descriptor (tag `0xFD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MonitorRangeLimits {
    /// Minimum vertical refresh rate in Hz.
    pub min_v_hz: u16,
    /// Maximum vertical refresh rate in Hz.
    pub max_v_hz: u16,
    /// Minimum horizontal scan rate in kHz.
    pub min_h_khz: u16,
    /// Maximum horizontal scan rate in kHz.
    pub max_h_khz: u16,
    /// Maximum supported pixel clock in kHz (`0` if unspecified).
    pub max_pixel_clock_khz: u32,
    /// Secondary timing support flags byte (`d[10]`).
    pub timing_flags: u8,
}

/// CTA-861-G HDR Static Metadata Data Block (Extended Tag `0x06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct HdrStaticMetadata {
    /// Traditional gamma - SDR luminance range (EOTF bit 0).
    pub sdr_eotf: bool,
    /// Traditional gamma - HDR luminance range (EOTF bit 1).
    pub hdr_eotf: bool,
    /// SMPTE ST 2084 Perceptual Quantizer / HDR10 (EOTF bit 2).
    pub pq_st2084: bool,
    /// Hybrid Log-Gamma / HLG (EOTF bit 3).
    pub hlg: bool,
    /// Static Metadata Descriptor Type 1 supported (SM bit 0).
    pub static_metadata_type1: bool,
    /// Raw desired content max luminance code value (`0` if absent).
    pub max_luminance_cv: Option<u8>,
    /// Raw desired content max frame-average luminance code value (`0` if absent).
    pub max_frame_avg_luminance_cv: Option<u8>,
    /// Raw desired content min luminance code value (`0` if absent).
    pub min_luminance_cv: Option<u8>,
}

impl HdrStaticMetadata {
    /// Returns `true` if HDR10 (SMPTE ST 2084 PQ + Static Metadata Type 1) is supported.
    pub const fn supports_hdr10(&self) -> bool {
        self.pq_st2084 && self.static_metadata_type1
    }

    /// Returns `true` if either HDR10 PQ or HLG is advertised.
    pub const fn supports_hdr(&self) -> bool {
        self.pq_st2084 || self.hlg
    }

    /// Approximate peak luminance in cd/m^2 (nits) per CTA-861-G: `50 * 2^(CV / 32)`.
    pub fn max_luminance_nits(&self) -> Option<u32> {
        self.max_luminance_cv.map(cta_luminance_cv_to_nits)
    }

    /// Approximate max frame-average luminance in cd/m^2 (nits).
    pub fn max_frame_avg_nits(&self) -> Option<u32> {
        self.max_frame_avg_luminance_cv.map(cta_luminance_cv_to_nits)
    }
}

/// Source of Variable Refresh Rate (VRR) capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrrSource {
    /// AMD FreeSync Vendor-Specific Data Block (`OUI 0x00001A`).
    FreeSync,
    /// HDMI 2.1 Forum Vendor-Specific Data Block (`OUI 0xC45DD8`).
    HdmiVrr,
    /// EDID 1.4 Continuous Frequency Range Limits (`0xFD`).
    AdaptiveSyncRange,
}

/// Variable Refresh Rate (VRR / FreeSync / HDMI 2.1 VRR) capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrrCapabilities {
    /// Minimum VRR refresh rate in Hz.
    pub min_hz: u16,
    /// Maximum VRR refresh rate in Hz.
    pub max_hz: u16,
    /// Descriptor source that advertised this VRR range.
    pub source: VrrSource,
    /// HDMI 2.1 CinemaVRR support (when advertised by HF-VSDB).
    pub cinema_vrr: bool,
    /// HDMI 2.1 MDelta frame-rate step limit flag (when advertised by HF-VSDB).
    pub m_delta: bool,
}

impl VrrCapabilities {
    /// Returns `true` if `hz` lies within the inclusive `[min_hz..=max_hz]` VRR window.
    pub const fn contains(&self, hz: u16) -> bool {
        self.min_hz > 0 && hz >= self.min_hz && hz <= self.max_hz
    }

    /// Returns `true` if the range is wide enough (`max_hz >= 2 * min_hz`) for
    /// Low Framerate Compensation (LFC).
    pub const fn supports_lfc(&self) -> bool {
        self.min_hz > 0 && self.max_hz >= self.min_hz.saturating_mul(2)
    }
}

/// Complete parsed EDID 1.4 + CTA-861-G display descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EdidInfo {
    /// 3-letter PNP manufacturer ID (e.g., `['D', 'E', 'L']`, `['S', 'A', 'M']`).
    pub manufacturer_id: [u8; 3],
    /// 16-bit manufacturer product code.
    pub product_code: u16,
    /// 32-bit numeric serial number from the base block.
    pub serial_number: u32,
    /// Manufacture week (`1..=54`, or `0xFF` when `manufacture_year` is model year).
    pub manufacture_week: u8,
    /// Manufacture (or model) year (`1990 + byte`).
    pub manufacture_year: u16,
    /// EDID structure `(version, revision)`, e.g. `(1, 4)`.
    pub version: (u8, u8),
    /// `true` for digital video input, `false` for analog.
    pub digital_input: bool,
    /// Color bit depth per primary (EDID 1.4 digital input: 6, 8, 10, 12, 14, or 16).
    pub color_bit_depth: Option<u8>,
    /// Physical panel width in millimetres (refined from preferred DTD when present).
    pub width_mm: u16,
    /// Physical panel height in millimetres (refined from preferred DTD when present).
    pub height_mm: u16,
    /// Monitor product name from `0xFC` descriptor.
    pub monitor_name: Option<String>,
    /// Monitor serial string from `0xFF` descriptor.
    pub serial_string: Option<String>,
    /// Unspecified alphanumeric text strings from `0xFE` descriptors.
    pub text_strings: Vec<String>,
    /// Display range limits from `0xFD` descriptor.
    pub range_limits: Option<MonitorRangeLimits>,
    /// All decoded Detailed Timing Descriptors (base block + CTA-861 extensions).
    pub detailed_timings: Vec<DetailedTiming>,
    /// CTA-861 Short Video Descriptor VIC codes.
    pub cta_vics: Vec<u8>,
    /// CTA-861 basic audio support flag.
    pub basic_audio: bool,
    /// HDMI 1.4 or HDMI Forum VSDB detected.
    pub hdmi_supported: bool,
    /// BT.2020 colorimetry (RGB or YCC) advertised in CTA-861 Colorimetry Data Block.
    pub bt2020_supported: bool,
    /// CTA-861-G HDR Static Metadata (HDR10 PQ / HLG), if advertised.
    pub hdr_metadata: Option<HdrStaticMetadata>,
    /// Variable Refresh Rate (FreeSync / HDMI 2.1 VRR / Adaptive-Sync) capabilities.
    pub vrr: Option<VrrCapabilities>,
    /// Number of extension blocks parsed.
    pub extension_count: u8,
}

impl EdidInfo {
    /// Returns the 3-letter PNP manufacturer ID as a UTF-8 string slice.
    pub fn manufacturer_str(&self) -> &str {
        core::str::from_utf8(&self.manufacturer_id).unwrap_or("???")
    }

    /// Returns the preferred (native) Detailed Timing Descriptor, if present.
    pub fn preferred_timing(&self) -> Option<&DetailedTiming> {
        self.detailed_timings
            .iter()
            .find(|t| t.preferred)
            .or_else(|| self.detailed_timings.first())
    }

    /// Computes horizontal and vertical DPI `(dpi_x, dpi_y)` rounded to the nearest
    /// integer using the preferred timing's active resolution and physical mm dimensions.
    ///
    /// Returns `None` if no timing or physical size is available.
    pub fn physical_dpi(&self) -> Option<(u32, u32)> {
        let timing = self.preferred_timing()?;
        if self.width_mm == 0 || self.height_mm == 0 {
            return None;
        }
        // 1 inch = 25.4 mm => dpi = pixels * 254 / (mm * 10), rounded to nearest integer.
        let dpi_x = ((timing.h_active as u64 * 254) + (self.width_mm as u64 * 5))
            / (self.width_mm as u64 * 10);
        let dpi_y = ((timing.v_active as u64 * 254) + (self.height_mm as u64 * 5))
            / (self.height_mm as u64 * 10);
        Some((dpi_x as u32, dpi_y as u32))
    }
}

/// Validates the modulo-256 checksum of a single 128-byte EDID block.
pub fn verify_block_checksum(block: &[u8]) -> bool {
    block.len() == EDID_BLOCK_SIZE
        && block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

/// Parses a VESA EDID 1.4 base block and any CTA-861-G extension blocks.
///
/// Validates the 8-byte EDID magic header and modulo-256 checksum on every
/// 128-byte block present in `bytes`.
pub fn parse_edid(bytes: &[u8]) -> Result<EdidInfo, EdidParseError> {
    if bytes.len() < EDID_BLOCK_SIZE {
        return Err(EdidParseError::TooShort);
    }
    if bytes.len() % EDID_BLOCK_SIZE != 0 {
        return Err(EdidParseError::InvalidLength);
    }
    if bytes[..8] != EDID_MAGIC {
        return Err(EdidParseError::InvalidMagic);
    }

    let total_blocks = bytes.len() / EDID_BLOCK_SIZE;
    for block_index in 0..total_blocks {
        let start = block_index * EDID_BLOCK_SIZE;
        let block = &bytes[start..start + EDID_BLOCK_SIZE];
        if !verify_block_checksum(block) {
            return Err(EdidParseError::InvalidChecksum { block_index });
        }
    }

    let base = &bytes[..EDID_BLOCK_SIZE];
    let declared_extensions = base[126];
    let expected_blocks = 1usize + declared_extensions as usize;
    if total_blocks < expected_blocks {
        return Err(EdidParseError::TruncatedExtensions {
            expected_blocks,
            actual_blocks: total_blocks,
        });
    }

    let raw_mfg = u16::from_be_bytes([base[8], base[9]]);
    let manufacturer_id = [
        decode_pnp_char((raw_mfg >> 10) & 0x1F),
        decode_pnp_char((raw_mfg >> 5) & 0x1F),
        decode_pnp_char(raw_mfg & 0x1F),
    ];

    let version = (base[18], base[19]);
    let digital_input = (base[20] & 0x80) != 0;
    let color_bit_depth = if digital_input && version >= (1, 4) {
        match (base[20] >> 4) & 0x07 {
            1 => Some(6),
            2 => Some(8),
            3 => Some(10),
            4 => Some(12),
            5 => Some(14),
            6 => Some(16),
            _ => None,
        }
    } else {
        None
    };

    let (mut width_mm, mut height_mm) = if base[21] > 0 && base[22] > 0 {
        (base[21] as u16 * 10, base[22] as u16 * 10)
    } else {
        (0, 0)
    };

    let mut info = EdidInfo {
        manufacturer_id,
        product_code: u16::from_le_bytes([base[10], base[11]]),
        serial_number: u32::from_le_bytes([base[12], base[13], base[14], base[15]]),
        manufacture_week: base[16],
        manufacture_year: if base[17] == 0 {
            0
        } else {
            1990u16.saturating_add(base[17] as u16)
        },
        version,
        digital_input,
        color_bit_depth,
        width_mm,
        height_mm,
        extension_count: declared_extensions,
        ..EdidInfo::default()
    };

    let mut refined_size = false;
    for (slot, desc) in base[54..126].chunks_exact(18).enumerate() {
        if let Some(mut dtd) = parse_dtd(desc) {
            if slot == 0 {
                dtd.preferred = true;
            }
            if !refined_size && dtd.width_mm > 0 && dtd.height_mm > 0 {
                width_mm = dtd.width_mm;
                height_mm = dtd.height_mm;
                refined_size = true;
            }
            info.detailed_timings.push(dtd);
        } else if desc[0] == 0 && desc[1] == 0 && desc[2] == 0 {
            match desc[3] {
                0xFC => info.monitor_name = Some(parse_descriptor_text(&desc[5..18])),
                0xFF => info.serial_string = Some(parse_descriptor_text(&desc[5..18])),
                0xFE => info.text_strings.push(parse_descriptor_text(&desc[5..18])),
                0xFD => {
                    let limits = parse_range_limits(desc, version);
                    info.range_limits = Some(limits);
                }
                _ => {}
            }
        }
    }
    info.width_mm = width_mm;
    info.height_mm = height_mm;

    for ext_idx in 1..expected_blocks {
        let start = ext_idx * EDID_BLOCK_SIZE;
        let ext = &bytes[start..start + EDID_BLOCK_SIZE];
        if ext[0] == CTA_EXT_TAG {
            parse_cta861_block(ext, &mut info);
        }
    }

    // Fallback to EDID 1.4 continuous-frequency range limits for Adaptive-Sync
    // if no explicit FreeSync or HDMI 2.1 VRR block was advertised.
    if info.vrr.is_none() {
        if let Some(range) = info.range_limits {
            let continuous_freq = (base[24] & 0x01) != 0;
            if continuous_freq && range.min_v_hz > 0 && range.max_v_hz > range.min_v_hz {
                info.vrr = Some(VrrCapabilities {
                    min_hz: range.min_v_hz,
                    max_hz: range.max_v_hz,
                    source: VrrSource::AdaptiveSyncRange,
                    cinema_vrr: false,
                    m_delta: false,
                });
            }
        }
    }

    Ok(info)
}

fn decode_pnp_char(bits: u16) -> u8 {
    if (1..=26).contains(&bits) {
        b'A' - 1 + bits as u8
    } else {
        b'?'
    }
}

/// Parses an 18-byte VESA Detailed Timing Descriptor. Returns `None` if the
/// pixel clock field is 0 (which indicates a Display Descriptor instead).
pub fn parse_dtd(d: &[u8]) -> Option<DetailedTiming> {
    if d.len() < 18 {
        return None;
    }
    let pixel_clock_10khz = u16::from_le_bytes([d[0], d[1]]);
    if pixel_clock_10khz == 0 {
        return None;
    }

    let h_active = d[2] as u16 | (((d[4] >> 4) as u16) << 8);
    let h_blanking = d[3] as u16 | (((d[4] & 0x0F) as u16) << 8);
    let v_active = d[5] as u16 | (((d[7] >> 4) as u16) << 8);
    let v_blanking = d[6] as u16 | (((d[7] & 0x0F) as u16) << 8);

    let h_sync_offset = d[8] as u16 | ((((d[11] >> 6) & 0x03) as u16) << 8);
    let h_sync_pulse = d[9] as u16 | ((((d[11] >> 4) & 0x03) as u16) << 8);
    let v_sync_offset = ((d[10] >> 4) as u16) | ((((d[11] >> 2) & 0x03) as u16) << 4);
    let v_sync_pulse = ((d[10] & 0x0F) as u16) | (((d[11] & 0x03) as u16) << 4);

    let width_mm = d[12] as u16 | (((d[14] >> 4) as u16) << 8);
    let height_mm = d[13] as u16 | (((d[14] & 0x0F) as u16) << 8);

    let flags = d[17];
    let interlaced = (flags & 0x80) != 0;
    let digital_separate = ((flags >> 3) & 0x03) == 0x03;
    let v_sync_positive = digital_separate && (flags & 0x04) != 0;
    let h_sync_positive = digital_separate && (flags & 0x02) != 0;

    Some(DetailedTiming {
        pixel_clock_khz: pixel_clock_10khz as u32 * 10,
        h_active,
        h_blanking,
        h_sync_offset,
        h_sync_pulse,
        v_active,
        v_blanking,
        v_sync_offset,
        v_sync_pulse,
        width_mm,
        height_mm,
        interlaced,
        h_sync_positive,
        v_sync_positive,
        preferred: false,
    })
}

fn parse_range_limits(d: &[u8], version: (u8, u8)) -> MonitorRangeLimits {
    let offset_flags = if version >= (1, 4) { d[4] } else { 0 };
    let min_v_hz = d[5] as u16 + if (offset_flags & 0x01) != 0 { 255 } else { 0 };
    let max_v_hz = d[6] as u16 + if (offset_flags & 0x02) != 0 { 255 } else { 0 };
    let min_h_khz = d[7] as u16 + if (offset_flags & 0x04) != 0 { 255 } else { 0 };
    let max_h_khz = d[8] as u16 + if (offset_flags & 0x08) != 0 { 255 } else { 0 };
    let max_pixel_clock_khz = if d[9] == 0 || d[9] == 0xFF {
        0
    } else {
        d[9] as u32 * 10_000
    };
    MonitorRangeLimits {
        min_v_hz,
        max_v_hz,
        min_h_khz,
        max_h_khz,
        max_pixel_clock_khz,
        timing_flags: d[10],
    }
}

fn parse_descriptor_text(raw: &[u8]) -> String {
    let mut s = String::new();
    for &b in raw {
        if b == 0x0A || b == 0x00 {
            break;
        }
        if (0x20..0x7F).contains(&b) {
            s.push(b as char);
        }
    }
    String::from(s.trim_end())
}

fn parse_cta861_block(ext: &[u8], info: &mut EdidInfo) {
    let revision = ext[1];
    let dtd_offset = (ext[2] as usize).min(127);

    if revision >= 2 && (ext[3] & 0x40) != 0 {
        info.basic_audio = true;
    }

    // Parse CTA-861 Data Block Collection (bytes 4..dtd_offset).
    if dtd_offset > 4 {
        let mut idx = 4usize;
        while idx < dtd_offset {
            let header = ext[idx];
            let tag = (header >> 5) & 0x07;
            let len = (header & 0x1F) as usize;
            let payload_start = idx + 1;
            let payload_end = payload_start.saturating_add(len).min(dtd_offset);
            let payload = &ext[payload_start..payload_end];

            match tag {
                // Audio Data Block
                1 => {
                    if !payload.is_empty() {
                        info.basic_audio = true;
                    }
                }
                // Video Data Block (Short Video Descriptors)
                2 => {
                    for &svd in payload {
                        let vic = if (129..=192).contains(&svd) {
                            svd & 0x7F
                        } else {
                            svd
                        };
                        if vic != 0 && !info.cta_vics.contains(&vic) {
                            info.cta_vics.push(vic);
                        }
                    }
                }
                // Vendor-Specific Data Block
                3 if payload.len() >= 3 => {
                    let oui = (payload[0] as u32)
                        | ((payload[1] as u32) << 8)
                        | ((payload[2] as u32) << 16);
                    match oui {
                        OUI_HDMI_14 => {
                            info.hdmi_supported = true;
                        }
                        OUI_HDMI_FORUM => {
                            info.hdmi_supported = true;
                            parse_hdmi_forum_vrr(payload, info);
                        }
                        OUI_AMD_FREESYNC => {
                            parse_amd_freesync(payload, info);
                        }
                        _ => {}
                    }
                }
                // Extended Tag Data Block
                7 if !payload.is_empty() => {
                    let ext_tag = payload[0];
                    let ext_body = &payload[1..];
                    match ext_tag {
                        // Colorimetry Data Block
                        0x05 if !ext_body.is_empty() => {
                            if (ext_body[0] & 0xC0) != 0 {
                                info.bt2020_supported = true;
                            }
                        }
                        // HDR Static Metadata Data Block (CTA-861-G Section 7.5.13)
                        0x06 if ext_body.len() >= 2 => {
                            let eotf = ext_body[0];
                            let sm = ext_body[1];
                            info.hdr_metadata = Some(HdrStaticMetadata {
                                sdr_eotf: (eotf & 0x01) != 0,
                                hdr_eotf: (eotf & 0x02) != 0,
                                pq_st2084: (eotf & 0x04) != 0,
                                hlg: (eotf & 0x08) != 0,
                                static_metadata_type1: (sm & 0x01) != 0,
                                max_luminance_cv: ext_body.get(2).copied().filter(|&v| v != 0),
                                max_frame_avg_luminance_cv: ext_body
                                    .get(3)
                                    .copied()
                                    .filter(|&v| v != 0),
                                min_luminance_cv: ext_body.get(4).copied().filter(|&v| v != 0),
                            });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }

            idx = payload_start.saturating_add(len);
        }
    }

    // Parse trailing 18-byte DTDs in CTA-861 block.
    if dtd_offset >= 4 {
        let mut off = dtd_offset;
        while off + 18 <= 127 {
            if let Some(dtd) = parse_dtd(&ext[off..off + 18]) {
                info.detailed_timings.push(dtd);
                off += 18;
            } else {
                break;
            }
        }
    }
}

fn parse_hdmi_forum_vrr(payload: &[u8], info: &mut EdidInfo) {
    // HDMI 2.1 HF-VSDB layout (after 3-byte OUI):
    // byte 3: version, byte 4: max TMDS, byte 5: flags, byte 6: DC/Y420,
    // byte 7: max FRL/DSC, byte 8: VRR flags, byte 9: VRRmin + VRRmax[9:8], byte 10: VRRmax[7:0].
    if payload.len() >= 11 {
        let vrr_flags = payload[8];
        let min_hz = (payload[9] & 0x3F) as u16;
        let max_hz = (((payload[9] >> 6) as u16) << 8) | (payload[10] as u16);
        if min_hz > 0 && max_hz >= min_hz {
            info.vrr = Some(VrrCapabilities {
                min_hz,
                max_hz,
                source: VrrSource::HdmiVrr,
                cinema_vrr: (vrr_flags & 0x10) != 0,
                m_delta: (vrr_flags & 0x20) != 0,
            });
        }
    }
}

fn parse_amd_freesync(payload: &[u8], info: &mut EdidInfo) {
    // AMD FreeSync VSDB layout (after 3-byte OUI 0x00001A):
    // byte 3: version, byte 4: reserved/flags, byte 5: min_hz, byte 6: max_hz.
    if payload.len() >= 7 {
        let min_hz = payload[5] as u16;
        let max_hz = payload[6] as u16;
        if min_hz > 0 && max_hz >= min_hz {
            info.vrr = Some(VrrCapabilities {
                min_hz,
                max_hz,
                source: VrrSource::FreeSync,
                cinema_vrr: false,
                m_delta: false,
            });
        }
    }
}

/// Computes CTA-861-G luminance `50 * 2^(cv / 32)` in whole nits using pure
/// integer arithmetic (no `libm` / `std` required).
fn cta_luminance_cv_to_nits(cv: u8) -> u32 {
    // Fractional 2^(r/32) scaled by 1024 for r in 0..32.
    const FRAC_POW2_1024: [u32; 32] = [
        1024, 1046, 1069, 1093, 1117, 1141, 1166, 1192, 1218, 1244, 1272, 1299, 1328, 1357, 1387,
        1417, 1448, 1480, 1512, 1545, 1579, 1614, 1649, 1685, 1722, 1760, 1799, 1838, 1878, 1919,
        1962, 2005,
    ];
    let whole = (cv / 32) as u32;
    let frac = (cv % 32) as usize;
    let base = 50u64 * (1u64 << whole) * FRAC_POW2_1024[frac] as u64;
    ((base + 512) / 1024) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to finalize a 128-byte EDID block by setting byte 127 so sum mod 256 == 0.
    fn finalize_block(block: &mut [u8; 128]) {
        block[127] = 0;
        let sum = block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        block[127] = 0u8.wrapping_sub(sum);
    }

    fn encode_pnp(c0: u8, c1: u8, c2: u8) -> [u8; 2] {
        let v = (((c0 - b'A' + 1) as u16) << 10)
            | (((c1 - b'A' + 1) as u16) << 5)
            | ((c2 - b'A' + 1) as u16);
        v.to_be_bytes()
    }

    /// Encode a 2560x1440 @ 144Hz-ish or 3840x2160 @ 60Hz DTD into 18 bytes.
    #[allow(clippy::too_many_arguments)]
    fn encode_dtd(
        pixel_clock_khz: u32,
        h_active: u16,
        h_blank: u16,
        h_sync_off: u16,
        h_sync_pulse: u16,
        v_active: u16,
        v_blank: u16,
        v_sync_off: u16,
        v_sync_pulse: u16,
        width_mm: u16,
        height_mm: u16,
        h_pos: bool,
        v_pos: bool,
    ) -> [u8; 18] {
        let mut d = [0u8; 18];
        let clk10 = (pixel_clock_khz / 10) as u16;
        d[0..2].copy_from_slice(&clk10.to_le_bytes());
        d[2] = (h_active & 0xFF) as u8;
        d[3] = (h_blank & 0xFF) as u8;
        d[4] = (((h_active >> 8) as u8) << 4) | ((h_blank >> 8) as u8 & 0x0F);
        d[5] = (v_active & 0xFF) as u8;
        d[6] = (v_blank & 0xFF) as u8;
        d[7] = (((v_active >> 8) as u8) << 4) | ((v_blank >> 8) as u8 & 0x0F);
        d[8] = (h_sync_off & 0xFF) as u8;
        d[9] = (h_sync_pulse & 0xFF) as u8;
        d[10] = (((v_sync_off & 0x0F) as u8) << 4) | ((v_sync_pulse & 0x0F) as u8);
        d[11] = (((h_sync_off >> 8) as u8 & 0x03) << 6)
            | (((h_sync_pulse >> 8) as u8 & 0x03) << 4)
            | (((v_sync_offset_hi(v_sync_off)) & 0x03) << 2)
            | ((v_sync_pulse >> 4) as u8 & 0x03);
        d[12] = (width_mm & 0xFF) as u8;
        d[13] = (height_mm & 0xFF) as u8;
        d[14] = (((width_mm >> 8) as u8) << 4) | ((height_mm >> 8) as u8 & 0x0F);
        d[17] = 0x18 | if v_pos { 0x04 } else { 0 } | if h_pos { 0x02 } else { 0 };
        d
    }

    fn v_sync_offset_hi(v: u16) -> u8 {
        (v >> 4) as u8
    }

    fn encode_text_desc(tag: u8, s: &str) -> [u8; 18] {
        let mut d = [0x20u8; 18];
        d[0] = 0;
        d[1] = 0;
        d[2] = 0;
        d[3] = tag;
        d[4] = 0;
        let bytes = s.as_bytes();
        let n = bytes.len().min(13);
        d[5..5 + n].copy_from_slice(&bytes[..n]);
        if n < 13 {
            d[5 + n] = 0x0A;
        }
        d
    }

    fn build_synthetic_hdr10_vrr_edid() -> Vec<u8> {
        let mut base = [0u8; 128];
        base[0..8].copy_from_slice(&EDID_MAGIC);
        base[8..10].copy_from_slice(&encode_pnp(b'S', b'E', b'X'));
        base[10..12].copy_from_slice(&0x4001u16.to_le_bytes());
        base[12..16].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        base[16] = 42; // week 42
        base[17] = 36; // 1990 + 36 = 2026
        base[18] = 1; // EDID 1.4
        base[19] = 4;
        base[20] = 0x80 | (3 << 4) | 5; // Digital, 10 bpc, DisplayPort
        base[21] = 60; // 60 cm
        base[22] = 34; // 34 cm
        base[24] = 0x01; // Continuous frequency

        // DTD 0 (preferred): 3840x2160 @ 60.000 Hz (533.25 MHz, CVT-RB: 4000x2222 -> 533_280 kHz)
        // Exact 60.000 Hz: 4000 * 2222 * 60 = 533_280_000 Hz => 533_280 kHz.
        let dtd0 = encode_dtd(
            533_280, 3840, 160, 48, 32, 2160, 62, 3, 5, 597, 336, true, false,
        );
        base[54..72].copy_from_slice(&dtd0);

        // Descriptor 1: Monitor Name (0xFC)
        base[72..90].copy_from_slice(&encode_text_desc(0xFC, "SexOS Pro 4K"));

        // Descriptor 2: Serial String (0xFF)
        base[90..108].copy_from_slice(&encode_text_desc(0xFF, "SN-998877"));

        // Descriptor 3: Range Limits (0xFD)
        let mut range = [0u8; 18];
        range[3] = 0xFD;
        range[4] = 0x00; // no +255 offsets
        range[5] = 48; // min V = 48 Hz
        range[6] = 144; // max V = 144 Hz
        range[7] = 30; // min H = 30 kHz
        range[8] = 250; // max H = 250 kHz
        range[9] = 60; // max pixel clock = 600 MHz
        range[10] = 0x01; // range limits only
        base[108..126].copy_from_slice(&range);

        base[126] = 1; // 1 CTA-861 extension block
        finalize_block(&mut base);

        // CTA-861-G Extension Block
        let mut cta = [0u8; 128];
        cta[0] = CTA_EXT_TAG;
        cta[1] = 0x03; // Revision 3
        cta[3] = 0xF1; // Underscan + Basic Audio + YCbCr 4:4:4 + 4:2:2 + 1 native DTD

        let mut p = 4usize;
        // Video Data Block (tag 2, len 2): VIC 97 (4K60), VIC 16 (1080p60)
        cta[p] = (2 << 5) | 2;
        cta[p + 1] = 97;
        cta[p + 2] = 16;
        p += 3;

        // Colorimetry Data Block (tag 7, len 3): ext_tag 0x05, BT2020_RGB | BT2020_YCC
        cta[p] = (7 << 5) | 3;
        cta[p + 1] = 0x05;
        cta[p + 2] = 0xC0;
        cta[p + 3] = 0x00;
        p += 4;

        // HDR Static Metadata Data Block (tag 7, len 6): ext_tag 0x06
        // EOTF: SDR(0) | PQ(2) | HLG(3) = 0x0D, SM Type 1 = 0x01, MaxL CV = 138 (~1000 nits)
        cta[p] = (7 << 5) | 6;
        cta[p + 1] = 0x06;
        cta[p + 2] = 0x0D;
        cta[p + 3] = 0x01;
        cta[p + 4] = 138;
        cta[p + 5] = 112;
        cta[p + 6] = 10;
        p += 7;

        // AMD FreeSync VSDB (tag 3, len 7): OUI 0x00001A, ver 2, flags 0, min 48Hz, max 144Hz
        cta[p] = (3 << 5) | 7;
        cta[p + 1] = 0x1A;
        cta[p + 2] = 0x00;
        cta[p + 3] = 0x00;
        cta[p + 4] = 0x02;
        cta[p + 5] = 0x00;
        cta[p + 6] = 48;
        cta[p + 7] = 144;
        p += 8;

        // HDMI Forum VSDB (tag 3, len 7) without VRR bytes (just marks HDMI support)
        cta[p] = (3 << 5) | 7;
        cta[p + 1] = 0xD8;
        cta[p + 2] = 0x5D;
        cta[p + 3] = 0xC4;
        cta[p + 4] = 0x01;
        cta[p + 5] = 120; // 600 MHz TMDS
        cta[p + 6] = 0x00;
        cta[p + 7] = 0x00;
        p += 8;

        cta[2] = p as u8; // DTD offset
        // Secondary DTD in CTA block: 1920x1080 @ 60.000 Hz (148.5 MHz, 2200x1125)
        let dtd_1080 = encode_dtd(
            148_500, 1920, 280, 88, 44, 1080, 45, 4, 5, 597, 336, true, true,
        );
        cta[p..p + 18].copy_from_slice(&dtd_1080);

        finalize_block(&mut cta);

        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&base);
        out.extend_from_slice(&cta);
        out
    }

    #[test]
    fn parses_edid14_and_cta861_hdr10_freesync() {
        let raw = build_synthetic_hdr10_vrr_edid();
        let edid = parse_edid(&raw).expect("valid synthetic EDID must parse");

        assert_eq!(edid.manufacturer_str(), "SEX");
        assert_eq!(edid.product_code, 0x4001);
        assert_eq!(edid.serial_number, 0x1234_5678);
        assert_eq!(edid.manufacture_week, 42);
        assert_eq!(edid.manufacture_year, 2026);
        assert_eq!(edid.version, (1, 4));
        assert!(edid.digital_input);
        assert_eq!(edid.color_bit_depth, Some(10));
        assert_eq!(edid.width_mm, 597);
        assert_eq!(edid.height_mm, 336);
        assert_eq!(edid.monitor_name.as_deref(), Some("SexOS Pro 4K"));
        assert_eq!(edid.serial_string.as_deref(), Some("SN-998877"));
        assert!(edid.basic_audio);
        assert!(edid.hdmi_supported);
        assert!(edid.bt2020_supported);
        assert_eq!(edid.cta_vics, alloc::vec![97, 16]);

        // Preferred DTD: 3840x2160 @ 60 Hz
        let pref = edid.preferred_timing().expect("preferred DTD present");
        assert!(pref.preferred);
        assert_eq!(pref.h_active, 3840);
        assert_eq!(pref.v_active, 2160);
        assert_eq!(pref.h_total(), 4000);
        assert_eq!(pref.v_total(), 2222);
        assert_eq!(pref.pixel_clock_khz, 533_280);
        assert_eq!(pref.refresh_mhz(), 60_000);
        assert_eq!(pref.refresh_hz(), 60);
        assert!(pref.h_sync_positive);
        assert!(!pref.v_sync_positive);

        // Secondary CTA DTD: 1920x1080 @ 60 Hz
        assert_eq!(edid.detailed_timings.len(), 2);
        let dtd1080 = &edid.detailed_timings[1];
        assert_eq!(dtd1080.h_active, 1920);
        assert_eq!(dtd1080.v_active, 1080);
        assert_eq!(dtd1080.refresh_mhz(), 60_000);
        assert_eq!(dtd1080.refresh_hz(), 60);

        // Physical DPI: 3840 / (597 / 25.4) = 163.38 -> 163 DPI
        let (dpi_x, dpi_y) = edid.physical_dpi().expect("DPI computed");
        assert_eq!(dpi_x, 163);
        assert_eq!(dpi_y, 163);

        // Range limits
        let range = edid.range_limits.expect("range limits present");
        assert_eq!(range.min_v_hz, 48);
        assert_eq!(range.max_v_hz, 144);
        assert_eq!(range.max_pixel_clock_khz, 600_000);

        // HDR10 PQ + HLG metadata
        let hdr = edid.hdr_metadata.expect("HDR metadata present");
        assert!(hdr.supports_hdr10());
        assert!(hdr.supports_hdr());
        assert!(hdr.pq_st2084);
        assert!(hdr.hlg);
        assert!(hdr.static_metadata_type1);
        let max_nits = hdr.max_luminance_nits().expect("max nits");
        assert!((990..=1010).contains(&max_nits), "got {max_nits} nits");

        // FreeSync VRR [48..=144]
        let vrr = edid.vrr.expect("VRR present");
        assert_eq!(vrr.source, VrrSource::FreeSync);
        assert_eq!(vrr.min_hz, 48);
        assert_eq!(vrr.max_hz, 144);
        assert!(vrr.contains(60));
        assert!(vrr.contains(144));
        assert!(!vrr.contains(30));
        assert!(vrr.supports_lfc());
    }

    #[test]
    fn rejects_corrupt_magic_and_checksums() {
        let raw = build_synthetic_hdr10_vrr_edid();

        // Too short
        assert_eq!(parse_edid(&raw[..64]), Err(EdidParseError::TooShort));

        // Non-multiple of 128
        assert_eq!(parse_edid(&raw[..200]), Err(EdidParseError::InvalidLength));

        // Corrupt magic
        let mut bad_magic = raw.clone();
        bad_magic[0] = 0xAA;
        assert_eq!(parse_edid(&bad_magic), Err(EdidParseError::InvalidMagic));

        // Corrupt base block checksum
        let mut bad_base_csum = raw.clone();
        bad_base_csum[127] ^= 0x01;
        assert_eq!(
            parse_edid(&bad_base_csum),
            Err(EdidParseError::InvalidChecksum { block_index: 0 })
        );

        // Corrupt CTA-861 extension block checksum
        let mut bad_ext_csum = raw.clone();
        bad_ext_csum[255] ^= 0x40;
        assert_eq!(
            parse_edid(&bad_ext_csum),
            Err(EdidParseError::InvalidChecksum { block_index: 1 })
        );
    }

    #[test]
    fn parses_hdmi21_vrr_from_hf_vsdb() {
        let mut base = [0u8; 128];
        base[0..8].copy_from_slice(&EDID_MAGIC);
        base[8..10].copy_from_slice(&encode_pnp(b'L', b'G', b'S'));
        base[18] = 1;
        base[19] = 4;
        base[126] = 1;
        finalize_block(&mut base);

        let mut cta = [0u8; 128];
        cta[0] = CTA_EXT_TAG;
        cta[1] = 0x03;
        // HDMI Forum VSDB with 11-byte payload (VRRmin = 40, VRRmax = 240, CinemaVRR + MDelta)
        cta[4] = (3 << 5) | 11;
        cta[5] = 0xD8;
        cta[6] = 0x5D;
        cta[7] = 0xC4;
        cta[8] = 0x01; // version
        cta[9] = 120;
        cta[10] = 0x00;
        cta[11] = 0x00;
        cta[12] = 0x00;
        cta[13] = 0x30; // MDelta (bit 5) | CinemaVRR (bit 4)
        cta[14] = 40; // VRRmin = 40, VRRmax high bits = 0
        cta[15] = 240; // VRRmax low bits = 240
        cta[2] = 16;
        finalize_block(&mut cta);

        let mut raw = Vec::with_capacity(256);
        raw.extend_from_slice(&base);
        raw.extend_from_slice(&cta);

        let edid = parse_edid(&raw).expect("HDMI 2.1 EDID parses");
        assert_eq!(edid.manufacturer_str(), "LGS");
        let vrr = edid.vrr.expect("HDMI 2.1 VRR decoded");
        assert_eq!(vrr.source, VrrSource::HdmiVrr);
        assert_eq!(vrr.min_hz, 40);
        assert_eq!(vrr.max_hz, 240);
        assert!(vrr.cinema_vrr);
        assert!(vrr.m_delta);
        assert!(vrr.supports_lfc());
    }

    #[test]
    fn adaptive_sync_fallback_high_refresh_dtd_and_truncated_extensions() {
        let mut base = [0u8; 128];
        base[0..8].copy_from_slice(&EDID_MAGIC);
        base[8..10].copy_from_slice(&encode_pnp(b'A', b'U', b'O'));
        base[18] = 1;
        base[19] = 4;
        base[20] = 0x80 | (2 << 4); // Digital, 8 bpc
        base[24] = 0x01; // Continuous frequency

        // 2560x1440 @ 144 Hz: 2720 * 1481 * 144 = 580_078_080 Hz -> 580_080 kHz
        let dtd_144 = encode_dtd(
            580_080, 2560, 160, 48, 32, 1440, 41, 3, 5, 597, 336, true, false,
        );
        base[54..72].copy_from_slice(&dtd_144);

        // Range limits 48..=165 Hz with no CTA extension block
        let mut range = [0u8; 18];
        range[3] = 0xFD;
        range[5] = 48;
        range[6] = 165;
        range[7] = 30;
        range[8] = 250;
        range[9] = 65; // 650 MHz
        base[72..90].copy_from_slice(&range);

        base[126] = 0;
        finalize_block(&mut base);

        let edid = parse_edid(&base).expect("144Hz base EDID parses");
        let pref = edid.preferred_timing().expect("preferred DTD");
        assert_eq!(pref.refresh_hz(), 144);
        let mode = pref.to_mode();
        assert!(mode.valid());
        assert!(mode.preferred());
        assert_eq!(mode.refresh_hz(), 144);

        let vrr = edid.vrr.expect("AdaptiveSyncRange fallback");
        assert_eq!(vrr.source, VrrSource::AdaptiveSyncRange);
        assert_eq!(vrr.min_hz, 48);
        assert_eq!(vrr.max_hz, 165);
        assert!(vrr.contains(144));

        // Declare 2 extensions while providing only 1 block -> TruncatedExtensions
        base[126] = 2;
        finalize_block(&mut base);
        assert_eq!(
            parse_edid(&base),
            Err(EdidParseError::TruncatedExtensions {
                expected_blocks: 3,
                actual_blocks: 1,
            })
        );
    }
}
