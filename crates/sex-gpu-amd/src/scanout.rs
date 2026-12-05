// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Where SexOS's own scanout buffers live on a Ryzen APU (slice A3).
//!
//! An APU has no VRAM: firmware carves a block of system RAM out for the GPU
//! (the "UMA frame buffer", 512 MiB and up on Strix Halo) and DCN reaches it
//! through its VM aperture. `DCN_VM_FB_LOCATION_BASE..TOP` is where the block
//! sits in the display's address space and `DCN_VM_FB_OFFSET` is where it sits
//! in physical memory, so one byte offset into the carve-out names the same
//! byte both ways.
//!
//! BOOT places two frames and one cursor image past the firmware's own
//! framebuffer (GOP scans from the bottom of the carve-out) and below the top
//! 16 MiB, where firmware keeps the IP discovery table and the security
//! processor's trusted memory. It maps them into Display; nothing else in the
//! carve-out is reachable from there.

use crate::readout::FbAperture;

/// The carve-out comes in 16 MiB units (FB_BASE/TOP/OFFSET granularity).
pub const UNIT: u64 = 16 << 20;
/// Lowest offset SexOS places frames at, whatever firmware reports: past any
/// GOP framebuffer up to 8K (8192 x 4320 x 4 = 135 MiB rounds below 144 MiB).
pub const FLOOR: u64 = 144 << 20;
/// Top of the carve-out kept for firmware (discovery table, PSP TMR).
pub const TOP_RESERVE: u64 = 16 << 20;
/// Placement granularity: one large page.
pub const ALIGN: u64 = 2 << 20;
/// DCN fetches linear surfaces in 256-byte requests; pitch must be a multiple.
pub const PITCH_ALIGN: u64 = 256;
/// Cursor image: 256 x 256 ARGB, the largest the HUBP cursor fetches.
pub const CURSOR_SIZE: u64 = 256;
pub const CURSOR_BYTES: u64 = CURSOR_SIZE * CURSOR_SIZE * 4;
const PAGE: u64 = 4096;

/// Two frames then the cursor image, at one offset into the carve-out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// Row pitch of each frame in bytes.
    pub stride: u64,
    /// Bytes from one frame to the next (page-rounded).
    pub span: u64,
    /// Offset of the cursor image from the first frame.
    pub cursor: u64,
    /// Whole region: two spans and the cursor image.
    pub total: u64,
    /// Offset of the first frame into the carve-out.
    pub carve_offset: u64,
    /// Physical address of the first frame (for BOOT's mapping).
    pub physical: u64,
    /// Display address of the first frame (what HUBP scans).
    pub display: u64,
}

impl Placement {
    /// Size the region for a `width` x `height` panel at `pitch` bytes per row
    /// (firmware's pitch, so the takeover keeps HUBP's own), and put it past
    /// `firmware_end` (the carve-out offset where firmware's framebuffer ends,
    /// 0 when unknown). None when the carve-out is not described or too small.
    pub fn new(ap: &FbAperture, firmware_end: u64, width: u64, height: u64, pitch: u64) -> Option<Placement> {
        if width == 0 || height == 0 || width > 8192 || height > 8192 { return None; }
        let min = width.checked_mul(4)?;
        let stride = if pitch >= min && pitch % PITCH_ALIGN == 0 { pitch } else { min.checked_add(PITCH_ALIGN - 1)? / PITCH_ALIGN * PITCH_ALIGN };
        let span = stride.checked_mul(height)?.checked_add(PAGE - 1)? / PAGE * PAGE;
        let cursor = span.checked_mul(2)?;
        let total = cursor.checked_add(CURSOR_BYTES)?;
        // An undescribed aperture (firmware never programmed DCN's VM) or a
        // carve-out at physical 0 is not one SexOS can map.
        if ap.offset == 0 || ap.top < ap.base || ap.base % UNIT != 0 || ap.offset % UNIT != 0 { return None; }
        let size = ap.top - ap.base + UNIT;
        let carve_offset = firmware_end.max(FLOOR).checked_add(ALIGN - 1)? / ALIGN * ALIGN;
        if carve_offset.checked_add(total)?.checked_add(TOP_RESERVE)? > size { return None; }
        Some(Placement { stride, span, cursor, total, carve_offset,
            physical: ap.offset.checked_add(carve_offset)?, display: ap.base.checked_add(carve_offset)? })
    }
    /// Display address of frame 0 or 1, or of the cursor image (2).
    pub fn display_at(&self, index: u64) -> u64 { self.display + if index >= 2 { self.cursor } else { index * self.span } }
    /// Offset into the region of frame 0 or 1, or the cursor image (2).
    pub fn offset(&self, index: u64) -> u64 { if index >= 2 { self.cursor } else { index * self.span } }
    /// The region as Display receives it: its physical start names the placement.
    /// Recomputes it from the aperture Display reads itself and checks it agrees.
    pub fn matches(&self, ap: &FbAperture, physical: u64, length: u64) -> bool {
        physical == self.physical && length == self.total && ap.offset + self.carve_offset == physical && ap.base + self.carve_offset == self.display
    }
    /// Locate the placement from a region BOOT granted (physical start and length).
    pub fn from_region(ap: &FbAperture, physical: u64, length: u64, width: u64, height: u64, pitch: u64) -> Option<Placement> {
        let firmware_end = physical.checked_sub(ap.offset)?;
        let p = Placement::new(ap, firmware_end, width, height, pitch)?;
        p.matches(ap, physical, length).then_some(p)
    }
}

/// Byte range `[start, end)` of the firmware's surface in the carve-out, from
/// its display address, pitch and height. None when outside the aperture.
pub fn firmware_span(ap: &FbAperture, address: u64, stride: u64, height: u64) -> Option<(u64, u64)> {
    if ap.top < ap.base || address < ap.base || address >= ap.top + UNIT { return None; }
    let start = address - ap.base;
    Some((start, start.checked_add(stride.checked_mul(height)?)?))
}
