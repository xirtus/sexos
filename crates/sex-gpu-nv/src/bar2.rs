// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Staging primitives for a single R535 BAR2 framebuffer-zero mapping.
//! BAR2 is NVIDIA's GPU virtual aperture backed by PCI resource 3.

use core::ops::Range;

use crate::pte::Aperture;
use crate::rm::Session;
use crate::{wr32, wr64, Clock, Error, Mmio};

const UPDATE_BAR_PDE: u32 = 70;
const RPC_BYTES: usize = 24;
const PAGE: usize = 4096;
const PAGE_BYTES: u64 = PAGE as u64;

/// The four local-VRAM tables below GSP's PD3. A plan constructs ordinary
/// host bytes and does not authorize publication or CPU aperture access.
pub struct Plan {
    offset: u64,
    tables: [u64; 4],
    pointers: [u64; 4],
}

impl Plan {
    /// Build a one-page mapping in the host half of the aperture. The table
    /// pages are PD2, PD1, PD0, then the 4 KiB small-page table. The caller
    /// supplies an offset allocated in its own BAR2 address space and a
    /// dedicated contiguous GPU-local allocation containing the tables.
    pub fn new(
        pci_bar3_bytes: u64,
        offset: u64,
        owned_tables: Range<u64>,
        tables: [u64; 4],
    ) -> Option<Self> {
        // gf100_bar_oneinit_bar and r535_bar_new_: only the lower half
        // belongs to the host VMM. One PD3 child covers the first 2^47 bytes.
        if !pci_bar3_bytes.is_power_of_two()
            || pci_bar3_bytes > 1 << 32
            || offset % PAGE_BYTES != 0
            || offset.checked_add(PAGE_BYTES)? > pci_bar3_bytes / 2
        {
            return None;
        }

        let mut pointers = [0; 4];
        for (index, &table) in tables.iter().enumerate() {
            if table == 0 || tables[..index].contains(&table) {
                return None;
            }
            pointers[index] =
                crate::pde::table_pointer(owned_tables.clone(), table, Aperture::LocalVideo)?;
        }

        Some(Self {
            offset,
            tables,
            pointers,
        })
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn tables(&self) -> [u64; 4] {
        self.tables
    }

    /// Build complete zero-initialized table images in PD2-to-SPT order.
    /// GP100's dual PDE stores the SPT pointer in the high word. The leaf
    /// matches gf100/nv50's no-argument local VRAM map of framebuffer zero.
    pub fn fill_tables(&self, images: &mut [[u8; PAGE]; 4]) {
        let indices = [
            ((self.offset >> 38) & 0x1ff) as usize * 8,
            ((self.offset >> 29) & 0x1ff) as usize * 8,
            ((self.offset >> 21) & 0xff) as usize * 16 + 8,
            ((self.offset >> 12) & 0x1ff) as usize * 8,
        ];
        // Valid, local framebuffer, address zero, uncompressed pitch.
        let values = [self.pointers[1], self.pointers[2], self.pointers[3], 1];
        for ((image, offset), value) in images.iter_mut().zip(indices).zip(values) {
            image.fill(0);
            wr64(image, offset, value);
        }
    }
}

fn update_payload(entry: u64) -> [u8; RPC_BYTES] {
    // R535.113.01 UpdateBarPde_v15_00: enum BAR_2 = 1, first
    // NvU64 aligned to 8 bytes, level shift in the second NvU64.
    let mut body = [0; RPC_BYTES];
    wr32(&mut body, 0, 1);
    wr64(&mut body, 8, entry);
    wr64(&mut body, 16, 47);
    body
}

/// Publish the host PD2 pointer, or clear the host handoff during teardown.
/// This does not invalidate translations or permit a CPU aperture read.
///
/// # Safety
/// Caller owns the exclusive BAR2 handoff for the active firmware epoch.
/// Before install, the addressed tables must be fully initialized and visible
/// to the GPU. Before clear, every CPU BAR3 view must be revoked and readers
/// quiesced. After either request, including errors, backing stays pinned
/// until verified device teardown or reset.
pub unsafe fn update_bar_pde(
    session: &mut Session<'_, '_>,
    mmio: &mut impl Mmio,
    clock: &mut impl Clock,
    plan: Option<&Plan>,
) -> Result<(), Error> {
    session.call(
        mmio,
        clock,
        UPDATE_BAR_PDE,
        &update_payload(plan.map_or(0, |plan| plan.pointers[0])),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rd64;

    const TABLES: [u64; 4] = [0x100_0000, 0x100_1000, 0x100_2000, 0x100_3000];
    const OWNED: Range<u64> = 0x100_0000..0x100_4000;
    const BAR: u64 = 1 << 30;

    #[test]
    fn builds_nonzero_vma_for_framebuffer_zero() {
        let offset = 0x125a_3000;
        let plan = Plan::new(BAR, offset, OWNED, TABLES).unwrap();
        assert_eq!(plan.offset(), offset);
        assert_eq!(plan.tables(), TABLES);
        let mut images = [[0xff; PAGE]; 4];
        plan.fill_tables(&mut images);
        let words = [(0, 0x100102), (0, 0x100202), (0x928, 0x100302), (0xd18, 1)];
        for (image, (index, expected)) in images.iter().zip(words) {
            assert_eq!(rd64(image, index), Some(expected));
            assert!(image[..index].iter().all(|&byte| byte == 0));
            assert!(image[index + 8..].iter().all(|&byte| byte == 0));
        }
        assert_eq!(
            update_payload(plan.pointers[0]),
            [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0x10, 0, 0, 0, 0, 0, 47, 0, 0, 0, 0, 0, 0, 0,]
        );
        assert_eq!(rd64(&update_payload(0), 8), Some(0));
    }

    #[test]
    fn rejects_bad_aperture_bounds_or_table_ownership() {
        assert!(Plan::new(BAR, BAR / 2 - PAGE_BYTES, OWNED, TABLES).is_some());
        assert!(Plan::new(BAR, BAR / 2, OWNED, TABLES).is_none());
        assert!(Plan::new(BAR, 1, OWNED, TABLES).is_none());
        assert!(Plan::new(BAR - PAGE_BYTES, 0, OWNED, TABLES).is_none());
        assert!(Plan::new(BAR, u64::MAX, OWNED, TABLES).is_none());
        assert!(Plan::new(BAR, 0, OWNED, [TABLES[0]; 4]).is_none());
        assert!(Plan::new(BAR, 0, OWNED, [0, TABLES[1], TABLES[2], TABLES[3]]).is_none());
        assert!(Plan::new(BAR, 0, OWNED.start..TABLES[3], TABLES).is_none());
    }
}
