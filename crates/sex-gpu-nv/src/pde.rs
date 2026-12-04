// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! R535 reserved-PDE backing requirements for the GA104 channel VA space.
//! These offsets describe slots in one dedicated, page-aligned backing allocation.
//! They are not GPU physical addresses. The caller must own pinned GPU-local backing
//! and the live page-table hierarchy before constructing COPY_SERVER_RESERVED_PDES.

use core::ops::Range;
use crate::pte::Aperture;

pub const WINDOW_BYTES: u64 = 0x2000_0000;
const PAGE: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub backing_offset: u64,
    pub descriptor_bytes: u64,
    pub page_shift: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub va_first: u64,
    pub va_last: u64,
    levels: [Level; 3],
    count: usize,
}

impl Plan {
    pub fn levels(&self) -> &[Level] { &self.levels[..self.count] }
}

/// Check the reserved virtual window and distinct backing slots for the actual
/// two- or three-level hierarchy. R535 requests a 512 MiB window with 4 GiB
/// alignment; the RM descriptor uses an inclusive upper bound. Reserve a whole
/// backing page per level even though only 32 bytes describe the root directory.
pub fn plan(vm: Range<u64>, reserved_va: Range<u64>, backing_bytes: u64, root: u64, second: u64,
            third: Option<u64>) -> Option<Plan> {
    if reserved_va.start < vm.start || reserved_va.end > vm.end
        || reserved_va.start % (1u64 << 32) != 0
        || reserved_va.end.checked_sub(reserved_va.start)? != WINDOW_BYTES {
        return None;
    }
    let levels = [
        Level { backing_offset: root, descriptor_bytes: 32, page_shift: 47 },
        Level { backing_offset: second, descriptor_bytes: PAGE, page_shift: 38 },
        Level { backing_offset: third.unwrap_or_default(), descriptor_bytes: PAGE, page_shift: 29 },
    ];
    let count = if third.is_some() { 3 } else { 2 };
    for (i, level) in levels[..count].iter().enumerate() {
        let offset = level.backing_offset;
        if offset % PAGE != 0 || offset.checked_add(PAGE)? > backing_bytes
            || levels[..i].iter().any(|other| other.backing_offset == offset) {
            return None;
        }
    }
    Some(Plan { va_first: reserved_va.start, va_last: reserved_va.end - 1, levels, count })
}

/// Populate an empty dual PDE in an unpublished, zero-initialized PD0 image.
/// The caller supplies the VA base represented by this directory and the pinned
/// VRAM allocation containing its initialized 4 KiB small-page table. This
/// edits ordinary host bytes only. The VM owner must retain the table and
/// directory through publication, invalidation, and any uncertain outcome.
/// Layout follows Nouveau gp100_vmm_pd0_pde and gp100_vmm_desc_12.
pub fn install_fresh_small_table(
    directory: &mut [u8; 4096],
    directory_va: u64,
    table_va: u64,
    owned_vram: Range<u64>,
    table_address: u64,
) -> Option<()> {
    install_small_table(directory, directory_va, table_va, owned_vram, table_address, Aperture::LocalVideo)
}

pub(crate) fn install_small_table(
    directory: &mut [u8; 4096], directory_va: u64, table_va: u64,
    backing: Range<u64>, table_address: u64, aperture: Aperture,
) -> Option<()> {
    const TABLE_SPAN: u64 = 1 << 21;
    if directory_va % WINDOW_BYTES != 0 || directory_va >= 1 << 49 || table_va % TABLE_SPAN != 0 {
        return None;
    }
    let small = table_pointer(backing, table_address, aperture)?;
    let relative = table_va.checked_sub(directory_va)?;
    if relative >= WINDOW_BYTES {
        return None;
    }
    let offset = (relative / TABLE_SPAN) as usize * 16;
    let pair = &mut directory[offset..offset + 16];
    if pair.iter().any(|&byte| byte != 0) {
        return None;
    }
    // Low word describes the big-page table, high word the small-page table.
    pair[8..].copy_from_slice(&small.to_le_bytes());
    Some(())
}

pub(crate) fn table_pointer(backing: Range<u64>, address: u64, aperture: Aperture) -> Option<u64> {
    let end = address.checked_add(PAGE)?;
    if address % PAGE != 0 || address < backing.start || end > backing.end {
        return None;
    }
    // Nouveau v6.13 gp100_vmm_pde: VIDMEM uses aperture 1, coherent HOST
    // uses aperture 2 and VOL. TU102 inherits these directory formats.
    let flags = match aperture {
        Aperture::LocalVideo if end <= 1 << 37 => 1 << 1,
        Aperture::CoherentSystem if address != 0 && end <= 1 << 47 => (2 << 1) | (1 << 3),
        _ => return None,
    };
    Some((address >> 4) | flags)
}
