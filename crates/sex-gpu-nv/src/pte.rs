// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GA104 small-page leaf for a linear copy buffer. TU102 uses GP100's 4 KiB
//! descriptor and MMU VER2 encoding. This module only produces a word; the
//! caller supplies the actual pinned allocation bounds in the chosen aperture.

use core::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aperture {
    /// GPU-visible IOVA for the coherent host allocation.
    CoherentSystem,
    /// Byte offset in GPU-local framebuffer memory.
    LocalVideo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// Encode one unprivileged, pitch-kind, non-atomic leaf. A full 4 KiB page
/// must fit in the caller's backing range. The intended staging policy excludes
/// system IOVA page zero and permits no peer or noncoherent apertures.
pub fn copy_leaf(aperture: Aperture, owned: Range<u64>, page: u64, access: Access) -> Option<u64> {
    const PAGE: u64 = 4096;
    let end = page.checked_add(PAGE)?;
    if page % PAGE != 0 || page < owned.start || end > owned.end {
        return None;
    }

    let aperture_bits = match aperture {
        // tu102_mmu.dma_bits is 47, narrower than VER2 ADDRESS_SYS.
        Aperture::CoherentSystem if page != 0 && end <= 1 << 47 => (2 << 1) | (1 << 3),
        // ADDRESS_VID[32:8] holds PA[36:12]; higher bits include PEER.
        Aperture::LocalVideo if end <= 1 << 37 => 0,
        _ => return None,
    };
    let read_only = u64::from(access == Access::ReadOnly) << 6;
    // VALID = 1, ATOMIC_DISABLE = 1. Kind zero is uncompressed pitch.
    Some((page >> 4) | aperture_bits | read_only | (1 << 7) | 1)
}

/// GP100 local-video leaf for Nouveau R535 GR context buffers. Nouveau maps
/// these with `.priv = 1`, optional `.ro`, pitch kind, and no atomic-disable
/// bit. Keep this distinct from the CE copy-buffer leaf above.
pub fn gr_context_leaf(owned: Range<u64>, page: u64, access: Access) -> Option<u64> {
    const PAGE: u64 = 4096;
    let end = page.checked_add(PAGE)?;
    if page % PAGE != 0 || page < owned.start || end > owned.end || end > 1 << 37 {
        return None;
    }
    Some((page >> 4) | (1 << 5) | (u64::from(access == Access::ReadOnly) << 6) | 1)
}
