// SPDX-License-Identifier: GPL-3.0-only
//! Zero-Copy `SexDisplay` WebGPU / WebGL2 / VideoFrame Surface Swapchain Bridge.
//!
//! Pure integer / fixed-point math (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`),
//! designed for SexOS `x86_64-sex.json` (`+soft-float`).
//!
//! Features:
//! - Triple-buffered zero-copy SHM / DMA-BUF surface swapchain
//!   (`acquire_back_buffer`, `present_with_fence`, `retire_front_buffer`).
//! - Damage-rect tracking with strict clipping to surface bounds and overflow collapse.
//! - VRR 60 / 120 / 240 Hz frame-deadline pacing with pure-integer EWMA telemetry.
//! - HDR10 static metadata (`max_cll`, `max_fall`, `bt2020_pq`) validation and pass-through.
//! - Strict buffer bounds, 256-byte stride alignment, 4:2:0 planar layout validation,
//!   per-client surface quota (`MAX_SURFACES_PER_CLIENT`), and monotonic fence enforcement.

#![forbid(unsafe_code)]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// Number of buffer slots per triple-buffered swapchain surface.
pub const TRIPLE_BUFFER_SLOTS: usize = 3;

/// Default maximum number of active swapchain surfaces allowed per client.
pub const MAX_SURFACES_PER_CLIENT: usize = 16;

/// Maximum supported surface width in pixels.
pub const MAX_SURFACE_WIDTH: u32 = 16_384;

/// Maximum supported surface height in pixels.
pub const MAX_SURFACE_HEIGHT: u32 = 16_384;

/// Required scanout row stride alignment in bytes (256-byte GPU/DMA-BUF alignment).
pub const STRIDE_ALIGNMENT_BYTES: u32 = 256;

/// Maximum number of individual damage rectangles stored per presented frame.
pub const MAX_DAMAGE_RECTS: usize = 16;

/// Maximum SMPTE ST.2084 / HDR10 peak luminance in nits.
pub const MAX_HDR10_LUMINANCE_NITS: u16 = 10_000;

/// Supported pixel / video surface formats for zero-copy swapchains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SurfaceFormat {
    /// 8-bit per channel BGRA sRGB (4 bytes/pixel, WebGPU / WebGL2 default).
    Bgra8UnormSrgb = 0,
    /// 16-bit half-float RGBA (8 bytes/pixel, linear / extended HDR WebGPU canvas).
    Rgba16Float = 1,
    /// 8-bit 4:2:0 semi-planar YUV (VideoFrame SDR: Y plane + half-height interleaved UV).
    Nv12 = 2,
    /// 10-bit (in 16-bit words) 4:2:0 semi-planar YUV (VideoFrame HDR10 PQ / BT.2020).
    P010Hdr10 = 3,
}

impl SurfaceFormat {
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

    /// Returns `true` if the format can carry HDR10 static metadata.
    #[inline]
    pub const fn supports_hdr10(self) -> bool {
        matches!(self, Self::Rgba16Float | Self::P010Hdr10)
    }

    /// Computes the minimum 256-byte aligned row stride for `width` pixels.
    #[inline]
    pub const fn min_aligned_stride_bytes(self, width: u32) -> Option<u32> {
        let raw = match width.checked_mul(self.bytes_per_pixel_plane0()) {
            Some(v) => v,
            None => return None,
        };
        let mask = STRIDE_ALIGNMENT_BYTES - 1;
        match raw.checked_add(mask) {
            Some(v) => Some(v & !mask),
            None => None,
        }
    }

    /// Computes the minimum required buffer size in bytes for `height` and `stride_bytes`.
    #[inline]
    pub const fn required_buffer_bytes(self, height: u32, stride_bytes: u32) -> Option<u64> {
        let stride = stride_bytes as u64;
        let h = height as u64;
        let plane0 = match stride.checked_mul(h) {
            Some(v) => v,
            None => return None,
        };
        if self.is_planar_yuv_420() {
            let uv_rows = h / 2;
            let plane1 = match stride.checked_mul(uv_rows) {
                Some(v) => v,
                None => return None,
            };
            plane0.checked_add(plane1)
        } else {
            Some(plane0)
        }
    }
}

/// Producer API driving a swapchain surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SurfaceProducerKind {
    /// WebGPU (`GPUCanvasContext`) zero-copy swapchain.
    WebGpu = 0,
    /// WebGL2 drawing buffer swapchain.
    WebGl2 = 1,
    /// Hardware-decoded `VideoFrame` / media pipeline swapchain.
    VideoFrame = 2,
}

/// Zero-copy backing memory descriptor for a swapchain buffer slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferBacking {
    /// Shared-memory region handle with byte offset and mapped capacity.
    Shm {
        handle_id: u64,
        offset_bytes: u64,
        size_bytes: u64,
    },
    /// DMA-BUF handle with DRM format modifier, byte offset, and capacity.
    DmaBuf {
        fd_id: u64,
        modifier: u64,
        offset_bytes: u64,
        size_bytes: u64,
    },
}

impl BufferBacking {
    /// Returns the total usable byte capacity of this backing buffer.
    #[inline]
    pub const fn size_bytes(self) -> u64 {
        match self {
            Self::Shm { size_bytes, .. } | Self::DmaBuf { size_bytes, .. } => size_bytes,
        }
    }

    /// Returns the byte offset within the underlying allocation.
    #[inline]
    pub const fn offset_bytes(self) -> u64 {
        match self {
            Self::Shm { offset_bytes, .. } | Self::DmaBuf { offset_bytes, .. } => offset_bytes,
        }
    }

    /// Returns the underlying handle or file descriptor identifier.
    #[inline]
    pub const fn handle_id(self) -> u64 {
        match self {
            Self::Shm { handle_id, .. } => handle_id,
            Self::DmaBuf { fd_id, .. } => fd_id,
        }
    }

    /// Returns a kind tag (`0` for SHM, `1` for DMA-BUF) for uniqueness checks.
    #[inline]
    const fn kind_tag(self) -> u8 {
        match self {
            Self::Shm { .. } => 0,
            Self::DmaBuf { .. } => 1,
        }
    }
}

/// Axis-aligned damage rectangle in surface pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl DamageRect {
    /// Constructs a new damage rectangle.
    #[inline]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Constructs a full-surface damage rectangle `[0..width) x [0..height)`.
    #[inline]
    pub const fn full_surface(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// Clips this rectangle to `[0..surface_width) x [0..surface_height)`.
    /// Returns `None` if the clipped region is empty.
    #[inline]
    pub fn clip_to_bounds(self, surface_width: u32, surface_height: u32) -> Option<Self> {
        if self.width == 0 || self.height == 0 || surface_width == 0 || surface_height == 0 {
            return None;
        }
        let x0 = (self.x as i64).max(0);
        let y0 = (self.y as i64).max(0);
        let x1 = (self.x as i64)
            .saturating_add(self.width as i64)
            .min(surface_width as i64);
        let y1 = (self.y as i64)
            .saturating_add(self.height as i64)
            .min(surface_height as i64);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    /// Returns the bounding union of two already-clipped non-empty rectangles.
    #[inline]
    fn union_clipped(self, other: Self) -> Self {
        let x0 = (self.x as i64).min(other.x as i64);
        let y0 = (self.y as i64).min(other.y as i64);
        let x1 = ((self.x as i64) + (self.width as i64))
            .max((other.x as i64) + (other.width as i64));
        let y1 = ((self.y as i64) + (self.height as i64))
            .max((other.y as i64) + (other.height as i64));
        Self {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        }
    }

    /// Area in pixels.
    #[inline]
    pub const fn area_pixels(self) -> u64 {
        (self.width as u64) * (self.height as u64)
    }
}

/// HDR10 static metadata pass-through payload (SMPTE ST.2086 / CTA-861.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hdr10Metadata {
    /// Maximum Content Light Level in nits (`1..=10_000`).
    pub max_cll: u16,
    /// Maximum Frame-Average Light Level in nits (`1..=max_cll`).
    pub max_fall: u16,
    /// `true` when content uses BT.2020 primaries with SMPTE ST.2084 PQ EOTF.
    pub bt2020_pq: bool,
    /// Optional mastering display peak luminance in nits (`0` = unspecified, else `1..=10_000`).
    pub mastering_max_nits: u16,
    /// Optional mastering display minimum luminance in 0.0001-nit units (e.g. `50` = 0.005 nits).
    pub mastering_min_ten_thousandths: u32,
}

impl Hdr10Metadata {
    /// Standard HDR10 metadata constructor with mastering defaults.
    #[inline]
    pub const fn new(max_cll: u16, max_fall: u16, bt2020_pq: bool) -> Self {
        Self {
            max_cll,
            max_fall,
            bt2020_pq,
            mastering_max_nits: max_cll,
            mastering_min_ten_thousandths: 50,
        }
    }

    /// Validates this metadata against the target surface pixel format.
    pub fn validate_for_format(self, format: SurfaceFormat) -> Result<(), SwapchainError> {
        if !format.supports_hdr10() {
            return Err(SwapchainError::HdrMetadataUnsupportedFormat);
        }
        if self.max_cll == 0 || self.max_cll > MAX_HDR10_LUMINANCE_NITS {
            return Err(SwapchainError::InvalidHdr10Metadata);
        }
        if self.max_fall == 0 || self.max_fall > self.max_cll {
            return Err(SwapchainError::InvalidHdr10Metadata);
        }
        if self.mastering_max_nits > MAX_HDR10_LUMINANCE_NITS {
            return Err(SwapchainError::InvalidHdr10Metadata);
        }
        if format == SurfaceFormat::P010Hdr10 && !self.bt2020_pq {
            return Err(SwapchainError::InvalidHdr10Metadata);
        }
        Ok(())
    }
}

/// Strictly monotonic per-surface synchronization fence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SyncFence {
    /// Strictly increasing fence sequence number (`>= 1`).
    pub seq: u64,
    /// Producer submission timestamp in microseconds.
    pub submitted_us: u64,
}

impl SyncFence {
    /// Constructs a new synchronization fence.
    #[inline]
    pub const fn new(seq: u64, submitted_us: u64) -> Self {
        Self { seq, submitted_us }
    }
}

/// Supported VRR target refresh tiers for swapchain deadline pacing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum VrrTargetRate {
    Hz60 = 60,
    Hz120 = 120,
    Hz240 = 240,
}

impl VrrTargetRate {
    /// Target refresh rate in Hz.
    #[inline]
    pub const fn hz(self) -> u32 {
        self as u32
    }

    /// Target frame scanout interval in microseconds (`round(1_000_000 / hz)`).
    #[inline]
    pub const fn frame_interval_us(self) -> u32 {
        let hz = self as u32;
        (1_000_000 + hz / 2) / hz
    }

    /// Maps a numeric refresh rate to a supported VRR tier.
    #[inline]
    pub const fn from_hz(hz: u32) -> Option<Self> {
        match hz {
            60 => Some(Self::Hz60),
            120 => Some(Self::Hz120),
            240 => Some(Self::Hz240),
            _ => None,
        }
    }
}

/// Pure-integer VRR frame-deadline pacing telemetry for a swapchain surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrrPacingTelemetry {
    pub target_rate: VrrTargetRate,
    pub target_interval_us: u32,
    pub ewma_frametime_us: u32,
    pub last_present_us: u64,
    pub next_deadline_us: u64,
    pub total_presents: u64,
    pub on_time_presents: u64,
    pub missed_deadlines: u64,
    /// Achieved effective refresh rate in millihertz (e.g. `240_000` = 240.000 Hz).
    pub effective_mhz: u32,
}

impl VrrPacingTelemetry {
    /// Creates initial VRR pacing telemetry for the given target refresh rate.
    #[inline]
    pub const fn new(target_rate: VrrTargetRate) -> Self {
        let interval = target_rate.frame_interval_us();
        Self {
            target_rate,
            target_interval_us: interval,
            ewma_frametime_us: interval,
            last_present_us: 0,
            next_deadline_us: 0,
            total_presents: 0,
            on_time_presents: 0,
            missed_deadlines: 0,
            effective_mhz: target_rate.hz() * 1_000,
        }
    }

    /// Updates the target VRR refresh tier.
    #[inline]
    pub fn set_target_rate(&mut self, target_rate: VrrTargetRate) {
        self.target_rate = target_rate;
        self.target_interval_us = target_rate.frame_interval_us();
        if self.total_presents > 0 {
            self.next_deadline_us = self
                .last_present_us
                .saturating_add(self.target_interval_us as u64);
        }
    }

    /// Records a present timestamp and computes updated deadline & EWMA telemetry.
    pub fn record_present(&mut self, submitted_us: u64) {
        if self.total_presents == 0 {
            self.total_presents = 1;
            self.on_time_presents = 1;
            self.last_present_us = submitted_us;
            self.ewma_frametime_us = self.target_interval_us;
            self.next_deadline_us = submitted_us.saturating_add(self.target_interval_us as u64);
            self.effective_mhz = Self::interval_to_mhz(self.ewma_frametime_us);
            return;
        }

        let delta_us = submitted_us.saturating_sub(self.last_present_us);
        let clamped_delta = if delta_us > 1_000_000 {
            1_000_000u32
        } else {
            (delta_us as u32).max(1)
        };

        if submitted_us > self.next_deadline_us {
            self.missed_deadlines = self.missed_deadlines.saturating_add(1);
        } else {
            self.on_time_presents = self.on_time_presents.saturating_add(1);
        }

        // Pure integer EWMA with alpha = 1/4: (3 * ewma + sample + 2) / 4.
        let weighted = (self.ewma_frametime_us as u64)
            .saturating_mul(3)
            .saturating_add(clamped_delta as u64)
            .saturating_add(2)
            / 4;
        self.ewma_frametime_us = (weighted as u32).max(1);
        self.last_present_us = submitted_us;
        self.next_deadline_us = submitted_us.saturating_add(self.target_interval_us as u64);
        self.total_presents = self.total_presents.saturating_add(1);
        self.effective_mhz = Self::interval_to_mhz(self.ewma_frametime_us);
    }

    #[inline]
    const fn interval_to_mhz(interval_us: u32) -> u32 {
        let denom = if interval_us == 0 {
            1u64
        } else {
            interval_us as u64
        };
        ((1_000_000_000u64 + denom / 2) / denom) as u32
    }
}

/// Lifecycle state of an individual swapchain buffer slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotState {
    /// Never acquired yet; ready for acquisition.
    Free = 0,
    /// Acquired by producer for rendering; ready for `present_with_fence`.
    Acquired = 1,
    /// Presented with a fence and queued for scanout behind the front buffer.
    Presented = 2,
    /// Currently latched as the active front scanout buffer.
    FrontScanout = 3,
    /// Retired from front scanout; cannot be presented again until re-acquired.
    Retired = 4,
}

/// Single buffer slot inside a triple-buffered swapchain surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceBufferSlot {
    pub index: usize,
    pub state: SlotState,
    pub backing: BufferBacking,
    pub stride_bytes: u32,
    pub last_fence: Option<SyncFence>,
    pub damage_rects: Vec<DamageRect>,
    pub hdr10: Option<Hdr10Metadata>,
    pub acquire_count: u64,
    pub present_count: u64,
    pub retire_count: u64,
}

impl SurfaceBufferSlot {
    fn new(index: usize, backing: BufferBacking, stride_bytes: u32, hdr10: Option<Hdr10Metadata>) -> Self {
        Self {
            index,
            state: SlotState::Free,
            backing,
            stride_bytes,
            last_fence: None,
            damage_rects: Vec::new(),
            hdr10,
            acquire_count: 0,
            present_count: 0,
            retire_count: 0,
        }
    }
}

/// Creation configuration for a [`SwapchainSurface`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapchainSurfaceConfig {
    pub client_id: u32,
    pub producer: SurfaceProducerKind,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: SurfaceFormat,
    pub vrr_target: VrrTargetRate,
    pub hdr10: Option<Hdr10Metadata>,
}

/// Receipt returned by [`SwapchainSurface::present_with_fence`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentReceipt {
    pub slot_index: usize,
    pub fence: SyncFence,
    pub latched_as_front: bool,
    pub clipped_damage_count: usize,
    pub damaged_pixels: u64,
    pub hdr10: Option<Hdr10Metadata>,
    pub vrr_telemetry: VrrPacingTelemetry,
}

/// Summary returned by [`SwapchainSurface::retire_front_buffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetiredSlot {
    pub retired_slot_index: usize,
    pub retired_fence: Option<SyncFence>,
    pub promoted_front_slot: Option<usize>,
}

/// Error conditions enforced by the swapchain bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapchainError {
    /// Surface width or height is zero or exceeds `MAX_SURFACE_WIDTH` / `MAX_SURFACE_HEIGHT`.
    InvalidDimensions,
    /// 4:2:0 semi-planar format (`Nv12`, `P010Hdr10`) requires even width and height.
    InvalidSubsampledDimensions,
    /// Row stride is zero or not aligned to `STRIDE_ALIGNMENT_BYTES` (256 bytes).
    UnalignedStride,
    /// Row stride is smaller than `width * bytes_per_pixel_plane0`.
    StrideTooSmall,
    /// Arithmetic overflow computing required buffer bounds.
    BufferBoundsExceeded,
    /// Backing SHM or DMA-BUF capacity is smaller than required for format, stride, and height.
    BufferTooSmall,
    /// Two slots in the same swapchain share the exact same backing handle and offset.
    DuplicateBufferBacking,
    /// HDR10 metadata supplied for a format that does not support HDR10 (`Bgra8UnormSrgb`, `Nv12`).
    HdrMetadataUnsupportedFormat,
    /// HDR10 metadata fields are out of valid SMPTE ST.2084 / CTA-861.3 bounds, or `P010Hdr10` lacks `bt2020_pq`.
    InvalidHdr10Metadata,
    /// Client has reached `MAX_SURFACES_PER_CLIENT`.
    ClientQuotaExceeded { client_id: u32, limit: usize },
    /// Referenced surface ID does not exist in the registry.
    UnknownSurface(u64),
    /// Referenced slot index is outside `0..TRIPLE_BUFFER_SLOTS`.
    InvalidSlotIndex(usize),
    /// All triple-buffer slots are currently acquired, queued, or latched on scanout.
    NoFreeBufferSlot,
    /// Attempted to present a slot that has never been acquired (`SlotState::Free`).
    SlotNotAcquired(usize),
    /// Attempted to double-present a slot already in `Presented` or `FrontScanout` state.
    SlotAlreadyPresented(usize),
    /// Attempted to present a slot in `Retired` state without re-acquiring it first.
    SlotAlreadyRetired(usize),
    /// Fence sequence number `0` is reserved and invalid.
    InvalidFenceSequence,
    /// Fence sequence number is not strictly greater than the last accepted fence.
    NonMonotonicFence { attempted: u64, last_accepted: u64 },
    /// Fence timestamp moved backwards relative to the last accepted present.
    NonMonotonicTimestamp { attempted_us: u64, last_us: u64 },
    /// No active front buffer is latched to retire.
    NoFrontBufferToRetire,
}

/// Triple-buffered zero-copy swapchain surface owned by a client.
#[derive(Clone, Debug)]
pub struct SwapchainSurface {
    id: u64,
    config: SwapchainSurfaceConfig,
    slots: [SurfaceBufferSlot; TRIPLE_BUFFER_SLOTS],
    front_slot: Option<usize>,
    present_queue: VecDeque<usize>,
    next_acquire_cursor: usize,
    last_presented_fence: Option<SyncFence>,
    vrr: VrrPacingTelemetry,
}

impl SwapchainSurface {
    /// Creates and validates a new triple-buffered swapchain surface.
    pub fn new(
        id: u64,
        config: SwapchainSurfaceConfig,
        backings: [BufferBacking; TRIPLE_BUFFER_SLOTS],
    ) -> Result<Self, SwapchainError> {
        Self::validate_config_and_backings(&config, &backings)?;

        let slots = [
            SurfaceBufferSlot::new(0, backings[0], config.stride_bytes, config.hdr10),
            SurfaceBufferSlot::new(1, backings[1], config.stride_bytes, config.hdr10),
            SurfaceBufferSlot::new(2, backings[2], config.stride_bytes, config.hdr10),
        ];

        Ok(Self {
            id,
            config,
            slots,
            front_slot: None,
            present_queue: VecDeque::with_capacity(TRIPLE_BUFFER_SLOTS),
            next_acquire_cursor: 0,
            last_presented_fence: None,
            vrr: VrrPacingTelemetry::new(config.vrr_target),
        })
    }

    fn validate_config_and_backings(
        config: &SwapchainSurfaceConfig,
        backings: &[BufferBacking; TRIPLE_BUFFER_SLOTS],
    ) -> Result<(), SwapchainError> {
        if config.width == 0
            || config.height == 0
            || config.width > MAX_SURFACE_WIDTH
            || config.height > MAX_SURFACE_HEIGHT
        {
            return Err(SwapchainError::InvalidDimensions);
        }

        if config.format.is_planar_yuv_420() && (config.width % 2 != 0 || config.height % 2 != 0) {
            return Err(SwapchainError::InvalidSubsampledDimensions);
        }

        if config.stride_bytes == 0 || config.stride_bytes % STRIDE_ALIGNMENT_BYTES != 0 {
            return Err(SwapchainError::UnalignedStride);
        }

        let min_row_bytes = config
            .width
            .checked_mul(config.format.bytes_per_pixel_plane0())
            .ok_or(SwapchainError::BufferBoundsExceeded)?;
        if config.stride_bytes < min_row_bytes {
            return Err(SwapchainError::StrideTooSmall);
        }

        let required_bytes = config
            .format
            .required_buffer_bytes(config.height, config.stride_bytes)
            .ok_or(SwapchainError::BufferBoundsExceeded)?;

        for (i, backing) in backings.iter().enumerate() {
            if backing.size_bytes() < required_bytes {
                return Err(SwapchainError::BufferTooSmall);
            }
            if backing.offset_bytes().checked_add(required_bytes).is_none() {
                return Err(SwapchainError::BufferBoundsExceeded);
            }
            for other in &backings[..i] {
                if other.kind_tag() == backing.kind_tag()
                    && other.handle_id() == backing.handle_id()
                    && other.offset_bytes() < backing.offset_bytes() + required_bytes
                    && backing.offset_bytes() < other.offset_bytes() + required_bytes
                {
                    // Same buffer and the two slots' byte ranges intersect:
                    // a back buffer would share memory with the front.
                    return Err(SwapchainError::DuplicateBufferBacking);
                }
            }
        }

        match (config.format, config.hdr10) {
            (SurfaceFormat::P010Hdr10, None) => return Err(SwapchainError::InvalidHdr10Metadata),
            (_, Some(meta)) => meta.validate_for_format(config.format)?,
            (_, None) => {}
        }

        Ok(())
    }

    /// Unique surface ID assigned by the registry.
    #[inline]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Immutable surface configuration.
    #[inline]
    pub const fn config(&self) -> &SwapchainSurfaceConfig {
        &self.config
    }

    /// Read-only view of all three swapchain buffer slots.
    #[inline]
    pub fn slots(&self) -> &[SurfaceBufferSlot; TRIPLE_BUFFER_SLOTS] {
        &self.slots
    }

    /// Currently latched front scanout slot index, if any.
    #[inline]
    pub const fn front_slot_index(&self) -> Option<usize> {
        self.front_slot
    }

    /// Number of presented frames queued behind the current front buffer.
    #[inline]
    pub fn queued_present_count(&self) -> usize {
        self.present_queue.len()
    }

    /// Last accepted monotonic presentation fence.
    #[inline]
    pub const fn last_presented_fence(&self) -> Option<SyncFence> {
        self.last_presented_fence
    }

    /// Current VRR frame-deadline pacing telemetry.
    #[inline]
    pub const fn vrr_telemetry(&self) -> VrrPacingTelemetry {
        self.vrr
    }

    /// Dynamically switches the surface VRR target refresh rate (`60`, `120`, or `240` Hz).
    #[inline]
    pub fn set_vrr_target(&mut self, target: VrrTargetRate) {
        self.config.vrr_target = target;
        self.vrr.set_target_rate(target);
    }

    /// Acquires the next available back buffer slot (`Free` or `Retired`) for producer rendering.
    pub fn acquire_back_buffer(&mut self) -> Result<usize, SwapchainError> {
        // Prefer never-used Free slots first, then reclaim Retired slots in round-robin order.
        let mut candidate = None;
        for step in 0..TRIPLE_BUFFER_SLOTS {
            let idx = (self.next_acquire_cursor + step) % TRIPLE_BUFFER_SLOTS;
            if self.slots[idx].state == SlotState::Free {
                candidate = Some(idx);
                break;
            }
        }
        if candidate.is_none() {
            for step in 0..TRIPLE_BUFFER_SLOTS {
                let idx = (self.next_acquire_cursor + step) % TRIPLE_BUFFER_SLOTS;
                if self.slots[idx].state == SlotState::Retired {
                    candidate = Some(idx);
                    break;
                }
            }
        }

        let idx = candidate.ok_or(SwapchainError::NoFreeBufferSlot)?;
        let slot = &mut self.slots[idx];
        slot.state = SlotState::Acquired;
        slot.damage_rects.clear();
        slot.acquire_count = slot.acquire_count.saturating_add(1);
        self.next_acquire_cursor = (idx + 1) % TRIPLE_BUFFER_SLOTS;
        Ok(idx)
    }

    /// Presents an acquired back buffer slot with a monotonic sync fence, clipped damage rects,
    /// and optional HDR10 static metadata override.
    pub fn present_with_fence(
        &mut self,
        slot_index: usize,
        fence: SyncFence,
        damage: &[DamageRect],
        hdr10_override: Option<Hdr10Metadata>,
    ) -> Result<PresentReceipt, SwapchainError> {
        if slot_index >= TRIPLE_BUFFER_SLOTS {
            return Err(SwapchainError::InvalidSlotIndex(slot_index));
        }

        match self.slots[slot_index].state {
            SlotState::Acquired => {}
            SlotState::Free => return Err(SwapchainError::SlotNotAcquired(slot_index)),
            SlotState::Presented | SlotState::FrontScanout => {
                return Err(SwapchainError::SlotAlreadyPresented(slot_index));
            }
            SlotState::Retired => return Err(SwapchainError::SlotAlreadyRetired(slot_index)),
        }

        if fence.seq == 0 {
            return Err(SwapchainError::InvalidFenceSequence);
        }

        if let Some(last) = self.last_presented_fence {
            if fence.seq <= last.seq {
                return Err(SwapchainError::NonMonotonicFence {
                    attempted: fence.seq,
                    last_accepted: last.seq,
                });
            }
            if fence.submitted_us < last.submitted_us {
                return Err(SwapchainError::NonMonotonicTimestamp {
                    attempted_us: fence.submitted_us,
                    last_us: last.submitted_us,
                });
            }
        }

        let effective_hdr10 = match hdr10_override {
            Some(meta) => {
                meta.validate_for_format(self.config.format)?;
                Some(meta)
            }
            None => self.config.hdr10,
        };

        let clipped_damage = self.clip_damage_list(damage);
        let damaged_pixels = clipped_damage
            .iter()
            .fold(0u64, |acc, r| acc.saturating_add(r.area_pixels()));
        let clipped_damage_count = clipped_damage.len();

        self.vrr.record_present(fence.submitted_us);
        self.last_presented_fence = Some(fence);

        let latched_as_front = if self.front_slot.is_none() {
            self.front_slot = Some(slot_index);
            true
        } else {
            self.present_queue.push_back(slot_index);
            false
        };

        let slot = &mut self.slots[slot_index];
        slot.state = if latched_as_front {
            SlotState::FrontScanout
        } else {
            SlotState::Presented
        };
        slot.last_fence = Some(fence);
        slot.damage_rects = clipped_damage;
        slot.hdr10 = effective_hdr10;
        slot.present_count = slot.present_count.saturating_add(1);

        Ok(PresentReceipt {
            slot_index,
            fence,
            latched_as_front,
            clipped_damage_count,
            damaged_pixels,
            hdr10: effective_hdr10,
            vrr_telemetry: self.vrr,
        })
    }

    /// Retires the currently latched front scanout buffer and promotes the oldest queued
    /// presented slot (if any) to `FrontScanout`.
    pub fn retire_front_buffer(&mut self) -> Result<RetiredSlot, SwapchainError> {
        let front_idx = self
            .front_slot
            .take()
            .ok_or(SwapchainError::NoFrontBufferToRetire)?;

        let retired_fence = {
            let slot = &mut self.slots[front_idx];
            slot.state = SlotState::Retired;
            slot.retire_count = slot.retire_count.saturating_add(1);
            slot.last_fence
        };

        let promoted_front_slot = self.present_queue.pop_front();
        if let Some(next_idx) = promoted_front_slot {
            self.slots[next_idx].state = SlotState::FrontScanout;
            self.front_slot = Some(next_idx);
        }

        Ok(RetiredSlot {
            retired_slot_index: front_idx,
            retired_fence,
            promoted_front_slot,
        })
    }

    fn clip_damage_list(&self, damage: &[DamageRect]) -> Vec<DamageRect> {
        if damage.is_empty() {
            let mut full = Vec::with_capacity(1);
            full.push(DamageRect::full_surface(self.config.width, self.config.height));
            return full;
        }

        let mut clipped = Vec::new();
        for rect in damage {
            if let Some(c) = rect.clip_to_bounds(self.config.width, self.config.height) {
                clipped.push(c);
            }
        }

        if clipped.len() > MAX_DAMAGE_RECTS {
            let mut union = clipped[0];
            for r in &clipped[1..] {
                union = union.union_clipped(*r);
            }
            clipped.clear();
            clipped.push(union);
        }

        clipped
    }
}

/// Registry managing all active zero-copy swapchain surfaces with per-client quotas.
#[derive(Clone, Debug)]
pub struct SurfaceSwapchainRegistry {
    surfaces: BTreeMap<u64, SwapchainSurface>,
    client_counts: BTreeMap<u32, usize>,
    next_surface_id: u64,
    max_surfaces_per_client: usize,
}

impl Default for SurfaceSwapchainRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SurfaceSwapchainRegistry {
    /// Creates a registry with the default per-client quota (`MAX_SURFACES_PER_CLIENT`).
    pub fn new() -> Self {
        Self::with_client_quota(MAX_SURFACES_PER_CLIENT)
    }

    /// Creates a registry with a custom per-client surface quota.
    pub fn with_client_quota(max_surfaces_per_client: usize) -> Self {
        Self {
            surfaces: BTreeMap::new(),
            client_counts: BTreeMap::new(),
            next_surface_id: 1,
            max_surfaces_per_client,
        }
    }

    /// Registers a new validated triple-buffered swapchain surface for `config.client_id`.
    pub fn create_surface(
        &mut self,
        config: SwapchainSurfaceConfig,
        backings: [BufferBacking; TRIPLE_BUFFER_SLOTS],
    ) -> Result<u64, SwapchainError> {
        let current_count = self.client_counts.get(&config.client_id).copied().unwrap_or(0);
        if current_count >= self.max_surfaces_per_client {
            return Err(SwapchainError::ClientQuotaExceeded {
                client_id: config.client_id,
                limit: self.max_surfaces_per_client,
            });
        }

        let id = self.next_surface_id;
        let surface = SwapchainSurface::new(id, config, backings)?;
        self.next_surface_id = self.next_surface_id.saturating_add(1);
        self.surfaces.insert(id, surface);
        self.client_counts.insert(config.client_id, current_count + 1);
        Ok(id)
    }

    /// Destroys a swapchain surface and releases its per-client quota slot.
    pub fn destroy_surface(&mut self, surface_id: u64) -> Result<SwapchainSurface, SwapchainError> {
        let surface = self
            .surfaces
            .remove(&surface_id)
            .ok_or(SwapchainError::UnknownSurface(surface_id))?;
        let cid = surface.config().client_id;
        if let Some(count) = self.client_counts.get_mut(&cid) {
            if *count <= 1 {
                self.client_counts.remove(&cid);
            } else {
                *count -= 1;
            }
        }
        Ok(surface)
    }

    /// Looks up a surface by ID.
    #[inline]
    pub fn get(&self, surface_id: u64) -> Option<&SwapchainSurface> {
        self.surfaces.get(&surface_id)
    }

    /// Mutably looks up a surface by ID.
    #[inline]
    pub fn get_mut(&mut self, surface_id: u64) -> Option<&mut SwapchainSurface> {
        self.surfaces.get_mut(&surface_id)
    }

    /// Number of active surfaces owned by `client_id`.
    #[inline]
    pub fn client_surface_count(&self, client_id: u32) -> usize {
        self.client_counts.get(&client_id).copied().unwrap_or(0)
    }

    /// Total number of active swapchain surfaces across all clients.
    #[inline]
    pub fn total_surfaces(&self) -> usize {
        self.surfaces.len()
    }

    /// Acquires a back buffer slot on the specified surface.
    pub fn acquire_back_buffer(&mut self, surface_id: u64) -> Result<usize, SwapchainError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SwapchainError::UnknownSurface(surface_id))?;
        surface.acquire_back_buffer()
    }

    /// Presents an acquired slot on the specified surface.
    pub fn present_with_fence(
        &mut self,
        surface_id: u64,
        slot_index: usize,
        fence: SyncFence,
        damage: &[DamageRect],
        hdr10_override: Option<Hdr10Metadata>,
    ) -> Result<PresentReceipt, SwapchainError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SwapchainError::UnknownSurface(surface_id))?;
        surface.present_with_fence(slot_index, fence, damage, hdr10_override)
    }

    /// Retires the active front scanout buffer on the specified surface.
    pub fn retire_front_buffer(&mut self, surface_id: u64) -> Result<RetiredSlot, SwapchainError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SwapchainError::UnknownSurface(surface_id))?;
        surface.retire_front_buffer()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_dmabuf_backings(size_bytes: u64, base_fd: u64) -> [BufferBacking; TRIPLE_BUFFER_SLOTS] {
        [
            BufferBacking::DmaBuf {
                fd_id: base_fd,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
            BufferBacking::DmaBuf {
                fd_id: base_fd + 1,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
            BufferBacking::DmaBuf {
                fd_id: base_fd + 2,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
        ]
    }

    fn make_bgra_1080p_config(client_id: u32, vrr_target: VrrTargetRate) -> SwapchainSurfaceConfig {
        let stride = SurfaceFormat::Bgra8UnormSrgb
            .min_aligned_stride_bytes(1920)
            .unwrap();
        SwapchainSurfaceConfig {
            client_id,
            producer: SurfaceProducerKind::WebGpu,
            width: 1920,
            height: 1080,
            stride_bytes: stride,
            format: SurfaceFormat::Bgra8UnormSrgb,
            vrr_target,
            hdr10: None,
        }
    }

    #[test]
    fn triple_buffer_acquire_present_retire_cycle() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg = make_bgra_1080p_config(10, VrrTargetRate::Hz120);
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 100))
            .unwrap();

        // Acquire and present all 3 slots.
        let s0 = reg.acquire_back_buffer(sid).unwrap();
        let s1 = reg.acquire_back_buffer(sid).unwrap();
        let s2 = reg.acquire_back_buffer(sid).unwrap();
        assert_eq!([s0, s1, s2], [0, 1, 2]);
        assert_eq!(reg.acquire_back_buffer(sid), Err(SwapchainError::NoFreeBufferSlot));

        let r0 = reg
            .present_with_fence(sid, s0, SyncFence::new(1, 10_000), &[], None)
            .unwrap();
        assert!(r0.latched_as_front);
        let r1 = reg
            .present_with_fence(sid, s1, SyncFence::new(2, 18_333), &[], None)
            .unwrap();
        assert!(!r1.latched_as_front);
        let r2 = reg
            .present_with_fence(sid, s2, SyncFence::new(3, 26_666), &[], None)
            .unwrap();
        assert!(!r2.latched_as_front);

        // Still no free slots until front is retired.
        assert_eq!(reg.acquire_back_buffer(sid), Err(SwapchainError::NoFreeBufferSlot));

        // Retire slot 0 -> slot 1 promoted to front scanout.
        let ret0 = reg.retire_front_buffer(sid).unwrap();
        assert_eq!(ret0.retired_slot_index, 0);
        assert_eq!(ret0.retired_fence, Some(SyncFence::new(1, 10_000)));
        assert_eq!(ret0.promoted_front_slot, Some(1));
        assert_eq!(reg.get(sid).unwrap().slots()[0].state, SlotState::Retired);
        assert_eq!(reg.get(sid).unwrap().slots()[1].state, SlotState::FrontScanout);

        // Re-acquire recycles retired slot 0.
        let s0_again = reg.acquire_back_buffer(sid).unwrap();
        assert_eq!(s0_again, 0);
        assert_eq!(reg.get(sid).unwrap().slots()[0].acquire_count, 2);

        // Present recycled slot 0 and drain remaining front buffers.
        reg.present_with_fence(sid, s0_again, SyncFence::new(4, 35_000), &[], None)
            .unwrap();
        let ret1 = reg.retire_front_buffer(sid).unwrap();
        assert_eq!(ret1.retired_slot_index, 1);
        assert_eq!(ret1.promoted_front_slot, Some(2));
        let ret2 = reg.retire_front_buffer(sid).unwrap();
        assert_eq!(ret2.retired_slot_index, 2);
        assert_eq!(ret2.promoted_front_slot, Some(0));
    }

    #[test]
    fn fence_monotonicity_rejects_stale_and_zero_fences() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg = make_bgra_1080p_config(11, VrrTargetRate::Hz60);
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 200))
            .unwrap();

        let s0 = reg.acquire_back_buffer(sid).unwrap();
        // Fence seq 0 is invalid.
        assert_eq!(
            reg.present_with_fence(sid, s0, SyncFence::new(0, 1_000), &[], None),
            Err(SwapchainError::InvalidFenceSequence)
        );

        // Valid first present with seq 5 at t=20_000 us.
        reg.present_with_fence(sid, s0, SyncFence::new(5, 20_000), &[], None)
            .unwrap();

        let s1 = reg.acquire_back_buffer(sid).unwrap();
        // Equal seq rejected.
        assert_eq!(
            reg.present_with_fence(sid, s1, SyncFence::new(5, 36_667), &[], None),
            Err(SwapchainError::NonMonotonicFence {
                attempted: 5,
                last_accepted: 5
            })
        );
        // Regressed seq rejected.
        assert_eq!(
            reg.present_with_fence(sid, s1, SyncFence::new(3, 36_667), &[], None),
            Err(SwapchainError::NonMonotonicFence {
                attempted: 3,
                last_accepted: 5
            })
        );
        // Regressed timestamp rejected even with higher seq.
        assert_eq!(
            reg.present_with_fence(sid, s1, SyncFence::new(6, 19_999), &[], None),
            Err(SwapchainError::NonMonotonicTimestamp {
                attempted_us: 19_999,
                last_us: 20_000
            })
        );
        // Strictly higher seq & non-decreasing timestamp succeeds.
        reg.present_with_fence(sid, s1, SyncFence::new(6, 36_667), &[], None)
            .unwrap();
        assert_eq!(
            reg.get(sid).unwrap().last_presented_fence(),
            Some(SyncFence::new(6, 36_667))
        );
    }

    #[test]
    fn double_present_and_unacquired_or_retired_slot_refusal() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg = make_bgra_1080p_config(12, VrrTargetRate::Hz120);
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 300))
            .unwrap();

        // Presenting an unacquired (Free) slot must fail.
        assert_eq!(
            reg.present_with_fence(sid, 0, SyncFence::new(1, 1_000), &[], None),
            Err(SwapchainError::SlotNotAcquired(0))
        );

        let s0 = reg.acquire_back_buffer(sid).unwrap();
        reg.present_with_fence(sid, s0, SyncFence::new(1, 1_000), &[], None)
            .unwrap();

        // Double-presenting the FrontScanout slot must fail.
        assert_eq!(
            reg.present_with_fence(sid, s0, SyncFence::new(2, 9_333), &[], None),
            Err(SwapchainError::SlotAlreadyPresented(0))
        );

        // Double-presenting a queued Presented slot must also fail.
        let s1 = reg.acquire_back_buffer(sid).unwrap();
        reg.present_with_fence(sid, s1, SyncFence::new(2, 9_333), &[], None)
            .unwrap();
        assert_eq!(
            reg.present_with_fence(sid, s1, SyncFence::new(3, 17_666), &[], None),
            Err(SwapchainError::SlotAlreadyPresented(1))
        );

        // Retiring slot 0 puts it in Retired state; presenting it without re-acquiring must fail.
        reg.retire_front_buffer(sid).unwrap();
        assert_eq!(
            reg.present_with_fence(sid, s0, SyncFence::new(3, 17_666), &[], None),
            Err(SwapchainError::SlotAlreadyRetired(0))
        );
    }

    #[test]
    fn vrr_240hz_vs_60hz_pacing_telemetry() {
        let mut reg = SurfaceSwapchainRegistry::new();

        let cfg_240 = make_bgra_1080p_config(20, VrrTargetRate::Hz240);
        let req = cfg_240
            .format
            .required_buffer_bytes(cfg_240.height, cfg_240.stride_bytes)
            .unwrap();
        let sid_240 = reg
            .create_surface(cfg_240, make_dmabuf_backings(req, 400))
            .unwrap();

        let cfg_60 = make_bgra_1080p_config(21, VrrTargetRate::Hz60);
        let sid_60 = reg
            .create_surface(cfg_60, make_dmabuf_backings(req, 500))
            .unwrap();

        assert_eq!(VrrTargetRate::Hz240.frame_interval_us(), 4_167);
        assert_eq!(VrrTargetRate::Hz120.frame_interval_us(), 8_333);
        assert_eq!(VrrTargetRate::Hz60.frame_interval_us(), 16_667);

        // Drive 240 Hz surface with 4 frames: 3 on-time at 4_100 us, 1 late spike at +9_000 us.
        let timestamps_240 = [100_000u64, 104_100, 108_200, 117_200];
        for (i, &ts) in timestamps_240.iter().enumerate() {
            let slot = reg.acquire_back_buffer(sid_240).unwrap();
            reg.present_with_fence(sid_240, slot, SyncFence::new((i + 1) as u64, ts), &[], None)
                .unwrap();
            reg.retire_front_buffer(sid_240).unwrap();
        }
        let t240 = reg.get(sid_240).unwrap().vrr_telemetry();
        assert_eq!(t240.target_rate, VrrTargetRate::Hz240);
        assert_eq!(t240.total_presents, 4);
        assert_eq!(t240.on_time_presents, 3);
        assert_eq!(t240.missed_deadlines, 1);
        assert_eq!(t240.next_deadline_us, 117_200 + 4_167);

        // Drive 60 Hz surface with 4 perfectly paced frames at 16_660 us intervals.
        let timestamps_60 = [100_000u64, 116_660, 133_320, 149_980];
        for (i, &ts) in timestamps_60.iter().enumerate() {
            let slot = reg.acquire_back_buffer(sid_60).unwrap();
            reg.present_with_fence(sid_60, slot, SyncFence::new((i + 1) as u64, ts), &[], None)
                .unwrap();
            reg.retire_front_buffer(sid_60).unwrap();
        }
        let t60 = reg.get(sid_60).unwrap().vrr_telemetry();
        assert_eq!(t60.target_rate, VrrTargetRate::Hz60);
        assert_eq!(t60.total_presents, 4);
        assert_eq!(t60.on_time_presents, 4);
        assert_eq!(t60.missed_deadlines, 0);
        assert!(t240.effective_mhz > t60.effective_mhz * 2);
    }

    #[test]
    fn hdr10_p010_metadata_validation_and_passthrough() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let stride = SurfaceFormat::P010Hdr10
            .min_aligned_stride_bytes(3840)
            .unwrap();
        let req = SurfaceFormat::P010Hdr10
            .required_buffer_bytes(2160, stride)
            .unwrap();

        // Missing HDR10 metadata on P010Hdr10 must fail.
        let mut cfg = SwapchainSurfaceConfig {
            client_id: 30,
            producer: SurfaceProducerKind::VideoFrame,
            width: 3840,
            height: 2160,
            stride_bytes: stride,
            format: SurfaceFormat::P010Hdr10,
            vrr_target: VrrTargetRate::Hz60,
            hdr10: None,
        };
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(req, 600)),
            Err(SwapchainError::InvalidHdr10Metadata)
        );

        // bt2020_pq == false on P010Hdr10 must fail.
        cfg.hdr10 = Some(Hdr10Metadata::new(1000, 400, false));
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(req, 600)),
            Err(SwapchainError::InvalidHdr10Metadata)
        );

        // max_fall > max_cll must fail.
        cfg.hdr10 = Some(Hdr10Metadata::new(600, 800, true));
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(req, 600)),
            Err(SwapchainError::InvalidHdr10Metadata)
        );

        // max_cll > 10_000 must fail.
        cfg.hdr10 = Some(Hdr10Metadata::new(12_000, 400, true));
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(req, 600)),
            Err(SwapchainError::InvalidHdr10Metadata)
        );

        // Valid HDR10 metadata succeeds and passes through to PresentReceipt & slot.
        let valid_meta = Hdr10Metadata::new(1000, 400, true);
        cfg.hdr10 = Some(valid_meta);
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 600))
            .unwrap();
        let s0 = reg.acquire_back_buffer(sid).unwrap();
        let receipt = reg
            .present_with_fence(sid, s0, SyncFence::new(1, 50_000), &[], None)
            .unwrap();
        assert_eq!(receipt.hdr10, Some(valid_meta));
        assert_eq!(reg.get(sid).unwrap().slots()[s0].hdr10, Some(valid_meta));

        // HDR10 metadata on SDR Bgra8UnormSrgb must be rejected.
        let mut sdr_cfg = make_bgra_1080p_config(31, VrrTargetRate::Hz60);
        sdr_cfg.hdr10 = Some(valid_meta);
        let sdr_req = sdr_cfg
            .format
            .required_buffer_bytes(sdr_cfg.height, sdr_cfg.stride_bytes)
            .unwrap();
        assert_eq!(
            reg.create_surface(sdr_cfg, make_dmabuf_backings(sdr_req, 650)),
            Err(SwapchainError::HdrMetadataUnsupportedFormat)
        );
    }

    #[test]
    fn damage_rect_clipping_to_surface_bounds() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg = make_bgra_1080p_config(40, VrrTargetRate::Hz120);
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 700))
            .unwrap();

        let s0 = reg.acquire_back_buffer(sid).unwrap();
        let raw_damage = [
            // Partially negative origin -> clipped to (0, 0, 60, 50).
            DamageRect::new(-40, -50, 100, 100),
            // Overflows right and bottom -> clipped to (1900, 1060, 20, 20).
            DamageRect::new(1900, 1060, 200, 200),
            // Completely outside bounds -> dropped.
            DamageRect::new(2500, 1200, 100, 100),
            // Zero-area rect -> dropped.
            DamageRect::new(10, 10, 0, 50),
        ];
        let receipt = reg
            .present_with_fence(sid, s0, SyncFence::new(1, 10_000), &raw_damage, None)
            .unwrap();
        assert_eq!(receipt.clipped_damage_count, 2);
        assert_eq!(receipt.damaged_pixels, 60 * 50 + 20 * 20);
        let stored = &reg.get(sid).unwrap().slots()[s0].damage_rects;
        assert_eq!(stored[0], DamageRect::new(0, 0, 60, 50));
        assert_eq!(stored[1], DamageRect::new(1900, 1060, 20, 20));

        // Empty damage slice defaults to full-surface damage.
        let s1 = reg.acquire_back_buffer(sid).unwrap();
        let full_receipt = reg
            .present_with_fence(sid, s1, SyncFence::new(2, 18_333), &[], None)
            .unwrap();
        assert_eq!(full_receipt.clipped_damage_count, 1);
        assert_eq!(full_receipt.damaged_pixels, 1920 * 1080);

        // More than MAX_DAMAGE_RECTS collapses to bounding union.
        let s2 = reg.acquire_back_buffer(sid).unwrap();
        let mut many = Vec::new();
        for i in 0..(MAX_DAMAGE_RECTS as i32 + 4) {
            many.push(DamageRect::new(i * 10, i * 5, 10, 10));
        }
        let union_receipt = reg
            .present_with_fence(sid, s2, SyncFence::new(3, 26_666), &many, None)
            .unwrap();
        assert_eq!(union_receipt.clipped_damage_count, 1);
        let u = reg.get(sid).unwrap().slots()[s2].damage_rects[0];
        assert_eq!(u, DamageRect::new(0, 0, 200, 105));
    }

    #[test]
    fn per_client_surface_quota_enforcement_and_release() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg_a = make_bgra_1080p_config(101, VrrTargetRate::Hz60);
        let req = cfg_a
            .format
            .required_buffer_bytes(cfg_a.height, cfg_a.stride_bytes)
            .unwrap();

        let mut ids = Vec::new();
        for i in 0..MAX_SURFACES_PER_CLIENT {
            let sid = reg
                .create_surface(cfg_a, make_dmabuf_backings(req, 1000 + (i as u64) * 10))
                .unwrap();
            ids.push(sid);
        }
        assert_eq!(reg.client_surface_count(101), MAX_SURFACES_PER_CLIENT);

        // Next surface for client 101 must be rejected.
        assert_eq!(
            reg.create_surface(cfg_a, make_dmabuf_backings(req, 9000)),
            Err(SwapchainError::ClientQuotaExceeded {
                client_id: 101,
                limit: MAX_SURFACES_PER_CLIENT
            })
        );

        // Client 102 has an independent quota and succeeds.
        let cfg_b = make_bgra_1080p_config(102, VrrTargetRate::Hz120);
        let sid_b = reg
            .create_surface(cfg_b, make_dmabuf_backings(req, 9100))
            .unwrap();
        assert_eq!(reg.client_surface_count(102), 1);

        // Destroying one surface for client 101 frees a quota slot.
        reg.destroy_surface(ids[0]).unwrap();
        assert_eq!(reg.client_surface_count(101), MAX_SURFACES_PER_CLIENT - 1);
        let replacement = reg
            .create_surface(cfg_a, make_dmabuf_backings(req, 9200))
            .unwrap();
        assert!(replacement > sid_b);
        assert_eq!(reg.client_surface_count(101), MAX_SURFACES_PER_CLIENT);
    }

    #[test]
    fn buffer_bounds_and_stride_alignment_enforcement() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let valid_stride = SurfaceFormat::Nv12.min_aligned_stride_bytes(1280).unwrap();
        let valid_req = SurfaceFormat::Nv12
            .required_buffer_bytes(720, valid_stride)
            .unwrap();

        // Zero dimensions rejected.
        let mut cfg = SwapchainSurfaceConfig {
            client_id: 50,
            producer: SurfaceProducerKind::VideoFrame,
            width: 0,
            height: 720,
            stride_bytes: valid_stride,
            format: SurfaceFormat::Nv12,
            vrr_target: VrrTargetRate::Hz60,
            hdr10: None,
        };
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(valid_req, 800)),
            Err(SwapchainError::InvalidDimensions)
        );

        // Odd width on 4:2:0 Nv12 rejected.
        cfg.width = 1281;
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(valid_req, 800)),
            Err(SwapchainError::InvalidSubsampledDimensions)
        );

        // Unaligned stride (not multiple of 256) rejected.
        cfg.width = 1280;
        cfg.stride_bytes = 1284;
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(valid_req, 800)),
            Err(SwapchainError::UnalignedStride)
        );

        // Stride aligned to 256 but smaller than width * bpp rejected.
        cfg.stride_bytes = 1024;
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(valid_req, 800)),
            Err(SwapchainError::StrideTooSmall)
        );

        // Buffer too small for Y + UV planes (1.5x height) rejected.
        cfg.stride_bytes = valid_stride;
        let only_y_plane = (valid_stride as u64) * 720;
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(only_y_plane, 800)),
            Err(SwapchainError::BufferTooSmall)
        );

        // Duplicate backing handle + offset rejected.
        let dup_backing = BufferBacking::Shm {
            handle_id: 42,
            offset_bytes: 0,
            size_bytes: valid_req,
        };
        assert_eq!(
            reg.create_surface(cfg, [dup_backing, dup_backing, dup_backing]),
            Err(SwapchainError::DuplicateBufferBacking)
        );

        // Same SHM handle, different offsets, but the slots' byte ranges
        // overlap: rejected (a back buffer would share memory with the front).
        let overlap = |offset_bytes| BufferBacking::Shm {
            handle_id: 42,
            offset_bytes,
            size_bytes: valid_req,
        };
        assert_eq!(
            reg.create_surface(cfg, [overlap(0), overlap(256), overlap(512)]),
            Err(SwapchainError::DuplicateBufferBacking)
        );

        // Distinct SHM offsets within the same SHM handle succeed.
        let shm_backings = [
            BufferBacking::Shm {
                handle_id: 42,
                offset_bytes: 0,
                size_bytes: valid_req,
            },
            BufferBacking::Shm {
                handle_id: 42,
                offset_bytes: valid_req,
                size_bytes: valid_req,
            },
            BufferBacking::Shm {
                handle_id: 42,
                offset_bytes: valid_req * 2,
                size_bytes: valid_req,
            },
        ];
        assert!(reg.create_surface(cfg, shm_backings).is_ok());
    }

    #[test]
    fn rgba16float_webgpu_hdr_override_passthrough() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let stride = SurfaceFormat::Rgba16Float
            .min_aligned_stride_bytes(2560)
            .unwrap();
        let req = SurfaceFormat::Rgba16Float
            .required_buffer_bytes(1440, stride)
            .unwrap();
        let cfg = SwapchainSurfaceConfig {
            client_id: 60,
            producer: SurfaceProducerKind::WebGpu,
            width: 2560,
            height: 1440,
            stride_bytes: stride,
            format: SurfaceFormat::Rgba16Float,
            vrr_target: VrrTargetRate::Hz240,
            hdr10: None,
        };
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 950))
            .unwrap();

        let s0 = reg.acquire_back_buffer(sid).unwrap();
        let dyn_hdr = Hdr10Metadata::new(2000, 650, true);
        let receipt = reg
            .present_with_fence(sid, s0, SyncFence::new(1, 5_000), &[], Some(dyn_hdr))
            .unwrap();
        assert_eq!(receipt.hdr10, Some(dyn_hdr));
        assert_eq!(reg.get(sid).unwrap().slots()[s0].hdr10, Some(dyn_hdr));
    }

    #[test]
    fn retire_empty_surface_and_invalid_slot_errors() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let cfg = make_bgra_1080p_config(70, VrrTargetRate::Hz60);
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = reg
            .create_surface(cfg, make_dmabuf_backings(req, 980))
            .unwrap();

        assert_eq!(
            reg.retire_front_buffer(sid),
            Err(SwapchainError::NoFrontBufferToRetire)
        );
        assert_eq!(
            reg.present_with_fence(sid, 3, SyncFence::new(1, 1_000), &[], None),
            Err(SwapchainError::InvalidSlotIndex(3))
        );
        assert_eq!(
            reg.acquire_back_buffer(999_999),
            Err(SwapchainError::UnknownSurface(999_999))
        );
    }
}
