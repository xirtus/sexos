// SPDX-License-Identifier: GPL-3.0-only
//! Qupid 4K60 HDR10 DMA-BUF cinema pipeline model (`#![no_std]` + `alloc`).
//!
//! Bookkeeping between Kaleidoscope's `SXCH` v1 Cinema Mode handoff sessions
//! ([`cinema_receiver::QupidCinemaSession`]) and a DMA-BUF scanout path in Display.
//! It validates and queues frame descriptors; it doesn't map or copy pixel buffers,
//! and Qupid doesn't call it yet:
//! - Ingests and validates `SXCH` v1 handoff packets into a live [`QupidCinemaPipeline`].
//! - Binds DMA-BUF frame descriptors (`P010Hdr10`, `Nv12`, `Rgba8`) into a
//!   bounded presentation ring ([`CinemaFrameQueue`]) with strict dimension, stride,
//!   plane-overlap, and backing-size verification.
//! - Drives 60 / 120 / 240 Hz VSync A/V sync pacing (`Present`, `HoldEarly`, `DropLate`)
//!   with audio-master clock tracking and playback-rate scaling.
//! - Resolves HDR10 passthrough vs. HDR10 -> SDR tone-map fallback ([`Hdr10ToneMapMode`])
//!   on SDR displays with deterministic integer luminance curves.
//! - Synchronizes subtitle cues at active microsecond PTS and exposes SMPTE 5.1 / 7.1
//!   spatial audio channel maps derived from the handed-off session.
//! - Emits seamless handback state (`return_to_browser_pts_us` in [`CinemaHandbackState`])
//!   when the user exits Cinema Mode back to Kaleidoscope.
//!
//! Compiles into Qupid (`x86_64-sex-app.json`) and is directly host-testable via
//! `rustc --edition=2021 --test -D warnings apps/play/src/dmabuf_4k60_bridge.rs`.

#![forbid(unsafe_code)]
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

#[cfg(test)]
#[path = "cinema_receiver.rs"]
mod cinema_receiver;

#[cfg(not(test))]
use crate::cinema_receiver;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use cinema_receiver::{CinemaReceiverOptions, QupidCinemaSession, ReceiverError};

// ============================================================================
// Constants
// ============================================================================

/// Standard 4K UHD width in pixels (3840).
pub const UHD_4K_WIDTH: u32 = 3_840;
/// Standard 4K UHD height in pixels (2160).
pub const UHD_4K_HEIGHT: u32 = 2_160;
/// Maximum supported Cinema surface width (8K UHD headroom).
pub const MAX_CINEMA_WIDTH: u32 = 7_680;
/// Maximum supported Cinema surface height (8K UHD headroom).
pub const MAX_CINEMA_HEIGHT: u32 = 4_320;
/// Default bounded DMA-BUF presentation ring depth.
pub const DEFAULT_FRAME_QUEUE_CAPACITY: usize = 8;
/// Maximum permitted bounded DMA-BUF presentation ring depth.
pub const MAX_FRAME_QUEUE_CAPACITY: usize = 16;
/// Nominal 60 fps frame interval in microseconds (`1_000_000 / 60`).
pub const FRAME_DURATION_60FPS_US: u64 = 16_667;
/// Default late-frame drop threshold in microseconds (half a 60 Hz frame + jitter margin).
pub const DEFAULT_LATE_DROP_THRESHOLD_US: i64 = 12_500;
/// Maximum subtitle cues accepted per loaded track to bound memory usage.
pub const MAX_SUBTITLE_CUES: usize = 32_768;

// ============================================================================
// Errors
// ============================================================================

/// Error returned by the Qupid 4K60 HDR10 zero-copy DMA-BUF cinema pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CinemaPipelineError {
    /// Underlying `SXCH` v1 decode or security verification failure.
    Handoff(ReceiverError),
    /// Requested presentation ring capacity is zero or exceeds [`MAX_FRAME_QUEUE_CAPACITY`].
    InvalidQueueCapacity { requested: usize, max: usize },
    /// Presentation ring is at capacity; caller must apply backpressure or wait for VSync.
    QueueFull { capacity: usize },
    /// Zero DMA-BUF handle (null/invalid zero-copy import).
    InvalidDmaBufHandle,
    /// Frame dimensions are zero, exceed maximum bounds, or violate 4:2:0 even-dimension rules.
    InvalidDimensions { width: u32, height: u32 },
    /// Primary (Y / RGBA) stride is smaller than minimum row bytes or misaligned.
    InvalidPrimaryStride { stride: u32, min_required: u32 },
    /// Secondary (UV) stride or plane offset is invalid or overlaps the Y plane.
    InvalidChromaLayout {
        uv_offset: u32,
        min_uv_offset: u64,
        uv_stride: u32,
        min_uv_stride: u32,
    },
    /// Backing DMA-BUF allocation size is smaller than the declared plane extents.
    BufferTooSmall { actual: u64, required: u64 },
    /// Playback speed cannot be zero.
    InvalidPlaybackRate,
}

impl From<ReceiverError> for CinemaPipelineError {
    fn from(err: ReceiverError) -> Self {
        Self::Handoff(err)
    }
}

impl fmt::Display for CinemaPipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Handoff(e) => write!(f, "SXCH handoff error: {}", e),
            Self::InvalidQueueCapacity { requested, max } => {
                write!(f, "invalid frame queue capacity {} (max {})", requested, max)
            }
            Self::QueueFull { capacity } => {
                write!(f, "cinema frame queue full (capacity {})", capacity)
            }
            Self::InvalidDmaBufHandle => write!(f, "zero/invalid DMA-BUF handle"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid cinema frame dimensions {}x{}", width, height)
            }
            Self::InvalidPrimaryStride {
                stride,
                min_required,
            } => write!(
                f,
                "invalid primary stride {} bytes (min {})",
                stride, min_required
            ),
            Self::InvalidChromaLayout {
                uv_offset,
                min_uv_offset,
                uv_stride,
                min_uv_stride,
            } => write!(
                f,
                "invalid chroma plane layout (uv_offset={} min={}, uv_stride={} min={})",
                uv_offset, min_uv_offset, uv_stride, min_uv_stride
            ),
            Self::BufferTooSmall { actual, required } => write!(
                f,
                "DMA-BUF buffer too small ({} bytes < required {} bytes)",
                actual, required
            ),
            Self::InvalidPlaybackRate => write!(f, "playback rate must be > 0"),
        }
    }
}

// ============================================================================
// Zero-Copy DMA-BUF Pixel Formats & HDR10 Metadata
// ============================================================================

/// Zero-copy DMA-BUF pixel formats supported by Qupid's 4K60 Cinema scanout path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DmaBufPixelFormat {
    /// 10-bit 4:2:0 semi-planar YUV in 16-bit little-endian containers (DRM `P010`, HDR10).
    P010Hdr10,
    /// 8-bit 4:2:0 semi-planar YUV (DRM `NV12`, SDR).
    Nv12,
    /// 8-bit packed RGBA8888 (DRM `AB24`, single-plane).
    Rgba8,
}

impl DmaBufPixelFormat {
    /// DRM FourCC identifier for this pixel format.
    #[inline]
    pub const fn fourcc(self) -> [u8; 4] {
        match self {
            Self::P010Hdr10 => *b"P010",
            Self::Nv12 => *b"NV12",
            Self::Rgba8 => *b"AB24",
        }
    }

    /// Number of memory planes in this format.
    #[inline]
    pub const fn plane_count(self) -> usize {
        match self {
            Self::P010Hdr10 | Self::Nv12 => 2,
            Self::Rgba8 => 1,
        }
    }

    /// True if the format carries 10-bit HDR10 luma/chroma precision.
    #[inline]
    pub const fn is_hdr10_capable(self) -> bool {
        matches!(self, Self::P010Hdr10)
    }

    /// True if the format uses 4:2:0 chroma subsampling (requiring even width & height).
    #[inline]
    pub const fn requires_even_dimensions(self) -> bool {
        matches!(self, Self::P010Hdr10 | Self::Nv12)
    }

    /// Minimum byte stride for plane 0 (Y luma plane or packed RGBA plane).
    #[inline]
    pub const fn min_primary_stride_bytes(self, width: u32) -> u32 {
        match self {
            Self::P010Hdr10 => width.saturating_mul(2),
            Self::Nv12 => width,
            Self::Rgba8 => width.saturating_mul(4),
        }
    }

    /// Required stride alignment in bytes for plane 0.
    #[inline]
    pub const fn stride_alignment_bytes(self) -> u32 {
        match self {
            Self::P010Hdr10 => 2,
            Self::Nv12 => 1,
            Self::Rgba8 => 4,
        }
    }

    /// Minimum byte stride for plane 1 (interleaved UV chroma plane), or `0` for single-plane.
    #[inline]
    pub const fn min_uv_stride_bytes(self, width: u32) -> u32 {
        match self {
            // 4:2:0 interleaved UV has width/2 chroma pairs; each pair is 2 components.
            // For P010: (width/2) * 2 * 2 bytes = width * 2 bytes.
            // For NV12: (width/2) * 2 * 1 byte  = width bytes.
            Self::P010Hdr10 => width.saturating_mul(2),
            Self::Nv12 => width,
            Self::Rgba8 => 0,
        }
    }
}

/// Static CTA-861.3 / SMPTE ST 2086 HDR10 mastering display metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hdr10StaticMetadata {
    /// Maximum Content Light Level in nits (e.g. `1000`).
    pub max_cll_nits: u16,
    /// Maximum Frame-Average Light Level in nits (e.g. `400`).
    pub max_fall_nits: u16,
    /// Mastering display maximum luminance in nits (e.g. `1000` or `4000`).
    pub max_mastering_luminance_nits: u16,
    /// Mastering display minimum luminance in milli-nits (e.g. `50` = `0.05` cd/m^2).
    pub min_mastering_luminance_milli_nits: u32,
    /// True when color primaries are ITU-R BT.2020.
    pub bt2020_primaries: bool,
    /// True when transfer function is SMPTE ST 2084 (PQ).
    pub pq_st2084_eotf: bool,
}

impl Hdr10StaticMetadata {
    /// Standard 1000-nit HDR10 mastering preset (BT.2020 + PQ ST.2084).
    pub const fn hdr10_standard_1000_nits() -> Self {
        Self {
            max_cll_nits: 1_000,
            max_fall_nits: 400,
            max_mastering_luminance_nits: 1_000,
            min_mastering_luminance_milli_nits: 50,
            bt2020_primaries: true,
            pq_st2084_eotf: true,
        }
    }

    /// High-luminance 4000-nit HDR10 mastering preset (BT.2020 + PQ ST.2084).
    pub const fn hdr10_master_4000_nits() -> Self {
        Self {
            max_cll_nits: 4_000,
            max_fall_nits: 800,
            max_mastering_luminance_nits: 4_000,
            min_mastering_luminance_milli_nits: 5,
            bt2020_primaries: true,
            pq_st2084_eotf: true,
        }
    }

    /// True if this metadata describes a valid HDR10 (BT.2020 + PQ ST.2084) stream.
    #[inline]
    pub const fn is_active_hdr10(&self) -> bool {
        self.bt2020_primaries && self.pq_st2084_eotf
    }

    /// Effective peak luminance in nits used for tone-mapping roll-off.
    #[inline]
    pub const fn effective_peak_nits(&self) -> u32 {
        let cll = self.max_cll_nits as u32;
        let master = self.max_mastering_luminance_nits as u32;
        if cll > 0 {
            cll
        } else if master > 0 {
            master
        } else {
            1_000
        }
    }
}

/// Zero-copy DMA-BUF frame descriptor submitted from hardware decode (NVDEC / VAAPI)
/// to SexDisplay scanout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufFrameDescriptor {
    /// Non-zero kernel/display DMA-BUF handle for zero-copy scanout import.
    pub dmabuf_handle: u64,
    /// Monotonic decoder frame sequence number.
    pub frame_seq: u64,
    /// Presentation timestamp in microseconds.
    pub pts_us: u64,
    /// Nominal frame duration in microseconds (e.g. `16_667` for 60 fps).
    pub duration_us: u64,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
    /// Zero-copy pixel format (`P010Hdr10`, `Nv12`, `Rgba8`).
    pub format: DmaBufPixelFormat,
    /// Plane 0 stride in bytes (Y luma stride or packed RGBA stride).
    pub y_stride_bytes: u32,
    /// Plane 1 byte offset from start of DMA-BUF (`0` for single-plane `Rgba8`).
    pub uv_offset_bytes: u32,
    /// Plane 1 stride in bytes (`0` for single-plane `Rgba8`).
    pub uv_stride_bytes: u32,
    /// Total backing DMA-BUF allocation size in bytes.
    pub buffer_size_bytes: u64,
    /// Optional HDR10 static mastering metadata.
    pub hdr10: Option<Hdr10StaticMetadata>,
    /// DRM format modifier (`0` = linear, non-zero = tiled/block-linear).
    pub modifier: u64,
}

impl DmaBufFrameDescriptor {
    /// Constructs a tightly packed 4K60 `P010Hdr10` zero-copy frame descriptor.
    pub const fn new_4k60_p010_hdr10(
        dmabuf_handle: u64,
        frame_seq: u64,
        pts_us: u64,
        hdr10: Hdr10StaticMetadata,
    ) -> Self {
        let y_stride = UHD_4K_WIDTH * 2; // 7680 bytes/row
        let y_plane = y_stride * UHD_4K_HEIGHT; // 16,588,800 bytes
        let uv_plane = y_stride * (UHD_4K_HEIGHT / 2); // 8,294,400 bytes
        Self {
            dmabuf_handle,
            frame_seq,
            pts_us,
            duration_us: FRAME_DURATION_60FPS_US,
            width: UHD_4K_WIDTH,
            height: UHD_4K_HEIGHT,
            format: DmaBufPixelFormat::P010Hdr10,
            y_stride_bytes: y_stride,
            uv_offset_bytes: y_plane,
            uv_stride_bytes: y_stride,
            buffer_size_bytes: (y_plane as u64) + (uv_plane as u64),
            hdr10: Some(hdr10),
            modifier: 0,
        }
    }

    /// True if this frame carries active HDR10 content (`P010Hdr10` + BT.2020/PQ metadata).
    #[inline]
    pub const fn is_hdr10(&self) -> bool {
        if !self.format.is_hdr10_capable() {
            return false;
        }
        match self.hdr10 {
            Some(meta) => meta.is_active_hdr10(),
            None => false,
        }
    }

    /// Strictly validates handle, dimensions, stride alignment, plane non-overlap,
    /// and backing DMA-BUF buffer size.
    pub fn validate(&self) -> Result<(), CinemaPipelineError> {
        if self.dmabuf_handle == 0 {
            return Err(CinemaPipelineError::InvalidDmaBufHandle);
        }
        if self.width == 0
            || self.height == 0
            || self.width > MAX_CINEMA_WIDTH
            || self.height > MAX_CINEMA_HEIGHT
        {
            return Err(CinemaPipelineError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }
        if self.format.requires_even_dimensions()
            && ((self.width & 1) != 0 || (self.height & 1) != 0)
        {
            return Err(CinemaPipelineError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }

        let min_y_stride = self.format.min_primary_stride_bytes(self.width);
        let align = self.format.stride_alignment_bytes();
        if self.y_stride_bytes < min_y_stride || (self.y_stride_bytes % align) != 0 {
            return Err(CinemaPipelineError::InvalidPrimaryStride {
                stride: self.y_stride_bytes,
                min_required: min_y_stride,
            });
        }

        let y_plane_bytes = (self.y_stride_bytes as u64).saturating_mul(self.height as u64);

        match self.format {
            DmaBufPixelFormat::Rgba8 => {
                if self.buffer_size_bytes < y_plane_bytes {
                    return Err(CinemaPipelineError::BufferTooSmall {
                        actual: self.buffer_size_bytes,
                        required: y_plane_bytes,
                    });
                }
            }
            DmaBufPixelFormat::P010Hdr10 | DmaBufPixelFormat::Nv12 => {
                let min_uv_stride = self.format.min_uv_stride_bytes(self.width);
                if (self.uv_offset_bytes as u64) < y_plane_bytes
                    || self.uv_stride_bytes < min_uv_stride
                    || (self.uv_stride_bytes % align) != 0
                {
                    return Err(CinemaPipelineError::InvalidChromaLayout {
                        uv_offset: self.uv_offset_bytes,
                        min_uv_offset: y_plane_bytes,
                        uv_stride: self.uv_stride_bytes,
                        min_uv_stride,
                    });
                }
                let uv_rows = (self.height / 2) as u64;
                let uv_plane_bytes = (self.uv_stride_bytes as u64).saturating_mul(uv_rows);
                let required = (self.uv_offset_bytes as u64).saturating_add(uv_plane_bytes);
                if self.buffer_size_bytes < required {
                    return Err(CinemaPipelineError::BufferTooSmall {
                        actual: self.buffer_size_bytes,
                        required,
                    });
                }
            }
        }

        Ok(())
    }
}

// ============================================================================
// Bounded Presentation Ring (`CinemaFrameQueue`)
// ============================================================================

/// Bounded FIFO presentation ring holding validated zero-copy DMA-BUF frame descriptors.
///
/// Never silently drops unpresented handles on enqueue: when full, `enqueue` returns
/// [`CinemaPipelineError::QueueFull`] so the decoder applies backpressure and kernel
/// DMA-BUF fences stay balanced.
#[derive(Clone, Debug)]
pub struct CinemaFrameQueue {
    slots: Vec<Option<DmaBufFrameDescriptor>>,
    head: usize,
    len: usize,
    capacity: usize,
    total_enqueued: u64,
    total_dequeued: u64,
    high_water_mark: usize,
}

impl CinemaFrameQueue {
    /// Creates a new bounded presentation ring with `capacity` in `1..=MAX_FRAME_QUEUE_CAPACITY`.
    pub fn new(capacity: usize) -> Result<Self, CinemaPipelineError> {
        if capacity == 0 || capacity > MAX_FRAME_QUEUE_CAPACITY {
            return Err(CinemaPipelineError::InvalidQueueCapacity {
                requested: capacity,
                max: MAX_FRAME_QUEUE_CAPACITY,
            });
        }
        Ok(Self {
            slots: vec![None; capacity],
            head: 0,
            len: 0,
            capacity,
            total_enqueued: 0,
            total_dequeued: 0,
            high_water_mark: 0,
        })
    }

    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub const fn is_full(&self) -> bool {
        self.len == self.capacity
    }

    #[inline]
    pub const fn total_enqueued(&self) -> u64 {
        self.total_enqueued
    }

    #[inline]
    pub const fn total_dequeued(&self) -> u64 {
        self.total_dequeued
    }

    #[inline]
    pub const fn high_water_mark(&self) -> usize {
        self.high_water_mark
    }

    /// Validates and pushes a zero-copy DMA-BUF frame descriptor onto the tail of the ring.
    pub fn enqueue(&mut self, frame: DmaBufFrameDescriptor) -> Result<(), CinemaPipelineError> {
        frame.validate()?;
        if self.len == self.capacity {
            return Err(CinemaPipelineError::QueueFull {
                capacity: self.capacity,
            });
        }
        let tail = (self.head + self.len) % self.capacity;
        self.slots[tail] = Some(frame);
        self.len += 1;
        self.total_enqueued = self.total_enqueued.saturating_add(1);
        if self.len > self.high_water_mark {
            self.high_water_mark = self.len;
        }
        Ok(())
    }

    /// Peeks at the oldest queued frame without removing it.
    pub fn peek(&self) -> Option<&DmaBufFrameDescriptor> {
        if self.len == 0 {
            None
        } else {
            self.slots[self.head].as_ref()
        }
    }

    /// Pops the oldest queued frame from the head of the ring.
    pub fn pop(&mut self) -> Option<DmaBufFrameDescriptor> {
        if self.len == 0 {
            return None;
        }
        let frame = self.slots[self.head].take();
        self.head = (self.head + 1) % self.capacity;
        self.len -= 1;
        self.total_dequeued = self.total_dequeued.saturating_add(1);
        frame
    }

    /// Drains all queued DMA-BUF descriptors in FIFO order (e.g. on seek or exit)
    /// so the caller can release their fences/handles cleanly.
    pub fn flush(&mut self) -> Vec<DmaBufFrameDescriptor> {
        let mut drained = Vec::with_capacity(self.len);
        while let Some(frame) = self.pop() {
            drained.push(frame);
        }
        drained
    }
}

// ============================================================================
// HDR10 Tone-Mapping & Display Capabilities
// ============================================================================

/// HDR10 -> SDR tone-mapping strategy selected by the Cinema pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hdr10ToneMapMode {
    /// Native HDR10 BT.2020 + PQ ST.2084 scanout with no tone-map compression.
    Passthrough,
    /// ITU-R BT.2390 EETF spline roll-off for HDR10 -> SDR monitors.
    Bt2390Eetf,
    /// Filmic Hable (Uncharted 2) curve for HDR10 -> SDR monitors.
    HableFilmic,
    /// Extended Reinhard luminance compression for HDR10 -> SDR monitors.
    Reinhard,
    /// Content is already SDR (`Nv12`/`Rgba8` without HDR10 metadata); bypass tone-mapper.
    SdrBypass,
}

impl Hdr10ToneMapMode {
    /// True if this mode performs active HDR10 -> SDR compression.
    #[inline]
    pub const fn is_sdr_fallback(self) -> bool {
        matches!(self, Self::Bt2390Eetf | Self::HableFilmic | Self::Reinhard)
    }
}

/// Supported SexDisplay VSync refresh rates for Cinema pacing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VSyncRefreshRate {
    Hz60,
    Hz120,
    Hz240,
}

impl VSyncRefreshRate {
    /// Refresh rate in Hz.
    #[inline]
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz60 => 60,
            Self::Hz120 => 120,
            Self::Hz240 => 240,
        }
    }

    /// Nominal VBlank period in microseconds (`1_000_000 / hz`, rounded to nearest us).
    #[inline]
    pub const fn vblank_period_us(self) -> u64 {
        match self {
            Self::Hz60 => 16_667,
            Self::Hz120 => 8_333,
            Self::Hz240 => 4_167,
        }
    }

    /// Exact number of display VBlanks per 60 fps cinema frame (`1`, `2`, or `4`).
    #[inline]
    pub const fn vblanks_per_60fps_frame(self) -> u32 {
        match self {
            Self::Hz60 => 1,
            Self::Hz120 => 2,
            Self::Hz240 => 4,
        }
    }
}

/// Active output monitor capabilities used to drive VSync pacing and HDR10 tone-mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayCapabilities {
    pub refresh_rate: VSyncRefreshRate,
    pub hdr10_supported: bool,
    pub peak_luminance_nits: u16,
    pub sdr_reference_white_nits: u16,
    /// Preferred HDR10 -> SDR fallback curve when `hdr10_supported == false`.
    pub sdr_fallback_mode: Hdr10ToneMapMode,
}

impl DisplayCapabilities {
    /// 4K 240 Hz HDR10 OLED display preset.
    pub const fn hdr10_240hz() -> Self {
        Self {
            refresh_rate: VSyncRefreshRate::Hz240,
            hdr10_supported: true,
            peak_luminance_nits: 1_000,
            sdr_reference_white_nits: 203,
            sdr_fallback_mode: Hdr10ToneMapMode::Bt2390Eetf,
        }
    }

    /// Standard 60 Hz SDR monitor preset (forces HDR10 -> SDR tone-map fallback).
    pub const fn sdr_60hz() -> Self {
        Self {
            refresh_rate: VSyncRefreshRate::Hz60,
            hdr10_supported: false,
            peak_luminance_nits: 300,
            sdr_reference_white_nits: 203,
            sdr_fallback_mode: Hdr10ToneMapMode::Bt2390Eetf,
        }
    }

    /// Resolves the exact [`Hdr10ToneMapMode`] for a given frame on this display.
    pub const fn resolve_tonemap_mode(&self, frame: &DmaBufFrameDescriptor) -> Hdr10ToneMapMode {
        if !frame.is_hdr10() {
            return Hdr10ToneMapMode::SdrBypass;
        }
        if self.hdr10_supported {
            Hdr10ToneMapMode::Passthrough
        } else {
            match self.sdr_fallback_mode {
                Hdr10ToneMapMode::Bt2390Eetf
                | Hdr10ToneMapMode::HableFilmic
                | Hdr10ToneMapMode::Reinhard => self.sdr_fallback_mode,
                // Never pass through raw PQ/BT.2020 to an SDR-only display.
                Hdr10ToneMapMode::Passthrough | Hdr10ToneMapMode::SdrBypass => {
                    Hdr10ToneMapMode::Bt2390Eetf
                }
            }
        }
    }
}

/// Deterministic integer HDR10-nits -> SDR 8-bit luma (`0..=255`) tone-map helper.
///
/// Pure integer math (`+soft-float` safe) for verifying HDR10 -> SDR roll-off
/// monotonic compression across `Bt2390Eetf`, `HableFilmic`, and `Reinhard`.
pub fn tonemap_nits_to_sdr_u8(
    luma_nits: u32,
    max_cll_nits: u32,
    sdr_white_nits: u32,
    mode: Hdr10ToneMapMode,
) -> u8 {
    let white = sdr_white_nits.max(100) as u64;
    let peak = max_cll_nits.max(white as u32) as u64;
    let l = (luma_nits as u64).min(peak);

    match mode {
        Hdr10ToneMapMode::Passthrough | Hdr10ToneMapMode::SdrBypass => {
            let scaled = (l.saturating_mul(255) / white).min(255);
            scaled as u8
        }
        Hdr10ToneMapMode::Reinhard => {
            // Extended Reinhard in Q16: out = L * (1 + L / Lmax^2) / (1 + L)
            // Normalized against SDR reference white.
            let x = l.saturating_mul(65_536) / white;
            let x_max = peak.saturating_mul(65_536) / white;
            let denom = 65_536u64.saturating_add(x);
            let boost = if x_max > 0 {
                let x_max_sq = (x_max as u128).saturating_mul(x_max as u128);
                ((x as u128).saturating_mul(65_536) / x_max_sq.max(1)) as u64
            } else {
                0
            };
            let numer = x.saturating_mul(65_536u64.saturating_add(boost)) / 65_536;
            let mapped_q16 = numer.saturating_mul(65_536) / denom.max(1);
            ((mapped_q16.saturating_mul(255) / 65_536).min(255)) as u8
        }
        Hdr10ToneMapMode::Bt2390Eetf => {
            // Piecewise BT.2390-inspired knee at 75% of SDR reference white, rolling smoothly
            // from knee..peak into 192..255 so mid-tones stay faithful and highlights roll off.
            let knee_nits = (white * 3) / 4;
            if l <= knee_nits {
                let v = (l.saturating_mul(192) / knee_nits.max(1)).min(192);
                v as u8
            } else {
                let over = l - knee_nits;
                let span = (peak - knee_nits).max(1);
                // Smooth rational Hermite-like rolloff: t / (1 + 0.5*(1 - t))
                let t_q16 = (over.saturating_mul(65_536) / span).min(65_536);
                let inv_t = 65_536 - t_q16;
                let eased_q16 = (t_q16.saturating_mul(65_536))
                    / (65_536u64.saturating_add(inv_t / 2)).max(1);
                let out = 192u64.saturating_add((eased_q16.saturating_mul(63)) / 65_536);
                out.min(255) as u8
            }
        }
        Hdr10ToneMapMode::HableFilmic => {
            // Filmic shoulder curve normalized to [0..255] with toe preservation.
            let x = l.saturating_mul(1_000) / white;
            let max_x = peak.saturating_mul(1_000) / white;
            let eval = |v: u64| -> u64 {
                // (v * (0.15*v + 0.05) + 0.004) / (v * (0.15*v + 0.50) + 0.06) scaled by 1000
                let num = v.saturating_mul(150u64.saturating_mul(v) / 1_000 + 50) / 1_000 + 4;
                let den = v.saturating_mul(150u64.saturating_mul(v) / 1_000 + 500) / 1_000 + 60;
                num.saturating_mul(10_000) / den.max(1)
            };
            let curr = eval(x);
            let white_scale = eval(max_x).max(1);
            ((curr.saturating_mul(255) / white_scale).min(255)) as u8
        }
    }
}

// ============================================================================
// VSync A/V Sync Pacing
// ============================================================================

/// Presentation decision returned by [`QupidCinemaPipeline::step_vsync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VSyncAction {
    /// Scan out `frame` on this VBlank with the resolved `tonemap` mode.
    Present {
        frame: DmaBufFrameDescriptor,
        tonemap: Hdr10ToneMapMode,
        /// Signed A/V sync offset (`frame.pts_us - media_clock_pts_us`) in microseconds.
        av_drift_us: i64,
    },
    /// Next queued frame is still ahead of the current VBlank; hold previous scanout frame.
    HoldEarly {
        next_pts_us: u64,
        wait_us: u64,
    },
    /// One or more queued frames were strictly behind the late threshold and dropped.
    /// If a subsequent frame in the ring was on time, it is returned in `presented`.
    DropLate {
        dropped_count: u32,
        presented: Option<DmaBufFrameDescriptor>,
        tonemap: Option<Hdr10ToneMapMode>,
        av_drift_us: i64,
    },
    /// No frames available in the presentation ring or playback is paused.
    Idle,
}

// ============================================================================
// Subtitle Cue Synchronization
// ============================================================================

/// Timed subtitle cue synchronized to microsecond presentation timestamps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleCue {
    pub id: u32,
    /// Inclusive cue start timestamp in microseconds.
    pub start_pts_us: u64,
    /// Exclusive cue end timestamp in microseconds.
    pub end_pts_us: u64,
    pub text: String,
}

impl SubtitleCue {
    pub fn new(id: u32, start_pts_us: u64, end_pts_us: u64, text: impl Into<String>) -> Self {
        Self {
            id,
            start_pts_us,
            end_pts_us,
            text: text.into(),
        }
    }

    /// True if `pts_us` falls within `[start_pts_us, end_pts_us)`.
    #[inline]
    pub const fn is_active_at(&self, pts_us: u64) -> bool {
        pts_us >= self.start_pts_us && pts_us < self.end_pts_us
    }
}

/// Subtitle synchronization state bound to the Cinema pipeline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleSyncState {
    pub track_name: Option<String>,
    pub enabled: bool,
    cues: Vec<SubtitleCue>,
}

impl SubtitleSyncState {
    pub fn new(track_name: Option<String>) -> Self {
        let enabled = track_name.is_some();
        Self {
            track_name,
            enabled,
            cues: Vec::new(),
        }
    }

    /// Replaces the cue list, filtering invalid (`end <= start`) cues, bounding to
    /// [`MAX_SUBTITLE_CUES`], and sorting by `start_pts_us` ascending.
    pub fn load_cues(&mut self, mut cues: Vec<SubtitleCue>) {
        cues.retain(|c| c.end_pts_us > c.start_pts_us);
        if cues.len() > MAX_SUBTITLE_CUES {
            cues.truncate(MAX_SUBTITLE_CUES);
        }
        cues.sort_by_key(|c| (c.start_pts_us, c.id));
        self.cues = cues;
    }

    #[inline]
    pub fn cue_count(&self) -> usize {
        self.cues.len()
    }

    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Returns the first active subtitle cue at `pts_us`, or `None` if disabled or silent.
    pub fn active_cue_at(&self, pts_us: u64) -> Option<&SubtitleCue> {
        if !self.enabled || self.cues.is_empty() {
            return None;
        }
        // Binary search for the first cue whose start_pts_us > pts_us; scan backwards for active.
        let upper = self.cues.partition_point(|c| c.start_pts_us <= pts_us);
        if upper == 0 {
            return None;
        }
        for cue in self.cues[..upper].iter().rev() {
            if cue.is_active_at(pts_us) {
                return Some(cue);
            }
        }
        None
    }
}

// ============================================================================
// Spatial 5.1 / 7.1 Audio Channel Mapping
// ============================================================================

/// Individual speaker channel identifier in standard SMPTE / ITU-R order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeakerChannel {
    FrontLeft,
    FrontRight,
    FrontCenter,
    Lfe,
    BackLeft,
    BackRight,
    SideLeft,
    SideRight,
}

impl SpeakerChannel {
    /// Standard channel bitmask position (WAVEFORMATEXTENSIBLE / HDMI InfoFrame order).
    #[inline]
    pub const fn bit(self) -> u32 {
        match self {
            Self::FrontLeft => 1 << 0,
            Self::FrontRight => 1 << 1,
            Self::FrontCenter => 1 << 2,
            Self::Lfe => 1 << 3,
            Self::BackLeft => 1 << 4,
            Self::BackRight => 1 << 5,
            Self::SideLeft => 1 << 6,
            Self::SideRight => 1 << 7,
        }
    }
}

/// Spatial audio channel layout bound to the Cinema pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpatialAudioLayout {
    Stereo,
    Surround51,
    Surround71,
}

impl SpatialAudioLayout {
    /// Maps a channel count (`2`, `6`, `8`) from `cinema_receiver`'s `SpatialDownmixer`
    /// into [`SpatialAudioLayout`].
    pub const fn from_channel_count(channels: usize) -> Self {
        match channels {
            8 => Self::Surround71,
            6 => Self::Surround51,
            _ => Self::Stereo,
        }
    }

    #[inline]
    pub const fn channel_count(self) -> u8 {
        match self {
            Self::Stereo => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }

    /// SMPTE / ITU-R speaker ordering for this layout.
    pub fn speakers(self) -> Vec<SpeakerChannel> {
        match self {
            Self::Stereo => vec![SpeakerChannel::FrontLeft, SpeakerChannel::FrontRight],
            Self::Surround51 => vec![
                SpeakerChannel::FrontLeft,
                SpeakerChannel::FrontRight,
                SpeakerChannel::FrontCenter,
                SpeakerChannel::Lfe,
                SpeakerChannel::BackLeft,
                SpeakerChannel::BackRight,
            ],
            Self::Surround71 => vec![
                SpeakerChannel::FrontLeft,
                SpeakerChannel::FrontRight,
                SpeakerChannel::FrontCenter,
                SpeakerChannel::Lfe,
                SpeakerChannel::BackLeft,
                SpeakerChannel::BackRight,
                SpeakerChannel::SideLeft,
                SpeakerChannel::SideRight,
            ],
        }
    }

    /// Combined channel bitmask for this layout.
    pub const fn channel_mask(self) -> u32 {
        match self {
            Self::Stereo => SpeakerChannel::FrontLeft.bit() | SpeakerChannel::FrontRight.bit(),
            Self::Surround51 => {
                SpeakerChannel::FrontLeft.bit()
                    | SpeakerChannel::FrontRight.bit()
                    | SpeakerChannel::FrontCenter.bit()
                    | SpeakerChannel::Lfe.bit()
                    | SpeakerChannel::BackLeft.bit()
                    | SpeakerChannel::BackRight.bit()
            }
            Self::Surround71 => {
                SpeakerChannel::FrontLeft.bit()
                    | SpeakerChannel::FrontRight.bit()
                    | SpeakerChannel::FrontCenter.bit()
                    | SpeakerChannel::Lfe.bit()
                    | SpeakerChannel::BackLeft.bit()
                    | SpeakerChannel::BackRight.bit()
                    | SpeakerChannel::SideLeft.bit()
                    | SpeakerChannel::SideRight.bit()
            }
        }
    }
}

/// Active spatial audio routing & channel map for the Cinema pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpatialAudioChannelMap {
    pub layout: SpatialAudioLayout,
    pub sample_rate_hz: u32,
    pub channel_count: u8,
    pub channel_mask: u32,
    pub speakers: Vec<SpeakerChannel>,
    /// True when 5.1/7.1 is downmixed to stereo headphones via Qupid's Woodworth binaural engine;
    /// false when passing discrete multichannel PCM/HDMI eARC straight through.
    pub binaural_downmix_active: bool,
    pub active_track_label: Option<String>,
}

impl SpatialAudioChannelMap {
    /// Builds the channel map from a hydrated [`QupidCinemaSession`].
    pub fn from_session(session: &QupidCinemaSession) -> Self {
        let cfg = session.spatial_downmixer().config();
        let layout = SpatialAudioLayout::from_channel_count(cfg.layout.channels());
        Self {
            layout,
            sample_rate_hz: cfg.sample_rate,
            channel_count: layout.channel_count(),
            channel_mask: layout.channel_mask(),
            speakers: layout.speakers(),
            binaural_downmix_active: matches!(
                layout,
                SpatialAudioLayout::Surround51 | SpatialAudioLayout::Surround71
            ),
            active_track_label: session.active_audio_track.clone(),
        }
    }
}

// ============================================================================
// Telemetry & Seamless Browser Handback
// ============================================================================

/// Live telemetry snapshot from [`QupidCinemaPipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CinemaTelemetry {
    pub frames_enqueued: u64,
    pub frames_presented: u64,
    pub frames_dropped_late: u64,
    pub frames_held_early: u64,
    pub hdr10_passthrough_frames: u64,
    pub hdr10_tonemapped_frames: u64,
    pub sdr_frames: u64,
    pub queue_depth: usize,
    pub queue_capacity: usize,
    pub queue_high_water_mark: usize,
    pub current_pts_us: u64,
    pub last_av_drift_us: i64,
    pub max_abs_av_drift_us: u64,
    pub refresh_hz: u32,
    pub active_tonemap_mode: Hdr10ToneMapMode,
    pub active_audio_channels: u8,
}

/// Seamless return-to-browser state reported when the user exits Qupid Cinema Mode
/// back to Kaleidoscope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaHandbackState {
    pub stream_url: String,
    /// Exact microsecond PTS at which Kaleidoscope should resume playback.
    pub return_to_browser_pts_us: u64,
    /// Millisecond equivalent (`return_to_browser_pts_us / 1_000`) for HTML5 `<video>`.
    pub return_to_browser_pos_ms: u64,
    pub playback_rate_milli: u32,
    pub paused: bool,
    pub active_subtitle_track: Option<String>,
    pub active_audio_track: Option<String>,
    pub security_origin: String,
    pub frames_presented_in_cinema: u64,
}

// ============================================================================
// Qupid 4K60 HDR10 Zero-Copy DMA-BUF Cinema Pipeline
// ============================================================================

/// End-to-end Qupid 4K60 HDR10 zero-copy DMA-BUF Cinema presentation pipeline.
#[derive(Clone, Debug)]
pub struct QupidCinemaPipeline {
    session: QupidCinemaSession,
    queue: CinemaFrameQueue,
    display: DisplayCapabilities,
    subtitles: SubtitleSyncState,
    audio_map: SpatialAudioChannelMap,
    late_drop_threshold_us: i64,
    paused: bool,
    /// Active media presentation clock in microseconds (initialized from `SXCH` `resume_pos_ms`).
    media_clock_pts_us: u64,
    /// Most recently presented frame's PTS in microseconds.
    last_presented_pts_us: Option<u64>,
    /// Last VSync wall-clock timestamp in microseconds for internal clock progression.
    last_vsync_wall_us: Option<u64>,
    active_tonemap_mode: Hdr10ToneMapMode,
    frames_presented: u64,
    frames_dropped_late: u64,
    frames_held_early: u64,
    hdr10_passthrough_frames: u64,
    hdr10_tonemapped_frames: u64,
    sdr_frames: u64,
    last_av_drift_us: i64,
    max_abs_av_drift_us: u64,
}

impl QupidCinemaPipeline {
    /// Decodes, security-verifies, and ingests raw `SXCH` v1 bytes from Kaleidoscope
    /// into a live 4K60 HDR10 DMA-BUF Cinema pipeline.
    pub fn ingest_sxch_bytes(
        sxch_bytes: &[u8],
        receiver_options: CinemaReceiverOptions,
        display: DisplayCapabilities,
        queue_capacity: usize,
    ) -> Result<Self, CinemaPipelineError> {
        let session = QupidCinemaSession::from_sxch_bytes(sxch_bytes, receiver_options)?;
        Self::from_cinema_session(session, display, queue_capacity)
    }

    /// Initializes the Cinema pipeline from an already-hydrated [`QupidCinemaSession`].
    pub fn from_cinema_session(
        session: QupidCinemaSession,
        display: DisplayCapabilities,
        queue_capacity: usize,
    ) -> Result<Self, CinemaPipelineError> {
        let queue = CinemaFrameQueue::new(queue_capacity)?;
        let initial_pts_us = session.current_pos_ms.saturating_mul(1_000);
        let subtitles = SubtitleSyncState::new(session.active_subtitle_track.clone());
        let audio_map = SpatialAudioChannelMap::from_session(&session);
        let initial_tonemap = if display.hdr10_supported {
            Hdr10ToneMapMode::Passthrough
        } else {
            display.sdr_fallback_mode
        };

        Ok(Self {
            session,
            queue,
            display,
            subtitles,
            audio_map,
            late_drop_threshold_us: DEFAULT_LATE_DROP_THRESHOLD_US,
            paused: false,
            media_clock_pts_us: initial_pts_us,
            last_presented_pts_us: None,
            last_vsync_wall_us: None,
            active_tonemap_mode: initial_tonemap,
            frames_presented: 0,
            frames_dropped_late: 0,
            frames_held_early: 0,
            hdr10_passthrough_frames: 0,
            hdr10_tonemapped_frames: 0,
            sdr_frames: 0,
            last_av_drift_us: 0,
            max_abs_av_drift_us: 0,
        })
    }

    /// Binds and enqueues a zero-copy DMA-BUF frame descriptor into the presentation ring.
    pub fn submit_dmabuf_frame(
        &mut self,
        frame: DmaBufFrameDescriptor,
    ) -> Result<(), CinemaPipelineError> {
        self.queue.enqueue(frame)
    }

    /// Updates output monitor capabilities (e.g. live HDR10 <-> SDR monitor hotplug or
    /// 60/120/240 Hz VRR mode switch).
    pub fn set_display_capabilities(&mut self, display: DisplayCapabilities) {
        self.display = display;
    }

    /// Configures the late-frame drop threshold in microseconds.
    pub fn set_late_drop_threshold_us(&mut self, threshold_us: i64) {
        self.late_drop_threshold_us = threshold_us.max(1_000);
    }

    /// Pauses or resumes presentation pacing.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.last_vsync_wall_us = None;
        }
    }

    #[inline]
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// Updates playback speed in thousandths (`1000` = `1.0x`), rejecting `0`.
    pub fn set_playback_rate_milli(&mut self, rate_milli: u32) -> Result<(), CinemaPipelineError> {
        if rate_milli == 0 {
            return Err(CinemaPipelineError::InvalidPlaybackRate);
        }
        self.session.set_playback_rate_milli(rate_milli)?;
        Ok(())
    }

    /// Seeks to `target_pts_us`, flushing any stale DMA-BUF descriptors from the ring
    /// and returning them for fence release.
    pub fn seek_pts_us(&mut self, target_pts_us: u64) -> Vec<DmaBufFrameDescriptor> {
        let flushed = self.queue.flush();
        let clamped_ms = self.session.seek_ms(target_pts_us / 1_000);
        // Preserve sub-millisecond precision if within stream bounds.
        let clamped_us = if clamped_ms == target_pts_us / 1_000 {
            target_pts_us
        } else {
            clamped_ms.saturating_mul(1_000)
        };
        self.media_clock_pts_us = clamped_us;
        self.last_presented_pts_us = None;
        self.last_vsync_wall_us = None;
        flushed
    }

    /// Loads timed subtitle cues synchronized to this Cinema session.
    pub fn load_subtitle_cues(&mut self, cues: Vec<SubtitleCue>) {
        self.subtitles.load_cues(cues);
    }

    /// Returns the subtitle cue active at the pipeline's current PTS, if any.
    pub fn active_subtitle_cue(&self) -> Option<&SubtitleCue> {
        self.subtitles.active_cue_at(self.return_to_browser_pts_us())
    }

    #[inline]
    pub fn subtitle_state(&self) -> &SubtitleSyncState {
        &self.subtitles
    }

    #[inline]
    pub fn subtitle_state_mut(&mut self) -> &mut SubtitleSyncState {
        &mut self.subtitles
    }

    #[inline]
    pub fn spatial_audio_map(&self) -> &SpatialAudioChannelMap {
        &self.audio_map
    }

    /// Toggles discrete multichannel passthrough vs. binaural headphone downmix.
    pub fn set_audio_passthrough(&mut self, passthrough: bool) {
        self.audio_map.binaural_downmix_active = !passthrough
            && matches!(
                self.audio_map.layout,
                SpatialAudioLayout::Surround51 | SpatialAudioLayout::Surround71
            );
    }

    #[inline]
    pub fn frame_queue(&self) -> &CinemaFrameQueue {
        &self.queue
    }

    #[inline]
    pub fn session(&self) -> &QupidCinemaSession {
        &self.session
    }

    /// Drives one 60 / 120 / 240 Hz VSync tick against the audio master clock (or
    /// monotonic internal clock when `audio_clock_pts_us` is `None`).
    pub fn step_vsync(
        &mut self,
        vsync_wall_us: u64,
        audio_clock_pts_us: Option<u64>,
    ) -> VSyncAction {
        if self.paused {
            return VSyncAction::Idle;
        }

        // 1. Advance media clock from audio master or rate-scaled VSync delta.
        if let Some(audio_pts) = audio_clock_pts_us {
            self.media_clock_pts_us = audio_pts;
            self.last_vsync_wall_us = Some(vsync_wall_us);
        } else {
            if let Some(prev_wall) = self.last_vsync_wall_us {
                let wall_delta = vsync_wall_us.saturating_sub(prev_wall);
                let scaled_delta = ((wall_delta as u128)
                    .saturating_mul(self.session.playback_rate_milli as u128)
                    / 1_000u128) as u64;
                self.media_clock_pts_us = self.media_clock_pts_us.saturating_add(scaled_delta);
            }
            self.last_vsync_wall_us = Some(vsync_wall_us);
        }
        self.session.current_pos_ms = self.media_clock_pts_us / 1_000;

        let head = match self.queue.peek() {
            Some(f) => *f,
            None => return VSyncAction::Idle,
        };

        let half_vblank_us = (self.display.refresh_rate.vblank_period_us() / 2) as i64;
        let drift_us = (head.pts_us as i64).saturating_sub(self.media_clock_pts_us as i64);

        // 2. Early frame: hold previous scanout surface (e.g. 4:1 cadence at 240 Hz).
        if drift_us > half_vblank_us {
            self.frames_held_early = self.frames_held_early.saturating_add(1);
            return VSyncAction::HoldEarly {
                next_pts_us: head.pts_us,
                wait_us: drift_us as u64,
            };
        }

        // 3. On-time frame: present directly from DMA-BUF.
        if drift_us >= -self.late_drop_threshold_us {
            let frame = self.queue.pop().unwrap();
            let tonemap = self.record_present(&frame, drift_us);
            return VSyncAction::Present {
                frame,
                tonemap,
                av_drift_us: drift_us,
            };
        }

        // 4. Late frame(s): drop all frames strictly behind the late threshold,
        //    then present the next on-time frame if one is ready.
        let mut dropped_count: u32 = 0;
        let mut last_drift = drift_us;
        while let Some(next) = self.queue.peek().copied() {
            let d = (next.pts_us as i64).saturating_sub(self.media_clock_pts_us as i64);
            if d < -self.late_drop_threshold_us {
                let _ = self.queue.pop();
                dropped_count = dropped_count.saturating_add(1);
                self.frames_dropped_late = self.frames_dropped_late.saturating_add(1);
                last_drift = d;
            } else if d <= half_vblank_us {
                let frame = self.queue.pop().unwrap();
                let tonemap = self.record_present(&frame, d);
                return VSyncAction::DropLate {
                    dropped_count,
                    presented: Some(frame),
                    tonemap: Some(tonemap),
                    av_drift_us: d,
                };
            } else {
                break;
            }
        }

        self.last_av_drift_us = last_drift;
        let abs_drift = last_drift.unsigned_abs();
        if abs_drift > self.max_abs_av_drift_us {
            self.max_abs_av_drift_us = abs_drift;
        }

        VSyncAction::DropLate {
            dropped_count,
            presented: None,
            tonemap: None,
            av_drift_us: last_drift,
        }
    }

    fn record_present(
        &mut self,
        frame: &DmaBufFrameDescriptor,
        drift_us: i64,
    ) -> Hdr10ToneMapMode {
        let tonemap = self.display.resolve_tonemap_mode(frame);
        self.active_tonemap_mode = tonemap;
        self.frames_presented = self.frames_presented.saturating_add(1);
        self.last_presented_pts_us = Some(frame.pts_us);
        self.last_av_drift_us = drift_us;
        let abs_drift = drift_us.unsigned_abs();
        if abs_drift > self.max_abs_av_drift_us {
            self.max_abs_av_drift_us = abs_drift;
        }

        match tonemap {
            Hdr10ToneMapMode::Passthrough => {
                self.hdr10_passthrough_frames = self.hdr10_passthrough_frames.saturating_add(1);
            }
            Hdr10ToneMapMode::Bt2390Eetf
            | Hdr10ToneMapMode::HableFilmic
            | Hdr10ToneMapMode::Reinhard => {
                self.hdr10_tonemapped_frames = self.hdr10_tonemapped_frames.saturating_add(1);
            }
            Hdr10ToneMapMode::SdrBypass => {
                self.sdr_frames = self.sdr_frames.saturating_add(1);
            }
        }

        tonemap
    }

    /// Exact microsecond PTS to hand back to Kaleidoscope if the user exits Cinema Mode.
    ///
    /// Uses the greater of the active media clock and the last presented frame PTS so
    /// the browser never rewinds behind the last frame the user actually saw.
    #[inline]
    pub fn return_to_browser_pts_us(&self) -> u64 {
        match self.last_presented_pts_us {
            Some(presented) => self.media_clock_pts_us.max(presented),
            None => self.media_clock_pts_us,
        }
    }

    /// Exits Cinema Mode, flushes remaining queued DMA-BUF handles for clean release,
    /// and returns the seamless [`CinemaHandbackState`] for Kaleidoscope.
    pub fn exit_to_browser(&mut self) -> (CinemaHandbackState, Vec<DmaBufFrameDescriptor>) {
        let return_pts_us = self.return_to_browser_pts_us();
        let flushed = self.queue.flush();
        self.paused = true;
        self.session.current_pos_ms = return_pts_us / 1_000;

        let handback = CinemaHandbackState {
            stream_url: self.session.stream_url.clone(),
            return_to_browser_pts_us: return_pts_us,
            return_to_browser_pos_ms: return_pts_us / 1_000,
            playback_rate_milli: self.session.playback_rate_milli,
            paused: self.paused,
            active_subtitle_track: self.subtitles.track_name.clone(),
            active_audio_track: self.audio_map.active_track_label.clone(),
            security_origin: self.session.security_scope.origin.clone(),
            frames_presented_in_cinema: self.frames_presented,
        };
        (handback, flushed)
    }

    /// Returns a point-in-time [`CinemaTelemetry`] snapshot.
    pub fn telemetry(&self) -> CinemaTelemetry {
        CinemaTelemetry {
            frames_enqueued: self.queue.total_enqueued(),
            frames_presented: self.frames_presented,
            frames_dropped_late: self.frames_dropped_late,
            frames_held_early: self.frames_held_early,
            hdr10_passthrough_frames: self.hdr10_passthrough_frames,
            hdr10_tonemapped_frames: self.hdr10_tonemapped_frames,
            sdr_frames: self.sdr_frames,
            queue_depth: self.queue.len(),
            queue_capacity: self.queue.capacity(),
            queue_high_water_mark: self.queue.high_water_mark(),
            current_pts_us: self.return_to_browser_pts_us(),
            last_av_drift_us: self.last_av_drift_us,
            max_abs_av_drift_us: self.max_abs_av_drift_us,
            refresh_hz: self.display.refresh_rate.hz(),
            active_tonemap_mode: self.active_tonemap_mode,
            active_audio_channels: self.audio_map.channel_count,
        }
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use cinema_receiver::{
        encode_sxch_v1, CinemaChapter, HandoffAbrVariant, HandoffSecurityScope, StreamFormat,
        SxchPacket,
    };

    fn make_sample_4k_sxch_bytes(audio_track: Option<&str>, codecs: &str, pos_ms: u64) -> Vec<u8> {
        let packet = SxchPacket {
            stream_url: String::from("https://cinema.sexos.example/master_4k60_hdr10.m3u8"),
            format: StreamFormat::Hls,
            title: String::from("Blade Runner 2049 — 4K60 HDR10"),
            position_ms: pos_ms,
            duration_ms: Some(9_840_000),
            playback_rate_milli: 1_000,
            abr_variant: Some(HandoffAbrVariant::new(
                401,
                UHD_4K_WIDTH,
                UHD_4K_HEIGHT,
                25_000_000,
                codecs,
            )),
            active_subtitle_track: Some(String::from("en-US-SDH")),
            active_audio_track: audio_track.map(String::from),
            chapters: vec![
                CinemaChapter::new("Prologue", 0),
                CinemaChapter::new("Baseline Test", 600_000),
            ],
            security_scope: HandoffSecurityScope {
                origin: String::from("https://cinema.sexos.example"),
                referrer: Some(String::from("https://cinema.sexos.example/watch/2049")),
                cookie_token: Some(String::from("sid=w36_cinema_token")),
            },
        };
        encode_sxch_v1(&packet).expect("valid SXCH packet should encode")
    }

    #[test]
    fn test_sxch_session_ingestion_and_corrupt_packet_rejection() {
        let bytes = make_sample_4k_sxch_bytes(
            Some("English 7.1 Atmos"),
            "hev1.2.4.L153.B0,ec-3",
            120_500,
        );
        let pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .expect("SXCH ingestion should succeed");

        assert_eq!(pipeline.return_to_browser_pts_us(), 120_500_000);
        assert_eq!(pipeline.session().title, "Blade Runner 2049 — 4K60 HDR10");
        assert_eq!(pipeline.spatial_audio_map().layout, SpatialAudioLayout::Surround71);
        assert_eq!(pipeline.spatial_audio_map().channel_count, 8);
        assert_eq!(
            pipeline.subtitle_state().track_name.as_deref(),
            Some("en-US-SDH")
        );
        assert!(pipeline.subtitle_state().enabled);

        // Corrupt the FNV-1a checksum byte and ensure ingestion rejects it.
        let mut corrupt = bytes.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xFF;
        let err = QupidCinemaPipeline::ingest_sxch_bytes(
            &corrupt,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap_err();
        assert!(matches!(err, CinemaPipelineError::Handoff(_)));
    }

    #[test]
    fn test_4k60_p010_frame_queue_bounds_and_stride_validation() {
        let mut queue = CinemaFrameQueue::new(2).expect("queue capacity 2 valid");
        let meta = Hdr10StaticMetadata::hdr10_standard_1000_nits();

        // 1. Valid 4K60 P010Hdr10 frame enqueues cleanly.
        let f1 = DmaBufFrameDescriptor::new_4k60_p010_hdr10(0x1001, 1, 0, meta);
        assert!(f1.is_hdr10());
        assert_eq!(f1.y_stride_bytes, 7_680);
        assert_eq!(f1.buffer_size_bytes, 24_883_200);
        assert!(queue.enqueue(f1).is_ok());

        // 2. Reject zero DMA-BUF handle.
        let mut bad_handle = f1;
        bad_handle.dmabuf_handle = 0;
        assert_eq!(
            queue.enqueue(bad_handle),
            Err(CinemaPipelineError::InvalidDmaBufHandle)
        );

        // 3. Reject odd width for 4:2:0 P010.
        let mut odd_width = f1;
        odd_width.width = 3_839;
        assert_eq!(
            queue.enqueue(odd_width),
            Err(CinemaPipelineError::InvalidDimensions {
                width: 3_839,
                height: 2_160,
            })
        );

        // 4. Reject primary stride smaller than width * 2.
        let mut bad_stride = f1;
        bad_stride.y_stride_bytes = 7_678;
        assert_eq!(
            queue.enqueue(bad_stride),
            Err(CinemaPipelineError::InvalidPrimaryStride {
                stride: 7_678,
                min_required: 7_680,
            })
        );

        // 5. Reject UV plane overlapping Y plane.
        let mut overlap_uv = f1;
        overlap_uv.uv_offset_bytes = 16_000_000;
        assert!(matches!(
            queue.enqueue(overlap_uv),
            Err(CinemaPipelineError::InvalidChromaLayout { .. })
        ));

        // 6. Reject undersized DMA-BUF backing buffer.
        let mut small_buf = f1;
        small_buf.buffer_size_bytes -= 1;
        assert_eq!(
            queue.enqueue(small_buf),
            Err(CinemaPipelineError::BufferTooSmall {
                actual: 24_883_199,
                required: 24_883_200,
            })
        );

        // 7. Fill ring to capacity (2) and verify QueueFull backpressure.
        let f2 = DmaBufFrameDescriptor::new_4k60_p010_hdr10(0x1002, 2, 16_667, meta);
        let f3 = DmaBufFrameDescriptor::new_4k60_p010_hdr10(0x1003, 3, 33_334, meta);
        assert!(queue.enqueue(f2).is_ok());
        assert!(queue.is_full());
        assert_eq!(
            queue.enqueue(f3),
            Err(CinemaPipelineError::QueueFull { capacity: 2 })
        );
        assert_eq!(queue.high_water_mark(), 2);

        // 8. FIFO dequeue order preserves exact zero-copy handles.
        assert_eq!(queue.pop().unwrap().dmabuf_handle, 0x1001);
        assert_eq!(queue.pop().unwrap().dmabuf_handle, 0x1002);
        assert!(queue.is_empty());
    }

    #[test]
    fn test_nv12_and_rgba8_descriptor_validation() {
        let mut queue = CinemaFrameQueue::new(4).unwrap();

        let nv12 = DmaBufFrameDescriptor {
            dmabuf_handle: 0x2001,
            frame_seq: 1,
            pts_us: 0,
            duration_us: FRAME_DURATION_60FPS_US,
            width: 1_920,
            height: 1_080,
            format: DmaBufPixelFormat::Nv12,
            y_stride_bytes: 1_920,
            uv_offset_bytes: 1_920 * 1_080,
            uv_stride_bytes: 1_920,
            buffer_size_bytes: (1_920 * 1_080 * 3 / 2) as u64,
            hdr10: None,
            modifier: 0,
        };
        assert!(!nv12.is_hdr10());
        assert_eq!(nv12.format.fourcc(), *b"NV12");
        assert!(queue.enqueue(nv12).is_ok());

        let rgba8 = DmaBufFrameDescriptor {
            dmabuf_handle: 0x2002,
            frame_seq: 2,
            pts_us: 16_667,
            duration_us: FRAME_DURATION_60FPS_US,
            width: 3_840,
            height: 2_160,
            format: DmaBufPixelFormat::Rgba8,
            y_stride_bytes: 3_840 * 4,
            uv_offset_bytes: 0,
            uv_stride_bytes: 0,
            buffer_size_bytes: (3_840 * 2_160 * 4) as u64,
            hdr10: None,
            modifier: 0,
        };
        assert_eq!(rgba8.format.plane_count(), 1);
        assert_eq!(rgba8.format.fourcc(), *b"AB24");
        assert!(queue.enqueue(rgba8).is_ok());

        // Misaligned RGBA8 stride (must be 4-byte aligned).
        let mut bad_rgba = rgba8;
        bad_rgba.y_stride_bytes = 3_840 * 4 + 2;
        bad_rgba.buffer_size_bytes += 2 * 2_160;
        assert!(matches!(
            queue.enqueue(bad_rgba),
            Err(CinemaPipelineError::InvalidPrimaryStride { .. })
        ));
    }

    #[test]
    fn test_240hz_vsync_av_sync_pacing_cadence_and_late_drop() {
        let bytes = make_sample_4k_sxch_bytes(Some("English 5.1"), "hev1,ac-3", 0);
        let mut pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();

        let meta = Hdr10StaticMetadata::hdr10_standard_1000_nits();
        for i in 0..4u64 {
            pipeline
                .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                    0x3000 + i,
                    i,
                    i * FRAME_DURATION_60FPS_US,
                    meta,
                ))
                .unwrap();
        }

        // At 240 Hz (4167 us vblank), 60 fps has exact 4:1 VBlank cadence:
        // VBlank 0 (t=0): Present frame 0 (pts=0).
        let a0 = pipeline.step_vsync(0, Some(0));
        assert!(matches!(
            a0,
            VSyncAction::Present {
                frame,
                tonemap: Hdr10ToneMapMode::Passthrough,
                av_drift_us: 0,
            } if frame.frame_seq == 0
        ));

        // VBlanks 1, 2, 3 (t=4167, 8334, 12501): frame 1 (pts=16667) is early -> HoldEarly!
        for k in 1..=3u64 {
            let t = k * VSyncRefreshRate::Hz240.vblank_period_us();
            let act = pipeline.step_vsync(t, Some(t));
            assert!(matches!(
                act,
                VSyncAction::HoldEarly {
                    next_pts_us: 16_667,
                    ..
                }
            ));
        }

        // VBlank 4 (t=16668): Present frame 1 (drift = -1 us).
        let a4 = pipeline.step_vsync(16_668, Some(16_668));
        assert!(matches!(
            a4,
            VSyncAction::Present {
                frame,
                tonemap: Hdr10ToneMapMode::Passthrough,
                av_drift_us: -1,
            } if frame.frame_seq == 1
        ));

        // Jump audio master clock forward to 50_000 us so frame 2 (33_334 us, drift=-16_666 us)
        // is strictly behind the late threshold (-12_500 us), while frame 3 (50_001 us) is on time.
        let a_drop = pipeline.step_vsync(50_000, Some(50_000));
        assert!(matches!(
            a_drop,
            VSyncAction::DropLate {
                dropped_count: 1,
                presented: Some(frame),
                tonemap: Some(Hdr10ToneMapMode::Passthrough),
                av_drift_us: 1,
            } if frame.frame_seq == 3
        ));

        let tel = pipeline.telemetry();
        assert_eq!(tel.frames_presented, 3);
        assert_eq!(tel.frames_held_early, 3);
        assert_eq!(tel.frames_dropped_late, 1);
        assert_eq!(tel.hdr10_passthrough_frames, 3);
        assert_eq!(tel.refresh_hz, 240);
    }

    #[test]
    fn test_hdr10_to_sdr_tonemap_fallback_on_sdr_monitor() {
        let bytes = make_sample_4k_sxch_bytes(None, "hev1", 0);
        let sdr_display = DisplayCapabilities::sdr_60hz();
        let mut pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            sdr_display,
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();

        let meta = Hdr10StaticMetadata::hdr10_master_4000_nits();
        let hdr_frame = DmaBufFrameDescriptor::new_4k60_p010_hdr10(0x4001, 1, 0, meta);
        pipeline.submit_dmabuf_frame(hdr_frame).unwrap();

        // On an SDR monitor, HDR10 P010 must NEVER passthrough raw PQ; it falls back to Bt2390Eetf.
        let act = pipeline.step_vsync(0, Some(0));
        assert!(matches!(
            act,
            VSyncAction::Present {
                tonemap: Hdr10ToneMapMode::Bt2390Eetf,
                ..
            }
        ));

        // Verify hotplugging to an HDR10 display switches immediately to Passthrough.
        pipeline.set_display_capabilities(DisplayCapabilities::hdr10_240hz());
        let hdr_frame2 = DmaBufFrameDescriptor::new_4k60_p010_hdr10(0x4002, 2, 16_667, meta);
        pipeline.submit_dmabuf_frame(hdr_frame2).unwrap();
        let act2 = pipeline.step_vsync(16_667, Some(16_667));
        assert!(matches!(
            act2,
            VSyncAction::Present {
                tonemap: Hdr10ToneMapMode::Passthrough,
                ..
            }
        ));

        let tel = pipeline.telemetry();
        assert_eq!(tel.hdr10_tonemapped_frames, 1);
        assert_eq!(tel.hdr10_passthrough_frames, 1);

        // Verify monotonic highlight compression across all three SDR tone-map curves.
        for mode in [
            Hdr10ToneMapMode::Bt2390Eetf,
            Hdr10ToneMapMode::HableFilmic,
            Hdr10ToneMapMode::Reinhard,
        ] {
            let dark = tonemap_nits_to_sdr_u8(20, 4_000, 203, mode);
            let mid = tonemap_nits_to_sdr_u8(203, 4_000, 203, mode);
            let spec = tonemap_nits_to_sdr_u8(1_000, 4_000, 203, mode);
            let peak = tonemap_nits_to_sdr_u8(4_000, 4_000, 203, mode);
            assert!(dark < mid && mid <= spec && spec <= peak);
            assert!(peak >= 240);
        }
    }

    #[test]
    fn test_subtitle_cue_matching_at_active_pts() {
        let bytes = make_sample_4k_sxch_bytes(None, "hev1", 10_000);
        let mut pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();

        // Load cues intentionally out of order + one invalid zero-duration cue.
        pipeline.load_subtitle_cues(vec![
            SubtitleCue::new(2, 15_000_000, 18_500_000, "Interlinked."),
            SubtitleCue::new(1, 10_000_000, 14_000_000, "Cells."),
            SubtitleCue::new(99, 12_000_000, 12_000_000, "invalid zero duration"),
        ]);
        assert_eq!(pipeline.subtitle_state().cue_count(), 2);

        // Active at initial resume PTS = 10_000_000 us (inclusive start).
        assert_eq!(
            pipeline.active_subtitle_cue().map(|c| c.text.as_str()),
            Some("Cells.")
        );

        // At exclusive end boundary 14_000_000 us -> silent gap between cues.
        let _ = pipeline.seek_pts_us(14_000_000);
        assert!(pipeline.active_subtitle_cue().is_none());

        // Inside cue 2 at 16_250_000 us.
        let _ = pipeline.seek_pts_us(16_250_000);
        assert_eq!(
            pipeline.active_subtitle_cue().map(|c| c.text.as_str()),
            Some("Interlinked.")
        );

        // Disabling subtitles hides active cue without dropping loaded cues.
        pipeline.subtitle_state_mut().set_enabled(false);
        assert!(pipeline.active_subtitle_cue().is_none());
        assert_eq!(pipeline.subtitle_state().cue_count(), 2);
    }

    #[test]
    fn test_spatial_51_and_71_audio_channel_mapping() {
        // 5.1 surround inferred from SXCH track + codecs.
        let bytes_51 = make_sample_4k_sxch_bytes(Some("English 5.1 Surround"), "hev1,ac-3", 0);
        let mut pipe_51 = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes_51,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();
        let map51 = pipe_51.spatial_audio_map();
        assert_eq!(map51.layout, SpatialAudioLayout::Surround51);
        assert_eq!(map51.channel_count, 6);
        assert_eq!(map51.channel_mask, 0x3F);
        assert_eq!(map51.speakers[3], SpeakerChannel::Lfe);
        assert!(map51.binaural_downmix_active);

        // Switching to HDMI eARC multichannel passthrough disables binaural downmix.
        pipe_51.set_audio_passthrough(true);
        assert!(!pipe_51.spatial_audio_map().binaural_downmix_active);

        // 7.1 surround inferred from SXCH track.
        let bytes_71 = make_sample_4k_sxch_bytes(Some("English 7.1 TrueHD"), "hev1,mlpa", 0);
        let pipe_71 = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes_71,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();
        let map71 = pipe_71.spatial_audio_map();
        assert_eq!(map71.layout, SpatialAudioLayout::Surround71);
        assert_eq!(map71.channel_count, 8);
        assert_eq!(map71.channel_mask, 0xFF);
        assert_eq!(map71.speakers[6], SpeakerChannel::SideLeft);
        assert_eq!(map71.speakers[7], SpeakerChannel::SideRight);
    }

    #[test]
    fn test_seamless_handback_pts_reporting_and_queue_flush() {
        let bytes = make_sample_4k_sxch_bytes(Some("English 5.1"), "hev1,ac-3", 45_000);
        let mut pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();

        let meta = Hdr10StaticMetadata::hdr10_standard_1000_nits();
        pipeline
            .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                0x5001,
                1,
                45_000_000,
                meta,
            ))
            .unwrap();
        pipeline
            .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                0x5002,
                2,
                45_016_667,
                meta,
            ))
            .unwrap();
        pipeline
            .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                0x5003,
                3,
                45_033_334,
                meta,
            ))
            .unwrap();

        // Present first two frames via monotonic internal clock (no external audio clock).
        let _ = pipeline.step_vsync(1_000_000, None); // presents 45_000_000
        let _ = pipeline.step_vsync(1_016_667, None); // presents 45_016_667

        assert_eq!(pipeline.return_to_browser_pts_us(), 45_016_667);

        // User exits Cinema Mode back to Kaleidoscope: remaining queued frame is flushed
        // for fence release and exact handback PTS is reported.
        let (handback, flushed) = pipeline.exit_to_browser();
        assert_eq!(handback.return_to_browser_pts_us, 45_016_667);
        assert_eq!(handback.return_to_browser_pos_ms, 45_016);
        assert_eq!(handback.frames_presented_in_cinema, 2);
        assert_eq!(
            handback.stream_url,
            "https://cinema.sexos.example/master_4k60_hdr10.m3u8"
        );
        assert_eq!(handback.security_origin, "https://cinema.sexos.example");
        assert_eq!(handback.active_subtitle_track.as_deref(), Some("en-US-SDH"));
        assert_eq!(handback.active_audio_track.as_deref(), Some("English 5.1"));
        assert!(handback.paused);

        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].dmabuf_handle, 0x5003);
        assert!(pipeline.frame_queue().is_empty());
    }

    #[test]
    fn test_playback_rate_scaling_and_pause_idle() {
        let bytes = make_sample_4k_sxch_bytes(None, "hev1", 0);
        let mut pipeline = QupidCinemaPipeline::ingest_sxch_bytes(
            &bytes,
            CinemaReceiverOptions::default(),
            DisplayCapabilities::hdr10_240hz(),
            DEFAULT_FRAME_QUEUE_CAPACITY,
        )
        .unwrap();

        assert_eq!(
            pipeline.set_playback_rate_milli(0),
            Err(CinemaPipelineError::InvalidPlaybackRate)
        );
        pipeline.set_playback_rate_milli(2_000).unwrap(); // 2.0x speed

        let meta = Hdr10StaticMetadata::hdr10_standard_1000_nits();
        pipeline
            .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                0x6001, 1, 0, meta,
            ))
            .unwrap();
        pipeline
            .submit_dmabuf_frame(DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                0x6002, 2, 16_667, meta,
            ))
            .unwrap();

        // First tick presents frame 1 at pts=0.
        assert!(matches!(
            pipeline.step_vsync(100_000, None),
            VSyncAction::Present { .. }
        ));

        // Pause returns Idle without advancing clock or popping frame 2.
        pipeline.set_paused(true);
        assert_eq!(pipeline.step_vsync(108_334, None), VSyncAction::Idle);
        assert_eq!(pipeline.frame_queue().len(), 1);

        // Resume at wall=200_000, then advance 8_334 us wall -> 16_668 us media at 2.0x!
        pipeline.set_paused(false);
        assert!(matches!(
            pipeline.step_vsync(200_000, None),
            VSyncAction::HoldEarly { .. }
        ));
        assert!(matches!(
            pipeline.step_vsync(208_334, None),
            VSyncAction::Present { frame, .. } if frame.frame_seq == 2
        ));
    }
}
