// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Private GA104 copy VAS backed by one small-page table. The directory
//! geometry follows Nouveau's tu102_vmm and gp100_vmm_desc_12.

use core::{ops::Range, sync::atomic::{fence, Ordering}};
use crate::{pde, pramin, pte, wr64, Dma, Error, Mmio};

pub const PAGE_BYTES: usize = 4096;
pub const TABLE_PAGES: usize = 5;
pub const WINDOW_BYTES: u64 = 1 << 21;
const PAGE: u64 = PAGE_BYTES as u64;
const TABLE_BYTES: usize = TABLE_PAGES * PAGE_BYTES;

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
    build_in(images, window, table_vram, pte::Aperture::LocalVideo, mappings)
}

fn build_in(
    images: &mut [[u8; PAGE_BYTES]; TABLE_PAGES], window: u64,
    tables: Range<u64>, aperture: pte::Aperture, mappings: &[Mapping],
) -> Result<u64, Error> {
    let invalid = Error::Gsp("invalid private copy page tables");
    let table_end = tables.start.checked_add(TABLE_BYTES as u64).ok_or(invalid)?;
    let root = table_end - PAGE;
    if pde::table_pointer(tables.clone(), tables.start, aperture).is_none()
        || pde::table_pointer(tables.clone(), root, aperture).is_none()
        || window % WINDOW_BYTES != 0 || window >= 1 << 49
        || mappings.is_empty() || mappings.len() > PAGE_BYTES / 8 {
        return Err(invalid);
    }

    for (index, mapping) in mappings.iter().enumerate() {
        if mapping.va % PAGE != 0 || !(window..window + WINDOW_BYTES).contains(&mapping.va)
            || mapping.leaf().is_none()
            || (mapping.aperture == aperture && (tables.start..table_end).contains(&mapping.page))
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
    pde::install_small_table(&mut images[1], pd0_window, window, tables.clone(), tables.start, aperture)
        .ok_or(invalid)?;

    for (level, (shift, mask)) in [(29, 0x1ff), (38, 0x1ff), (47, 3)].into_iter().enumerate() {
        let index = ((window >> shift) & mask) as usize;
        let child = tables.start + (level as u64 + 1) * PAGE;
        let word = pde::table_pointer(tables.clone(), child, aperture).ok_or(invalid)?;
        wr64(&mut images[level + 2], index * 8, word);
    }
    Ok(root)
}

/// Populate an unpublished, contiguous coherent DMA hierarchy and return its
/// GPU-visible root IOVA. The caller can use this with
/// [`crate::external_vas::ExternalVas::coherent_sysmem`].
///
/// # Safety
/// All five pages must be exclusively owned and inaccessible to other GPU
/// walks until publication. The caller must keep the IOMMU mapping and leaf
/// backing pinned through verified teardown, including transport failures.
pub unsafe fn stage_coherent(
    backing: &mut Dma<'_>, window: u64, mappings: &[Mapping],
) -> Result<u64, Error> {
    let end = backing.bus.checked_add(TABLE_BYTES as u64)
        .ok_or(Error::Gsp("invalid coherent copy hierarchy extent"))?;
    let have = backing.len();
    let images = backing.cpu.as_chunks_mut::<PAGE_BYTES>().0.first_chunk_mut::<TABLE_PAGES>()
        .ok_or(Error::BufferTooSmall { need: TABLE_BYTES, have })?;
    let root = build_in(images, window, backing.bus..end, pte::Aperture::CoherentSystem, mappings)?;
    fence(Ordering::SeqCst);
    Ok(root)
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
