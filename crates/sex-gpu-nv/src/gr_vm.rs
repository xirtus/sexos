// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bounded GA104 small-page GR VAS hierarchy for one 512 MiB VA region.
//! The caller owns all leaf backing and the coherent table lease through
//! acknowledged channel retirement or a qualified device reset.

use core::{ops::Range, sync::atomic::{fence, Ordering}};
use crate::{pde, pte::{self, Access, Aperture}, wr64, Dma, Error};

const PAGE: u64 = 4096;
const WINDOW: u64 = 1 << 21;
const REGION: u64 = pde::WINDOW_BYTES;
pub const MAX_WINDOWS: usize = 128;
pub const TABLE_PAGES: usize = MAX_WINDOWS + 4;

#[derive(Clone, Debug)]
pub struct MappedExtent {
    pub gpu_va: u64,
    pub backing: Range<u64>,
    pub aperture: Aperture,
    pub access: Access,
    /// Nouveau R535 maps promoted GR context buffers with `.priv = 1`.
    pub privileged: bool,
}

impl MappedExtent {
    fn pages(&self) -> Option<u64> {
        let bytes = self.backing.end.checked_sub(self.backing.start)?;
        (self.gpu_va % PAGE == 0 && self.backing.start % PAGE == 0
            && bytes != 0 && bytes % PAGE == 0).then_some(bytes / PAGE)
    }
}

fn leaf(span: &MappedExtent, physical: u64) -> Option<u64> {
    if span.privileged && span.aperture != Aperture::LocalVideo { return None; }
    if span.privileged {
        pte::gr_context_leaf(span.backing.clone(), physical, span.access)
    } else {
        pte::copy_leaf(span.aperture, span.backing.clone(), physical, span.access)
    }
}

/// Stage the private table image and return its coherent root IOVA. Span
/// backing is checked for representability, VA overlap, and physical alias.
/// The table owner must also retain every span's actual lease.
///
/// # Safety
/// `tables` and all spans must be exclusively held, GPU-visible and pinned.
/// No GPU may walk this hierarchy before `ExternalVas::attach`. A failed
/// stage must never be attached or reused in the same GPU epoch.
pub unsafe fn stage_coherent(tables: &mut Dma<'_>, spans: &[MappedExtent]) -> Result<u64, Error> {
    stage_image(tables.cpu, tables.bus, Aperture::CoherentSystem, spans)
}

/// Build the bytes for a private VRAM-backed GR page-table hierarchy. This
/// does not write VRAM or make the root live. The caller must copy and verify
/// every page at `local.start` before attaching the returned root to RM.
pub fn stage_local_image(bytes: &mut [u8], local: Range<u64>,
    spans: &[MappedExtent]) -> Result<u64, Error> {
    if local.end.checked_sub(local.start) != Some((TABLE_PAGES * PAGE as usize) as u64) {
        return Err(Error::Gsp("invalid local GR table extent"));
    }
    stage_image(bytes, local.start, Aperture::LocalVideo, spans)
}

fn stage_image(bytes: &mut [u8], address: u64, table_aperture: Aperture,
    spans: &[MappedExtent]) -> Result<u64, Error> {
    let invalid = Error::Gsp("invalid GR page-table plan");
    let required = TABLE_PAGES * PAGE as usize;
    let limit = match table_aperture {
        Aperture::CoherentSystem => 1 << 47,
        Aperture::LocalVideo => 1 << 37,
    };
    if address == 0 || address % PAGE != 0
        || bytes.as_ptr().align_offset(8) != 0 || bytes.len() < required
        || !address.checked_add(required as u64).is_some_and(|end| end <= limit)
        || spans.is_empty() || spans.len() > 17 {
        return Err(invalid);
    }
    let base = spans[0].gpu_va & !(REGION - 1);
    if spans[0].gpu_va == 0 || base >= 1 << 40 || base + REGION > 1 << 40 {
        return Err(invalid);
    }
    let mut used = [false; MAX_WINDOWS];
    let owned = address..address + required as u64;
    for (i, span) in spans.iter().enumerate() {
        let pages = span.pages().ok_or(invalid)?;
        let end = span.gpu_va.checked_add(pages * PAGE).ok_or(invalid)?;
        if span.gpu_va < base || end > base + REGION || pages > 8192
            || leaf(span, span.backing.start).is_none()
            || leaf(span, span.backing.end - PAGE).is_none()
            || table_aperture == span.aperture
                && span.backing.start < owned.end && owned.start < span.backing.end
            || spans[..i].iter().any(|prior| {
                let prior_end = prior.gpu_va + (prior.backing.end - prior.backing.start);
                span.gpu_va < prior_end && prior.gpu_va < end
                    || prior.aperture == span.aperture
                        && span.backing.start < prior.backing.end
                        && prior.backing.start < span.backing.end
            }) {
            return Err(invalid);
        }
    }
    // A span may start mid-window and cross into the next window before a
    // 2 MiB step. Mark every covered window explicitly.
    for span in spans {
        let end = span.gpu_va + span.backing.end - span.backing.start;
        let first = ((span.gpu_va - base) / WINDOW) as usize;
        let last = ((end - 1 - base) / WINDOW) as usize;
        if last >= MAX_WINDOWS { return Err(invalid); }
        used[first..=last].fill(true);
    }
    bytes[..required].fill(0);
    let pd0_index = MAX_WINDOWS;
    let pd1_index = MAX_WINDOWS + 1;
    let pd2_index = MAX_WINDOWS + 2;
    let root_index = MAX_WINDOWS + 3;
    for (index, present) in used.into_iter().enumerate() {
        if !present { continue; }
        let table_address = address + index as u64 * PAGE;
        let pd0: &mut [u8; PAGE as usize] = (&mut bytes[pd0_index * PAGE as usize..][..PAGE as usize])
            .try_into().map_err(|_| invalid)?;
        pde::install_small_table(pd0, base, base + index as u64 * WINDOW,
            owned.clone(), table_address, table_aperture).ok_or(invalid)?;
    }
    for span in spans {
        let span_bytes = span.backing.end - span.backing.start;
        for offset in (0..span_bytes).step_by(PAGE as usize) {
            let va = span.gpu_va + offset;
            let table = ((va - base) / WINDOW) as usize;
            let slot = ((va % WINDOW) / PAGE) as usize;
            let physical = span.backing.start + offset;
            let encoded = leaf(span, physical).ok_or(invalid)?;
            wr64(bytes, table * PAGE as usize + slot * 8, encoded);
        }
    }
    let pd0 = pde::table_pointer(owned.clone(), address + pd0_index as u64 * PAGE,
        table_aperture).ok_or(invalid)?;
    let pd1 = pde::table_pointer(owned.clone(), address + pd1_index as u64 * PAGE,
        table_aperture).ok_or(invalid)?;
    let pd2 = pde::table_pointer(owned.clone(), address + pd2_index as u64 * PAGE,
        table_aperture).ok_or(invalid)?;
    let root = address + root_index as u64 * PAGE;
    wr64(bytes, pd1_index * PAGE as usize + ((base >> 29) & 0x1ff) as usize * 8, pd0);
    wr64(bytes, pd2_index * PAGE as usize + ((base >> 38) & 0x1ff) as usize * 8, pd1);
    wr64(bytes, root_index * PAGE as usize + ((base >> 47) & 3) as usize * 8, pd2);
    fence(Ordering::SeqCst);
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn stages_command_and_three_window_context_under_one_root() {
        let mut bytes = [0u8; TABLE_PAGES * PAGE as usize];
        let mut dma = Dma::new(&mut bytes, 0x5000_0000);
        let spans = [
            MappedExtent { gpu_va: 0x0060_0000, backing: 0x5100_0000..0x5100_1000,
                aperture: Aperture::CoherentSystem, access: Access::ReadOnly, privileged: false },
            MappedExtent { gpu_va: 0x0200_0000, backing: 0x0200_0000..0x0220_1000,
                aperture: Aperture::LocalVideo, access: Access::ReadWrite, privileged: true },
        ];
        let root = unsafe { stage_coherent(&mut dma, &spans) }.unwrap();
        assert_eq!(root, 0x5000_0000 + ((TABLE_PAGES - 1) * PAGE as usize) as u64);
        assert_ne!(word(dma.cpu, 3 * PAGE as usize), 0); // command leaf
        assert_ne!(word(dma.cpu, 16 * PAGE as usize), 0); // context first leaf
        assert_ne!(word(dma.cpu, 17 * PAGE as usize), 0); // context crossing 2 MiB
        assert_eq!(word(dma.cpu, 16 * PAGE as usize),
            pte::gr_context_leaf(0x0200_0000..0x0220_1000,
                0x0200_0000, Access::ReadWrite).unwrap());
        assert_eq!(word(dma.cpu, 17 * PAGE as usize),
            pte::gr_context_leaf(0x0200_0000..0x0220_1000,
                0x0220_0000, Access::ReadWrite).unwrap());
        assert_eq!(word(dma.cpu, 16 * PAGE as usize) & (1 << 7), 0);
        assert_eq!(word(dma.cpu, 3 * PAGE as usize) & (1 << 5), 0);
        let pd0 = MAX_WINDOWS * PAGE as usize;
        for index in [3, 16, 17] {
            assert_ne!(word(dma.cpu, pd0 + index * 16 + 8), 0);
        }
    }

    #[test]
    fn rejects_aliases_and_out_of_region_contexts() {
        let mut bytes = [0u8; TABLE_PAGES * PAGE as usize];
        let mut dma = Dma::new(&mut bytes, 0x5000_0000);
        let first = MappedExtent { gpu_va: 0x0060_0000,
            backing: 0x5100_0000..0x5100_1000,
            aperture: Aperture::CoherentSystem, access: Access::ReadWrite, privileged: false };
        assert!(unsafe { stage_coherent(&mut dma, &[first.clone(), first.clone()]) }.is_err());
        assert!(unsafe { stage_coherent(&mut dma, &[first.clone(),
            MappedExtent { gpu_va: 0x0200_0000, ..first.clone() }]) }.is_err());
        assert!(unsafe { stage_coherent(&mut dma, &[first.clone(),
            MappedExtent { gpu_va: 0x1000_0000, backing: 0x0200_0000..0x0200_1000,
                aperture: Aperture::LocalVideo, ..first }]) }.is_err());
    }

    #[test]
    fn privileged_context_requires_local_video_aperture() {
        let mut bytes = [0u8; TABLE_PAGES * PAGE as usize];
        let mut dma = Dma::new(&mut bytes, 0x5000_0000);
        let span = MappedExtent { gpu_va: 0x0200_0000,
            backing: 0x5100_0000..0x5100_1000,
            aperture: Aperture::CoherentSystem,
            access: Access::ReadWrite, privileged: true };
        assert!(unsafe { stage_coherent(&mut dma, &[span]) }.is_err());
    }

    #[test]
    fn stages_local_root_with_local_video_directory_apertures() {
        let mut bytes = [0u8; TABLE_PAGES * PAGE as usize];
        let local = 0x0400_0000..0x0400_0000 + (TABLE_PAGES as u64 * PAGE);
        let span = MappedExtent { gpu_va: 0x0200_0000,
            backing: 0x0210_0000..0x0210_1000,
            aperture: Aperture::LocalVideo, access: Access::ReadWrite, privileged: true };
        let root = stage_local_image(&mut bytes, local.clone(), &[span.clone()]).unwrap();
        assert_eq!(root, local.start + (TABLE_PAGES as u64 - 1) * PAGE);
        let pd0 = MAX_WINDOWS * PAGE as usize;
        assert_eq!(word(&bytes, pd0 + 16 * 16 + 8) & 0xe, 0x2);
        assert_eq!(word(&bytes, (MAX_WINDOWS + 1) * PAGE as usize) & 0xe, 0x2);
        assert_eq!(word(&bytes, 16 * PAGE as usize),
            pte::gr_context_leaf(span.backing.clone(), 0x0210_0000, Access::ReadWrite).unwrap());
        assert!(stage_local_image(&mut bytes,
            0x0210_0000..0x0210_0000 + TABLE_PAGES as u64 * PAGE, &[span]).is_err());
    }
}
