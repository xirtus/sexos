// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Private GA104 copy VAS backed by one small-page table. The directory
//! geometry follows Nouveau's tu102_vmm and gp100_vmm_desc_12.

use core::ops::Range;
use crate::{pde, pramin, pte, wr64, Error, Mmio};

pub const PAGE_BYTES: usize = 4096;
pub const TABLE_PAGES: usize = 5;
pub const WINDOW_BYTES: u64 = 1 << 21;
const PAGE: u64 = PAGE_BYTES as u64;
const VRAM_LIMIT: u64 = 1 << 37;

pub struct Mapping {
    pub va: u64,
    pub aperture: pte::Aperture,
    pub backing: Range<u64>,
    pub page: u64,
    pub access: pte::Access,
}

impl Mapping {
    fn leaf(&self) -> Option<u64> {
        pte::copy_leaf(self.aperture, self.backing.clone(), self.page, self.access)
    }
}

/// Prepare five private VRAM pages from leaf to root so the owner can stage
/// them in dependency order. `table_vram` must cover the five pages starting
/// at its base. The caller supplies pinned allocations and publishes the
/// resulting root only after every staged page is visible to the GPU.
pub fn build(
    images: &mut [[u8; PAGE_BYTES]; TABLE_PAGES],
    window: u64,
    table_vram: Range<u64>,
    mappings: &[Mapping],
) -> Result<u64, Error> {
    let invalid = Error::Gsp("invalid private copy page tables");
    let table_end = table_vram.start.checked_add(TABLE_PAGES as u64 * PAGE)
        .filter(|end| *end <= table_vram.end.min(VRAM_LIMIT)).ok_or(invalid)?;
    if table_vram.start % PAGE != 0 || window % WINDOW_BYTES != 0 || window >= 1 << 49
        || mappings.is_empty() || mappings.len() > PAGE_BYTES / 8 {
        return Err(invalid);
    }

    for (index, mapping) in mappings.iter().enumerate() {
        if mapping.va % PAGE != 0 || !(window..window + WINDOW_BYTES).contains(&mapping.va)
            || mapping.leaf().is_none()
            || (mapping.aperture == pte::Aperture::LocalVideo
                && (table_vram.start..table_end).contains(&mapping.page))
            || mappings[..index].iter().any(|prior| prior.va == mapping.va
                || (prior.aperture == mapping.aperture && prior.page == mapping.page))
        {
            return Err(invalid);
        }
    }

    images.fill([0; PAGE_BYTES]);
    for mapping in mappings {
        let offset = (mapping.va - window) as usize / PAGE_BYTES * 8;
        wr64(&mut images[0], offset, mapping.leaf().unwrap());
    }
    let pd0_window = window & !(pde::WINDOW_BYTES - 1);
    pde::install_fresh_small_table(&mut images[1], pd0_window, window, table_vram.clone(), table_vram.start)
        .ok_or(invalid)?;

    // PD1, PD2 and PD3 use eight-byte entries containing the next local
    // directory's address and the VIDMEM aperture (1 << 1).
    for (level, (shift, mask)) in [(29, 0x1ff), (38, 0x1ff), (47, 3)].into_iter().enumerate() {
        let index = ((window >> shift) & mask) as usize;
        let child = table_vram.start + (level as u64 + 1) * PAGE;
        wr64(&mut images[level + 2], index * 8, (child >> 4) | (1 << 1));
    }
    Ok(table_end - PAGE)
}

/// Build and verify the private hierarchy through BAR0 before returning the
/// root address for the RM attach operation.
///
/// # Safety
/// The caller must meet `pramin::stage_page`'s ownership and exclusion rules
/// for all five pages and retain all mapped backing until verified teardown.
/// On failure none of these pages may be attached.
pub unsafe fn stage(
    mmio: &mut impl Mmio,
    images: &mut [[u8; PAGE_BYTES]; TABLE_PAGES],
    window: u64,
    table_vram: Range<u64>,
    mappings: &[Mapping],
) -> Result<u64, Error> {
    let root = build(images, window, table_vram.clone(), mappings)?;
    for (index, image) in images.iter().enumerate() {
        let address = table_vram.start + index as u64 * PAGE;
        // SAFETY: each page lies in the checked, unpublished allocation.
        unsafe { pramin::stage_page(mmio, table_vram.clone(), address, image)? };
    }
    Ok(root)
}
