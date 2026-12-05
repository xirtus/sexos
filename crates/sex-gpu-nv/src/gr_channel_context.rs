// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Per-channel R535 GR context ownership and promotion preparation.
//! The owner retains its mappings throughout the one-shot compute control.

use crate::{channel::{HostChannelReservation, PARAM_BYTES},
    compute_owned::{ExternalAddOne, ExternalAddOneLaunch, ShaderLaunch, ScratchPages, PAGE},
    compute_channel::GrChannel, compute_probe::{self, Windows},
    copy_vm::Mapping, display_vram::GrVramReservation, external_vas::ExternalVas,
    gr_child_dma::ChannelBacking, gr_compute_control::{ComputeControl, ControlKind, GrControl},
    graphics_offscreen::GraphicsObjectReceipt,
    copy_userd::{self, CopyUserd},
    gr_context::{self, ContextRequirements, PromoteEntry, PromotionKind},
    gr_golden::{self, GoldenContext, GoldenLease, GoldenPlan, PromotedGrChannel}, gr_vm::{self, MappedExtent},
    fifo::GrRoute, layout, pramin, pte::{Access, Aperture}, rm::{self, GrPromotionReceipt, GrScheduleReceipt, Session},
    r535_vas::R535Vas, rm_tree::{self, RmTree}, tlb, Clock, Dma, Error, Mmio};

const PRIVATE: usize = 2;
const MAIN_INDEX: usize = 0;
const PATCH_INDEX: usize = 2;
const CHANNEL_CONTEXTS: usize = gr_context::CONTEXT_COUNT - 1;
const REGION_END: u64 = (gr_vm::MAX_WINDOWS as u64) << 21;
const MAX_PRIVATE_ZERO_PAGES: u64 = 1024;

fn private_zero_pages(extents: [layout::Range; PRIVATE]) -> Result<u64, Error> {
    let mut pages = 0u64;
    for extent in extents {
        if extent.addr == 0 || extent.addr % 4096 != 0 || extent.size == 0
            || extent.size % 4096 != 0 || extent.end() > 1 << 37 {
            return Err(Error::Gsp("invalid private GR zeroing extent"));
        }
        pages = pages.checked_add(extent.size / 4096)
            .ok_or(Error::Gsp("GR private zeroing page count overflow"))?;
    }
    if pages > MAX_PRIVATE_ZERO_PAGES {
        return Err(Error::Gsp("GR private context zeroing page budget exceeded"));
    }
    Ok(pages)
}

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
            let private = !required.global;
            let physical_end = extent.addr.checked_add(extent.size)
                .ok_or(Error::Gsp("GR context physical extent overflow"))?;
            if private != matches!(index, MAIN_INDEX | PATCH_INDEX)
                || extent.addr == 0 || extent.addr % 4096 != 0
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
                privileged: true,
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
    command_base: Option<u64>,
    tables: Option<Dma<'dma>>,
    backing: Option<ChannelBacking<'dma>>,
    vas: Option<ExternalVas>,
    fresh_vas: Option<FreshChannelVas>,
    allocated_channel: Option<u32>,
    boot_control_route: Option<(GrRoute, u16)>,
    state: State,
    private_zeroed: bool,
    receipt: Option<GrPromotionReceipt>,
    admitted: Option<PromotedGrChannel>,
    control_attempted: bool,
}

struct FreshChannelVas {
    client: u32,
    device: u32,
    subdevice: u32,
    handle: u32,
    root: u64,
    pending_bind_engine: Option<u32>,
    allocated_route: Option<GrRoute>,
}

impl FreshChannelVas {
    fn matches_handoff(&self, identity: Option<(u32, u32)>, root: Option<u64>) -> bool {
        identity == Some((self.client, self.handle)) && root == Some(self.root)
    }
}

impl<'golden, 'epoch, 'dma> ChannelContextOwner<'golden, 'epoch, 'dma> {
    pub fn reserve(golden: &'golden mut GoldenContext<'epoch>,
        requirements: ContextRequirements, start_va: u64) -> Result<Self, Error> {
        if golden.plan().requirements != requirements {
            return Err(Error::Gsp("child GR context does not match golden KGR receipt"));
        }
        let layout = GoldenPlan::from_kgr(requirements)?;
        let main = golden.reserve_child_buffer(layout.slots[MAIN_INDEX].reserve_bytes,
            layout.slots[MAIN_INDEX].alignment)?;
        let patch = golden.reserve_child_buffer(layout.slots[PATCH_INDEX].reserve_bytes,
            layout.slots[PATCH_INDEX].alignment)?;
        let lease = golden.lease().ok_or(Error::Gsp("golden GR context not initialized"))?;
        let mut extents = [layout::Range::default(); CHANNEL_CONTEXTS];
        extents[MAIN_INDEX] = main.extent();
        extents[PATCH_INDEX] = patch.extent();
        for (index, required) in requirements.buffers[..CHANNEL_CONTEXTS].iter().enumerate() {
            if !required.global { continue; }
            extents[index] = lease.global(required.promote_id)
                .ok_or(Error::Gsp("golden global GR buffer missing"))?;
        }
        let plan = ChannelPlan::build(&requirements, &extents, start_va)?;
        Ok(Self { _golden: lease, _private: [main, patch], plan,
            command: None, command_base: None, tables: None, backing: None,
            vas: None, fresh_vas: None, allocated_channel: None,
            boot_control_route: None, state: State::Reserved,
            private_zeroed: false,
            receipt: None, admitted: None, control_attempted: false })
    }

    pub fn plan(&self) -> &ChannelPlan { &self.plan }

    /// Zero and read back the private MAIN/PATCH VRAM before GSP may initialize
    /// them. A failed page write leaves this owner permanently uncertain.
    ///
    /// # Safety
    /// The caller holds exclusive PRAMIN selector access and this fresh GR
    /// epoch's physical reservations; no channel can reach these pages yet.
    pub unsafe fn stage_private_memory(&mut self, mmio: &mut impl Mmio,
        scratch: &mut [u8; 4096]) -> Result<(), Error> {
        if self.state != State::Reserved || self.private_zeroed {
            return Err(Error::Gsp("GR private context zeroing already attempted"));
        }
        private_zero_pages(self._private.each_ref().map(GrVramReservation::extent))?;
        self.state = State::Uncertain;
        scratch.fill(0);
        for reservation in &self._private {
            let extent = reservation.extent();
            for offset in (0..extent.size).step_by(4096) {
                unsafe { pramin::stage_page(mmio, extent.addr..extent.end(),
                    extent.addr + offset, scratch) }?;
            }
        }
        self.private_zeroed = true;
        self.state = State::Reserved;
        Ok(())
    }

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
        command_dma: Dma<'dma>, tables: Dma<'dma>, backing: ChannelBacking<'dma>,
        command: &[MappedExtent; 8]) -> Result<u64, Error> {
        unsafe { self.stage_and_attach_extra(session, mmio, clock, handle,
            command_dma, tables, backing, command, None) }
    }

    /// Stage a child VAS with one private offscreen target in addition to its
    /// eight command pages and eight GR context spans. This still performs no
    /// draw or GPFIFO submission.
    ///
    /// # Safety
    /// The caller retains `target` and its exclusive local-VRAM reservation
    /// through channel completion or verified teardown/reset, in addition to
    /// every lease required by `stage_and_attach`.
    pub unsafe fn stage_and_attach_with_target(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, handle: u32,
        command_dma: Dma<'dma>, tables: Dma<'dma>, backing: ChannelBacking<'dma>,
        command: &[MappedExtent; 8],
        target: &crate::graphics_offscreen::OffscreenTarget) -> Result<u64, Error> {
        unsafe { self.stage_and_attach_extra(session, mmio, clock, handle,
            command_dma, tables, backing, command, Some(target.mapping())) }
    }

    unsafe fn stage_and_attach_extra(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, handle: u32,
        command_dma: Dma<'dma>, tables: Dma<'dma>, backing: ChannelBacking<'dma>,
        command: &[MappedExtent; 8], extra: Option<MappedExtent>) -> Result<u64, Error> {
        if self.state != State::Reserved || !self.private_zeroed || self.command.is_some()
            || self.tables.is_some() || self.backing.is_some() || self.vas.is_some() {
            return Err(Error::Gsp("GR channel context already attempted"));
        }
        self.state = State::Uncertain;
        self.command = Some(command_dma);
        self.tables = Some(tables);
        self.backing = Some(backing);
        self.command_base = Some(command_base(self.command.as_ref().unwrap(), command)?);
        let spans: [MappedExtent; 17] = core::array::from_fn(|index| {
            if index < 8 { command[index].clone() }
            else if index < 16 { self.plan.spans[index - 8].clone() }
            else { extra.clone().unwrap_or_else(|| command[0].clone()) }
        });
        let count = if extra.is_some() { 17 } else { 16 };
        let root = unsafe { gr_vm::stage_coherent(self.tables.as_mut().unwrap(), &spans[..count]) }?;
        let vas = unsafe { ExternalVas::coherent_sysmem(handle, root..root + 4096) }
            .ok_or(Error::Gsp("invalid GR context root"))?;
        self.vas = Some(vas);
        self.vas.as_mut().unwrap().allocate(session, mmio, clock)?;
        unsafe { self.vas.as_mut().unwrap().attach(session, mmio, clock) }?;
        unsafe { tlb::invalidate_new(mmio, clock, root, tlb::Aperture::CoherentSystem) }?;
        self.state = State::Attached;
        Ok(root)
    }

    /// Admit an ordinary channel's separately staged local R535 VMM.
    ///
    /// # Safety
    /// The caller verified the local page tables for every command and context
    /// span in this exact attached VAS, with its specified access and privilege.
    /// It retains the VAS, tree, directory image and any extra mappings until
    /// verified retirement/reset, including an uncertain RM reply. The DMA
    /// leases belong to this same GPU generation.
    pub unsafe fn accept_fresh_vas(&mut self, tree: &RmTree, vas: &R535Vas<'_>,
        command_dma: Dma<'dma>, backing: ChannelBacking<'dma>,
        command: &[MappedExtent; 8]) -> Result<(), Error> {
        if self.state != State::Reserved || !self.private_zeroed {
            return Err(Error::Gsp("GR channel context already attempted"));
        }
        let (client, device, subdevice) = tree.identity()
            .ok_or(Error::Gsp("fresh GR channel RM tree not ready"))?;
        let (vas_client, handle) = vas.attached_identity()
            .ok_or(Error::Gsp("fresh GR channel VAS not correlated"))?;
        if client != rm_tree::CHILD_CLIENT || client != vas_client {
            return Err(Error::Gsp("fresh GR channel VAS owner mismatch"));
        }
        let root = vas.attached_root()
            .ok_or(Error::Gsp("fresh GR channel VAS root missing"))?;
        let base = command_base(&command_dma, command)?;
        let reserved = vas.reserved_interval();
        if gr_golden::overlaps_reserved(command, reserved.clone())
            || gr_golden::overlaps_reserved(&self.plan.spans, reserved)
        {
            return Err(Error::Gsp("GR channel mapping overlaps reserved R535 VAS"));
        }
        if self.plan.spans.iter().any(|span| span.gpu_va < base + 8 * 4096
            && base < span.gpu_va + span.backing.end - span.backing.start)
        {
            return Err(Error::Gsp("GR channel command and context GPU pages overlap"));
        }
        for span in command {
            if span.privileged {
                return Err(Error::Gsp("GR channel command mapping is privileged"));
            }
        }
        self.command = Some(command_dma);
        self.command_base = Some(base);
        self.backing = Some(backing);
        self.fresh_vas = Some(FreshChannelVas {
            client, device, subdevice, handle, root, pending_bind_engine: None, allocated_route: None,
        });
        self.state = State::Attached;
        Ok(())
    }

    /// Allocate a boot-client C56F and record its route and CHID for control.
    ///
    /// # Safety
    /// The host reservation, this owner's VAS and all backing must remain
    /// pinned through verified retirement or reset, including on error.
    pub unsafe fn allocate_channel(
        &mut self,
        session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio,
        clock: &mut impl Clock,
        reservation: &HostChannelReservation,
        route: &GrRoute,
        telemetry: &mut Option<rm::GrAllocTelemetry>,
    ) -> Result<u32, Error> {
        if self.state != State::Attached || self.vas.is_none() || self.allocated_channel.is_some() {
            return Err(Error::Gsp("boot-client GR allocation lacks an attached VAS"));
        }
        let params = self.prepare_c56f(reservation, route)?;
        let channel = 0xf1f0_0000 | u32::from(reservation.id);
        self.state = State::Uncertain;
        unsafe {
            session.alloc_gr_channel_observed(
                mmio, clock, channel, reservation.engine, &params, telemetry,
            )?;
        }
        self.allocated_channel = Some(channel);
        self.boot_control_route = Some((*route, reservation.id));
        self.state = State::Attached;
        Ok(channel)
    }

    /// Allocate the C56F under the same retained client/device as its VAS.
    ///
    /// # Safety
    /// The host reservation and all leases from `accept_fresh_vas` remain
    /// exclusive and pinned through verified retirement/reset.
    pub unsafe fn allocate_channel_fresh(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock, reservation: &HostChannelReservation,
        route: &GrRoute, telemetry: &mut Option<rm::GrAllocTelemetry>) -> Result<(), Error> {
        let identity = self.fresh_vas.as_ref()
            .ok_or(Error::Gsp("fresh GR channel VAS not admitted"))?;
        if self.state != State::Attached || self.allocated_channel.is_some() {
            return Err(Error::Gsp("fresh GR channel allocation already attempted"));
        }
        let params = self.prepare_c56f(reservation, route)?;
        let channel = 0xf1f0_0000 | u32::from(reservation.id);
        self.state = State::Uncertain;
        unsafe { session.alloc_gr_channel_for(mmio, clock, identity.client,
            identity.device, channel, reservation.engine, &params, telemetry) }?;
        self.allocated_channel = Some(channel);
        let owner = self.fresh_vas.as_mut().unwrap();
        owner.pending_bind_engine = Some(reservation.engine);
        owner.allocated_route = Some(*route);
        self.state = State::Attached;
        Ok(())
    }

    /// Bind the C56F under the same client and engine that acknowledged ALLOC.
    /// This consumes the pending bind even when the transport is uncertain.
    ///
    /// # Safety
    /// This session still owns the same GPU epoch and all leases from
    /// `allocate_channel_fresh` remain pinned. The caller checks for faults
    /// before BIND and retains the backing through any uncertain reply.
    pub unsafe fn bind_channel_fresh(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock) -> Result<rm::GrBindReceipt, Error> {
        if self.state != State::Attached || session.first_fault().is_some() {
            return Err(Error::Gsp("fresh GR child not ready to bind"));
        }
        let channel = self.allocated_channel
            .ok_or(Error::Gsp("fresh GR child allocation missing"))?;
        let identity = self.fresh_vas.as_mut()
            .ok_or(Error::Gsp("fresh GR child VAS missing"))?;
        let engine = identity.pending_bind_engine.take()
            .ok_or(Error::Gsp("fresh GR child bind already attempted"))?;
        self.state = State::Uncertain;
        let receipt = unsafe {
            session.bind_gr_channel_for(mmio, clock, identity.client, channel, engine)
        }?;
        self.state = State::Attached;
        Ok(receipt)
    }

    pub fn attached_vas_handle(&self) -> Option<u32> {
        if !matches!(self.state, State::Attached | State::Promoted) { return None; }
        self.fresh_vas.as_ref().map(|vas| vas.handle).or_else(|| {
            self.attached_vas().and_then(ExternalVas::attached_handle)
        })
    }

    pub fn attached_vas(&self) -> Option<&ExternalVas> {
        matches!(self.state, State::Attached | State::Promoted)
            .then(|| self.vas.as_ref()).flatten()
    }

    pub fn channel_backing(&self) -> Option<&ChannelBacking<'dma>> {
        matches!(self.state, State::Attached | State::Promoted)
            .then(|| self.backing.as_ref()).flatten()
    }

    /// Prepare ordinary R535 C56F allocation bytes from the *retained*
    /// command/instance/USERD/method leases and this attached VAS. This does
    /// not issue ALLOC, bind, schedule, promote, or publish a ring entry.
    pub fn prepare_c56f(&self, reservation: &HostChannelReservation,
        route: &GrRoute) -> Result<[u8; PARAM_BYTES], Error> {
        let command = self.command.as_ref()
            .ok_or(Error::Gsp("GR command DMA not retained"))?;
        let backing = self.channel_backing()
            .ok_or(Error::Gsp("GR channel DMA not retained"))?;
        let vas = self.attached_vas_handle()
            .ok_or(Error::Gsp("GR child VAS not attached"))?;
        let command_base = self.command_base
            .ok_or(Error::Gsp("GR command VA not staged"))?;
        let page = |index| command_base + index * 4096;
        let windows = Windows {
            program: page(0)..page(1), root: page(1)..page(2),
            qmd: page(2)..page(3), scratch: page(3)..page(4),
            output: page(4)..page(5), push: page(5)..page(6),
            fence: page(6)..page(7),
        };
        let mappings: [Mapping; 8] = core::array::from_fn(|index| {
            let bus = command.bus + index as u64 * 4096;
            Mapping { va: page(index as u64),
                aperture: Aperture::CoherentSystem,
                backing: bus..bus + 4096, page: bus,
                access: if matches!(index, 2 | 3 | 4 | 6 | 7) {
                    Access::ReadWrite } else { Access::ReadOnly },
            }
        });
        GrChannel { channel_id: reservation.id, runqueue: 0,
            ring_va: page(7)..page(8), aperture: Aperture::CoherentSystem,
            instance: backing.instance_range(), userd_page: backing.userd_range(),
            method_dma: backing.method_range(),
            reported_method_bytes: backing.method_bytes(),
        }.encode_for_vas(vas, reservation, route, &mappings, &windows)
    }

    /// Read this acknowledged fresh child's coherent USERD without creating
    /// any submission capability or writing to its backing.
    pub fn observe_fresh_compute_userd(&self, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt) -> Result<(u32, u32), Error> {
        self.observe_fresh_userd(reservation, route, object.client(), object.channel())
    }

    /// Read the fresh C797 child's retained USERD without publishing work.
    pub fn observe_fresh_graphics_userd(&self, reservation: &HostChannelReservation,
        route: &GrRoute, object: GraphicsObjectReceipt) -> Result<(u32, u32), Error> {
        self.observe_fresh_userd(reservation, route, object.client(), object.channel())
    }

    fn observe_fresh_userd(&self, reservation: &HostChannelReservation,
        route: &GrRoute, client: u32, channel: u32) -> Result<(u32, u32), Error> {
        self.require_fresh_control_owner(reservation, route, client, channel)?;
        let backing = self.channel_backing()
            .ok_or(Error::Gsp("fresh GR observation lacks channel backing"))?;
        copy_userd::coherent_indices(backing.userd(), copy_userd::coherent_slot(reservation.id))
    }

    fn require_fresh_control_owner(&self, reservation: &HostChannelReservation,
        route: &GrRoute, object_client: u32, object_channel: u32) -> Result<&FreshChannelVas, Error> {
        let vas = self.fresh_vas.as_ref()
            .ok_or(Error::Gsp("fresh GR control lacks VAS"))?;
        let promoted = self.admitted
            .ok_or(Error::Gsp("fresh GR control lacks promotion"))?;
        let channel = 0xf1f0_0000 | u32::from(reservation.id);
        if self.state != State::Promoted || self.control_attempted
            || vas.allocated_route.as_ref() != Some(route)
            || reservation.gr_route.as_ref() != Some(route) || reservation.engine != 1
            || self.allocated_channel != Some(channel) || promoted.channel() != channel
            || object_channel != channel || promoted.client() != vas.client
            || object_client != vas.client
        {
            return Err(Error::Gsp("uncorrelated fresh GR control owner"));
        }
        Ok(vas)
    }

    /// Publish one shader-free C7C0 control on this retained fresh R535 VAS.
    ///
    /// # Safety
    /// `vas` is the original admitted VAS in the same live session as
    /// `object` and its successful token reply. Retain that VAS, RM tree,
    /// reservation, owner, DMA and all VRAM through verified reset or
    /// retirement, including after any uncertain publication.
    pub unsafe fn submit_fresh_compute_control(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt, rm_token: u32,
    ) -> Result<ComputeControl<'_>, Error> {
        unsafe { self.submit_fresh_control(mmio, chip, vas, reservation, route,
            object.client(), object.channel(), rm_token, ControlKind::Compute) }
    }

    /// Publish the single exact Mesa SM86 shader already staged in this
    /// fresh child command lease.  There is no retry or timeout unmap path.
    ///
    /// # Safety
    /// The original VAS, C7C0 receipt, token, command pages and separate SLM
    /// lease remain pinned until independently verified retirement or reset.
    pub unsafe fn submit_fresh_compute_shader(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt, rm_token: u32,
    ) -> Result<ShaderLaunch<'_>, Error> {
        unsafe { self.publish_add_one(mmio, chip, vas, reservation, route, object, rm_token,
            crate::compute_owned::R535_ORACLE_INPUT, None) }
    }

    /// Submit the pinned scalar kernel staged by `ComputePages::stage_add_one`.
    /// The returned launch polls queue consumption and the scalar result.
    ///
    /// # Safety
    /// All admission and retention requirements of `submit_fresh_compute_shader` apply.
    pub unsafe fn submit_add_one<'launch>(&'launch mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt, rm_token: u32,
        plan: &crate::compute_owned::PreparedPlan,
        scratch: &'launch crate::compute_owned::ScratchPages<'_>,
    ) -> Result<ShaderLaunch<'launch>, Error> {
        let command = self.command.as_ref().ok_or(Error::Gsp("missing native compute command lease"))?;
        if !plan.matches_mesa_command(command) || self.command_base != Some(plan.windows().program.start) {
            return Err(Error::Gsp("native compute plan belongs to different command mapping"));
        }
        let draft = plan.mesa_draft(&[compute_probe::CHANNEL_CLASS, compute_probe::COMPUTE_CLASS], scratch)?;
        unsafe { self.publish_add_one(mmio, chip, vas, reservation, route, object, rm_token,
            plan.input_word(), Some(&draft)) }
    }

    unsafe fn publish_add_one(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt, rm_token: u32, input: u32,
        draft: Option<&compute_probe::Draft>,
    ) -> Result<ShaderLaunch<'_>, Error> {
        let (command, userd, base) = unsafe {
            self.prepare_shader_submission(mmio, chip, vas, reservation, route, object, rm_token)?
        };
        unsafe { ShaderLaunch::publish(mmio, command, userd, base, input, draft) }
    }

    /// Submit the pinned SM86 add-one fixture that reads and writes one
    /// external local-VRAM page.
    ///
    /// # Safety
    /// In addition to the fresh shader submission requirements, verify the
    /// attached R535 tables came from `ExecutionMappings::build_external_add_one`
    /// for this exact plan and retained reservation. Hold qualified exclusive
    /// PRAMIN access. Retain all backing through verified retirement or reset,
    /// including after any publication failure.
    pub unsafe fn submit_external_add_one<'launch, 'vram>(
        &'launch mut self, mmio: &mut impl Mmio, chip: crate::chip::Chip, vas: &R535Vas<'_>,
        reservation: &HostChannelReservation, route: &GrRoute, object: rm::ComputeObjectReceipt,
        rm_token: u32, external: &'launch ExternalAddOne<'vram>, scratch: &'launch ScratchPages<'_>,
        readback: &mut [u8; PAGE],
    ) -> Result<ExternalAddOneLaunch<'launch, 'vram>, Error> {
        let command = self.command.as_ref().ok_or(Error::Gsp("missing native compute command lease"))?;
        if !external.plan.matches_mesa_command(command)
            || self.command_base != Some(external.plan.windows().program.start)
        {
            return Err(Error::Gsp("external compute plan belongs to different command mapping"));
        }
        let draft = external.plan.mesa_draft(&[compute_probe::CHANNEL_CLASS, compute_probe::COMPUTE_CLASS], scratch)?;
        let (command, userd, _) = unsafe {
            self.prepare_shader_submission(mmio, chip, vas, reservation, route, object, rm_token)?
        };
        unsafe { external.publish(mmio, command, userd, &draft, readback) }
    }

    unsafe fn prepare_shader_submission(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: rm::ComputeObjectReceipt, rm_token: u32,
    ) -> Result<(&mut Dma<'dma>, CopyUserd<'_>, u64), Error> {
        let identity = self.require_fresh_control_owner(
            reservation, route, object.client(), object.channel())?;
        if !identity.matches_handoff(vas.attached_identity(), vas.attached_root()) {
            return Err(Error::Gsp("fresh compute shader VAS differs from allocated channel"));
        }
        self.control_attempted = true;
        let token = control_doorbell(reservation, route, object.channel(), Ok(rm_token))?;
        if !route.ga104_channel_ready(mmio, chip, reservation.id)? {
            return Err(Error::Gsp("compute shader channel became busy before publication"));
        }
        let base = self.command_base.ok_or(Error::Gsp("missing compute shader command VA"))?;
        let command = self.command.as_mut().ok_or(Error::Gsp("missing compute shader command DMA"))?;
        let backing = self.backing.as_mut().ok_or(Error::Gsp("missing compute shader USERD"))?;
        let userd = unsafe { CopyUserd::borrow_coherent(
            backing.userd_mut(), reservation.id, token)? };
        Ok((command, userd, base))
    }

    /// Publish one C797 no-op and fence on this retained fresh R535 VAS.
    ///
    /// # Safety
    /// The original VAS, C797 receipt and acknowledged token are from the
    /// same live child channel. Retain every owner through verified retirement
    /// or reset, including on an uncertain publication.
    pub unsafe fn submit_fresh_graphics_control(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, object: GraphicsObjectReceipt, rm_token: u32,
    ) -> Result<GrControl<'_>, Error> {
        unsafe { self.submit_fresh_control(mmio, chip, vas, reservation, route,
            object.client(), object.channel(), rm_token, ControlKind::Graphics) }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn submit_fresh_control(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, vas: &R535Vas<'_>, reservation: &HostChannelReservation,
        route: &GrRoute, client: u32, channel: u32, rm_token: u32, kind: ControlKind,
    ) -> Result<GrControl<'_>, Error> {
        let identity = self.require_fresh_control_owner(reservation, route, client, channel)?;
        if !identity.matches_handoff(vas.attached_identity(), vas.attached_root()) {
            return Err(Error::Gsp("fresh GR control VAS differs from allocated channel"));
        }
        self.control_attempted = true;
        let token = control_doorbell(reservation, route, channel, Ok(rm_token))?;
        unsafe { self.publish_admitted_control(mmio, chip, reservation, route, token, kind) }
    }

    /// Publish the single no-dispatch C7C0 control using the retained
    /// coherent VAS, command pages and USERD. Never retry this owner.
    ///
    /// # Safety
    /// The caller provided this reservation and route to the acknowledged
    /// C56F allocation and queried the RM token on its live channel.
    /// Retain this owner and the host reservation through verified retirement
    /// or reset, even if publication returns an error.
    pub unsafe fn submit_compute_control(&mut self, mmio: &mut impl Mmio,
        chip: crate::chip::Chip, reservation: &HostChannelReservation, route: &GrRoute,
        object: rm::ComputeObjectReceipt, rm_token: Result<u32, Error>) -> Result<ComputeControl<'_>, Error> {
        unsafe {
            self.submit_control(mmio, chip, reservation, route, object.client(), object.channel(),
                rm_token, ControlKind::Compute)
        }
    }

    /// Publish one C797 no-op and one-word release on the admitted child.
    ///
    /// # Safety
    /// The object must come from `GraphicsObjectReceipt::allocate` on this
    /// live RM session, and the RM token must come from the object's channel.
    /// Retain the owner and reservation until verified retirement or reset,
    /// including after a publication error.
    pub unsafe fn submit_graphics_control(
        &mut self,
        mmio: &mut impl Mmio,
        chip: crate::chip::Chip,
        reservation: &HostChannelReservation,
        route: &GrRoute,
        object: GraphicsObjectReceipt,
        rm_token: Result<u32, Error>,
    ) -> Result<GrControl<'_>, Error> {
        if self.allocated_channel != Some(object.channel())
            || self.boot_control_route != Some((*route, reservation.id))
        {
            return Err(Error::Gsp("C797 submission differs from allocated GR channel"));
        }
        unsafe {
            self.submit_control(mmio, chip, reservation, route, object.client(), object.channel(),
                rm_token, ControlKind::Graphics)
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn submit_control(
        &mut self,
        mmio: &mut impl Mmio,
        chip: crate::chip::Chip,
        reservation: &HostChannelReservation,
        route: &GrRoute,
        client: u32,
        channel: u32,
        rm_token: Result<u32, Error>,
        kind: ControlKind,
    ) -> Result<GrControl<'_>, Error> {
        let identity = self.admitted.ok_or(Error::Gsp("GR child has no promotion receipt"))?;
        if self.control_attempted || self.state != State::Promoted || self.vas.is_none()
            || client != identity.client() || channel != identity.channel() {
            return Err(Error::Gsp("uncorrelated or repeated GR control submission"));
        }
        self.control_attempted = true;
        let token = control_doorbell(reservation, route, channel, rm_token)?;
        unsafe { self.publish_admitted_control(mmio, chip, reservation, route, token, kind) }
    }

    unsafe fn publish_admitted_control(
        &mut self, mmio: &mut impl Mmio, chip: crate::chip::Chip,
        reservation: &HostChannelReservation, route: &GrRoute, token: u32, kind: ControlKind,
    ) -> Result<GrControl<'_>, Error> {
        if !route.ga104_channel_ready(mmio, chip, reservation.id)? {
            return Err(Error::Gsp("GR control channel became busy before publication"));
        }
        let base = self.command_base.ok_or(Error::Gsp("missing GR command VA"))?;
        let command = self.command.as_mut().ok_or(Error::Gsp("missing GR command DMA"))?;
        let backing = self.backing.as_mut().ok_or(Error::Gsp("missing GR channel backing"))?;
        let userd = unsafe { CopyUserd::borrow_coherent(backing.userd_mut(), reservation.id, token)? };
        unsafe { GrControl::publish(mmio, command, userd, base, kind) }
    }

    pub fn promotion_receipt(&self) -> Option<GrPromotionReceipt> { self.receipt }
    pub fn promoted_identity(&self) -> Option<PromotedGrChannel> { self.admitted }

    /// Requires a previously acknowledged C56F allocation, BIND and SCHEDULE
    /// on this attached VAS. A promotion receipt still does not establish execution.
    ///
    /// # Safety
    /// `scheduled` came from this live channel in the same RM generation and
    /// the caller kept command backing pinned. Retain leases after any uncertain RPC
    /// until the channel is independently idle/retired or the GPU is reset.
    pub unsafe fn promote(&mut self, session: &mut Session<'_, '_>,
        mmio: &mut impl Mmio, clock: &mut impl Clock,
        subdevice: u32, scheduled: GrScheduleReceipt) -> Result<GrPromotionReceipt, Error> {
        let (client, expected_subdevice) = match self.fresh_vas.as_ref() {
            Some(vas) if self.allocated_channel == Some(scheduled.channel()) => {
                (vas.client, vas.subdevice)
            }
            Some(_) => return Err(Error::Gsp("fresh GR channel allocation not correlated")),
            None if self.allocated_channel.is_some_and(|channel| channel != scheduled.channel()) => {
                return Err(Error::Gsp("boot-client GR channel allocation not correlated"));
            }
            None => (rm::CLIENT, rm::SUBDEVICE),
        };
        let channel = scheduled.channel();
        if self.state != State::Attached || channel == 0 || scheduled.engine() != 1
            || scheduled.client() != client || subdevice != expected_subdevice {
            return Err(Error::Gsp("GR channel VAS not ready for promotion"));
        }
        let fresh = self.fresh_vas.is_some();
        let params = if fresh {
            gr_context::encode_fresh_child_promotion(client, channel, &self.plan.promotion)
        } else {
            gr_context::encode_promotion(client, channel, &self.plan.promotion)
        }?;
        self.state = State::Uncertain;
        let receipt = if fresh {
            unsafe { session.promote_gr_child_context_for(mmio, clock,
                client, subdevice, &params) }
        } else {
            unsafe { session.promote_gr_context_for(mmio, clock,
                client, subdevice, &params) }
        }?;
        if receipt.client() != client || receipt.channel() != channel
            || receipt.entries() != CHANNEL_CONTEXTS as u32 {
            return Err(Error::Gsp("uncorrelated child GR promotion receipt"));
        }
        if session.poll_events(mmio, clock, 64)? == 64 || session.first_fault().is_some() {
            return Err(Error::Gsp("GR promotion left a fault or event backlog"));
        }
        let admitted = if self.fresh_vas.is_some() {
            self._golden.admit_channel_for(client, receipt)?
        } else {
            self._golden.admit_channel(receipt)?
        };
        self.receipt = Some(receipt);
        self.admitted = Some(admitted);
        self.state = State::Promoted;
        Ok(receipt)
    }
}

fn control_doorbell(reservation: &HostChannelReservation, route: &GrRoute, channel: u32,
    rm_token: Result<u32, Error>) -> Result<u32, Error> {
    let rm_token = rm_token?;
    let chid = u32::from(reservation.id);
    if reservation.engine != 1 || reservation.gr_route.as_ref() != Some(route)
        || route.index != 0 || route.runlist >= 128 || chid == 0
        || channel != (0xf1f0_0000 | chid) {
        return Err(Error::Gsp("uncorrelated GR doorbell route or channel"));
    }
    // NVIDIA 535.113.01 kfifoGenerateWorkSubmitToken_GA100 leaves the
    // returned token zero on the GSP PF path. x17 v98 saw that reply.
    // Nouveau v6.13 r535_chan_doorbell_handle computes the PF usermode
    // token from the runlist and CHID, which x17 v99 verified on CE2.
    let token = (route.runlist << 16) | chid;
    if rm_token != 0 && rm_token != token {
        return Err(Error::Gsp("GR RM token conflicts with the reserved route"));
    }
    Ok(token)
}

fn command_base(owned: &Dma<'_>, command: &[MappedExtent; 8]) -> Result<u64, Error> {
    let owned_end = owned.bus.checked_add(owned.len() as u64)
        .ok_or(Error::Gsp("GR command DMA extent overflow"))?;
    let command_base = command[0].gpu_va;
    if owned.bus == 0 || owned.bus % 4096 != 0 || owned.len() < 8 * 4096
        || command_base == 0 || command_base % (1 << 21) != 0
        || command_base > (1u64 << 40) - 8 * 4096
        || command.iter().enumerate().any(|(index, span)| {
            let physical = owned.bus + index as u64 * 4096;
            span.gpu_va != command_base + index as u64 * 4096
                || span.backing != (physical..physical + 4096)
                || span.aperture != Aperture::CoherentSystem
                || span.access != if matches!(index, 2 | 3 | 4 | 6 | 7) {
                    Access::ReadWrite } else { Access::ReadOnly }
                || span.backing.end > owned_end
        }) {
        return Err(Error::Gsp("GR command pages lack the retained DMA lease"));
    }
    Ok(command_base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_control_vas_handoff_requires_the_original_client_handle_and_root() {
        let vas = FreshChannelVas {
            client: rm_tree::CHILD_CLIENT, device: rm_tree::FRESH_DEVICE,
            subdevice: rm_tree::FRESH_SUBDEVICE, handle: crate::r535_vas::VAS_HANDLE,
            root: 0x0900_0000, pending_bind_engine: None, allocated_route: None,
        };
        let identity = Some((vas.client, vas.handle));
        let root = Some(vas.root);
        assert!(vas.matches_handoff(identity, root));
        assert!(!vas.matches_handoff(identity, Some(vas.root + 4096)));
        assert!(!vas.matches_handoff(Some((rm::CLIENT, vas.handle)), root));
        assert!(!vas.matches_handoff(Some((vas.client, vas.handle + 1)), root));
        assert!(!vas.matches_handoff(identity, None));
        assert!(!vas.matches_handoff(None, root));
    }

    #[test]
    fn c7c0_doorbell_accepts_zero_only_for_the_reserved_route_and_channel() {
        let route = GrRoute { index: 0, descriptor: 0, runlist: 3, runlist_base: 0x6000 };
        let reservation = HostChannelReservation { id: 32, engine: 1, gr_route: Some(route) };
        let channel = 0xf1f0_0020;
        let token = 0x0003_0020;
        assert_eq!(control_doorbell(&reservation, &route, channel, Ok(0)), Ok(token));
        assert_eq!(control_doorbell(&reservation, &route, channel, Ok(token)), Ok(token));
        assert!(control_doorbell(&reservation, &route, channel + 8, Ok(0)).is_err());
        assert!(control_doorbell(&reservation, &GrRoute { runlist: 2, ..route }, channel, Ok(0)).is_err());
        assert!(control_doorbell(&reservation, &GrRoute { runlist_base: 0x7000, ..route }, channel, Ok(0)).is_err());
        assert!(control_doorbell(&reservation, &route, channel, Ok(token + 8)).is_err());
        let failed = Error::Gsp("work submit token: unexpected RM_CONTROL reply");
        assert_eq!(control_doorbell(&reservation, &route, channel, Err(failed)), Err(failed));
    }

    fn requirements() -> ContextRequirements {
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for source in [0x00, 0x0d, 0x10, 0x11, 0x13, 0x14, 0x17, 0x18] {
            let at = source * 8;
            raw[at..at + 4].copy_from_slice(&0x1100u32.to_le_bytes());
        }
        gr_context::parse(&raw, 0).unwrap()
    }

    #[test]
    fn private_zero_budget_checks_both_owned_extents_before_writing() {
        let valid = [layout::Range { addr: 0x0100_0000, size: 995_328 + 64 * 4096 },
            layout::Range { addr: 0x0200_0000, size: 20_480 }];
        assert_eq!(private_zero_pages(valid), Ok(312));
        let too_large = [layout::Range { size: 1024 * 4096, ..valid[0] }, valid[1]];
        assert!(private_zero_pages(too_large).is_err());
        let unaligned = [layout::Range { size: 4097, ..valid[0] }, valid[1]];
        assert!(private_zero_pages(unaligned).is_err());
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
        assert_eq!(plan.promotion[2].gpu_physical, extents[2].addr);
        for index in 1..CHANNEL_CONTEXTS {
            if index == PATCH_INDEX { continue; }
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

    #[test]
    fn modeled_kgr_sizes_stage_command_and_child_context_together() {
        let mut raw = [0u8; gr_context::QUERY_BYTES];
        for (source, bytes) in [(0x00usize, 995_328u32), (0x0d, 131_072),
            (0x10, 20_480), (0x11, 12_288), (0x13, 8_720_896),
            (0x14, 524_288), (0x17, 65_536), (0x18, 524_288)] {
            raw[source * 8..source * 8 + 4].copy_from_slice(&bytes.to_le_bytes());
        }
        let requirements = gr_context::parse(&raw, 0).unwrap();
        assert_eq!(requirements.total_bytes, 11_780_608);
        let golden = GoldenPlan::from_kgr(requirements).unwrap();
        let mut physical = 0x0040_0000u64;
        let extents: [layout::Range; CHANNEL_CONTEXTS] = core::array::from_fn(|index| {
            let slot = golden.slots[index];
            physical = (physical + slot.alignment - 1) & !(slot.alignment - 1);
            let extent = layout::Range { addr: physical, size: slot.reserve_bytes };
            physical += slot.reserve_bytes;
            extent
        });
        let plan = ChannelPlan::build(&requirements, &extents, 0x0200_0000).unwrap();
        // v6 control.bin record 0x1b64, with this plan's owned addresses.
        assert_eq!(plan.promotion.map(|entry| entry.id), [0, 4, 2, 3, 5, 6, 9, 10]);
        assert_eq!(plan.promotion.map(|entry| entry.bytes),
            [1_257_472, 0, 20_480, 0, 0, 0, 0, 0]);
        assert_eq!(plan.promotion.map(|entry| entry.physical_attr), [4, 0, 4, 0, 0, 0, 0, 0]);
        assert!(plan.promotion.iter().all(|entry| !entry.nonmapped));
        assert_eq!(plan.promotion[4].gpu_virtual % (1 << 24), 0);
        let commands: [MappedExtent; 8] = core::array::from_fn(|index| {
            let bus = 0x5100_0000 + index as u64 * 4096;
            MappedExtent { gpu_va: 0x0060_0000 + index as u64 * 4096,
                backing: bus..bus + 4096, aperture: Aperture::CoherentSystem,
                access: Access::ReadWrite, privileged: false }
        });
        let all: [MappedExtent; 16] = core::array::from_fn(|index| {
            if index < 8 { commands[index].clone() }
            else { plan.spans[index - 8].clone() }
        });
        let mut tables = [0u8; gr_vm::TABLE_PAGES * 4096];
        let mut dma = Dma::new(&mut tables, 0x5200_0000);
        let root = unsafe { gr_vm::stage_coherent(&mut dma, &all) }.unwrap();
        assert_eq!(root, 0x5200_0000 + ((gr_vm::TABLE_PAGES - 1) * 4096) as u64);
        let all_with_target: [MappedExtent; 17] = core::array::from_fn(|index| {
            if index < 16 { all[index].clone() }
            else { MappedExtent { gpu_va: 0x0080_0000,
                backing: 0x0300_0000..0x0300_1000,
                aperture: Aperture::LocalVideo, access: Access::ReadWrite,
                privileged: false } }
        });
        let root = unsafe { gr_vm::stage_coherent(&mut dma, &all_with_target) }.unwrap();
        assert_eq!(root, 0x5200_0000 + ((gr_vm::TABLE_PAGES - 1) * 4096) as u64);
        assert_ne!(u64::from_le_bytes(dma.cpu[4 * 4096..4 * 4096 + 8]
            .try_into().unwrap()), 0); // target's own 2 MiB leaf table
        let local_base = 0x0800_0000;
        let local = local_base..local_base + (gr_vm::TABLE_PAGES * 4096) as u64;
        let local_image = gr_vm::stage_r535_local_image(&mut tables, local.clone(), &all)
            .unwrap();
        assert_eq!(local_image.levels()[0].physical, local.end - 4096);

    }
}
