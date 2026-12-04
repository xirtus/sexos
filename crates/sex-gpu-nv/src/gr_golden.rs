// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Owned R535 golden GR context plan. No GPFIFO publication lives here.
//!
//! Nouveau v6.13 `engine/gr/r535.c` reserves nine context buffers, promotes
//! them on a golden C56F channel, then allocates C797 to initialize GR. Its
//! later ordinary channels borrow global physical buffers but map those
//! buffers into each channel's *own* VAS. This owner retains its host VRAM
//! allocator borrow and every reservation through uncertain RPC outcomes.

use crate::{channel::HostChannelReservation, display_vram::{GrVramReservation, HostVramEpoch},
    external_vas::ExternalVas, gr_vm::{self, MappedExtent},
    gr_context::{self, ContextRequirements, PromoteEntry, PromotionKind},
    layout::Range, pte::{Access, Aperture}, pramin,
    r535_vas::R535Vas, rm_tree::RmTree,
    rm::{self, GrAllocTelemetry, GrPromotionReceipt, Session}, tlb, wr32, wr64,
    Clock, Dma, Error, Mmio};

const N: usize = gr_context::CONTEXT_COUNT;
const GOLDEN_CHANNEL_BYTES: u64 = 0x12000;
const GOLDEN_METHOD_BYTES: u64 = 0x5000;
const REGION_BYTES: u64 = (gr_vm::MAX_WINDOWS as u64) << 21;

/// NVIDIA R535 `NV_CHANNELGPFIFO_ALLOCATION_PARAMETERS` for the direct golden
/// channel in Nouveau `r535_gr_oneinit`. This channel never publishes GPFIFO.
pub fn encode_golden_channel_params(vas: u32, backing: Range)
    -> Result<[u8; crate::channel::PARAM_BYTES], Error>
{
    if vas == 0 || backing.size != GOLDEN_CHANNEL_BYTES || backing.addr % 4096 != 0
        || backing.end() > 1 << 37 {
        return Err(Error::Gsp("invalid golden GR channel backing"));
    }
    let mut out = [0u8; crate::channel::PARAM_BYTES];
    wr32(&mut out, 16, 512); // gpFifoOffset stays zero
    wr32(&mut out, 20, (1 << 5) | (1 << 21)); // privileged, fixed USERD page
    wr32(&mut out, 28, vas);
    wr32(&mut out, 128, 1); // GR0
    let mut descriptor = |at: usize, base: u64, bytes: u64| {
        wr64(&mut out, at, base);
        wr64(&mut out, at + 8, bytes);
        wr32(&mut out, at + 16, 2); // local VRAM
        wr32(&mut out, at + 20, 1); // cacheable
    };
    descriptor(144, backing.addr, 4096); // instance
    descriptor(168, backing.addr + 4096, 512); // USERD
    descriptor(192, backing.addr, 512); // RAMFC
    descriptor(216, backing.addr + 8192, GOLDEN_METHOD_BYTES);
    wr32(&mut out, 244, 1 | (1 << 2) | (1 << 4)); // ADMIN, no notifiers
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotPlan {
    pub id: u16,
    pub bytes: u64,
    pub reserve_bytes: u64,
    pub alignment: u64,
    pub global: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GoldenPlan {
    pub requirements: ContextRequirements,
    pub slots: [SlotPlan; N],
    pub total_reserve_bytes: u64,
}

impl GoldenPlan {
    /// Turn KGR's sizes into page-rounded VRAM reservations. The caller still
    /// needs a qualified, exclusive host VRAM epoch and inherited exclusions.
    pub fn from_kgr(requirements: ContextRequirements) -> Result<Self, Error> {
        let mut slots = [SlotPlan { id: 0, bytes: 0, reserve_bytes: 0,
            alignment: 0, global: false }; N];
        let mut total = 0u64;
        for (slot, requirement) in slots.iter_mut().zip(requirements.buffers) {
            let page = 1u64 << requirement.page_shift;
            let alignment = 1u64 << requirement.align_shift;
            let reserve_bytes = requirement.bytes.checked_next_multiple_of(page)
                .ok_or(Error::Gsp("GR context reservation size overflow"))?;
            if reserve_bytes == 0 || reserve_bytes > 1 << 30 || alignment < page
                || alignment > 1 << 30 || requirement.bytes == 0
            {
                return Err(Error::Gsp("invalid R535 golden context size/alignment"));
            }
            total = total.checked_add(reserve_bytes)
                .ok_or(Error::Gsp("GR golden context total overflow"))?;
            *slot = SlotPlan { id: requirement.promote_id, bytes: requirement.bytes,
                reserve_bytes, alignment, global: requirement.global };
        }
        Ok(Self { requirements, slots, total_reserve_bytes: total })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State { Reserved, StageUncertain, Attached, ChannelUncertain, ChannelAllocated,
    PromotionUncertain, Promoted, InitUncertain, Ready }

#[derive(Clone, Copy, PartialEq, Eq)]
enum ZeroState { Unstaged, Uncertain, Verified }

/// Eight mapped buffers and the nonmapped privilege-access buffer. These
/// addresses are valid only in the golden channel's VAS.
pub struct GoldenMappingPlan {
    pub spans: [MappedExtent; N - 1],
    pub mapped_va: [Option<u64>; N],
    pub end_va: u64,
}

pub(crate) fn overlaps_reserved(spans: &[MappedExtent], reserved: core::ops::Range<u64>) -> bool {
    spans.iter().any(|span| {
        let Some(end) = span.backing.end.checked_sub(span.backing.start)
            .and_then(|bytes| span.gpu_va.checked_add(bytes)) else { return true };
        span.gpu_va < reserved.end && reserved.start < end
    })
}

/// Current or last completed step of the optional local-root diagnostic. A
/// failed page write reports how many earlier pages passed PRAMIN readback.
#[derive(Clone, Copy, Debug)]
pub struct LocalRootTrace {
    pub stage: &'static str,
    pub pages_verified: usize,
    pub extent: Option<Range>,
    pub root: Option<u64>,
}

impl Default for LocalRootTrace {
    fn default() -> Self {
        Self { stage: "start", pages_verified: 0, extent: None, root: None }
    }
}

/// All golden GR context VRAM stays reserved in the shared `DisplayVram`
/// allocator even if this value is dropped. Keep the allocator itself alive
/// until an independently verified reset, including on partial construction.
pub struct GoldenContext<'a> {
    epoch: HostVramEpoch<'a>,
    plan: GoldenPlan,
    buffers: [GrVramReservation; N],
    channel_backing: GrVramReservation,
    local_tables: Option<GrVramReservation>,
    tables: Option<Dma<'static>>,
    vas: Option<ExternalVas>,
    fresh_vas: Option<FreshVasIdentity>,
    mapping: Option<GoldenMappingPlan>,
    zero_state: ZeroState,
    channel: Option<u32>,
    state: State,
    receipt: Option<GrPromotionReceipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FreshVasIdentity { client: u32, device: u32, subdevice: u32, vas: u32 }

impl<'a> GoldenContext<'a> {
    pub fn reserve(mut epoch: HostVramEpoch<'a>, plan: GoldenPlan) -> Result<Self, Error> {
        let mut pending: [Option<GrVramReservation>; N] = core::array::from_fn(|_| None);
        for (slot, reservation) in pending.iter_mut().zip(plan.slots) {
            // DisplayVram records every successful slot before this token is
            // returned. An error keeps all earlier extents unavailable.
            *slot = Some(epoch.reserve_gr_context(reservation.reserve_bytes,
                reservation.alignment)?);
        }
        let buffers = pending.map(Option::unwrap);
        // Nouveau r535_gr_oneinit keeps 0x12000 bytes of local instance,
        // USERD and method-buffer backing for its privileged golden C56F.
        let channel_backing = epoch.reserve_gr_context(GOLDEN_CHANNEL_BYTES, 4096)?;
        Ok(Self { epoch, plan, buffers, channel_backing, local_tables: None,
            tables: None, vas: None, fresh_vas: None, mapping: None,
            zero_state: ZeroState::Unstaged, channel: None,
            state: State::Reserved, receipt: None })
    }

    pub fn plan(&self) -> &GoldenPlan { &self.plan }

    pub fn extent(&self, id: u16) -> Option<Range> {
        self.plan.slots.iter().position(|slot| slot.id == id)
            .map(|index| self.buffers[index].extent())
    }

    pub fn channel_backing(&self) -> Range { self.channel_backing.extent() }

    /// Zero and read back each KGR buffer marked for initialization and the
    /// complete 0x12000-byte golden instance/USERD/method block. A failed
    /// write permanently closes this owner until verified reset.
    ///
    /// # Safety
    /// The caller has exclusive PRAMIN selector access, proven VRAM custody,
    /// and no channel or firmware client can reference these fresh extents.
    pub unsafe fn stage_initial_memory(&mut self, mmio: &mut impl Mmio,
        scratch: &mut [u8; 4096]) -> Result<(), Error> {
        if self.state != State::Reserved || self.zero_state != ZeroState::Unstaged {
            return Err(Error::Gsp("golden GR memory already staged or attempted"));
        }
        self.zero_state = ZeroState::Uncertain;
        scratch.fill(0);
        let mut pages = 0usize;
        for (index, required) in self.plan.requirements.buffers.iter().enumerate() {
            if !required.initialize { continue; }
            let extent = self.buffers[index].extent();
            for offset in (0..extent.size).step_by(4096) {
                pages += 1;
                if pages > 1024 { return Err(Error::Gsp("golden GR zeroing page budget exceeded")); }
                unsafe { pramin::stage_page(mmio, extent.addr..extent.end(),
                    extent.addr + offset, scratch) }?;
            }
        }
        let backing = self.channel_backing.extent();
        for offset in (0..backing.size).step_by(4096) {
            pages += 1;
            if pages > 1024 { return Err(Error::Gsp("golden GR zeroing page budget exceeded")); }
            unsafe { pramin::stage_page(mmio, backing.addr..backing.end(),
                backing.addr + offset, scratch) }?;
        }
        self.zero_state = ZeroState::Verified;
        Ok(())
    }

    /// Place the eight mapped golden context buffers in a private 256 MiB VA
    /// region. ID 10 is nonmapped per Nouveau; ID 11 is mapped separately.
    pub fn mapping_plan(&self, start_va: u64) -> Result<GoldenMappingPlan, Error> {
        if start_va == 0 || start_va % (1 << 21) != 0 || start_va >= REGION_BYTES {
            return Err(Error::Gsp("invalid golden GR context VA base"));
        }
        let mut next = start_va;
        let mut mapped_va = [None; N];
        let mut spans: [Option<MappedExtent>; N - 1] = core::array::from_fn(|_| None);
        let mut mapped = 0;
        for (index, slot) in self.plan.slots.iter().enumerate() {
            if slot.id == 10 { continue; }
            let extent = self.buffers[index].extent();
            let align = slot.alignment;
            let va = next.checked_add(align - 1)
                .map(|value| value & !(align - 1))
                .ok_or(Error::Gsp("golden GR context VA overflow"))?;
            next = va.checked_add(extent.size)
                .filter(|end| *end <= REGION_BYTES)
                .ok_or(Error::Gsp("golden GR context exceeds VA region"))?;
            mapped_va[index] = Some(va);
            spans[mapped] = Some(MappedExtent {
                gpu_va: va, backing: extent.addr..extent.end(),
                aperture: Aperture::LocalVideo,
                access: if self.plan.requirements.buffers[index].read_only {
                    Access::ReadOnly } else { Access::ReadWrite },
                privileged: true,
            });
            mapped += 1;
        }
        if mapped != N - 1 { return Err(Error::Gsp("incomplete golden GR mapping plan")); }
        Ok(GoldenMappingPlan { spans: spans.map(Option::unwrap), mapped_va, end_va: next })
    }

    /// Stage private multi-window page tables and attach the golden VAS.
    /// This does not allocate or schedule the golden channel. The table lease
    /// remains held after any error and may never be reused in this epoch.
    ///
    /// # Safety
    /// The coherent table DMA and all nine VRAM extents belong to this GPU
    /// epoch. Every buffer requiring initialization has been zeroed, and no
    /// GPU can walk these tables until the attached VAS is acknowledged.
    pub unsafe fn stage_and_attach(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, handle: u32,
        tables: Dma<'static>, start_va: u64) -> Result<u64, Error> {
        if self.state != State::Reserved || self.zero_state != ZeroState::Verified
            || self.tables.is_some() || self.vas.is_some() {
            return Err(Error::Gsp("golden GR VAS already attempted"));
        }
        self.state = State::StageUncertain;
        self.tables = Some(tables);
        let plan = self.mapping_plan(start_va)?;
        let root = unsafe { gr_vm::stage_coherent(self.tables.as_mut().unwrap(), &plan.spans) }?;
        let vas = unsafe { ExternalVas::coherent_sysmem(handle, root..root + 4096) }
            .ok_or(Error::Gsp("invalid golden GR VAS root"))?;
        self.vas = Some(vas);
        self.vas.as_mut().unwrap().allocate(session, mmio, clock)?;
        unsafe { self.vas.as_mut().unwrap().attach(session, mmio, clock) }?;
        unsafe { tlb::invalidate_new(mmio, clock, root, tlb::Aperture::CoherentSystem) }?;
        self.mapping = Some(plan);
        self.state = State::Attached;
        Ok(root)
    }

    /// Stage the same golden mapping in a private local-VRAM hierarchy, as
    /// Nouveau R535 does for its VAS root. The coherent DMA slice is only a
    /// CPU staging image; every page is written and read back through PRAMIN
    /// before the root is attached. Both leases remain retained on any error.
    ///
    /// # Safety
    /// The caller owns the fresh GA104 host VRAM epoch, exclusive PRAMIN
    /// selector, coherent staging slice, and all unpublished context extents.
    /// No other GPU client may reference these pages until attach succeeds.
    pub unsafe fn stage_and_attach_local(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, handle: u32,
        tables: Dma<'static>, start_va: u64, trace: &mut LocalRootTrace) -> Result<u64, Error> {
        *trace = LocalRootTrace::default();
        if self.state != State::Reserved || self.zero_state != ZeroState::Verified
            || self.tables.is_some() || self.vas.is_some() || self.local_tables.is_some() {
            return Err(Error::Gsp("golden GR local VAS already attempted"));
        }
        self.state = State::StageUncertain;
        let required = gr_vm::TABLE_PAGES * 4096;
        if tables.len() < required {
            return Err(Error::Gsp("insufficient golden GR staging image"));
        }
        self.tables = Some(tables);
        self.local_tables = Some(self.epoch.reserve_gr_context(required as u64, 4096)?);
        let local = self.local_tables.as_ref().unwrap().extent();
        trace.stage = "reserved";
        trace.extent = Some(local);
        let local_range = local.addr..local.end();
        let plan = self.mapping_plan(start_va)?;
        let image = &mut self.tables.as_mut().unwrap().cpu[..required];
        let root = gr_vm::stage_local_image(image, local_range.clone(), &plan.spans)?;
        trace.stage = "image";
        trace.root = Some(root);
        for offset in (0..required).step_by(4096) {
            let page: &[u8; 4096] = image[offset..offset + 4096].try_into()
                .map_err(|_| Error::Gsp("invalid golden GR table page"))?;
            trace.stage = "pramin";
            unsafe { pramin::stage_page(mmio, local_range.clone(),
                local.addr + offset as u64, page) }?;
            trace.pages_verified += 1;
        }
        trace.stage = "verified";
        let vas = unsafe { ExternalVas::new(handle, root..root + 4096) }
            .ok_or(Error::Gsp("invalid local golden GR VAS root"))?;
        self.vas = Some(vas);
        self.vas.as_mut().unwrap().allocate(session, mmio, clock)?;
        trace.stage = "vas_allocated";
        unsafe { self.vas.as_mut().unwrap().attach(session, mmio, clock) }?;
        trace.stage = "vas_attached";
        unsafe { tlb::invalidate_new(mmio, clock, root, tlb::Aperture::LocalVram) }?;
        trace.stage = "tlb_invalidated";
        self.mapping = Some(plan);
        self.state = State::Attached;
        Ok(root)
    }

    pub fn local_table_extent(&self) -> Option<Range> {
        self.local_tables.as_ref().map(GrVramReservation::extent)
    }

    pub fn attached_vas(&self) -> Option<&ExternalVas> {
        matches!(self.state, State::Attached | State::ChannelAllocated
            | State::Promoted | State::Ready)
            .then(|| self.vas.as_ref()).flatten()
    }

    /// Admit a separately staged, fresh-client R535 VAS. This changes only
    /// the host owner's state; the caller already performed the GSP handoff.
    /// The VAS owner, RM tree, table image and all VRAM reservations must stay
    /// retained for this entire GPU epoch, including an uncertain GR reply.
    ///
    /// # Safety
    /// The R535 VAS's reserved directories and every `mapping_plan(start_va)`
    /// span were staged in owned local VRAM, read back, and mapped privileged
    /// with the stated access before its correlated control reply. No other
    /// client may change those pages while this golden channel is live.
    pub unsafe fn accept_fresh_vas(&mut self, tree: &RmTree, vas: &R535Vas<'_>,
        start_va: u64) -> Result<(), Error> {
        if self.state != State::Reserved || self.zero_state != ZeroState::Verified
            || self.vas.is_some() || self.fresh_vas.is_some() || self.tables.is_some() {
            return Err(Error::Gsp("golden GR fresh VAS already attempted"));
        }
        let (client, device, subdevice) = tree.identity()
            .ok_or(Error::Gsp("golden GR fresh RM tree not ready"))?;
        if vas.attached_identity() != Some((client, crate::r535_vas::VAS_HANDLE)) {
            return Err(Error::Gsp("golden GR fresh VAS not correlated"));
        }
        let mapping = self.mapping_plan(start_va)?;
        if overlaps_reserved(&mapping.spans, vas.reserved_interval()) {
            return Err(Error::Gsp("golden GR mapping overlaps reserved R535 VAS"));
        }
        self.fresh_vas = Some(FreshVasIdentity { client, device, subdevice,
            vas: crate::r535_vas::VAS_HANDLE });
        self.mapping = Some(mapping);
        self.state = State::Attached;
        Ok(())
    }

    /// Exact Nouveau R535 golden C56F allocation layout: no GPFIFO VA,
    /// 512 entries, privileged/admin, local instance and method backing.
    pub fn channel_params(&self) -> Result<[u8; crate::channel::PARAM_BYTES], Error> {
        let vas = self.fresh_vas.map(|identity| identity.vas).or_else(|| self.attached_vas()
            .and_then(ExternalVas::attached_handle)
        ).ok_or(Error::Gsp("golden GR VAS is not attached"))?;
        encode_golden_channel_params(vas, self.channel_backing.extent())
    }

    /// Allocate the privileged golden C56F without scheduling or publishing
    /// an entry. The owner holds instance/USERD/method backing on any error.
    ///
    /// # Safety
    /// Same verified fresh GA104/R535 generation, attached VAS, exclusive
    /// channel handle and initialized local backing as `stage_and_attach`.
    pub unsafe fn allocate_channel(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock,
        channel: u32, telemetry: &mut Option<GrAllocTelemetry>) -> Result<(), Error> {
        if self.state != State::Attached || self.fresh_vas.is_some()
            || channel != 0xf1f0_0000 {
            return Err(Error::Gsp("invalid golden GR channel allocation state/handle"));
        }
        let params = self.channel_params()?;
        self.state = State::ChannelUncertain;
        unsafe { session.alloc_gr_channel_observed(mmio, clock,
            channel, 1, &params, telemetry) }?;
        self.channel = Some(channel);
        self.state = State::ChannelAllocated;
        Ok(())
    }

    /// Allocate the golden C56F under the same fresh client/device that owns
    /// the admitted R535 VAS. No channel work is submitted.
    ///
    /// # Safety
    /// The fresh tree, VAS, context pages, channel backing and verified table
    /// image remain retained through any ambiguous reply or GPU reset. The
    /// reservation comes from this GPU epoch's sole USERD-key allocator.
    pub unsafe fn allocate_channel_fresh(&mut self, tree: &RmTree,
        session: &mut Session<'_, '_>, mmio: &mut impl Mmio, clock: &mut impl Clock,
        channel: u32, reservation: &HostChannelReservation,
        telemetry: &mut Option<GrAllocTelemetry>) -> Result<(), Error> {
        let identity = self.fresh_vas
            .ok_or(Error::Gsp("golden GR fresh VAS not admitted"))?;
        // The fixed golden request encodes USERD page/index zero and GR0.
        if self.state != State::Attached || channel != 0xf1f0_0000
            || reservation.id != 0 || reservation.engine != 1
            || reservation.gr_route.is_none_or(|route| route.index != 0)
            || tree.identity() != Some((identity.client, identity.device, identity.subdevice)) {
            return Err(Error::Gsp("invalid fresh golden GR channel identity"));
        }
        let params = self.channel_params()?;
        self.state = State::ChannelUncertain;
        unsafe { session.alloc_gr_channel_for(mmio, clock, identity.client,
            identity.device, channel, 1, &params, telemetry) }?;
        self.channel = Some(channel);
        self.state = State::ChannelAllocated;
        Ok(())
    }

    /// Child channels reserve their private MAIN/PATCH buffers in the same
    /// allocator. A golden lease is borrowed only after those allocations.
    pub fn reserve_child_buffer(&mut self, bytes: u64, alignment: u64)
        -> Result<GrVramReservation, Error>
    {
        if self.state != State::Ready {
            return Err(Error::Gsp("GR golden object initialization incomplete"));
        }
        self.epoch.reserve_gr_context(bytes, alignment)
    }

    /// Submit golden context promotion only after the caller has mapped all
    /// non-private buffers in this golden channel's VAS. `mapped_va[7]` (ID 10)
    /// must be `None`; every other slot has a private GPU VA. This does not
    /// allocate C797 or prove its golden initialization completed.
    ///
    /// # Safety
    /// The caller owns the exact channel, attached VAS, nine physical extents
    /// (zeroed where KGR says initialize), GPU mappings, and a private,
    /// initialized instance/USERD/ring. Retain all
    /// of them through uncertain replies until a verified teardown/reset.
    pub unsafe fn promote(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, client: u32,
        subdevice: u32, channel: u32, mapped_va: [Option<u64>; N],
        request_trace: &mut Option<[u8; gr_context::PROMOTE_BYTES]>,
    ) -> Result<GrPromotionReceipt, Error> {
        if self.fresh_vas.is_some() || client != rm::CLIENT || subdevice != rm::SUBDEVICE {
            return Err(Error::Gsp("golden GR boot promotion identity mismatch"));
        }
        unsafe { self.promote_inner(session, mmio, clock, client, subdevice,
            channel, mapped_va, request_trace, false) }
    }

    /// Promote under the fresh VMM's subdevice and client after its C56F
    /// allocation. This retains every context extent after a rejected reply.
    ///
    /// # Safety
    /// The supplied tree owns this channel and VAS, and the exact privileged
    /// mappings in `mapped_va` remain live until verified retirement/reset.
    pub unsafe fn promote_fresh(&mut self, tree: &RmTree,
        session: &mut Session<'_, '_>, mmio: &mut impl Mmio, clock: &mut impl Clock,
        channel: u32, mapped_va: [Option<u64>; N],
        request_trace: &mut Option<[u8; gr_context::PROMOTE_BYTES]>,
    ) -> Result<GrPromotionReceipt, Error> {
        let identity = self.fresh_vas
            .ok_or(Error::Gsp("golden GR fresh VAS not admitted"))?;
        if tree.identity() != Some((identity.client, identity.device, identity.subdevice)) {
            return Err(Error::Gsp("golden GR fresh promotion tree mismatch"));
        }
        unsafe { self.promote_inner(session, mmio, clock, identity.client,
            identity.subdevice, channel, mapped_va, request_trace, true) }
    }

    unsafe fn promote_inner(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, client: u32,
        subdevice: u32, channel: u32, mapped_va: [Option<u64>; N],
        request_trace: &mut Option<[u8; gr_context::PROMOTE_BYTES]>, fresh: bool,
    ) -> Result<GrPromotionReceipt, Error> {
        *request_trace = None;
        if self.state != State::ChannelAllocated || self.channel != Some(channel)
            || self.mapping.as_ref().is_none_or(|plan| plan.mapped_va != mapped_va) {
            return Err(Error::Gsp("golden GR promotion already attempted or wrong client"));
        }
        let mut entries = [PromoteEntry { gpu_physical: 0, gpu_virtual: 0,
            bytes: 0, physical_attr: 0, id: 0, initialize: false,
            nonmapped: false }; N];
        for (index, (entry, required)) in entries.iter_mut()
            .zip(self.plan.requirements.buffers).enumerate()
        {
            let nonmapped = required.promote_id == 10;
            let virtual_address = match (nonmapped, mapped_va[index]) {
                (true, None) => 0,
                (false, Some(va)) => va,
                _ => return Err(Error::Gsp("golden GR mapping inventory incomplete")),
            };
            let physical = self.buffers[index].extent().addr;
            *entry = PromoteEntry { gpu_physical: if required.initialize { physical } else { 0 },
                gpu_virtual: virtual_address,
                bytes: if required.initialize { required.bytes } else { 0 },
                physical_attr: if required.initialize { 4 } else { 0 },
                id: required.promote_id, initialize: required.initialize, nonmapped };
        }
        self.plan.requirements.validate_promotion(PromotionKind::Golden, &entries)?;
        let params = gr_context::encode_promotion(client, channel, &entries)?;
        // Preserve the exact 560-byte request through a rejected RM control.
        // This is a host-side copy only; no additional GPU operation occurs.
        *request_trace = Some(params);
        self.state = State::PromotionUncertain;
        let receipt = if fresh {
            unsafe { session.promote_gr_context_for(mmio, clock,
                client, subdevice, &params) }
        } else {
            unsafe { session.promote_gr_context(mmio, clock,
                client, subdevice, &params) }
        }?;
        if receipt.client() != client || receipt.channel() != channel
            || receipt.entries() != N as u32
        {
            return Err(Error::Gsp("uncorrelated golden GR promotion receipt"));
        }
        if session.poll_events(mmio, clock, 16)? == 16 || session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after golden promotion"));
        }
        self.receipt = Some(receipt);
        self.state = State::Promoted;
        Ok(receipt)
    }

    /// Trigger the golden GR class initialization used by Nouveau, after a
    /// correlated promotion. This must finish before exposing global buffers
    /// to ordinary GR channels. Keep the golden C56F and its VAS pinned until
    /// a verified teardown or reset, including an ambiguous class reply.
    ///
    /// # Safety
    /// The promoted channel is still live in this same RM generation and
    /// owns the context mappings; no engine can race its class allocation.
    pub unsafe fn initialize_object(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, channel: u32,
        object: u32) -> Result<rm::FreeReply, Error> {
        if self.fresh_vas.is_some() || self.state != State::Promoted
            || self.receipt.is_none_or(|receipt| receipt.channel() != channel)
        {
            return Err(Error::Gsp("golden GR class before promotion"));
        }
        self.state = State::InitUncertain;
        let free = unsafe { session.initialize_golden_gr_object(mmio, clock, channel, object) }?;
        if session.poll_events(mmio, clock, 16)? == 16 || session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after golden class init"));
        }
        self.state = State::Ready;
        Ok(free)
    }

    /// Trigger and close the temporary C797 object on the fresh golden
    /// channel. The golden channel and its VAS stay retained.
    ///
    /// # Safety
    /// The supplied tree still owns the correlated promoted channel, and all
    /// its backing and mappings remain pinned through either RM result.
    pub unsafe fn initialize_object_fresh(&mut self, tree: &RmTree,
        session: &mut Session<'_, '_>, mmio: &mut impl Mmio, clock: &mut impl Clock,
        channel: u32, object: u32) -> Result<rm::FreeReply, Error> {
        let identity = self.fresh_vas
            .ok_or(Error::Gsp("golden GR fresh VAS not admitted"))?;
        if tree.identity() != Some((identity.client, identity.device, identity.subdevice))
            || self.state != State::Promoted
            || self.receipt.is_none_or(|receipt| receipt.client() != identity.client
                || receipt.channel() != channel) {
            return Err(Error::Gsp("fresh golden GR class before correlated promotion"));
        }
        self.state = State::InitUncertain;
        let free = unsafe { session.initialize_golden_gr_object_for(mmio, clock,
            identity.client, channel, object) }?;
        if session.poll_events(mmio, clock, 16)? == 16 || session.first_fault().is_some() {
            return Err(Error::Gsp("GSP fault or saturated events after fresh golden class init"));
        }
        self.state = State::Ready;
        Ok(free)
    }

    /// A borrowed view of global physical extents after a correlated RM
    /// promotion. Each child VAS must map them separately; golden GPU VAs
    /// cannot be carried across VAS boundaries.
    pub fn lease(&self) -> Option<GoldenLease<'_, 'a>> {
        (self.state == State::Ready).then_some(GoldenLease { owner: self })
    }
}

pub struct GoldenLease<'ctx, 'owner> { owner: &'ctx GoldenContext<'owner> }

impl GoldenLease<'_, '_> {
    pub fn global(&self, id: u16) -> Option<Range> {
        // Nouveau skips UNRESTRICTED_PRIV_ACCESS_MAP when promoting an
        // ordinary channel; it exists only in the golden context set.
        if id == 11 { return None; }
        let index = self.owner.plan.slots.iter().position(|slot| slot.id == id && slot.global)?;
        Some(self.owner.buffers[index].extent())
    }

    pub fn receipt(&self) -> GrPromotionReceipt { self.owner.receipt.unwrap() }

    /// Correlate a promoted ordinary GR channel to this initialized golden
    /// generation. This is a required gate, not a GPFIFO publish capability:
    /// the caller still needs its own mapped push/fence owner, object class,
    /// scheduled channel, fault-free epoch and bounded completion wait.
    pub fn admit_channel(&self, child: GrPromotionReceipt)
        -> Result<PromotedGrChannel, Error>
    {
        self.admit_channel_for(self.receipt().client(), child)
    }

    /// Admit a channel whose client was verified against its attached VMM.
    pub(crate) fn admit_channel_for(&self, client: u32, child: GrPromotionReceipt)
        -> Result<PromotedGrChannel, Error>
    {
        let golden = self.receipt();
        if client == 0 || child.client() != client
            || (client == golden.client() && child.channel() == golden.channel())
            || child.channel() == 0 || child.entries() != (N - 1) as u32
        {
            return Err(Error::Gsp("GR channel promotion does not match golden generation"));
        }
        Ok(PromotedGrChannel { golden_client: golden.client(), golden_channel: golden.channel(),
            client,
            channel: child.channel() })
    }
}

/// Promotion identities only. The holder cannot publish commands with this
/// token; context mappings, C797 object and channel scheduling remain separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromotedGrChannel {
    golden_client: u32, golden_channel: u32,
    client: u32, channel: u32,
}

impl PromotedGrChannel {
    pub fn client(self) -> u32 { self.client }
    pub fn golden_client(self) -> u32 { self.golden_client }
    pub fn channel(self) -> u32 { self.channel }
    pub fn golden_channel(self) -> u32 { self.golden_channel }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirements() -> ContextRequirements {
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for source in [0x00, 0x0d, 0x10, 0x11, 0x13, 0x14, 0x17, 0x18] {
            let at = source * 8;
            raw[at..at + 4].copy_from_slice(&0x1100u32.to_le_bytes());
        }
        gr_context::parse(&raw, 0).unwrap()
    }

    pub(crate) fn modeled_requirements() -> ContextRequirements {
        // Synthetic sizing based on the v154 decoded receipt. The v154
        // parser mislabeled source 0x12 as PAGEPOOL; source 0x0d's live size
        // needs a fresh raw KGR query before these sizes are hardware claims.
        let live = [
            (0x00usize, 995_328u32), (0x0d, 131_072),
            (0x10, 20_480), (0x11, 12_288),
            (0x13, 8_720_896), (0x14, 524_288),
            (0x17, 65_536), (0x18, 524_288),
        ];
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for (source, bytes) in live {
            raw[source * 8..source * 8 + 4].copy_from_slice(&bytes.to_le_bytes());
        }
        gr_context::parse(&raw, 0).unwrap()
    }

    #[test]
    fn golden_plan_rounds_each_buffer_and_preserves_global_split() {
        let plan = GoldenPlan::from_kgr(requirements()).unwrap();
        assert_eq!(plan.slots[0].bytes, 0x42000);
        assert_eq!(plan.slots[0].reserve_bytes, 0x50000);
        assert_eq!(plan.slots[0].alignment, 0x10000);
        assert_eq!(plan.slots[1].reserve_bytes, 0x2000);
        assert_eq!(plan.slots[4].alignment, 0x2000);
        assert!(plan.slots[1].global);
        assert!(!plan.slots[2].global);
        assert!(!plan.slots[0].global);
        assert_eq!(plan.slots[8].id, 11);
        assert_eq!(plan.total_reserve_bytes,
            plan.slots.iter().map(|slot| slot.reserve_bytes).sum());
    }

    #[test]
    fn v154_kgr_requires_sixteen_mib_attribute_alignment() {
        let requirements = modeled_requirements();
        assert_eq!(requirements.total_bytes, 11_780_608);
        let plan = GoldenPlan::from_kgr(requirements).unwrap();
        assert_eq!(plan.slots[4].id, 5);
        assert_eq!(plan.slots[4].bytes, 8_720_896);
        assert_eq!(plan.slots[4].alignment, 16 * 1024 * 1024);
        assert_eq!(plan.slots[4].reserve_bytes, 10 * 1024 * 1024);
        assert!(plan.total_reserve_bytes < 16 * 1024 * 1024);
    }

    #[test]
    fn golden_channel_codec_matches_nouveau_r535_privileged_layout() {
        let params = encode_golden_channel_params(0xf1f2_0001,
            Range { addr: 0x1000_0000, size: GOLDEN_CHANNEL_BYTES }).unwrap();
        let word = |at| u32::from_le_bytes(params[at..at + 4].try_into().unwrap());
        let quad = |at| u64::from_le_bytes(params[at..at + 8].try_into().unwrap());
        assert_eq!(quad(8), 0); // golden GPFIFO offset
        assert_eq!(word(16), 512);
        assert_eq!(word(20), (1 << 5) | (1 << 21));
        assert_eq!(word(28), 0xf1f2_0001);
        assert_eq!(word(128), 1);
        assert_eq!(quad(144), 0x1000_0000); // instance
        assert_eq!(quad(168), 0x1000_1000); // USERD
        assert_eq!(quad(192), 0x1000_0000); // RAMFC
        assert_eq!(quad(216), 0x1000_2000); // method buffer
        assert_eq!(quad(224), 0x5000);
        assert_eq!(word(244), 0x15); // ADMIN, no notifier types
        assert!(encode_golden_channel_params(0, Range { addr: 0x1000_0000,
            size: GOLDEN_CHANNEL_BYTES }).is_err());
    }

    #[test]
    fn fresh_context_mappings_cannot_reuse_reserved_server_va() {
        let span = MappedExtent { gpu_va: 0x2000_0000,
            backing: 0x1000_0000..0x1000_1000,
            aperture: Aperture::LocalVideo, access: Access::ReadWrite,
            privileged: true };
        assert!(overlaps_reserved(&[span.clone()], 0x2000_0000..0x4000_0000));
        assert!(overlaps_reserved(&[span.clone()], 0x1fff_f000..0x2000_0001));
        assert!(!overlaps_reserved(&[span], 0x4000_0000..0x6000_0000));
    }
}
