// SPDX-License-Identifier: GPL-3.0-only
//! Zero-Drop Live Hotswap State Capsule (`SXSX`) for `SexDisplay`.
//!
//! Captures and restores active compositor state across a live `< 4 ms`
//! `SexDisplay` hotswap with zero black-screen flicker and zero dropped
//! WebGPU / WebGL2 / VideoFrame surfaces:
//! - Active display outputs (resolution, virtual origin, VRR 60/120/240 Hz
//!   target, HDR10 static metadata, primary scanout framebuffer physical
//!   address & stride so the display engine keeps scanning the last good
//!   frame continuously during the swap).
//! - All active client surfaces (`surface_id`, `client_pd`, geometry,
//!   `z_order`, pixel format, triple-buffer SHM/DMA-BUF handles, current
//!   front-buffer index, and monotonic presentation fence).
//! - Hardware cursor plane position, hotspot, dimensions, visibility, and
//!   framebuffer address.
//! - Cached WCAG-AA (`>= 4.50:1`) wallpaper accent theme tokens.
//!
//! Pure integer / fixed-point math only (`+soft-float` safe), `#![no_std]` +
//! `alloc`, `#![forbid(unsafe_code)]`, zero external dependencies.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::vec::Vec;

/// Four-byte `SXSX` capsule magic tag.
pub const CAPSULE_MAGIC: [u8; 4] = *b"SXSX";

/// Current binary capsule wire format version.
pub const CAPSULE_VERSION: u16 = 1;

/// Default live hotswap budget in microseconds (`4_000` us = 4 ms).
pub const DEFAULT_MAX_SWAP_BUDGET_US: u32 = 4_000;

/// Maximum number of preserved display outputs in a single capsule.
pub const MAX_OUTPUTS: usize = 16;

/// Maximum number of preserved client surfaces in a single capsule.
pub const MAX_SURFACES: usize = 256;

/// Maximum supported width or height in pixels for outputs and surfaces.
pub const MAX_DIMENSION_PX: u32 = 16_384;

/// Maximum cursor plane width or height in pixels.
pub const MAX_CURSOR_DIM_PX: u16 = 256;

/// Required physical address alignment for scanout framebuffers (4 KiB page).
pub const FRAMEBUFFER_PHYS_ALIGN: u64 = 4096;

/// Required row stride alignment in bytes for GPU / DMA-BUF scanout buffers.
pub const STRIDE_ALIGN_BYTES: u32 = 256;

/// Number of buffer handles per triple-buffered swapchain surface.
pub const TRIPLE_BUFFER_SLOTS: usize = 3;

/// WCAG 2.1 AA minimum contrast ratio in `x100` fixed-point (`450` = `4.50:1`).
pub const WCAG_AA_MIN_CONTRAST_X100: u32 = 450;

/// Maximum physically possible WCAG 2.1 contrast ratio (`2100` = `21.00:1`).
pub const WCAG_MAX_CONTRAST_X100: u32 = 2100;

/// Maximum SMPTE ST.2084 / HDR10 peak luminance in nits.
pub const MAX_HDR10_NITS: u16 = 10_000;

/// Fixed wire size of the capsule header in bytes.
const HEADER_BYTES: usize = 32;
/// Fixed wire size of one [`PreservedDisplayOutput`] record in bytes.
const OUTPUT_RECORD_BYTES: usize = 60;
/// Fixed wire size of one [`PreservedSurface`] record in bytes.
const SURFACE_RECORD_BYTES: usize = 76;
/// Fixed wire size of [`CursorPlaneState`] in bytes.
const CURSOR_RECORD_BYTES: usize = 28;
/// Fixed wire size of [`PreservedAccentCache`] in bytes.
const ACCENT_RECORD_BYTES: usize = 52;
/// Fixed wire size of the integrity trailer (`crc32: u32` + `sha256: [u8; 32]`).
const TRAILER_BYTES: usize = 36;

/// Minimum valid serialized capsule length (0 outputs, 0 surfaces).
pub const MIN_CAPSULE_BYTES: usize =
    HEADER_BYTES + CURSOR_RECORD_BYTES + ACCENT_RECORD_BYTES + TRAILER_BYTES;

/// Hard upper bound on serialized capsule size.
pub const MAX_CAPSULE_BYTES: usize = HEADER_BYTES
    + MAX_OUTPUTS * OUTPUT_RECORD_BYTES
    + MAX_SURFACES * SURFACE_RECORD_BYTES
    + CURSOR_RECORD_BYTES
    + ACCENT_RECORD_BYTES
    + TRAILER_BYTES;

/// Errors returned while validating, exporting, or hydrating a hotswap capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotswapError {
    /// Serialized buffer is smaller than [`MIN_CAPSULE_BYTES`] or truncated.
    TruncatedCapsule,
    /// Serialized buffer exceeds [`MAX_CAPSULE_BYTES`] or has trailing bytes.
    OversizedOrTrailingBytes,
    /// Magic bytes do not match [`CAPSULE_MAGIC`] (`SXSX`).
    InvalidMagic,
    /// Wire format version is unsupported.
    UnsupportedVersion(u16),
    /// Reserved header flags or padding bits are non-zero.
    InvalidFlags,
    /// Capsule generation counter overflowed `u64::MAX` or is zero on hydrate.
    InvalidGeneration,
    /// Hydrated generation is not strictly greater than the previous generation.
    GenerationRollback { previous: u64, found: u64 },
    /// Live swap budget must be non-zero.
    InvalidSwapBudget,
    /// Output count exceeds [`MAX_OUTPUTS`].
    TooManyOutputs(usize),
    /// Surface count exceeds [`MAX_SURFACES`].
    TooManySurfaces(usize),
    /// IEEE CRC-32 checksum mismatch.
    Crc32Mismatch,
    /// FIPS 180-4 SHA-256 digest mismatch.
    Sha256Mismatch,
    /// Unknown enum discriminant in binary capsule.
    InvalidEnumTag,
    /// Invalid boolean byte (not `0` or `1`).
    InvalidBoolByte,
    /// Duplicate `output_id` in outputs list.
    DuplicateOutputId(u32),
    /// Invalid output dimensions, framebuffer address, alignment, or size.
    InvalidOutputGeometry(u32),
    /// Invalid HDR10 luminance metadata (`> 10_000` nits or `max_fall > max_cll`).
    InvalidHdr10Metadata(u32),
    /// Duplicate or zero `surface_id`.
    InvalidSurfaceId(u64),
    /// Zero `client_pd` on a preserved surface.
    InvalidClientPd(u64),
    /// Surface references an `output_id` not present in the capsule's outputs.
    UnknownSurfaceOutput { surface_id: u64, output_id: u32 },
    /// Invalid surface dimensions, alignment, stride, or 4:2:0 parity.
    InvalidSurfaceGeometry(u64),
    /// Invalid triple-buffer handles (zero or duplicate handle in a surface).
    InvalidTripleBufferHandles(u64),
    /// `front_buffer_index` is outside `0..TRIPLE_BUFFER_SLOTS`.
    InvalidFrontBufferIndex { surface_id: u64, index: u8 },
    /// Surface requested HDR10 on a format that does not support HDR10.
    IncompatibleSurfaceHdr10(u64),
    /// Monotonic fence attempted to go backwards or stay equal.
    NonMonotonicFence {
        surface_id: u64,
        current: u64,
        attempted: u64,
    },
    /// Invalid cursor plane dimensions, hotspot, or framebuffer alignment.
    InvalidCursorState,
    /// Cached wallpaper accent tokens violate WCAG-AA (`< 4.50:1`) or `> 21.00:1`.
    InvalidWcagContrast,
}

/// Supported VRR refresh rate targets for `SexDisplay` scanout outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum VrrTargetHz {
    Hz60 = 0,
    Hz120 = 1,
    Hz240 = 2,
}

impl VrrTargetHz {
    /// Returns the numeric refresh rate in Hertz (`60`, `120`, or `240`).
    #[inline]
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz60 => 60,
            Self::Hz120 => 120,
            Self::Hz240 => 240,
        }
    }

    #[inline]
    const fn from_u8(v: u8) -> Result<Self, HotswapError> {
        match v {
            0 => Ok(Self::Hz60),
            1 => Ok(Self::Hz120),
            2 => Ok(Self::Hz240),
            _ => Err(HotswapError::InvalidEnumTag),
        }
    }
}

/// Output HDR10 transfer/gamut operating mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Hdr10Mode {
    /// Standard dynamic range (sRGB / BT.709).
    Sdr = 0,
    /// HDR10 SMPTE ST.2084 PQ + BT.2020 wide color gamut.
    Hdr10PqBt2020 = 1,
}

impl Hdr10Mode {
    #[inline]
    const fn from_u8(v: u8) -> Result<Self, HotswapError> {
        match v {
            0 => Ok(Self::Sdr),
            1 => Ok(Self::Hdr10PqBt2020),
            _ => Err(HotswapError::InvalidEnumTag),
        }
    }
}

/// Pixel / video format of a preserved client swapchain surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PreservedSurfaceFormat {
    /// 8-bit BGRA sRGB (4 bytes/pixel).
    Bgra8UnormSrgb = 0,
    /// 16-bit half-float RGBA (8 bytes/pixel, HDR capable).
    Rgba16Float = 1,
    /// 8-bit 4:2:0 semi-planar YUV (VideoFrame SDR).
    Nv12 = 2,
    /// 10-bit 4:2:0 semi-planar YUV (VideoFrame HDR10 PQ / BT.2020).
    P010Hdr10 = 3,
}

impl PreservedSurfaceFormat {
    /// Bytes per pixel (or per luma sample in plane 0 for planar YUV formats).
    #[inline]
    pub const fn bytes_per_pixel_plane0(self) -> u32 {
        match self {
            Self::Bgra8UnormSrgb => 4,
            Self::Rgba16Float => 8,
            Self::Nv12 => 1,
            Self::P010Hdr10 => 2,
        }
    }

    /// Returns `true` for 4:2:0 semi-planar YUV formats (`Nv12`, `P010Hdr10`).
    #[inline]
    pub const fn is_planar_yuv_420(self) -> bool {
        matches!(self, Self::Nv12 | Self::P010Hdr10)
    }

    /// Returns `true` if the format can carry HDR10 content.
    #[inline]
    pub const fn supports_hdr10(self) -> bool {
        matches!(self, Self::Rgba16Float | Self::P010Hdr10)
    }

    #[inline]
    const fn from_u8(v: u8) -> Result<Self, HotswapError> {
        match v {
            0 => Ok(Self::Bgra8UnormSrgb),
            1 => Ok(Self::Rgba16Float),
            2 => Ok(Self::Nv12),
            3 => Ok(Self::P010Hdr10),
            _ => Err(HotswapError::InvalidEnumTag),
        }
    }
}

/// Active physical display output preserved across a live compositor hotswap.
///
/// Retaining `primary_fb_phys_addr` and `primary_fb_stride_bytes` allows the
/// hardware scanout engine to keep scanning the last good frame continuously
/// during the `< 4 ms` compositor binary replacement (zero black-screen flicker).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedDisplayOutput {
    pub output_id: u32,
    pub width: u32,
    pub height: u32,
    pub x_origin: i32,
    pub y_origin: i32,
    pub vrr_target_hz: VrrTargetHz,
    pub vrr_active: bool,
    pub hdr10_mode: Hdr10Mode,
    pub hdr10_max_cll_nits: u16,
    pub hdr10_max_fall_nits: u16,
    pub primary_fb_phys_addr: u64,
    pub primary_fb_stride_bytes: u32,
    pub primary_fb_size_bytes: u64,
    pub scanout_vblank_seq: u64,
    pub active: bool,
}

impl PreservedDisplayOutput {
    /// Validates output resolution, HDR10 metadata, and scanout framebuffer alignment/bounds.
    pub fn validate(&self) -> Result<(), HotswapError> {
        if self.width == 0
            || self.width > MAX_DIMENSION_PX
            || self.height == 0
            || self.height > MAX_DIMENSION_PX
        {
            return Err(HotswapError::InvalidOutputGeometry(self.output_id));
        }
        // Physical scanout framebuffer must be non-zero and 4 KiB page-aligned.
        if self.primary_fb_phys_addr == 0
            || (self.primary_fb_phys_addr & (FRAMEBUFFER_PHYS_ALIGN - 1)) != 0
        {
            return Err(HotswapError::InvalidOutputGeometry(self.output_id));
        }
        // Stride must be 256-byte aligned and wide enough for at least 4 BPP scanout.
        let min_row_bytes = match self.width.checked_mul(4) {
            Some(v) => v,
            None => return Err(HotswapError::InvalidOutputGeometry(self.output_id)),
        };
        if self.primary_fb_stride_bytes == 0
            || (self.primary_fb_stride_bytes & (STRIDE_ALIGN_BYTES - 1)) != 0
            || self.primary_fb_stride_bytes < min_row_bytes
        {
            return Err(HotswapError::InvalidOutputGeometry(self.output_id));
        }
        // Total framebuffer size must cover `stride * height` and not wrap the physical address.
        let required_bytes = match (self.primary_fb_stride_bytes as u64).checked_mul(self.height as u64)
        {
            Some(v) => v,
            None => return Err(HotswapError::InvalidOutputGeometry(self.output_id)),
        };
        if self.primary_fb_size_bytes < required_bytes
            || self
                .primary_fb_phys_addr
                .checked_add(self.primary_fb_size_bytes)
                .is_none()
        {
            return Err(HotswapError::InvalidOutputGeometry(self.output_id));
        }
        // HDR10 static metadata validation.
        if self.hdr10_max_cll_nits > MAX_HDR10_NITS || self.hdr10_max_fall_nits > MAX_HDR10_NITS {
            return Err(HotswapError::InvalidHdr10Metadata(self.output_id));
        }
        if self.hdr10_mode == Hdr10Mode::Sdr {
            if self.hdr10_max_cll_nits != 0 || self.hdr10_max_fall_nits != 0 {
                return Err(HotswapError::InvalidHdr10Metadata(self.output_id));
            }
        } else if self.hdr10_max_cll_nits > 0
            && self.hdr10_max_fall_nits > self.hdr10_max_cll_nits
        {
            return Err(HotswapError::InvalidHdr10Metadata(self.output_id));
        }
        Ok(())
    }
}

/// Active client WebGPU / WebGL2 / VideoFrame surface preserved across hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedSurface {
    pub surface_id: u64,
    pub client_pd: u32,
    pub output_id: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z_order: i32,
    pub format: PreservedSurfaceFormat,
    pub stride_bytes: u32,
    pub buffer_handles: [u64; TRIPLE_BUFFER_SLOTS],
    pub front_buffer_index: u8,
    pub monotonic_fence: u64,
    pub hdr10_enabled: bool,
    pub visible: bool,
}

impl PreservedSurface {
    /// Returns the active front-buffer SHM/DMA-BUF handle.
    #[inline]
    pub const fn front_buffer_handle(&self) -> Option<u64> {
        if (self.front_buffer_index as usize) < TRIPLE_BUFFER_SLOTS {
            Some(self.buffer_handles[self.front_buffer_index as usize])
        } else {
            None
        }
    }

    /// Advances the surface's presentation fence strictly monotonically.
    pub fn advance_fence(&mut self, next_fence: u64) -> Result<(), HotswapError> {
        if next_fence <= self.monotonic_fence {
            return Err(HotswapError::NonMonotonicFence {
                surface_id: self.surface_id,
                current: self.monotonic_fence,
                attempted: next_fence,
            });
        }
        self.monotonic_fence = next_fence;
        Ok(())
    }

    /// Validates surface IDs, geometry, stride alignment, triple-buffer handles, and HDR10 mode.
    pub fn validate(&self) -> Result<(), HotswapError> {
        if self.surface_id == 0 {
            return Err(HotswapError::InvalidSurfaceId(self.surface_id));
        }
        if self.client_pd == 0 {
            return Err(HotswapError::InvalidClientPd(self.surface_id));
        }
        if self.width == 0
            || self.width > MAX_DIMENSION_PX
            || self.height == 0
            || self.height > MAX_DIMENSION_PX
        {
            return Err(HotswapError::InvalidSurfaceGeometry(self.surface_id));
        }
        if self.format.is_planar_yuv_420() && ((self.width & 1) != 0 || (self.height & 1) != 0) {
            return Err(HotswapError::InvalidSurfaceGeometry(self.surface_id));
        }
        let min_row_bytes = match self.width.checked_mul(self.format.bytes_per_pixel_plane0()) {
            Some(v) => v,
            None => return Err(HotswapError::InvalidSurfaceGeometry(self.surface_id)),
        };
        if self.stride_bytes == 0
            || (self.stride_bytes & (STRIDE_ALIGN_BYTES - 1)) != 0
            || self.stride_bytes < min_row_bytes
        {
            return Err(HotswapError::InvalidSurfaceGeometry(self.surface_id));
        }
        // All 3 triple-buffer SHM/DMA-BUF handles must be non-zero and pairwise distinct.
        let [h0, h1, h2] = self.buffer_handles;
        if h0 == 0 || h1 == 0 || h2 == 0 || h0 == h1 || h0 == h2 || h1 == h2 {
            return Err(HotswapError::InvalidTripleBufferHandles(self.surface_id));
        }
        if (self.front_buffer_index as usize) >= TRIPLE_BUFFER_SLOTS {
            return Err(HotswapError::InvalidFrontBufferIndex {
                surface_id: self.surface_id,
                index: self.front_buffer_index,
            });
        }
        if self.hdr10_enabled && !self.format.supports_hdr10() {
            return Err(HotswapError::IncompatibleSurfaceHdr10(self.surface_id));
        }
        Ok(())
    }
}

/// Hardware cursor plane state preserved across hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorPlaneState {
    pub x: i32,
    pub y: i32,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    pub width: u16,
    pub height: u16,
    pub cursor_fb_phys_addr: u64,
    pub visible: bool,
}

impl CursorPlaneState {
    /// Validates cursor plane dimensions, hotspot bounds, and framebuffer alignment.
    pub fn validate(&self) -> Result<(), HotswapError> {
        if self.width > MAX_CURSOR_DIM_PX || self.height > MAX_CURSOR_DIM_PX {
            return Err(HotswapError::InvalidCursorState);
        }
        if self.visible {
            if self.width == 0 || self.height == 0 {
                return Err(HotswapError::InvalidCursorState);
            }
            if self.hotspot_x >= self.width || self.hotspot_y >= self.height {
                return Err(HotswapError::InvalidCursorState);
            }
        } else if (self.width > 0 && self.hotspot_x >= self.width)
            || (self.height > 0 && self.hotspot_y >= self.height)
        {
            return Err(HotswapError::InvalidCursorState);
        }
        if self.cursor_fb_phys_addr != 0
            && (self.cursor_fb_phys_addr & (FRAMEBUFFER_PHYS_ALIGN - 1)) != 0
        {
            return Err(HotswapError::InvalidCursorState);
        }
        Ok(())
    }
}

/// Cached WCAG-AA (`>= 4.50:1`) wallpaper accent theme tokens preserved across hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreservedAccentCache {
    pub wallpaper_hash: u64,
    pub surface_argb: u32,
    pub surface_elevated_argb: u32,
    pub ink_primary_argb: u32,
    pub accent_argb: u32,
    pub on_accent_argb: u32,
    pub accent_on_surface_argb: u32,
    pub glass_tint_argb: u32,
    /// Fixed-point contrast ratio (`x100`) for `ink_primary` on `surface` (`>= 450`).
    pub ink_contrast_x100: u32,
    /// Fixed-point contrast ratio (`x100`) for `on_accent` on `accent` (`>= 450`).
    pub on_accent_contrast_x100: u32,
    /// Fixed-point contrast ratio (`x100`) for `accent_on_surface` on `surface` (`>= 450`).
    pub accent_on_surface_contrast_x100: u32,
    pub dark_mode: bool,
}

impl PreservedAccentCache {
    /// Validates that all cached contrast ratios meet WCAG-AA (`450..=2100`).
    pub fn validate(&self) -> Result<(), HotswapError> {
        let valid_pair = |c: u32| c >= WCAG_AA_MIN_CONTRAST_X100 && c <= WCAG_MAX_CONTRAST_X100;
        if !valid_pair(self.ink_contrast_x100)
            || !valid_pair(self.on_accent_contrast_x100)
            || !valid_pair(self.accent_on_surface_contrast_x100)
        {
            return Err(HotswapError::InvalidWcagContrast);
        }
        Ok(())
    }
}

/// Complete `SexDisplay` live hotswap state capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayHotswapCapsule {
    pub generation: u64,
    pub swap_timestamp_ns: u64,
    pub max_swap_budget_us: u32,
    pub outputs: Vec<PreservedDisplayOutput>,
    pub surfaces: Vec<PreservedSurface>,
    pub cursor: CursorPlaneState,
    pub accent_cache: PreservedAccentCache,
}

impl DisplayHotswapCapsule {
    /// Validates every invariant of the capsule (bounds, alignment, uniqueness, WCAG-AA).
    pub fn validate(&self) -> Result<(), HotswapError> {
        if self.max_swap_budget_us == 0 {
            return Err(HotswapError::InvalidSwapBudget);
        }
        if self.outputs.len() > MAX_OUTPUTS {
            return Err(HotswapError::TooManyOutputs(self.outputs.len()));
        }
        if self.surfaces.len() > MAX_SURFACES {
            return Err(HotswapError::TooManySurfaces(self.surfaces.len()));
        }
        for (idx, output) in self.outputs.iter().enumerate() {
            output.validate()?;
            for prev in &self.outputs[..idx] {
                if prev.output_id == output.output_id {
                    return Err(HotswapError::DuplicateOutputId(output.output_id));
                }
            }
        }
        for (idx, surface) in self.surfaces.iter().enumerate() {
            surface.validate()?;
            for prev in &self.surfaces[..idx] {
                if prev.surface_id == surface.surface_id {
                    return Err(HotswapError::InvalidSurfaceId(surface.surface_id));
                }
            }
            if !self.outputs.iter().any(|o| o.output_id == surface.output_id) {
                return Err(HotswapError::UnknownSurfaceOutput {
                    surface_id: surface.surface_id,
                    output_id: surface.output_id,
                });
            }
        }
        self.cursor.validate()?;
        self.accent_cache.validate()?;
        Ok(())
    }

    /// Finds a preserved output by `output_id`.
    pub fn find_output(&self, output_id: u32) -> Option<&PreservedDisplayOutput> {
        self.outputs.iter().find(|o| o.output_id == output_id)
    }

    /// Finds a preserved surface by `surface_id`.
    pub fn find_surface(&self, surface_id: u64) -> Option<&PreservedSurface> {
        self.surfaces.iter().find(|s| s.surface_id == surface_id)
    }

    /// Finds a mutable preserved surface by `surface_id`.
    pub fn find_surface_mut(&mut self, surface_id: u64) -> Option<&mut PreservedSurface> {
        self.surfaces.iter_mut().find(|s| s.surface_id == surface_id)
    }
}

/// Computes the exact serialized byte length for a capsule with `output_count`
/// outputs and `surface_count` surfaces.
#[inline]
pub const fn expected_capsule_len(output_count: usize, surface_count: usize) -> Option<usize> {
    let out_bytes = match output_count.checked_mul(OUTPUT_RECORD_BYTES) {
        Some(v) => v,
        None => return None,
    };
    let surf_bytes = match surface_count.checked_mul(SURFACE_RECORD_BYTES) {
        Some(v) => v,
        None => return None,
    };
    let a = match HEADER_BYTES.checked_add(out_bytes) {
        Some(v) => v,
        None => return None,
    };
    let b = match a.checked_add(surf_bytes) {
        Some(v) => v,
        None => return None,
    };
    let c = match b.checked_add(CURSOR_RECORD_BYTES + ACCENT_RECORD_BYTES + TRAILER_BYTES) {
        Some(v) => v,
        None => return None,
    };
    Some(c)
}

/// Validates `state`, bumps its generation counter by `1`, and encodes a
/// deterministic `SXSX`-tagged binary capsule with IEEE CRC-32 and SHA-256
/// integrity trailers.
pub fn export_display_state(state: &DisplayHotswapCapsule) -> Result<Vec<u8>, HotswapError> {
    state.validate()?;
    let next_generation = state
        .generation
        .checked_add(1)
        .ok_or(HotswapError::InvalidGeneration)?;

    let total_len = expected_capsule_len(state.outputs.len(), state.surfaces.len())
        .ok_or(HotswapError::OversizedOrTrailingBytes)?;
    let mut out = Vec::with_capacity(total_len);

    // Header (32 bytes)
    out.extend_from_slice(&CAPSULE_MAGIC);
    out.extend_from_slice(&CAPSULE_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved flags = 0
    out.extend_from_slice(&next_generation.to_le_bytes());
    out.extend_from_slice(&state.swap_timestamp_ns.to_le_bytes());
    out.extend_from_slice(&state.max_swap_budget_us.to_le_bytes());
    out.extend_from_slice(&(state.outputs.len() as u16).to_le_bytes());
    out.extend_from_slice(&(state.surfaces.len() as u16).to_le_bytes());

    // Outputs (60 bytes each)
    for o in &state.outputs {
        out.extend_from_slice(&o.output_id.to_le_bytes());
        out.extend_from_slice(&o.width.to_le_bytes());
        out.extend_from_slice(&o.height.to_le_bytes());
        out.extend_from_slice(&o.x_origin.to_le_bytes());
        out.extend_from_slice(&o.y_origin.to_le_bytes());
        out.push(o.vrr_target_hz as u8);
        out.push(u8::from(o.vrr_active));
        out.push(o.hdr10_mode as u8);
        out.push(u8::from(o.active));
        out.extend_from_slice(&o.hdr10_max_cll_nits.to_le_bytes());
        out.extend_from_slice(&o.hdr10_max_fall_nits.to_le_bytes());
        out.extend_from_slice(&o.primary_fb_phys_addr.to_le_bytes());
        out.extend_from_slice(&o.primary_fb_stride_bytes.to_le_bytes());
        out.extend_from_slice(&o.primary_fb_size_bytes.to_le_bytes());
        out.extend_from_slice(&o.scanout_vblank_seq.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    }

    // Surfaces (76 bytes each)
    for s in &state.surfaces {
        out.extend_from_slice(&s.surface_id.to_le_bytes());
        out.extend_from_slice(&s.client_pd.to_le_bytes());
        out.extend_from_slice(&s.output_id.to_le_bytes());
        out.extend_from_slice(&s.x.to_le_bytes());
        out.extend_from_slice(&s.y.to_le_bytes());
        out.extend_from_slice(&s.width.to_le_bytes());
        out.extend_from_slice(&s.height.to_le_bytes());
        out.extend_from_slice(&s.z_order.to_le_bytes());
        out.push(s.format as u8);
        out.push(s.front_buffer_index);
        out.push(u8::from(s.hdr10_enabled));
        out.push(u8::from(s.visible));
        out.extend_from_slice(&s.stride_bytes.to_le_bytes());
        for handle in s.buffer_handles {
            out.extend_from_slice(&handle.to_le_bytes());
        }
        out.extend_from_slice(&s.monotonic_fence.to_le_bytes());
    }

    // Cursor plane (28 bytes)
    out.extend_from_slice(&state.cursor.x.to_le_bytes());
    out.extend_from_slice(&state.cursor.y.to_le_bytes());
    out.extend_from_slice(&state.cursor.hotspot_x.to_le_bytes());
    out.extend_from_slice(&state.cursor.hotspot_y.to_le_bytes());
    out.extend_from_slice(&state.cursor.width.to_le_bytes());
    out.extend_from_slice(&state.cursor.height.to_le_bytes());
    out.push(u8::from(state.cursor.visible));
    out.extend_from_slice(&[0u8; 3]); // reserved
    out.extend_from_slice(&state.cursor.cursor_fb_phys_addr.to_le_bytes());

    // Accent cache (52 bytes)
    let a = &state.accent_cache;
    out.extend_from_slice(&a.wallpaper_hash.to_le_bytes());
    out.extend_from_slice(&a.surface_argb.to_le_bytes());
    out.extend_from_slice(&a.surface_elevated_argb.to_le_bytes());
    out.extend_from_slice(&a.ink_primary_argb.to_le_bytes());
    out.extend_from_slice(&a.accent_argb.to_le_bytes());
    out.extend_from_slice(&a.on_accent_argb.to_le_bytes());
    out.extend_from_slice(&a.accent_on_surface_argb.to_le_bytes());
    out.extend_from_slice(&a.glass_tint_argb.to_le_bytes());
    out.extend_from_slice(&a.ink_contrast_x100.to_le_bytes());
    out.extend_from_slice(&a.on_accent_contrast_x100.to_le_bytes());
    out.extend_from_slice(&a.accent_on_surface_contrast_x100.to_le_bytes());
    out.push(u8::from(a.dark_mode));
    out.extend_from_slice(&[0u8; 3]); // reserved

    // Integrity trailer (36 bytes): IEEE CRC-32 + FIPS 180-4 SHA-256
    let crc = ieee_crc32(&out);
    let digest = sha256(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&digest);

    Ok(out)
}

/// Decodes, verifies integrity (IEEE CRC-32 + SHA-256), and strictly validates
/// all bounds and alignments of a serialized `SXSX` capsule.
pub fn hydrate_display_state(bytes: &[u8]) -> Result<DisplayHotswapCapsule, HotswapError> {
    if bytes.len() < MIN_CAPSULE_BYTES {
        return Err(HotswapError::TruncatedCapsule);
    }
    if bytes.len() > MAX_CAPSULE_BYTES {
        return Err(HotswapError::OversizedOrTrailingBytes);
    }

    let mut cursor = ByteCursor::new(bytes);

    let magic = cursor.read_array::<4>()?;
    if magic != CAPSULE_MAGIC {
        return Err(HotswapError::InvalidMagic);
    }
    let version = cursor.read_u16()?;
    if version != CAPSULE_VERSION {
        return Err(HotswapError::UnsupportedVersion(version));
    }
    let flags = cursor.read_u16()?;
    if flags != 0 {
        return Err(HotswapError::InvalidFlags);
    }
    let generation = cursor.read_u64()?;
    if generation == 0 {
        return Err(HotswapError::InvalidGeneration);
    }
    let swap_timestamp_ns = cursor.read_u64()?;
    let max_swap_budget_us = cursor.read_u32()?;
    let output_count = cursor.read_u16()? as usize;
    let surface_count = cursor.read_u16()? as usize;

    if output_count > MAX_OUTPUTS {
        return Err(HotswapError::TooManyOutputs(output_count));
    }
    if surface_count > MAX_SURFACES {
        return Err(HotswapError::TooManySurfaces(surface_count));
    }

    let expected_len = expected_capsule_len(output_count, surface_count)
        .ok_or(HotswapError::OversizedOrTrailingBytes)?;
    if bytes.len() < expected_len {
        return Err(HotswapError::TruncatedCapsule);
    }
    if bytes.len() > expected_len {
        return Err(HotswapError::OversizedOrTrailingBytes);
    }

    // Verify integrity trailer BEFORE allocating vectors or trusting payload fields.
    let payload_end = bytes.len() - TRAILER_BYTES;
    let payload = &bytes[..payload_end];
    let stored_crc = u32::from_le_bytes([
        bytes[payload_end],
        bytes[payload_end + 1],
        bytes[payload_end + 2],
        bytes[payload_end + 3],
    ]);
    if ieee_crc32(payload) != stored_crc {
        return Err(HotswapError::Crc32Mismatch);
    }
    let computed_sha = sha256(payload);
    let stored_sha = &bytes[payload_end + 4..];
    if !constant_time_eq_32(&computed_sha, stored_sha) {
        return Err(HotswapError::Sha256Mismatch);
    }

    // Decode outputs.
    let mut outputs = Vec::with_capacity(output_count);
    for _ in 0..output_count {
        let output_id = cursor.read_u32()?;
        let width = cursor.read_u32()?;
        let height = cursor.read_u32()?;
        let x_origin = cursor.read_i32()?;
        let y_origin = cursor.read_i32()?;
        let vrr_target_hz = VrrTargetHz::from_u8(cursor.read_u8()?)?;
        let vrr_active = cursor.read_bool()?;
        let hdr10_mode = Hdr10Mode::from_u8(cursor.read_u8()?)?;
        let active = cursor.read_bool()?;
        let hdr10_max_cll_nits = cursor.read_u16()?;
        let hdr10_max_fall_nits = cursor.read_u16()?;
        let primary_fb_phys_addr = cursor.read_u64()?;
        let primary_fb_stride_bytes = cursor.read_u32()?;
        let primary_fb_size_bytes = cursor.read_u64()?;
        let scanout_vblank_seq = cursor.read_u64()?;
        let reserved = cursor.read_u32()?;
        if reserved != 0 {
            return Err(HotswapError::InvalidFlags);
        }
        outputs.push(PreservedDisplayOutput {
            output_id,
            width,
            height,
            x_origin,
            y_origin,
            vrr_target_hz,
            vrr_active,
            hdr10_mode,
            hdr10_max_cll_nits,
            hdr10_max_fall_nits,
            primary_fb_phys_addr,
            primary_fb_stride_bytes,
            primary_fb_size_bytes,
            scanout_vblank_seq,
            active,
        });
    }

    // Decode surfaces.
    let mut surfaces = Vec::with_capacity(surface_count);
    for _ in 0..surface_count {
        let surface_id = cursor.read_u64()?;
        let client_pd = cursor.read_u32()?;
        let output_id = cursor.read_u32()?;
        let x = cursor.read_i32()?;
        let y = cursor.read_i32()?;
        let width = cursor.read_u32()?;
        let height = cursor.read_u32()?;
        let z_order = cursor.read_i32()?;
        let format = PreservedSurfaceFormat::from_u8(cursor.read_u8()?)?;
        let front_buffer_index = cursor.read_u8()?;
        let hdr10_enabled = cursor.read_bool()?;
        let visible = cursor.read_bool()?;
        let stride_bytes = cursor.read_u32()?;
        let h0 = cursor.read_u64()?;
        let h1 = cursor.read_u64()?;
        let h2 = cursor.read_u64()?;
        let monotonic_fence = cursor.read_u64()?;
        surfaces.push(PreservedSurface {
            surface_id,
            client_pd,
            output_id,
            x,
            y,
            width,
            height,
            z_order,
            format,
            stride_bytes,
            buffer_handles: [h0, h1, h2],
            front_buffer_index,
            monotonic_fence,
            hdr10_enabled,
            visible,
        });
    }

    // Decode cursor plane.
    let cursor_x = cursor.read_i32()?;
    let cursor_y = cursor.read_i32()?;
    let hotspot_x = cursor.read_u16()?;
    let hotspot_y = cursor.read_u16()?;
    let cursor_w = cursor.read_u16()?;
    let cursor_h = cursor.read_u16()?;
    let cursor_visible = cursor.read_bool()?;
    let cursor_reserved = cursor.read_array::<3>()?;
    if cursor_reserved != [0u8; 3] {
        return Err(HotswapError::InvalidFlags);
    }
    let cursor_fb_phys_addr = cursor.read_u64()?;
    let cursor_state = CursorPlaneState {
        x: cursor_x,
        y: cursor_y,
        hotspot_x,
        hotspot_y,
        width: cursor_w,
        height: cursor_h,
        cursor_fb_phys_addr,
        visible: cursor_visible,
    };

    // Decode accent cache.
    let wallpaper_hash = cursor.read_u64()?;
    let surface_argb = cursor.read_u32()?;
    let surface_elevated_argb = cursor.read_u32()?;
    let ink_primary_argb = cursor.read_u32()?;
    let accent_argb = cursor.read_u32()?;
    let on_accent_argb = cursor.read_u32()?;
    let accent_on_surface_argb = cursor.read_u32()?;
    let glass_tint_argb = cursor.read_u32()?;
    let ink_contrast_x100 = cursor.read_u32()?;
    let on_accent_contrast_x100 = cursor.read_u32()?;
    let accent_on_surface_contrast_x100 = cursor.read_u32()?;
    let dark_mode = cursor.read_bool()?;
    let accent_reserved = cursor.read_array::<3>()?;
    if accent_reserved != [0u8; 3] {
        return Err(HotswapError::InvalidFlags);
    }
    let accent_cache = PreservedAccentCache {
        wallpaper_hash,
        surface_argb,
        surface_elevated_argb,
        ink_primary_argb,
        accent_argb,
        on_accent_argb,
        accent_on_surface_argb,
        glass_tint_argb,
        ink_contrast_x100,
        on_accent_contrast_x100,
        accent_on_surface_contrast_x100,
        dark_mode,
    };

    let capsule = DisplayHotswapCapsule {
        generation,
        swap_timestamp_ns,
        max_swap_budget_us,
        outputs,
        surfaces,
        cursor: cursor_state,
        accent_cache,
    };
    capsule.validate()?;
    Ok(capsule)
}

/// Hydrates a capsule and enforces strict anti-rollback generation monotonicity
/// (`hydrated.generation > previous_generation`).
pub fn hydrate_display_state_after(
    bytes: &[u8],
    previous_generation: u64,
) -> Result<DisplayHotswapCapsule, HotswapError> {
    let capsule = hydrate_display_state(bytes)?;
    if capsule.generation <= previous_generation {
        return Err(HotswapError::GenerationRollback {
            previous: previous_generation,
            found: capsule.generation,
        });
    }
    Ok(capsule)
}

/// Pure-integer IEEE 802.3 CRC-32 (reflected polynomial `0xEDB8_8320`).
pub fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
    }
    !crc
}

/// Pure-integer FIPS 180-4 SHA-256 (`#![forbid(unsafe_code)]`, zero deps).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let full_blocks = data.len() / 64;

    for block_idx in 0..full_blocks {
        let start = block_idx * 64;
        sha256_compress(&mut h, &data[start..start + 64], &K);
    }

    // Final 1 or 2 padded blocks.
    let rem = &data[full_blocks * 64..];
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;
    let total_pad_len = if rem.len() < 56 { 64 } else { 128 };
    pad[total_pad_len - 8..total_pad_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut h, &pad[..64], &K);
    if total_pad_len == 128 {
        sha256_compress(&mut h, &pad[64..128], &K);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[inline]
fn sha256_compress(h: &mut [u32; 8], block: &[u8], k: &[u32; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let base = i * 4;
        w[i] = u32::from_be_bytes([
            block[base],
            block[base + 1],
            block[base + 2],
            block[base + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(k[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

#[inline]
fn constant_time_eq_32(a: &[u8; 32], b: &[u8]) -> bool {
    if b.len() != 32 {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

struct ByteCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    #[inline]
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline]
    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], HotswapError> {
        let end = self
            .pos
            .checked_add(N)
            .ok_or(HotswapError::TruncatedCapsule)?;
        if end > self.buf.len() {
            return Err(HotswapError::TruncatedCapsule);
        }
        let mut arr = [0u8; N];
        arr.copy_from_slice(&self.buf[self.pos..end]);
        self.pos = end;
        Ok(arr)
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8, HotswapError> {
        Ok(self.read_array::<1>()?[0])
    }

    #[inline]
    fn read_bool(&mut self) -> Result<bool, HotswapError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(HotswapError::InvalidBoolByte),
        }
    }

    #[inline]
    fn read_u16(&mut self) -> Result<u16, HotswapError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    #[inline]
    fn read_u32(&mut self) -> Result<u32, HotswapError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    #[inline]
    fn read_i32(&mut self) -> Result<i32, HotswapError> {
        Ok(i32::from_le_bytes(self.read_array::<4>()?))
    }

    #[inline]
    fn read_u64(&mut self) -> Result<u64, HotswapError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_multi_monitor_capsule() -> DisplayHotswapCapsule {
        DisplayHotswapCapsule {
            generation: 41,
            swap_timestamp_ns: 1_733_270_400_123_456,
            max_swap_budget_us: DEFAULT_MAX_SWAP_BUDGET_US,
            outputs: vec![
                PreservedDisplayOutput {
                    output_id: 1,
                    width: 3840,
                    height: 2160,
                    x_origin: 0,
                    y_origin: 0,
                    vrr_target_hz: VrrTargetHz::Hz240,
                    vrr_active: true,
                    hdr10_mode: Hdr10Mode::Hdr10PqBt2020,
                    hdr10_max_cll_nits: 1000,
                    hdr10_max_fall_nits: 400,
                    primary_fb_phys_addr: 0x0000_0001_8000_0000,
                    primary_fb_stride_bytes: 15_360, // 3840 * 4 = 15360 (256-aligned)
                    primary_fb_size_bytes: 15_360 * 2160,
                    scanout_vblank_seq: 98_765,
                    active: true,
                },
                PreservedDisplayOutput {
                    output_id: 2,
                    width: 2560,
                    height: 1440,
                    x_origin: 3840,
                    y_origin: 0,
                    vrr_target_hz: VrrTargetHz::Hz120,
                    vrr_active: true,
                    hdr10_mode: Hdr10Mode::Sdr,
                    hdr10_max_cll_nits: 0,
                    hdr10_max_fall_nits: 0,
                    primary_fb_phys_addr: 0x0000_0001_9000_0000,
                    primary_fb_stride_bytes: 10_240, // 2560 * 4 = 10240 (256-aligned)
                    primary_fb_size_bytes: 10_240 * 1440,
                    scanout_vblank_seq: 49_382,
                    active: true,
                },
            ],
            surfaces: vec![
                PreservedSurface {
                    surface_id: 1001,
                    client_pd: 12,
                    output_id: 1,
                    x: 100,
                    y: 80,
                    width: 1920,
                    height: 1080,
                    z_order: 10,
                    format: PreservedSurfaceFormat::Rgba16Float,
                    stride_bytes: 15_360, // 1920 * 8 = 15360
                    buffer_handles: [0xA001, 0xA002, 0xA003],
                    front_buffer_index: 2,
                    monotonic_fence: 5_001,
                    hdr10_enabled: true,
                    visible: true,
                },
                PreservedSurface {
                    surface_id: 1002,
                    client_pd: 12,
                    output_id: 1,
                    x: 0,
                    y: 0,
                    width: 3840,
                    height: 2160,
                    z_order: 5,
                    format: PreservedSurfaceFormat::P010Hdr10,
                    stride_bytes: 7_680, // 3840 * 2 = 7680
                    buffer_handles: [0xB001, 0xB002, 0xB003],
                    front_buffer_index: 1,
                    monotonic_fence: 9_200,
                    hdr10_enabled: true,
                    visible: true,
                },
                PreservedSurface {
                    surface_id: 1003,
                    client_pd: 24,
                    output_id: 2,
                    x: 3900,
                    y: 120,
                    width: 1280,
                    height: 720,
                    z_order: 20,
                    format: PreservedSurfaceFormat::Bgra8UnormSrgb,
                    stride_bytes: 5_120, // 1280 * 4 = 5120
                    buffer_handles: [0xC001, 0xC002, 0xC003],
                    front_buffer_index: 0,
                    monotonic_fence: 312,
                    hdr10_enabled: false,
                    visible: true,
                },
                PreservedSurface {
                    surface_id: 1004,
                    client_pd: 31,
                    output_id: 2,
                    x: 4100,
                    y: 300,
                    width: 1920,
                    height: 1080,
                    z_order: 15,
                    format: PreservedSurfaceFormat::Nv12,
                    stride_bytes: 2_048, // 1920 rounded up to 256-byte alignment
                    buffer_handles: [0xD001, 0xD002, 0xD003],
                    front_buffer_index: 2,
                    monotonic_fence: 77_444,
                    hdr10_enabled: false,
                    visible: true,
                },
            ],
            cursor: CursorPlaneState {
                x: 1920,
                y: 1080,
                hotspot_x: 4,
                hotspot_y: 4,
                width: 64,
                height: 64,
                cursor_fb_phys_addr: 0x0000_0001_A000_0000,
                visible: true,
            },
            accent_cache: PreservedAccentCache {
                wallpaper_hash: 0xDEAD_BEEF_CAFE_BABE,
                surface_argb: 0xFF14_161C,
                surface_elevated_argb: 0xFF1E_222B,
                ink_primary_argb: 0xFFF4_F6FA,
                accent_argb: 0xFF4F_8CFF,
                on_accent_argb: 0xFF0A_0D14,
                accent_on_surface_argb: 0xFF7D_ADFF,
                glass_tint_argb: 0xCC1B_2029,
                ink_contrast_x100: 1540,
                on_accent_contrast_x100: 615,
                accent_on_surface_contrast_x100: 785,
                dark_mode: true,
            },
        }
    }

    #[test]
    fn multi_monitor_four_surface_webgpu_hdr10_roundtrip() {
        let original = sample_multi_monitor_capsule();
        let bytes = export_display_state(&original).expect("export must succeed");

        assert_eq!(&bytes[..4], &CAPSULE_MAGIC);
        assert_eq!(
            bytes.len(),
            expected_capsule_len(2, 4).expect("expected len")
        );

        let hydrated = hydrate_display_state(&bytes).expect("hydrate must succeed");
        assert_eq!(hydrated.generation, original.generation + 1);
        assert_eq!(hydrated.swap_timestamp_ns, original.swap_timestamp_ns);
        assert_eq!(hydrated.max_swap_budget_us, original.max_swap_budget_us);
        assert_eq!(hydrated.outputs, original.outputs);
        assert_eq!(hydrated.surfaces, original.surfaces);
        assert_eq!(hydrated.cursor, original.cursor);
        assert_eq!(hydrated.accent_cache, original.accent_cache);
    }

    #[test]
    fn continuous_scanout_framebuffer_address_and_stride_preserved() {
        let original = sample_multi_monitor_capsule();
        let bytes = export_display_state(&original).expect("export");
        let hydrated = hydrate_display_state(&bytes).expect("hydrate");

        let out1 = hydrated.find_output(1).expect("output 1 present");
        assert_eq!(out1.primary_fb_phys_addr, 0x0000_0001_8000_0000);
        assert_eq!(out1.primary_fb_stride_bytes, 15_360);
        assert_eq!(out1.primary_fb_size_bytes, 15_360 * 2160);
        assert_eq!(out1.scanout_vblank_seq, 98_765);
        assert_eq!(out1.vrr_target_hz.hz(), 240);
        assert_eq!(out1.hdr10_mode, Hdr10Mode::Hdr10PqBt2020);

        let out2 = hydrated.find_output(2).expect("output 2 present");
        assert_eq!(out2.primary_fb_phys_addr, 0x0000_0001_9000_0000);
        assert_eq!(out2.primary_fb_stride_bytes, 10_240);
        assert_eq!(out2.vrr_target_hz.hz(), 120);
    }

    #[test]
    fn monotonic_fence_and_triple_buffer_front_index_preserved_across_swap() {
        let original = sample_multi_monitor_capsule();
        let bytes = export_display_state(&original).expect("export");
        let mut hydrated = hydrate_display_state_after(&bytes, 41).expect("hydrate after 41");

        let s1 = hydrated.find_surface_mut(1001).expect("surface 1001");
        assert_eq!(s1.front_buffer_index, 2);
        assert_eq!(s1.front_buffer_handle(), Some(0xA003));
        assert_eq!(s1.monotonic_fence, 5_001);

        // Equal or older fence must be rejected post-swap.
        assert_eq!(
            s1.advance_fence(5_001),
            Err(HotswapError::NonMonotonicFence {
                surface_id: 1001,
                current: 5_001,
                attempted: 5_001,
            })
        );
        assert_eq!(
            s1.advance_fence(4_999),
            Err(HotswapError::NonMonotonicFence {
                surface_id: 1001,
                current: 5_001,
                attempted: 4_999,
            })
        );
        s1.advance_fence(5_002).expect("strictly newer fence succeeds");
        assert_eq!(s1.monotonic_fence, 5_002);

        // Re-hydrating with a stale generation threshold must fail anti-rollback check.
        assert_eq!(
            hydrate_display_state_after(&bytes, 42),
            Err(HotswapError::GenerationRollback {
                previous: 42,
                found: 42,
            })
        );
    }

    #[test]
    fn wcag_aa_accent_cache_preserved_and_sub_450_rejected() {
        let mut cap = sample_multi_monitor_capsule();
        let bytes = export_display_state(&cap).expect("valid WCAG-AA export");
        let hydrated = hydrate_display_state(&bytes).expect("hydrate");
        assert_eq!(hydrated.accent_cache, cap.accent_cache);
        assert!(hydrated.accent_cache.ink_contrast_x100 >= WCAG_AA_MIN_CONTRAST_X100);
        assert!(hydrated.accent_cache.on_accent_contrast_x100 >= WCAG_AA_MIN_CONTRAST_X100);
        assert!(hydrated.accent_cache.accent_on_surface_contrast_x100 >= WCAG_AA_MIN_CONTRAST_X100);

        // Contrast below 4.50:1 (449) must be rejected on export.
        cap.accent_cache.on_accent_contrast_x100 = 449;
        assert_eq!(
            export_display_state(&cap),
            Err(HotswapError::InvalidWcagContrast)
        );
    }

    #[test]
    fn tampered_payload_crc32_and_sha256_refused() {
        let cap = sample_multi_monitor_capsule();
        let bytes = export_display_state(&cap).expect("export");

        // Flip a single payload bit -> caught by CRC-32.
        let mut flipped_payload = bytes.clone();
        flipped_payload[40] ^= 0x01;
        assert_eq!(
            hydrate_display_state(&flipped_payload),
            Err(HotswapError::Crc32Mismatch)
        );

        // Flip a byte in the SHA-256 trailer while keeping CRC-32 intact -> caught by SHA-256.
        let mut flipped_sha = bytes.clone();
        let last = flipped_sha.len() - 1;
        flipped_sha[last] ^= 0x80;
        assert_eq!(
            hydrate_display_state(&flipped_sha),
            Err(HotswapError::Sha256Mismatch)
        );
    }

    #[test]
    fn truncated_and_trailing_garbage_capsules_rejected() {
        let cap = sample_multi_monitor_capsule();
        let bytes = export_display_state(&cap).expect("export");

        // Every strict prefix truncation must fail cleanly without panic.
        for cut in [0usize, 3, 16, 31, 32, MIN_CAPSULE_BYTES - 1, bytes.len() - 1] {
            assert_eq!(
                hydrate_display_state(&bytes[..cut]),
                Err(HotswapError::TruncatedCapsule)
            );
        }

        // Appending even 1 trailing byte must be rejected.
        let mut with_trailing = bytes.clone();
        with_trailing.push(0x00);
        assert_eq!(
            hydrate_display_state(&with_trailing),
            Err(HotswapError::OversizedOrTrailingBytes)
        );
    }

    #[test]
    fn oversized_surface_and_output_counts_rejected_before_alloc() {
        let cap = sample_multi_monitor_capsule();
        let mut bytes = export_display_state(&cap).expect("export");

        // Poison surface_count in header (bytes 30..32) to MAX_SURFACES + 1 (257).
        bytes[30..32].copy_from_slice(&((MAX_SURFACES + 1) as u16).to_le_bytes());
        assert_eq!(
            hydrate_display_state(&bytes),
            Err(HotswapError::TooManySurfaces(MAX_SURFACES + 1))
        );

        // Poison output_count in header (bytes 28..30) to MAX_OUTPUTS + 1 (17).
        let mut out_poison = export_display_state(&cap).expect("export");
        out_poison[28..30].copy_from_slice(&((MAX_OUTPUTS + 1) as u16).to_le_bytes());
        assert_eq!(
            hydrate_display_state(&out_poison),
            Err(HotswapError::TooManyOutputs(MAX_OUTPUTS + 1))
        );
    }

    #[test]
    fn strict_alignment_and_surface_bounds_validation() {
        // Unaligned primary framebuffer physical address (not 4 KiB aligned).
        let mut bad_fb = sample_multi_monitor_capsule();
        bad_fb.outputs[0].primary_fb_phys_addr = 0x0000_0001_8000_0100;
        assert_eq!(
            export_display_state(&bad_fb),
            Err(HotswapError::InvalidOutputGeometry(1))
        );

        // Unaligned surface stride (not 256-byte aligned).
        let mut bad_stride = sample_multi_monitor_capsule();
        bad_stride.surfaces[0].stride_bytes = 15_364;
        assert_eq!(
            export_display_state(&bad_stride),
            Err(HotswapError::InvalidSurfaceGeometry(1001))
        );

        // Duplicate triple-buffer handle.
        let mut bad_handles = sample_multi_monitor_capsule();
        bad_handles.surfaces[0].buffer_handles = [0xA001, 0xA001, 0xA003];
        assert_eq!(
            export_display_state(&bad_handles),
            Err(HotswapError::InvalidTripleBufferHandles(1001))
        );

        // Out-of-range front_buffer_index.
        let mut bad_front = sample_multi_monitor_capsule();
        bad_front.surfaces[0].front_buffer_index = 3;
        assert_eq!(
            export_display_state(&bad_front),
            Err(HotswapError::InvalidFrontBufferIndex {
                surface_id: 1001,
                index: 3,
            })
        );

        // HDR10 on SDR-only BGRA8 surface must be rejected.
        let mut bad_hdr = sample_multi_monitor_capsule();
        bad_hdr.surfaces[2].hdr10_enabled = true;
        assert_eq!(
            export_display_state(&bad_hdr),
            Err(HotswapError::IncompatibleSurfaceHdr10(1003))
        );
    }

    #[test]
    fn known_ieee_crc32_and_sha256_test_vectors() {
        // Standard IEEE 802.3 CRC-32 check value for b"123456789" is 0xCBF43926.
        assert_eq!(ieee_crc32(b"123456789"), 0xCBF4_3926);

        // FIPS 180-4 SHA-256("abc")
        let expected_abc: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(sha256(b"abc"), expected_abc);
    }
}
