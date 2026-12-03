// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Per-channel R535 GR context ownership and promotion preparation.
//! No channel schedule, class object, GPFIFO publication, or retirement here.

use crate::{display_vram::GrVramReservation, external_vas::ExternalVas,
    gr_context::{self, ContextRequirements, PromoteEntry, PromotionKind},
    gr_golden::{GoldenContext, GoldenLease, GoldenPlan, PromotedGrChannel}, gr_vm::{self, MappedExtent},
    layout, pte::{Access, Aperture}, rm::{self, GrPromotionReceipt, Session},
    tlb, Clock, Dma, Error, Mmio};

const PRIVATE: usize = 2;
const CHANNEL_CONTEXTS: usize = gr_context::CONTEXT_COUNT - 1;
const REGION_END: u64 = (gr_vm::MAX_WINDOWS as u64) << 21;

/// Eight R535 buffer VAs in one private channel VAS, including borrowed
/// golden physical buffers that are independently remapped for this channel.
pub struct ChannelPlan {
    pub spans: [MappedExtent; CHANNEL_CONTEXTS],
    pub promotion: [PromoteEntry; CHANNEL_CONTEXTS],
    pub end_va: u64,
}

impl ChannelPlan {
    pub fn build(requirements: &ContextRequirements,
        extents: &[layout::Range; CHANNEL_CONTEXTS], start_va: u64) -> Result<Self, Error> {
        if requirements.engine != 0 || start_va == 0 || start_va % 4096 != 0
            || start_va >= REGION_END {
            return Err(Error::Gsp("invalid private GR context VA base"));
        }
        let mut next = start_va;
        let mut spans: [Option<MappedExtent>; CHANNEL_CONTEXTS] = core::array::from_fn(|_| None);
        let mut promotion = [PromoteEntry { gpu_physical: 0, gpu_virtual: 0,
            bytes: 0, physical_attr: 0, id: 0, initialize: false,
            nonmapped: false }; CHANNEL_CONTEXTS];
        for (index, ((required, extent), slot)) in requirements.buffers[..CHANNEL_CONTEXTS]
            .iter().zip(extents).zip(spans.iter_mut()).enumerate() {
            let private = index < PRIVATE;
            let physical_end = extent.addr.checked_add(extent.size)
                .ok_or(Error::Gsp("GR context physical extent overflow"))?;
            if private == required.global || extent.addr == 0 || extent.addr % 4096 != 0
                || extent.size == 0 || extent.size % 4096 != 0
                || extent.size < required.bytes || physical_end > 1 << 37
                || extents[..index].iter().any(|prior| {
                    let Some(prior_end) = prior.addr.checked_add(prior.size) else { return true };
                    extent.addr < prior_end && prior.addr < physical_end
                }) {
                return Err(Error::Gsp("invalid owned GR context extent"));
            }
            let pa_align = 1u64 << required.page_shift;
            let va_align = (1u64 << required.align_shift).max(4096);
            if extent.addr % pa_align != 0 || !va_align.is_power_of_two() {
                return Err(Error::Gsp("misaligned GR context physical extent"));
            }
            let va = next.checked_add(va_align - 1)
                .map(|value| value & !(va_align - 1))
                .ok_or(Error::Gsp("GR context VA overflow"))?;
            next = va.checked_add(extent.size)
                .ok_or(Error::Gsp("GR context VA overflow"))?;
            if next > REGION_END { return Err(Error::Gsp("GR context exceeds private VAS window")); }
            let initialize = private && required.initialize;
            promotion[index] = PromoteEntry {
                gpu_physical: if initialize { extent.addr } else { 0 },
                gpu_virtual: va,
                bytes: if initialize { required.bytes } else { 0 },
                physical_attr: if initialize { 4 } else { 0 },
                id: required.promote_id, initialize, nonmapped: false,
            };
            *slot = Some(MappedExtent { gpu_va: va,
                backing: extent.addr..physical_end,
                aperture: Aperture::LocalVideo,
                access: if required.read_only { Access::ReadOnly } else { Access::ReadWrite },
            });
        }
        requirements.validate_promotion(PromotionKind::Channel, &promotion)?;
        Ok(Self { spans: spans.map(Option::unwrap), promotion, end_va: next })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State { Reserved, Uncertain, Attached, Promoted }

/// MAIN/PATCH physical VRAM is reserved in the same allocator as the golden
/// context. The borrowed golden lease keeps all six global extents alive.
/// Coherent tables are held after staging, including uncertain RM replies.
pub struct ChannelContextOwner<'golden, 'epoch, 'dma> {
    _golden: GoldenLease<'golden, 'epoch>,
    _private: [GrVramReservation; PRIVATE],
    plan: ChannelPlan,
    command: Option<Dma<'dma>>,
    tables: Option<Dma<'dma>>,
    vas: Option<ExternalVas>,
    state: State,
    receipt: Option<GrPromotionReceipt>,
    admitted: Option<PromotedGrChannel>,
}

impl<'golden, 'epoch, 'dma> ChannelContextOwner<'golden, 'epoch, 'dma> {
    pub fn reserve(golden: &'golden mut GoldenContext<'epoch>,
        requirements: ContextRequirements, start_va: u64) -> Result<Self, Error> {
        if golden.plan().requirements != requirements {
            return Err(Error::Gsp("child GR context does not match golden KGR receipt"));
        }
        let layout = GoldenPlan::from_kgr(requirements)?;
        let main = golden.reserve_child_buffer(layout.slots[0].reserve_bytes,
            layout.slots[0].alignment)?;
        let patch = golden.reserve_child_buffer(layout.slots[1].reserve_bytes,
            layout.slots[1].alignment)?;
        let lease = golden.lease().ok_or(Error::Gsp("golden GR context not initialized"))?;
        let mut extents = [layout::Range::default(); CHANNEL_CONTEXTS];
        extents[0] = main.extent();
        extents[1] = patch.extent();
        for (index, required) in requirements.buffers[..CHANNEL_CONTEXTS].iter().enumerate().skip(PRIVATE) {
            extents[index] = lease.global(required.promote_id)
                .ok_or(Error::Gsp("golden global GR buffer missing"))?;
        }
        let plan = ChannelPlan::build(&requirements, &extents, start_va)?;
        Ok(Self { _golden: lease, _private: [main, patch], plan,
            command: None, tables: None, vas: None, state: State::Reserved,
            receipt: None, admitted: None })
    }

    pub fn plan(&self) -> &ChannelPlan { &self.plan }

    /// Stage all command and context pages under one coherent root, then
    /// allocate/attach its VAS. The owner retains command DMA, context VRAM,
    /// and table DMA on *every* failure. No channel is scheduled here.
    ///
    /// # Safety
    /// The command and table DMA are mapped under this exact GPU epoch,
    /// disjoint from every context reservation, and remain pinned
    /// through verified channel teardown/reset even after transport failure.
    pub unsafe fn stage_and_attach(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, handle: u32,
        command_dma: Dma<'dma>, tables: Dma<'dma>,
        command: &[MappedExtent; 8]) -> Result<u64, Error> {
        if self.state != State::Reserved || self.command.is_some()
            || self.tables.is_some() || self.vas.is_some() {
            return Err(Error::Gsp("GR channel context already attempted"));
        }
        self.state = State::Uncertain;
        self.command = Some(command_dma);
        self.tables = Some(tables);
        let owned = self.command.as_ref().unwrap();
        let owned_end = owned.bus.checked_add(owned.len() as u64)
            .ok_or(Error::Gsp("GR command DMA extent overflow"))?;
        let command_base = command[0].gpu_va;
        if owned.bus == 0 || owned.bus % 4096 != 0 || owned.len() < 8 * 4096
            || command_base == 0 || command_base % (1 << 21) != 0
            || command.iter().enumerate().any(|(index, span)| {
                let physical = owned.bus + index as u64 * 4096;
                span.gpu_va != command_base + index as u64 * 4096
                    || span.backing != (physical..physical + 4096)
                    || span.aperture != Aperture::CoherentSystem
                    || span.access != if matches!(index, 3 | 4 | 6 | 7) {
                        Access::ReadWrite } else { Access::ReadOnly }
                    || span.backing.end > owned_end
            }) {
            return Err(Error::Gsp("GR command pages lack the retained DMA lease"));
        }
        let spans: [MappedExtent; 16] = core::array::from_fn(|index| {
            if index < 8 { command[index].clone() }
            else { self.plan.spans[index - 8].clone() }
        });
        let root = unsafe { gr_vm::stage_coherent(self.tables.as_mut().unwrap(), &spans) }?;
        let vas = unsafe { ExternalVas::coherent_sysmem(handle, root..root + 4096) }
            .ok_or(Error::Gsp("invalid GR context root"))?;
        self.vas = Some(vas);
        self.vas.as_mut().unwrap().allocate(session, mmio, clock)?;
        unsafe { self.vas.as_mut().unwrap().attach(session, mmio, clock) }?;
        unsafe { tlb::invalidate_new(mmio, clock, root, tlb::Aperture::CoherentSystem) }?;
        self.state = State::Attached;
        Ok(root)
    }

    pub fn attached_vas(&self) -> Option<&ExternalVas> {
        matches!(self.state, State::Attached | State::Promoted)
            .then(|| self.vas.as_ref()).flatten()
    }

    pub fn promotion_receipt(&self) -> Option<GrPromotionReceipt> { self.receipt }
    pub fn promoted_identity(&self) -> Option<PromotedGrChannel> { self.admitted }

    /// Requires a previously acknowledged C56F allocation bound to this
    /// attached VAS. A promotion receipt still does not establish execution.
    ///
    /// # Safety
    /// The caller has correlated the live C56F channel to this VAS and kept
    /// the command backing pinned. Retain all leases after any uncertain RPC
    /// until the channel is independently idle/retired or the GPU is reset.
    pub unsafe fn promote(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock,
        subdevice: u32, channel: u32) -> Result<GrPromotionReceipt, Error> {
        if self.state != State::Attached || channel == 0 {
            return Err(Error::Gsp("GR channel VAS not ready for promotion"));
        }
        let params = gr_context::encode_promotion(rm::CLIENT, channel, &self.plan.promotion)?;
        self.state = State::Uncertain;
        let receipt = unsafe { session.promote_gr_context(mmio, clock,
            rm::CLIENT, subdevice, &params) }?;
        if receipt.client() != rm::CLIENT || receipt.channel() != channel
            || receipt.entries() != CHANNEL_CONTEXTS as u32 {
            return Err(Error::Gsp("uncorrelated child GR promotion receipt"));
        }
        if session.poll_events(mmio, clock, 64)? == 64 || session.first_fault().is_some() {
            return Err(Error::Gsp("GR promotion left a fault or event backlog"));
        }
        let admitted = self._golden.admit_channel(receipt)?;
        self.receipt = Some(receipt);
        self.admitted = Some(admitted);
        self.state = State::Promoted;
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirements() -> ContextRequirements {
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for source in [0x00, 0x10, 0x11, 0x12, 0x13, 0x14, 0x17, 0x18] {
            let at = source * 8;
            raw[at..at + 4].copy_from_slice(&0x1100u32.to_le_bytes());
        }
        gr_context::parse(&raw, 0).unwrap()
    }

    #[test]
    fn child_plan_remaps_golden_globals_and_keeps_private_physical() {
        let requirements = requirements();
        let extents = core::array::from_fn(|index| layout::Range {
            addr: 0x0010_0000 + index as u64 * 0x0010_0000,
            size: if index == 0 { 0x42000 } else { 0x2000 },
        });
        let plan = ChannelPlan::build(&requirements, &extents, 0x0200_0000).unwrap();
        assert_eq!(plan.promotion[0].gpu_physical, extents[0].addr);
        assert_eq!(plan.promotion[1].gpu_physical, extents[1].addr);
        for index in 2..CHANNEL_CONTEXTS {
            assert_eq!(plan.promotion[index].gpu_physical, 0);
            assert_eq!(plan.spans[index].backing.start, extents[index].addr);
            assert_ne!(plan.promotion[index].gpu_virtual, 0);
        }
        assert_eq!(plan.promotion[7].id, 10);
        assert_eq!(plan.spans[7].access, Access::ReadOnly);
        assert!(plan.end_va < REGION_END);
    }

    #[test]
    fn rejects_short_physical_lease_and_va_overflow() {
        let requirements = requirements();
        let mut extents = core::array::from_fn(|index| layout::Range {
            addr: 0x0010_0000 + index as u64 * 0x0010_0000,
            size: if index == 0 { 0x42000 } else { 0x2000 },
        });
        extents[0].size = 0x1000;
        assert!(ChannelPlan::build(&requirements, &extents, 0x0200_0000).is_err());
        extents[0].size = 0x42000;
        assert!(ChannelPlan::build(&requirements, &extents, REGION_END - 0x1000).is_err());
        extents[3] = extents[2];
        assert!(ChannelPlan::build(&requirements, &extents, 0x0200_0000).is_err());
    }
}
