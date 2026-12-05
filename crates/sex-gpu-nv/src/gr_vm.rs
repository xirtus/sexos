// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bounded GA104 small-page GR VAS hierarchy for one 512 MiB VA region.
//! The caller owns all leaf backing and the coherent table lease through
//! acknowledged channel retirement or a qualified device reset.

use core::{ops::Range, sync::atomic::{fence, Ordering}};
use crate::{
    compute_owned::{ExternalAddOne, PreparedPlan, ScratchPages},
    display_vram::{CopyVramReservation, GrVramReservation},
    gr_channel_context::ChannelPlan,
    pde, pte::{self, Access, Aperture},
    reserved_pdes::Level,
    wr64, Dma, Error,
};

const PAGE: u64 = 4096;
const WINDOW: u64 = 1 << 21;
const REGION: u64 = pde::WINDOW_BYTES;
const MAX_BASE_SPANS: usize = 17;
pub const MAX_EXECUTION_RESOURCES: usize = 8;
const MAX_EXECUTION_SPANS: usize = MAX_BASE_SPANS + MAX_EXECUTION_RESOURCES;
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
    validate_local_extent(&local)?;
    stage_image(bytes, local.start, Aperture::LocalVideo, spans)
}

fn validate_local_extent(local: &Range<u64>) -> Result<(), Error> {
    if local.end.checked_sub(local.start) != Some(TABLE_PAGES as u64 * PAGE) {
        return Err(Error::Gsp("invalid local GR table extent"));
    }
    Ok(())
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

/// One unprivileged page-aligned buffer slice of an existing allocation.
/// The byte range is relative to the borrowed lease. The constructors
/// choose the aperture from the lease type and use linear 4 KiB PTEs.
///
/// A mapping cannot outlive its coherent DMA lease.
///
/// ```compile_fail
/// use sex_gpu_nv::{gr_vm::ExecutionResource, pte::Access, Dma};
/// let mut bytes = [0; 4096];
/// let resource = {
///     let lease = Dma::new(&mut bytes, 0x1000);
///     ExecutionResource::coherent(&lease, 0..4096, 0x1000, Access::ReadOnly).unwrap()
/// };
/// drop(resource);
/// ```
#[derive(Clone)]
pub struct ExecutionResource<'a> {
    extent: MappedExtent,
    // The constructors tie this value to the source lease without allowing
    // the caller to substitute a raw address or to edit the resulting extent.
    _lease: core::marker::PhantomData<&'a ()>,
}

impl<'a> ExecutionResource<'a> {
    pub fn coherent(
        lease: &'a Dma<'_>, bytes: Range<u64>, gpu_va: u64, access: Access,
    ) -> Result<Self, Error> {
        Self::from_lease(
            lease.bus, lease.len() as u64, bytes, gpu_va, access, Aperture::CoherentSystem,
        )
    }

    pub fn vram(
        lease: &'a GrVramReservation, bytes: Range<u64>, gpu_va: u64, access: Access,
    ) -> Result<Self, Error> {
        let extent = lease.extent();
        Self::from_lease(extent.addr, extent.size, bytes, gpu_va, access, Aperture::LocalVideo)
    }

    /// Map a linear slice from the resource service's copy-batch reservation.
    /// The offset is relative to the full batch. The server must check the
    /// slice against the live resource binding before calling this method.
    /// Use the same retained host VRAM epoch as the GR context and directories.
    ///
    /// ```compile_fail
    /// use sex_gpu_nv::{display_vram::CopyVramReservation, gr_vm::ExecutionResource, pte::Access};
    /// fn detached(lease: CopyVramReservation) -> ExecutionResource<'static> {
    ///     ExecutionResource::copy_vram(&lease, 0..4096, 0x200000, Access::ReadOnly).unwrap()
    /// }
    /// ```
    pub fn copy_vram(
        lease: &'a CopyVramReservation, bytes: Range<u64>, gpu_va: u64, access: Access,
    ) -> Result<Self, Error> {
        let extent = lease.extent();
        Self::from_lease(extent.addr, extent.size, bytes, gpu_va, access, Aperture::LocalVideo)
    }

    pub(crate) fn backing(&self) -> Range<u64> {
        self.extent.backing.clone()
    }

    fn from_lease(
        base: u64, size: u64, bytes: Range<u64>, gpu_va: u64, access: Access, aperture: Aperture,
    ) -> Result<Self, Error> {
        let invalid = Error::Gsp("invalid GR execution resource slice");
        if bytes.start >= bytes.end || bytes.end > size {
            return Err(invalid);
        }
        let backing = base.checked_add(bytes.start).ok_or(invalid)?
            ..base.checked_add(bytes.end).ok_or(invalid)?;
        if bytes.start % PAGE != 0 || bytes.end % PAGE != 0 {
            return Err(invalid);
        }
        let extent = MappedExtent { gpu_va, backing, aperture, access, privileged: false };
        validate_r535_span(&extent).map_err(|_| invalid)?;
        if leaf(&extent, extent.backing.start).is_none()
            || leaf(&extent, extent.backing.end - PAGE).is_none()
        {
            return Err(invalid);
        }
        Ok(Self { extent, _lease: core::marker::PhantomData })
    }
}

/// Unpublished R535 mapping plan backed by borrowed command, context,
/// scratch and resource leases. It encodes tables and does not attach a VAS.
///
/// For server integration, take `context` from
/// [`crate::gr_channel_context::ChannelContextOwner::plan`]. Use one retained
/// GPU epoch for VRAM reservations and that device's DMA domain for coherent
/// leases. All VAs share one 512 MiB R535 region outside the server's reserved
/// slot. Translate resource handles and access permissions before building.
/// Use `build_external_add_one` for the dedicated external storage fixture.
///
/// Stage into the reserved directory backing, construct
/// [`crate::r535_vas::R535Vas::from_local_image`], and verify the staged
/// VRAM bytes before and after the R535 control. After the image and planner
/// borrows end, move the command DMA and its original prepared spans into
/// the child via [`crate::gr_channel_context::ChannelContextOwner::accept_fresh_vas`].
/// Keep scratch, resource backing, allocator generation and directories
/// owned by the channel's server epoch. Block free and rebind while the
/// mappings may be live, including after an uncertain reply, until verified
/// retirement or reset.
pub struct ExecutionMappings<'a> {
    spans: [MappedExtent; MAX_EXECUTION_SPANS],
    count: usize,
    _leases: core::marker::PhantomData<&'a ()>,
}

impl<'a> ExecutionMappings<'a> {
    pub fn build(
        plan: &'a PreparedPlan,
        command: &'a Dma<'_>,
        scratch: &'a ScratchPages<'_>,
        context: &'a ChannelPlan,
        resources: &[ExecutionResource<'a>],
    ) -> Result<Self, Error> {
        if !plan.matches_mesa_command(command) || !plan.retains_scratch(scratch) {
            return Err(Error::Gsp("GR execution plan uses different compute leases"));
        }
        if resources.is_empty() || resources.len() > MAX_EXECUTION_RESOURCES {
            return Err(Error::Gsp("invalid GR execution resource count"));
        }
        if context.spans.iter().any(|span| !span.privileged || span.aperture != Aperture::LocalVideo) {
            return Err(Error::Gsp("invalid GR execution context aperture"));
        }
        let count = MAX_BASE_SPANS + resources.len();
        let scratch = scratch.extent();
        let spans = core::array::from_fn(|index| match index {
            0..8 => plan.spans()[index].clone(),
            8..16 => context.spans[index - 8].clone(),
            16 => scratch.clone(),
            _ if index < count => resources[index - MAX_BASE_SPANS].extent.clone(),
            _ => scratch.clone(),
        });
        for span in &spans[..count] {
            validate_r535_span(span)?;
        }
        validate_spans(&spans[..count], None, MAX_EXECUTION_SPANS)?;
        Ok(Self { spans, count, _leases: core::marker::PhantomData })
    }

    /// Map the exact typed writable slot-15 page named by the staged shader.
    pub fn build_external_add_one(
        external: &'a ExternalAddOne<'a>, command: &'a Dma<'_>,
        scratch: &'a ScratchPages<'_>, context: &'a ChannelPlan,
    ) -> Result<Self, Error> {
        Self::build(&external.plan, command, scratch, context, &[external.mapping()?])
    }

    /// Construct the CPU comparison image for the caller's reserved VRAM
    /// directories. Keep every backing allocation and the originating GPU
    /// epoch live through verified channel retirement or reset.
    pub fn stage<'image>(
        &'image self, bytes: &'image mut [u8], tables: &'image GrVramReservation,
    ) -> Result<R535LocalImage<'image>, Error> {
        let extent = tables.extent();
        stage_r535_image(bytes, extent.addr..extent.end(), &self.spans[..self.count], MAX_EXECUTION_SPANS)
    }
}

fn validate_r535_span(span: &MappedExtent) -> Result<(), Error> {
    let invalid = Error::Gsp("invalid R535 local GR mapping interval");
    let end = span.gpu_va.checked_add(span.pages().ok_or(invalid)? * PAGE).ok_or(invalid)?;
    if span.gpu_va == 0 || end > 1 << 38
        || (span.gpu_va < R535_RESERVED_VA + REGION && R535_RESERVED_VA < end)
    {
        return Err(invalid);
    }
    Ok(())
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
    stage_r535_image(bytes, local, spans, MAX_BASE_SPANS)
}

fn stage_r535_image<'a>(
    bytes: &'a mut [u8], local: Range<u64>, spans: &[MappedExtent], limit: usize,
) -> Result<R535LocalImage<'a>, Error> {
    for span in spans {
        validate_r535_span(span)?;
    }
    validate_local_extent(&local)?;
    stage_image_with_limit(bytes, local.start, Aperture::LocalVideo, spans, limit)?;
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

fn validate_spans(
    spans: &[MappedExtent], tables: Option<(Aperture, Range<u64>)>, limit: usize,
) -> Result<u64, Error> {
    let invalid = Error::Gsp("invalid GR page-table plan");
    let first = spans.first().ok_or(invalid)?;
    let base = first.gpu_va & !(REGION - 1);
    if spans.len() > limit || first.gpu_va == 0 || base >= 1 << 40 {
        return Err(invalid);
    }

    for (i, span) in spans.iter().enumerate() {
        let pages = span.pages().ok_or(invalid)?;
        let end = span.gpu_va.checked_add(pages * PAGE).ok_or(invalid)?;
        if span.gpu_va < base || end > base + REGION || pages > 8192
            || leaf(span, span.backing.start).is_none()
            || leaf(span, span.backing.end - PAGE).is_none()
            || tables.as_ref().is_some_and(|(aperture, owned)| {
                *aperture == span.aperture
                    && span.backing.start < owned.end && owned.start < span.backing.end
            })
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
    Ok(base)
}

fn stage_image(bytes: &mut [u8], address: u64, table_aperture: Aperture,
    spans: &[MappedExtent]) -> Result<u64, Error> {
    stage_image_with_limit(bytes, address, table_aperture, spans, MAX_BASE_SPANS)
}

fn stage_image_with_limit(
    bytes: &mut [u8], address: u64, table_aperture: Aperture,
    spans: &[MappedExtent], max_spans: usize,
) -> Result<u64, Error> {
    let invalid = Error::Gsp("invalid GR page-table plan");
    let required = TABLE_PAGES * PAGE as usize;
    let limit = match table_aperture {
        Aperture::CoherentSystem => 1 << 47,
        Aperture::LocalVideo => 1 << 37,
    };
    if address == 0 || address % PAGE != 0
        || bytes.as_ptr().align_offset(8) != 0 || bytes.len() < required
        || !address.checked_add(required as u64).is_some_and(|end| end <= limit)
    {
        return Err(invalid);
    }
    let owned = address..address + required as u64;
    let base = validate_spans(spans, Some((table_aperture, owned.clone())), max_spans)?;
    let mut used = [false; MAX_WINDOWS];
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

    fn modeled_context() -> ChannelPlan {
        let entry = crate::gr_context::PromoteEntry {
            gpu_physical: 0, gpu_virtual: 0, bytes: 0, physical_attr: 0,
            id: 0, initialize: false, nonmapped: false,
        };
        let spans = core::array::from_fn(|index| {
            let offset = index as u64 * PAGE;
            let physical = 0x0300_0000 + offset;
            MappedExtent {
                gpu_va: 0x0200_0000 + offset,
                backing: physical..physical + PAGE,
                aperture: Aperture::LocalVideo,
                access: Access::ReadWrite,
                privileged: true,
            }
        });
        ChannelPlan { spans, promotion: [entry; 8], end_va: 0x0200_8000 }
    }

    #[test]
    fn copy_vram_resource_checks_batch_bounds_and_placement() {
        let batch = CopyVramReservation::modeled(0x0500_0000, 8 * PAGE);
        let last_page = ExecutionResource::copy_vram(
            &batch, 7 * PAGE..8 * PAGE, 0x00e0_0000, Access::ReadOnly,
        ).unwrap();
        let extent = &last_page.extent;
        assert_eq!(extent.backing, 0x0500_7000..0x0500_8000);
        assert_eq!(extent.gpu_va, 0x00e0_0000);
        assert_eq!(extent.aperture, Aperture::LocalVideo);
        assert_eq!(extent.access, Access::ReadOnly);
        assert!(!extent.privileged);

        for (bytes, gpu_va) in [
            (8 * PAGE..9 * PAGE, 0x00e0_0000),
            (PAGE..PAGE, 0x00e0_0000),
            (1..PAGE, 0x00e0_0000),
            (0..PAGE - 1, 0x00e0_0000),
            (0..PAGE, 0x00e0_0001),
        ] {
            assert!(ExecutionResource::copy_vram(&batch, bytes, gpu_va, Access::ReadWrite).is_err());
        }
    }

    #[test]
    fn execution_vas_stages_commands_scratch_context_and_owned_resource_subranges() {
        use crate::{compute_owned::{COMMAND_BYTES, SLM_TPC_STRIDE}, native_compute::AddOneBuffer};
        #[repr(align(8))]
        struct Arena([u8; COMMAND_BYTES + SLM_TPC_STRIDE]);
        let mut arena = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
        let mut mapped = [0; 4 * PAGE as usize];
        let (buffer, _) = AddOneBuffer::allocate(
            Dma::new(&mut arena.0, 0x5100_0000), 1,
        ).unwrap();
        let issued = buffer.stage(&[0xc56f, 0xc7c0], 1).unwrap();
        // Identical numeric addresses in different apertures are distinct.
        let coherent = Dma::new(&mut mapped, 0x0500_0000);
        let batch = CopyVramReservation::modeled(0x0500_0000, 8 * PAGE);
        let vram = GrVramReservation::modeled(0x0600_0000, PAGE);
        let tables = GrVramReservation::modeled(0x0400_0000, TABLE_PAGES as u64 * PAGE);
        // V2 resources use slot 15. The original shader still reads
        // and writes its own command-backed storage page.
        const EXTERNAL_INPUT_VA: u64 = 0x01e0_0000;
        let resources = [
            ExecutionResource::coherent(&coherent, PAGE..3 * PAGE, 0x00c0_0000, Access::ReadOnly).unwrap(),
            ExecutionResource::copy_vram(&batch, PAGE..2 * PAGE, EXTERNAL_INPUT_VA, Access::ReadOnly).unwrap(),
            ExecutionResource::vram(&vram, 0..PAGE, 0x00e0_1000, Access::ReadOnly).unwrap(),
        ];
        let context = modeled_context();
        let mappings = ExecutionMappings::build(&issued.plan, &issued.command, &issued.scratch, &context, &resources)
            .unwrap();
        let mut bytes = std::vec![0xff; TABLE_PAGES * PAGE as usize];
        let image = mappings.stage(&mut bytes, &tables).unwrap();
        for (gpu_va, aperture, physical, access) in [
            (0x0060_2000, Aperture::CoherentSystem, 0x5100_2000, Access::ReadWrite),
            (0x0060_4000, Aperture::CoherentSystem, 0x5100_4000, Access::ReadWrite),
            (0x0080_0000, Aperture::CoherentSystem, 0x5100_8000, Access::ReadWrite),
            (0x00c0_0000, Aperture::CoherentSystem, 0x0500_1000, Access::ReadOnly),
            (0x00c0_1000, Aperture::CoherentSystem, 0x0500_2000, Access::ReadOnly),
            (EXTERNAL_INPUT_VA, Aperture::LocalVideo, 0x0500_1000, Access::ReadOnly),
            (0x00e0_1000, Aperture::LocalVideo, 0x0600_0000, Access::ReadOnly),
        ] {
            let offset = (gpu_va / WINDOW * PAGE + (gpu_va % WINDOW) / PAGE * 8) as usize;
            assert_eq!(
                word(image.bytes(), offset),
                pte::copy_leaf(aperture, physical..physical + PAGE, physical, access).unwrap(),
            );
        }
        let slot15 = (EXTERNAL_INPUT_VA / WINDOW * PAGE) as usize;
        assert_eq!(word(image.bytes(), slot15 + 8), 0);
        assert_eq!(word(image.bytes(), 16 * PAGE as usize) & (1 << 5), 1 << 5);
        let aliased_tables = GrVramReservation::modeled(0x0500_0000, TABLE_PAGES as u64 * PAGE);
        bytes.fill(0xa5);
        assert!(mappings.stage(&mut bytes, &aliased_tables).is_err());
        assert!(bytes.iter().all(|&byte| byte == 0xa5));
    }

    #[test]
    fn external_add_one_plan_maps_exact_writable_slot15_page() {
        use crate::compute_owned::{ComputePages, COMMAND_BYTES, EXTERNAL_ADD_ONE_VA, MESA_FIXTURE_VA, SLM_TPC_STRIDE};
        #[repr(align(8))]
        struct Command([u8; COMMAND_BYTES]);
        let mut command = Command([0; COMMAND_BYTES]);
        let mut scratch_bytes = [0; SLM_TPC_STRIDE];
        let scratch = ScratchPages::new(Dma::new(&mut scratch_bytes, 0x5200_0000), 0x0080_0000, 1)
            .unwrap();
        let batch = CopyVramReservation::modeled(0x0500_0000, 8 * PAGE);
        let mut pages = ComputePages::new(Dma::new(&mut command.0, 0x5100_0000), MESA_FIXTURE_VA).unwrap();
        let external = pages.stage_external_add_one(&[0xc56f, 0xc7c0], 19, 1, &scratch, &batch).unwrap();
        let command = pages.into_dma().unwrap();
        let mut context = modeled_context();
        let original = context.spans[0].backing.clone();
        context.spans[0].backing = 0x0500_0000..0x0500_1000;
        assert!(ExecutionMappings::build_external_add_one(&external, &command, &scratch, &context).is_err());
        context.spans[0].backing = original;
        let mappings = ExecutionMappings::build_external_add_one(&external, &command, &scratch, &context).unwrap();
        let table = GrVramReservation::modeled(0x0400_0000, TABLE_PAGES as u64 * PAGE);
        let mut bytes = std::vec![0; TABLE_PAGES * PAGE as usize];
        let image = mappings.stage(&mut bytes, &table).unwrap();
        let slot15 = (EXTERNAL_ADD_ONE_VA / WINDOW * PAGE) as usize;
        assert_eq!(word(image.bytes(), slot15),
            pte::copy_leaf(Aperture::LocalVideo, 0x0500_0000..0x0500_1000, 0x0500_0000, Access::ReadWrite)
                .unwrap());
        assert_eq!(word(image.bytes(), slot15 + 8), 0);
        assert_eq!(word(image.bytes(), 16 * PAGE as usize) & (1 << 5), 1 << 5);
    }

    #[test]
    fn gr_external_add_one_plan_stages_the_selected_vram_slice_with_other_resources() {
        use crate::compute_owned::{
            ComputePages, ScratchPages, COMMAND_BYTES, EXTERNAL_ADD_ONE_VA, MESA_FIXTURE_VA,
            SLM_TPC_STRIDE,
        };

        #[repr(align(8))]
        struct Arena([u8; COMMAND_BYTES]);
        let mut command = Arena([0; COMMAND_BYTES]);
        let mut scratch_bytes = [0; SLM_TPC_STRIDE];
        let mut upload_bytes = [0; PAGE as usize];
        let scratch = ScratchPages::new(
            Dma::new(&mut scratch_bytes, 0x5200_0000), 0x0080_0000, 1,
        ).unwrap();
        let upload = Dma::new(&mut upload_bytes, 0x5300_0000);
        let mut pages = ComputePages::new(
            Dma::new(&mut command.0, 0x5100_0000), MESA_FIXTURE_VA,
        ).unwrap();
        let arena = GrVramReservation::modeled(0x0600_0000, 3 * PAGE);
        let external = pages.stage_external_add_one_gr_vram(
            &[0xc56f, 0xc7c0], 19, 1, &scratch, &arena, PAGE..2 * PAGE,
        ).unwrap();
        let command = pages.into_dma().unwrap();
        let context = modeled_context();
        let resources = [
            external.mapping().unwrap(),
            ExecutionResource::coherent(&upload, 0..PAGE, EXTERNAL_ADD_ONE_VA + PAGE, Access::ReadOnly).unwrap(),
        ];
        let mappings = ExecutionMappings::build(
            external.plan(), &command, &scratch, &context, &resources,
        ).unwrap();
        let tables = GrVramReservation::modeled(0x0400_0000, TABLE_PAGES as u64 * PAGE);
        let mut bytes = std::vec![0xff; TABLE_PAGES * PAGE as usize];
        let image = mappings.stage(&mut bytes, &tables).unwrap();

        let slot = (EXTERNAL_ADD_ONE_VA / WINDOW * PAGE) as usize;
        let storage = arena.extent().addr + PAGE;
        assert_eq!(word(image.bytes(), slot), pte::copy_leaf(
            Aperture::LocalVideo, storage..storage + PAGE, storage, Access::ReadWrite,
        ).unwrap());
        assert_eq!(word(image.bytes(), slot + 8), pte::copy_leaf(
            Aperture::CoherentSystem, upload.bus..upload.bus + PAGE, upload.bus, Access::ReadOnly,
        ).unwrap());
        assert_eq!(word(image.bytes(), slot + 16), 0);
    }

    #[test]
    fn execution_vas_rejects_bad_slices_aliases_and_swapped_leases() {
        use crate::{compute_owned::{COMMAND_BYTES, SLM_TPC_STRIDE, ScratchPages}, native_compute::AddOneBuffer};
        #[repr(align(8))]
        struct Arena([u8; COMMAND_BYTES + SLM_TPC_STRIDE]);
        let mut arena = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
        let (buffer, _) = AddOneBuffer::allocate(Dma::new(&mut arena.0, 0x5100_0000), 1).unwrap();
        let issued = buffer.stage(&[0xc56f, 0xc7c0], 1).unwrap();
        let mut backing = [0; 3 * PAGE as usize];
        let resource = Dma::new(&mut backing, 0x5200_0000);
        for (bytes, va) in [
            (1..PAGE, 0x00c0_0000),
            (0..4 * PAGE, 0x00c0_0000),
            (0..PAGE, 0x00c0_0001),
            (0..PAGE, R535_RESERVED_VA),
        ] {
            assert!(ExecutionResource::coherent(&resource, bytes, va, Access::ReadOnly).is_err());
        }

        for bus in [0, 0x5200_0001, 1 << 47, u64::MAX] {
            let bad = Dma::new(&mut backing, bus);
            assert!(ExecutionResource::coherent(&bad, 0..PAGE, 0x00c0_0000, Access::ReadOnly).is_err());
        }
        let too_high = GrVramReservation::modeled(1 << 37, PAGE);
        assert!(ExecutionResource::vram(&too_high, 0..PAGE, 0x00c0_0000, Access::ReadOnly).is_err());
        let resource = Dma::new(&mut backing, 0x5200_0000);
        let context = modeled_context();
        let mut other_scratch = [0; SLM_TPC_STRIDE];
        let other_scratch = ScratchPages::new(Dma::new(&mut other_scratch, 0x5100_8000), 0x0080_0000, 1)
            .unwrap();
        let valid = [ExecutionResource::coherent(&resource, 0..PAGE, 0x00c0_0000, Access::ReadOnly).unwrap()];
        let mut other_command = Arena([0; COMMAND_BYTES + SLM_TPC_STRIDE]);
        let other_command = Dma::new(&mut other_command.0[..COMMAND_BYTES], 0x5100_0000);
        assert!(ExecutionMappings::build(&issued.plan, &other_command, &issued.scratch, &context, &valid).is_err());
        assert!(ExecutionMappings::build(&issued.plan, &issued.command, &other_scratch, &context, &valid).is_err());
        for va in [0x0060_2000, 0x0080_0000, 0x0200_0000, REGION] {
            let items = [ExecutionResource::coherent(&resource, PAGE..2 * PAGE, va, Access::ReadOnly).unwrap()];
            assert!(ExecutionMappings::build(&issued.plan, &issued.command, &issued.scratch, &context, &items).is_err());
        }
        let aliases = [
            ExecutionResource::coherent(&resource, 0..2 * PAGE, 0x00c0_0000, Access::ReadOnly).unwrap(),
            ExecutionResource::coherent(&resource, PAGE..2 * PAGE, 0x00e0_0000, Access::ReadWrite).unwrap(),
        ];
        assert!(ExecutionMappings::build(&issued.plan, &issued.command, &issued.scratch, &context, &aliases).is_err());
        assert!(ExecutionMappings::build(&issued.plan, &issued.command, &issued.scratch, &context, &[]).is_err());
        let mut large = [0; (MAX_EXECUTION_RESOURCES + 1) * PAGE as usize];
        let large = Dma::new(&mut large, 0x5300_0000);
        let resources: [_; MAX_EXECUTION_RESOURCES + 1] = core::array::from_fn(|index| {
            let offset = index as u64 * PAGE;
            ExecutionResource::coherent(&large, offset..offset + PAGE, 0x00c0_0000 + offset, Access::ReadOnly).unwrap()
        });
        assert!(ExecutionMappings::build(&issued.plan, &issued.command, &issued.scratch, &context, &resources).is_err());
        assert!(ExecutionMappings::build(
            &issued.plan, &issued.command, &issued.scratch, &context, &resources[..MAX_EXECUTION_RESOURCES],
        ).is_ok());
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
