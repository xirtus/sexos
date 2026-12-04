// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bounded GA104 small-page GR VAS hierarchy for one 512 MiB VA region.
//! The caller owns all leaf backing and the coherent table lease through
//! acknowledged channel retirement or a qualified device reset.

use core::{ops::Range, sync::atomic::{fence, Ordering}};
use crate::{pde, pte::{self, Access, Aperture}, reserved_pdes::Level, wr64, Dma, Error};

const PAGE: u64 = 4096;
const WINDOW: u64 = 1 << 21;
const REGION: u64 = pde::WINDOW_BYTES;
pub const MAX_WINDOWS: usize = 128;
pub const TABLE_PAGES: usize = MAX_WINDOWS + 4;
const PD1_INDEX: usize = MAX_WINDOWS + 1;
const PD2_INDEX: usize = MAX_WINDOWS + 2;
const ROOT_INDEX: usize = MAX_WINDOWS + 3;

const R535_RESERVED_VA: u64 = 1 << 32;
// The 512 MiB entry lives in PD1 (shift 29), which covers one 256 GiB
// window. Nouveau's three descriptors follow root[0] and PD2[0].
const R535_RESERVED_WORD: usize = PD1_INDEX * PAGE as usize
    + ((R535_RESERVED_VA >> 29) & 0x1ff) as usize * 8;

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

/// The private three-level R535 handoff image for the 4 GiB reservation used
/// by the accepted x17 child-VAS control. The backing allocation also holds
/// PD0 and the small-page tables, which stay under host ownership.
pub struct R535LocalImage<'a> {
    bytes: &'a [u8],
    local: Range<u64>,
    levels: [Level; 3],
}

impl R535LocalImage<'_> {
    pub fn bytes(&self) -> &[u8] { self.bytes }

    pub fn local_extent(&self) -> Range<u64> { self.local.clone() }

    pub fn reserved_interval(&self) -> Range<u64> {
        R535_RESERVED_VA..R535_RESERVED_VA + REGION
    }

    pub fn levels(&self) -> [Level; 3] { self.levels }

    /// Require every byte to match before sending the reserved-PDE control.
    /// The reader must supply genuine VRAM readback from this pinned range.
    pub fn verify_before_control(
        &self,
        read_page: impl FnMut(u64, &mut [u8; PAGE as usize]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.check_readback(read_page, false).map(|_| ())
    }

    /// Verify the private hierarchy after a correlated control reply and
    /// return the raw server-owned PD1 word for the physical capture.
    /// This checks all other bytes and never follows the server's pointer.
    /// The raw word alone grants no authority to promote a channel.
    pub fn capture_after_control(
        &self,
        read_page: impl FnMut(u64, &mut [u8; PAGE as usize]) -> Result<(), Error>,
    ) -> Result<u64, Error> {
        self.check_readback(read_page, true)
    }

    fn check_readback(
        &self,
        mut read_page: impl FnMut(u64, &mut [u8; PAGE as usize]) -> Result<(), Error>,
        after_control: bool,
    ) -> Result<u64, Error> {
        let mut observed = [0; PAGE as usize];
        let mut reserved = 0;
        for (index, expected) in self.bytes.chunks_exact(PAGE as usize).enumerate() {
            let offset = index * PAGE as usize;
            read_page(self.local.start + offset as u64, &mut observed)?;
            if after_control && index == PD1_INDEX {
                let slot = R535_RESERVED_WORD % PAGE as usize;
                reserved = u64::from_le_bytes(observed[slot..slot + 8].try_into().unwrap());
                observed[slot..slot + 8].copy_from_slice(&expected[slot..slot + 8]);
            }
            if observed != expected {
                return Err(Error::Gsp("R535 local GR page-table readback mismatch"));
            }
        }
        Ok(reserved)
    }
}

/// Build the pre-control state using GP100's TU102-inherited page geometry.
/// The permanently separate 512 MiB reservation uses a shift-29 entry. The
/// Nouveau GETREF call allocates the three ancestors without a PD0 for that
/// slot. NVIDIA R535 adopts the physical descriptors without copying entries
/// or updating non-root parent PDEs, so their links must already be live in
/// the image and the planned mappings must share the reserved PD1 ancestor.
/// See Nouveau v6.13 mmu/r535.c and R535 gpu_vaspace.c /
/// mmu_walk_migrate.c. The caller owns all table and mapped backing leases.
pub fn stage_r535_local_image<'a>(
    bytes: &'a mut [u8],
    local: Range<u64>,
    spans: &[MappedExtent],
) -> Result<R535LocalImage<'a>, Error> {
    let invalid = Error::Gsp("invalid R535 local GR mapping interval");
    for span in spans {
        let end = span.gpu_va.checked_add(span.pages().ok_or(invalid)? * PAGE)
            .ok_or(invalid)?;
        if end > 1 << 38 || (span.gpu_va < R535_RESERVED_VA + REGION
            && R535_RESERVED_VA < end)
        {
            return Err(invalid);
        }
    }
    stage_local_image(bytes, local.clone(), spans)?;
    let level = |index: usize, bytes, page_shift| Level {
        physical: local.start + index as u64 * PAGE,
        bytes,
        aperture: 1,
        page_shift,
    };
    let levels = [
        level(ROOT_INDEX, 0x20, 47),
        level(PD2_INDEX, PAGE, 38),
        level(PD1_INDEX, PAGE, 29),
    ];
    Ok(R535LocalImage { bytes: &bytes[..TABLE_PAGES * PAGE as usize], local, levels })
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
    let pd1 = pde::table_pointer(owned.clone(), address + PD1_INDEX as u64 * PAGE,
        table_aperture).ok_or(invalid)?;
    let pd2 = pde::table_pointer(owned.clone(), address + PD2_INDEX as u64 * PAGE,
        table_aperture).ok_or(invalid)?;
    let root = address + ROOT_INDEX as u64 * PAGE;
    wr64(bytes, PD1_INDEX * PAGE as usize + ((base >> 29) & 0x1ff) as usize * 8, pd0);
    wr64(bytes, PD2_INDEX * PAGE as usize + ((base >> 38) & 0x1ff) as usize * 8, pd1);
    wr64(bytes, ROOT_INDEX * PAGE as usize + ((base >> 47) & 3) as usize * 8, pd2);
    fence(Ordering::SeqCst);
    Ok(root)
}

#[cfg(test)]
mod tests {
    extern crate std;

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
    fn r535_image_links_supplied_levels_and_leaves_server_slot_empty() {
        let mut bytes = std::vec![0xff; TABLE_PAGES * PAGE as usize];
        let local = 0x0400_0000..0x0400_0000 + TABLE_PAGES as u64 * PAGE;
        let spans = [
            MappedExtent { gpu_va: 0x0200_0000, backing: 0x0210_0000..0x0210_1000,
                aperture: Aperture::LocalVideo, access: Access::ReadWrite, privileged: true },
            MappedExtent { gpu_va: 0x0200_1000, backing: 0x1000_0000..0x1000_1000,
                aperture: Aperture::CoherentSystem, access: Access::ReadOnly, privileged: false },
        ];
        let image = stage_r535_local_image(&mut bytes, local.clone(), &spans).unwrap();
        let [root, pd2, pd1] = image.levels();
        assert_eq!(image.reserved_interval(), 0x1_0000_0000..0x1_2000_0000);
        assert_eq!([root.page_shift, pd2.page_shift, pd1.page_shift], [47, 38, 29]);
        assert_eq!([root.bytes, pd2.bytes, pd1.bytes], [32, PAGE, PAGE]);
        assert_eq!([root.aperture, pd2.aperture, pd1.aperture], [1; 3]);
        let offset = |address| (address - local.start) as usize;
        let bytes = image.bytes();
        assert_eq!(word(bytes, offset(root.physical)), (pd2.physical >> 4) | 2);
        assert_eq!(word(bytes, offset(pd2.physical)), (pd1.physical >> 4) | 2);
        let pd0 = local.start + MAX_WINDOWS as u64 * PAGE;
        assert_eq!(word(bytes, offset(pd1.physical)), (pd0 >> 4) | 2);
        assert_eq!(word(bytes, offset(pd1.physical) + 8 * 8), 0);
        let small_pte = 16 * PAGE as usize;
        assert_eq!(word(bytes, offset(pd0) + 16 * 16), 0);
        assert_eq!(word(bytes, offset(pd0) + 16 * 16 + 8),
            ((local.start + small_pte as u64) >> 4) | 2);
        assert_eq!(word(bytes, small_pte), 0x0021_0021);
        assert_eq!(word(bytes, small_pte + 8), 0x0100_00cd);
    }

    #[test]
    fn r535_readback_reports_only_the_server_owned_word() {
        let mut bytes = std::vec![0; TABLE_PAGES * PAGE as usize];
        let local = 0x0400_0000..0x0400_0000 + TABLE_PAGES as u64 * PAGE;
        let span = MappedExtent { gpu_va: 0x0200_0000, backing: 0x0210_0000..0x0210_1000,
            aperture: Aperture::LocalVideo, access: Access::ReadWrite, privileged: true };
        let image = stage_r535_local_image(&mut bytes, local.clone(), &[span]).unwrap();
        let mut observed = image.bytes().to_vec();
        let capture = |snapshot: &[u8], address: u64, page: &mut [u8; PAGE as usize]| {
            let offset = (address - local.start) as usize;
            page.copy_from_slice(&snapshot[offset..offset + PAGE as usize]);
            Ok(())
        };
        assert!(image.verify_before_control(|at, page| capture(&observed, at, page)).is_ok());
        // This is an opaque captured word. The verifier must not follow it
        // or treat its value as authority to access anything outside the image.
        wr64(&mut observed, R535_RESERVED_WORD, u64::MAX);
        assert!(image.verify_before_control(|at, page| capture(&observed, at, page)).is_err());
        assert_eq!(image.capture_after_control(|at, page| capture(&observed, at, page)).unwrap(),
            u64::MAX);
        observed[R535_RESERVED_WORD + 8] = 1;
        assert!(image.capture_after_control(|at, page| capture(&observed, at, page)).is_err());
        observed[R535_RESERVED_WORD + 8] = 0;
        observed[16 * PAGE as usize] ^= 1;
        assert!(image.capture_after_control(|at, page| capture(&observed, at, page)).is_err());
    }

    #[test]
    fn r535_image_rejects_mappings_in_reserved_or_unshared_pd1() {
        let mut bytes = std::vec![0xff; TABLE_PAGES * PAGE as usize];
        let local = 0x0400_0000..0x0400_0000 + TABLE_PAGES as u64 * PAGE;
        for gpu_va in [R535_RESERVED_VA, R535_RESERVED_VA + REGION - PAGE, 1 << 38] {
            let span = MappedExtent { gpu_va, backing: 0x0210_0000..0x0210_2000,
                aperture: Aperture::LocalVideo, access: Access::ReadWrite, privileged: true };
            assert!(stage_r535_local_image(&mut bytes, local.clone(), &[span]).is_err());
        }
        assert!(bytes.iter().all(|byte| *byte == 0xff));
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
