// SPDX-License-Identifier: GPL-3.0-only
//! One-shot x17 R535 VAS handoff with optional golden channel admission.

use sex_gpu_nv::{
    boot::Report,
    chip::Chip,
    display_vram::{
        observe_headless_copy_pool, qualify_boot_copy_pool, DisplayVram, GrVramReservation,
        HostVramEpoch,
    },
    fifo::GrRoute,
    gr_context,
    gr_golden::{GoldenContext, GoldenPlan},
    gr_vm::{self, R535LocalImage},
    pramin,
    r535_vas::{self, ControlTrace, R535Vas},
    rm::{Session, StaticInfo},
    rm_tree::{self, RmTree},
    Error,
};
#[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
use sex_gpu_nv::{
    gr_channel_context::ChannelContextOwner, gr_child_dma::ChildDma, Dma, Mmio,
};
#[cfg(any(feature = "diagnostic-compute-gr-mesa-add-one", feature = "diagnostic-compute-gr-vram-add-one"))]
use sex_gpu_nv::{
    compute_owned::{ComputePages, ScratchPages, SLM_TPC_STRIDE},
    compute_probe,
};
#[cfg(any(
    feature = "diagnostic-gr-golden-fresh-c56f",
    feature = "diagnostic-gr-golden-fresh-promotion",
))]
use sex_gpu_nv::channel::{HostChannelReservation, HostCopyChannels};
use sex_pdx::{nvidia_gpu as n, serial_record as log};

use super::{graphics_smoke, park, Bar0, Tsc};

#[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one"))]
fn require_first_execution_epoch() -> Result<(), Error> {
    if n::current_epoch(n::SLOT) == Ok(1) && sex_pdx::crash_log::self_epoch() == Ok(1) {
        Ok(())
    } else {
        Err(Error::Gsp("GR execution diagnostic requires the first GPU epoch"))
    }
}

const LABEL: &str = "[nvidia.gr.fresh_vas]";
#[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
const VRAM_SHADER: &str = "[nvidia.compute.vram_add_one]";
const PAGE: usize = 4096;
const IMAGE_BYTES: usize = gr_vm::TABLE_PAGES * PAGE;
const GOLDEN_VA: u64 = 0x0200_0000;

#[repr(align(8))]
struct Staging([u8; IMAGE_BYTES]);
static mut STAGING: Staging = Staging([0; IMAGE_BYTES]);
#[cfg(any(
    feature = "diagnostic-gr-golden-fresh-c56f",
    feature = "diagnostic-gr-golden-fresh-promotion"
))]
static mut ZERO_PAGE: [u8; PAGE] = [0; PAGE];

struct Prepared<'a> {
    tables: GrVramReservation,
    golden: GoldenContext<'a>,
    image: R535LocalImage<'static>,
    route: GrRoute,
    #[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one", all(feature = "nvk-resource-service", feature = "nvk-submit-service")))]
    resource_vram: sex_gpu_nv::display_vram::CopyVramReservation,
}

pub(super) fn probe(
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    report: &Report,
    chip: Chip,
    info: &StaticInfo,
    vendor: u16,
    product: u16,
    bars: n::Bars,
    framebuffer_disjoint: Option<bool>,
    #[cfg(feature = "diagnostic-compute-gr-fresh-c56f")] runtime_dma: Dma<'static>,
) -> ! {
    let mut owner = DisplayVram::default();
    let mut clock = Tsc;
    #[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one"))]
    require_first_execution_epoch().unwrap_or_else(|error| stopped("execution_epoch", error));
    #[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
    let (resource_dma, runtime_dma) = {
        super::nvk_resource::first_epoch()
            .unwrap_or_else(|error| stopped("resource_epoch", error));
        super::nvk_backing::split_dma(runtime_dma, n::resource::BYTES as usize)
            .unwrap_or_else(|error| stopped("resource_dma", error))
    };
    let Prepared {
        tables,
        golden,
        image,
        route: _route,
        #[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one", all(feature = "nvk-resource-service", feature = "nvk-submit-service")))]
        resource_vram,
    } = prepare(
        session,
        bar0,
        &mut clock,
        report,
        chip,
        info,
        vendor,
        product,
        bars,
        framebuffer_disjoint,
        &mut owner,
    )
    .unwrap_or_else(|error| stopped("prepare", error));
    graphics_smoke::clean_vtd().unwrap_or_else(|error| stopped("pre_tree_vtd", error));
    let mut tree = RmTree::claim().unwrap_or_else(|error| stopped("claim_tree", error));
    let opened = tree.open(session, bar0, &mut clock);
    log!(
        "{} phase=rm_tree client={:#x} device={:#x} subdevice={:#x} state={:?} reply={:?}",
        LABEL,
        rm_tree::FRESH_CLIENT,
        rm_tree::FRESH_DEVICE,
        rm_tree::FRESH_SUBDEVICE,
        tree.phase(),
        opened
    );
    if let Err(error) = opened {
        stopped("rm_tree", error);
    }
    log!(
        "{} phase=rm_tree_receipt root_status=0 device_status=0 subdevice_status=0 correlated=1",
        LABEL
    );

    let mut vas = R535Vas::from_local_image(&tree, &tables, &image)
        .unwrap_or_else(|error| stopped("vas_create", error));
    let [root, pd2, pd1] = image.levels();
    let reserved = vas.reserved_interval();
    let pd1_slot = (reserved.start >> pd1.page_shift) & 0x1ff;
    let slot_phys = pd1.physical + pd1_slot * 8;
    let root_offset = (root.physical - image.local_extent().start) as usize;
    let root_bytes = &image.bytes()[root_offset..root_offset + root.bytes as usize];
    log!("{} phase=vas_plan client={:#x} vas={:#x} command={:#x} tables={:#x}+{:#x} reserved={:#x}..{:#x} root={:#x} pd2={:#x} pd1={:#x} pd1_slot={} slot_phys={:#x}",
        LABEL, rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE, sex_gpu_nv::reserved_pdes::COMMAND,
        image.local_extent().start, IMAGE_BYTES, reserved.start, reserved.end,
        root.physical, pd2.physical, pd1.physical, pd1_slot, slot_phys);

    for level in [root, pd2, pd1] {
        log!(
            "{} phase=vas_level phys={:#x} bytes={:#x} aperture={} shift={}",
            LABEL,
            level.physical,
            level.bytes,
            level.aperture,
            level.page_shift
        );
    }

    // SAFETY: all context reservations, directory pages, and RM owners remain
    // pinned through the final park. The new GPU_NEW VAS has no host mappings
    // in the server interval, and no other caller can mutate this hierarchy.
    let mut control_trace = ControlTrace::new();
    let staged = unsafe {
        vas.stage_with_pre_control_trace(session, bar0, &mut clock, |bar0| {
            log!("{} phase=vas_alloc status=0 correlated=1", LABEL);
            image.verify_before_control(|address, page| read(bar0, &image, address, page))?;
            log!("{} phase=before_control pages_verified={} root={:#x} pd1_slot={} pd1_word={:#018x}",
                LABEL, gr_vm::TABLE_PAGES, root.physical, pd1_slot, 0u64);
            log!("{} phase=before_control_root root={:#x} root_bytes={:02x?}",
                LABEL, root.physical, root_bytes);
            Ok(())
        }, Some(&mut control_trace))
    };
    if let Some(request) = control_trace.request() {
        log!("{} phase=control_raw side=request bytes={} rows={} complete=1",
            LABEL, request.len(), request.len() / 16);
        for (index, row) in request.chunks_exact(16).enumerate() {
            log!("{} phase=control_raw_row side=request offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
    }
    log!("{} phase=control_raw side=reply bytes={:?} complete={}", LABEL,
        control_trace.reply_len(),
        (control_trace.reply_len() == Some(sex_gpu_nv::reserved_pdes::FRAME_BYTES)) as u8);
    if let Some(reply) = control_trace.reply() {
        for (index, row) in reply.chunks(16).enumerate() {
            log!("{} phase=control_raw_row side=reply offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
    }
    log!(
        "{} phase=vas_stage state={:?} reply={:?}",
        LABEL,
        vas.phase(),
        staged
    );
    if let Err(error) = staged {
        stopped("vas_stage", error);
    }
    log!("{} phase=copy_reserved_pdes status=0 correlated=1", LABEL);

    let word = image
        .capture_after_control(|address, page| read(bar0, &image, address, page))
        .unwrap_or_else(|error| stopped("after_control", error));
    log!("{} phase=after_control pages_verified={} root={:#x} pd1_slot={} pd1_word={:#018x} changed={} submission=none",
        LABEL, gr_vm::TABLE_PAGES, root.physical, pd1_slot, word, (word != 0) as u8);
    log!("{} phase=after_control_root root={:#x} root_bytes={:02x?}",
        LABEL, root.physical, root_bytes);
    match session.poll_events(bar0, &mut clock, 16) {
        Ok(count) if count < 16 && session.first_fault().is_none() => {}
        Ok(_) => stopped(
            "post_events",
            Error::Gsp("GSP fault or saturated events after VAS capture"),
        ),
        Err(error) => stopped("post_events", error),
    }
    graphics_smoke::clean_vtd().unwrap_or_else(|error| stopped("post_vtd", error));
    #[cfg(any(
        feature = "diagnostic-gr-golden-fresh-c56f",
        feature = "diagnostic-gr-golden-fresh-promotion"
    ))]
    {
        let mut golden = golden;
        // SAFETY: standalone first-epoch preflight ran before any host channel
        // ALLOC. The golden key and any child key share this one allocator.
        let mut channels = unsafe { HostCopyChannels::new() };
        let golden_reservation = channels.reserve_gr(bar0, chip, &_route, 0)
            .unwrap_or_else(|error| stopped("golden_reservation", error));
        let channel = allocate_fresh(&mut golden, &tree, &vas, session, bar0, &mut clock,
            &golden_reservation).unwrap_or_else(|error| stopped("golden_c56f", error));
        #[cfg(feature = "diagnostic-gr-golden-fresh-promotion")]
        {
            promote_fresh(&mut golden, &tree, session, bar0, &mut clock, channel)
                .unwrap_or_else(|error| stopped("golden_promotion", error));
            log!("{} complete context=promoted c797=initialized backing=retained submission=none", LABEL);
        }
        // RM's correlated allocation reply does not expose installed RAMIN/PDB.
        #[cfg(feature = "diagnostic-gr-golden-fresh-c56f")]
        log!("{} complete channel={:#x} c56f=allocated pdb=unverified context=unpromoted c797=unallocated backing=retained submission=none", LABEL, channel);
        core::hint::black_box((&tables, &golden, &image, &tree, &vas, &golden_reservation));
        #[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
        probe_compute_child(session, bar0, chip, info, &mut golden, &tree, runtime_dma, &mut channels,
            &_route, channel, &vas,
            #[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
            super::nvk_dispatch::Dispatcher::new(1, resource_dma, resource_vram),
            #[cfg(feature = "diagnostic-nvk-execution-preflight")]
            Some(resource_vram),
            #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
            resource_vram);
        #[cfg(not(feature = "diagnostic-compute-gr-fresh-c56f"))]
        {
            core::hint::black_box(&channels);
            park()
        }
    }
    #[cfg(not(any(
        feature = "diagnostic-gr-golden-fresh-c56f",
        feature = "diagnostic-gr-golden-fresh-promotion"
    )))]
    {
        log!("{} complete capture=verified backing=retained submission=none", LABEL);
        core::hint::black_box((&tables, &golden, &image, &tree, &vas));
        park()
    }
}

#[cfg(any(
    feature = "diagnostic-gr-golden-fresh-c56f",
    feature = "diagnostic-gr-golden-fresh-promotion"
))]
fn allocate_fresh(
    golden: &mut GoldenContext<'_>,
    tree: &RmTree,
    vas: &R535Vas<'_>,
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut Tsc,
    reservation: &HostChannelReservation,
) -> Result<u32, Error> {
    // KGR and channel backing were zeroed before the R535 VAS handoff.
    unsafe { golden.accept_fresh_vas(tree, vas, GOLDEN_VA) }?;
    log!("{} phase=golden_vas admitted=1 client={:#x} vas={:#x} retained=1",
        LABEL, rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE);

    let channel = 0xf1f0_0000;
    let mut allocation = None;
    let allocated = unsafe { golden.allocate_channel_fresh(tree, session, bar0,
        clock, channel, reservation, &mut allocation) };
    if let Some(record) = allocation {
        log!("{} phase=golden_channel_reply bytes={} expected={} status={:?} params={:?} changes={} captured={}",
            LABEL, record.reply_len, record.expected_len, record.reply_status,
            record.reply_param_bytes, record.changed_words, record.captured_changes);
        log!("{} phase=golden_channel_raw side=request bytes={} rows={} complete=1",
            LABEL, record.expected_len, record.expected_len.div_ceil(16));
        for (index, row) in record.request[..record.expected_len].chunks(16).enumerate() {
            log!("{} phase=golden_channel_raw_row side=request offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
        log!("{} phase=golden_channel_raw side=reply bytes={} captured={} complete={}",
            LABEL, record.reply_len, record.reply_captured,
            (record.reply_len == record.reply_captured) as u8);
        for (index, row) in record.reply[..record.reply_captured].chunks(16).enumerate() {
            log!("{} phase=golden_channel_raw_row side=reply offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
        for change in record.changed.into_iter().flatten() {
            log!("{} phase=golden_channel_reply_diff offset={:#x} request={:#x} reply={:#x}",
                LABEL, change.offset, change.requested, change.returned);
        }
    }
    allocated?;
    if session.poll_events(bar0, clock, 16)? == 16 || session.first_fault().is_some() {
        return Err(Error::Gsp("GSP fault or saturated events after fresh golden channel allocation"));
    }
    graphics_smoke::clean_vtd()?;
    log!("{} phase=golden_channel client={:#x} handle={:#x} allocated=1 schedule_rpc=none submission=none",
        LABEL, rm_tree::FRESH_CLIENT, channel);

    Ok(channel)
}

#[cfg(feature = "diagnostic-gr-golden-fresh-promotion")]
fn promote_fresh(
    golden: &mut GoldenContext<'_>,
    tree: &RmTree,
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut Tsc,
    channel: u32,
) -> Result<(), Error> {
    let mapped = golden.mapping_plan(GOLDEN_VA)?.mapped_va;
    let mut request = None;
    let promoted = unsafe { golden.promote_fresh(tree, session, bar0, clock,
        channel, mapped, &mut request) };
    if let Some(bytes) = request {
        log!("{} phase=promotion_request bytes={} rows={} control={:#x}",
            LABEL, bytes.len(), bytes.len() / 16, gr_context::PROMOTE_CTX);
        for (index, row) in bytes.chunks_exact(16).enumerate() {
            log!("{} phase=promotion_request_row offset={:#04x} data={:02x?}",
                LABEL, index * 16, row);
        }
    }
    let receipt = promoted?;
    graphics_smoke::clean_vtd()?;
    log!("{} phase=golden_promoted client={:#x} channel={:#x} entries={} submission=none",
        LABEL, receipt.client(), receipt.channel(), receipt.entries());
    let free = unsafe { golden.initialize_object_fresh(tree, session, bar0,
        clock, channel, 0xf1f0_0001) }?;
    graphics_smoke::clean_vtd()?;
    if golden.lease().is_none() {
        return Err(Error::Gsp("fresh golden GR lease not ready"));
    }
    log!("{} phase=c797_initialized client={:#x} free={:?} submission=none",
        LABEL, rm_tree::FRESH_CLIENT, free);
    Ok(())
}

#[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
fn probe_compute_child(
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    chip: Chip,
    info: &StaticInfo,
    golden: &mut GoldenContext<'_>,
    golden_tree: &RmTree,
    tail: Dma<'static>,
    channels: &mut HostCopyChannels,
    _golden_route: &GrRoute,
    _golden_channel: u32,
    _golden_vas: &R535Vas<'_>,
    #[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
    mut dispatcher: super::nvk_dispatch::Dispatcher<'static>,
    #[cfg(feature = "diagnostic-nvk-execution-preflight")]
    preflight_vram: Option<sex_gpu_nv::display_vram::CopyVramReservation>,
    #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
    shader_vram: sex_gpu_nv::display_vram::CopyVramReservation,
) -> ! {
    use super::{
        compute_child::{log_allocation_reply, reserve_route, CHID, CONTEXT_VA},
        vtd_guard::{self, check_events, GuardClock},
    };
    const CHILD: &str = "[nvidia.compute.fresh_c56f]";

    let baseline = vtd_guard::establish_baseline(session, bar0, CHILD)
        .unwrap_or_else(|error| stop(CHILD, "baseline", error));
    if baseline.drained != 0 || baseline.page_zero_reads != 0
        || baseline.unit_overflows != Some(0)
    {
        stop(CHILD, "baseline", Error::Gsp("fresh GR child requires zero VT-d faults"));
    }
    let mut clock = GuardClock(baseline, CHILD);
    let (route, reservation) = reserve_route(session, bar0, &mut clock, chip, info, channels)
        .unwrap_or_else(|error| stop(CHILD, "route", error));
    let geometry = route.ga104_geometry(bar0, chip)
        .unwrap_or_else(|error| stop(CHILD, "geometry", error));
    let chram = geometry.channel_ram + u32::from(CHID) * 4;
    let method_bytes = session.copy_fault_method_buffer_size(bar0, &mut clock, info)
        .unwrap_or_else(|error| stop(CHILD, "method_bytes", error));

    let (mut dma, unused) = ChildDma::reserve(tail, method_bytes)
        .unwrap_or_else(|error| stop(CHILD, "dma", error));
    #[cfg(any(feature = "diagnostic-compute-gr-mesa-add-one", feature = "diagnostic-compute-gr-vram-add-one"))]
    let shader_scratch = {
        let bytes = usize::try_from(info.tpcs).ok()
            .and_then(|n| n.checked_mul(SLM_TPC_STRIDE))
            .unwrap_or_else(|| stop(CHILD, "scratch_size", Error::Gsp("compute SLM size overflow")));
        if unused.len() < bytes {
            stop(CHILD, "scratch_size", Error::BufferTooSmall { need: bytes, have: unused.len() });
        }
        let (cpu, _) = unused.cpu.split_at_mut(bytes);
        ScratchPages::new(Dma::new(cpu, unused.bus), 0x0080_0000, info.tpcs)
            .unwrap_or_else(|error| stop(CHILD, "scratch", error))
    };
    #[cfg(feature = "diagnostic-compute-gr-mesa-add-one")]
    let shader_plan = {
        let mut pages = ComputePages::new(dma.command, 0x0060_0000)
            .unwrap_or_else(|error| stop(CHILD, "fixture_pages", error));
        let plan = pages.stage_add_one(
            &[compute_probe::CHANNEL_CLASS, compute_probe::COMPUTE_CLASS],
            sex_gpu_nv::compute_owned::R535_ORACLE_INPUT,
            0xc7c0_0001,
            &shader_scratch,
        ).unwrap_or_else(|error| stop(CHILD, "fixture_stage", error));
        dma.command = pages.into_dma()
            .unwrap_or_else(|error| stop(CHILD, "fixture_dma", error));
        log!("[nvidia.compute.mesa_add_one] phase=staged program_bytes=192 root_bytes=2048 set0_bytes=64 qmd_bytes=256 tpcs={} slm_bytes={} input={:#010x} expected={:#010x} backing=retained submission=none",
            info.tpcs, shader_scratch.bytes(), plan.input_word(), plan.expected_word());
        plan
    };
    #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
    let mut shader_readback = [0; PAGE];
    #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
    let external = {
        let mut pages = ComputePages::new(dma.command, 0x0060_0000)
            .unwrap_or_else(|error| stop(VRAM_SHADER, "fixture_pages", error));
        let external = pages.stage_external_add_one(
            &[compute_probe::CHANNEL_CLASS, compute_probe::COMPUTE_CLASS],
            sex_gpu_nv::compute_owned::R535_ORACLE_INPUT,
            0xc7c0_0001, &shader_scratch, &shader_vram,
        ).unwrap_or_else(|error| stop(VRAM_SHADER, "fixture_stage", error));
        dma.command = pages.into_dma()
            .unwrap_or_else(|error| stop(VRAM_SHADER, "fixture_dma", error));
        require_first_execution_epoch()
            .and_then(|()| check_events(session, bar0, &mut clock))
            .unwrap_or_else(|error| stop(VRAM_SHADER, "initial_epoch", error));
        // The typed page belongs to the same retained host allocator as
        // the golden context. No GPU mapping of this page is live yet.
        unsafe { external.initialize(bar0, &mut shader_readback) }
            .unwrap_or_else(|error| stop(VRAM_SHADER, "initialize", error));
        log!("{} phase=initialized va={:#x} phys={:#x} bytes={} access=rw input={:#010x} expected={:#010x} backing=retained",
            VRAM_SHADER, sex_gpu_nv::compute_owned::EXTERNAL_ADD_ONE_VA,
            shader_vram.extent().addr, PAGE, sex_gpu_nv::compute_owned::R535_ORACLE_INPUT,
            sex_gpu_nv::compute_owned::R535_ORACLE_OUTPUT);
        external
    };
    #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
    let commands = external.command_spans().clone();
    #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
    let commands = super::compute_child::command_spans(&dma.command)
        .unwrap_or_else(|error| stop(CHILD, "command_spans", error));
    let tables = golden.reserve_child_buffer(IMAGE_BYTES as u64, PAGE as u64)
        .unwrap_or_else(|error| stop(CHILD, "tables", error));
    let requirements = golden.plan().requirements;
    let mut owner = ChannelContextOwner::reserve(golden, requirements, CONTEXT_VA)
        .unwrap_or_else(|error| stop(CHILD, "context", error));
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(ZERO_PAGE) };
    // This diagnostic holds the sole PRAMIN authority. Nothing can walk the
    // child mappings until the new VAS is published.
    unsafe { owner.stage_private_memory(bar0, scratch) }
        .unwrap_or_else(|error| stop(CHILD, "private_zero", error));
    log!("{} phase=private_zero verified=1 main_patch=2", CHILD);

    #[cfg(feature = "diagnostic-nvk-execution-preflight")]
    if let Some(lease) = preflight_vram.as_ref() {
        run_execution_preflight(
            session, bar0, &mut clock, &tables, &owner, &dma.command,
            &shader_plan, &shader_scratch, dma.tables.cpu, lease, chram,
        );
    }
    // Reuse the otherwise unused DMA table slice as a CPU comparison image.
    // Only the local VRAM directory addresses are passed to RM.
    #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
    let extent = tables.extent();
    #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
    let context = &owner.plan().spans;
    #[cfg(not(any(feature = "diagnostic-compute-gr-mesa-add-one", feature = "diagnostic-compute-gr-vram-add-one")))]
    let spans: [_; 16] = core::array::from_fn(|index| {
        if index < commands.len() {
            commands[index].clone()
        } else {
            context[index - commands.len()].clone()
        }
    });
    #[cfg(feature = "diagnostic-compute-gr-mesa-add-one")]
    let spans: [_; 17] = core::array::from_fn(|index| {
        if index < commands.len() { commands[index].clone() }
        else if index < commands.len() + context.len() { context[index - commands.len()].clone() }
        else { shader_scratch.extent() }
    });
    #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
    let image = gr_vm::stage_r535_local_image(dma.tables.cpu, extent.addr..extent.end(), &spans)
        .unwrap_or_else(|error| stop(CHILD, "table_image", error));
    let tree;
    let vas;
    #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
    {
        tree = open_child_tree(CHILD, session, bar0, &mut clock, &image);
        vas = stage_child_vas(CHILD, session, bar0, &mut clock, &tree, &tables, &image);
    }
    #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
    {
        let mappings = gr_vm::ExecutionMappings::build_external_add_one(
            &external, &dma.command, &shader_scratch, owner.plan(),
        ).unwrap_or_else(|error| stop(VRAM_SHADER, "table_plan", error));
        let image = mappings.stage(dma.tables.cpu, &tables)
            .unwrap_or_else(|error| stop(VRAM_SHADER, "table_image", error));
        tree = open_child_tree(VRAM_SHADER, session, bar0, &mut clock, &image);
        vas = stage_child_vas(VRAM_SHADER, session, bar0, &mut clock, &tree, &tables, &image);
    }
    let client = rm_tree::CHILD_CLIENT;

    unsafe { owner.accept_fresh_vas(&tree, &vas, dma.command, dma.channel, &commands) }
        .unwrap_or_else(|error| stop(CHILD, "vas_admit", error));
    if bar0.read(chram) != 0 {
        stop(CHILD, "pre_c56f", Error::Gsp("private GR CHRAM slot changed"));
    }
    let channel = 0xf1f0_0000 | u32::from(CHID);
    log!(
        "{} phase=c56f_attempt client={:#x} parent={:#x} vas={:#x} channel={:#x} runlist={} chid={} method_bytes={}",
        CHILD, client, rm_tree::FRESH_DEVICE, r535_vas::VAS_HANDLE, channel,
        route.runlist, CHID, method_bytes
    );
    let mut reply = None;
    let allocated = unsafe {
        owner.allocate_channel_fresh(session, bar0, &mut clock, &reservation, &route, &mut reply)
    };
    log_allocation_reply(CHILD, reply);
    allocated.unwrap_or_else(|error| stop(CHILD, "c56f_alloc", error));
    wait_child_quiet(session, bar0, &mut clock)
        .unwrap_or_else(|error| stop(CHILD, "post_c56f_quiet", error));
    #[cfg(not(feature = "diagnostic-compute-gr-fresh-bind"))]
    log!(
        "{} complete client={:#x} vas={:#x} channel={:#x} runlist={} chid={} chram={:#010x} c56f=allocated pdb=unverified c7c0=unallocated quiet_ms={} backing=retained submission=none",
        CHILD, client, r535_vas::VAS_HANDLE, channel, route.runlist, CHID, bar0.read(chram),
        vtd_guard::QUIET_MS
    );
    #[cfg(feature = "diagnostic-compute-gr-fresh-bind")]
    {
        const BIND: &str = "[nvidia.compute.fresh_bind]";
        log!(
            "{} phase=c56f_qualified client={:#x} vas={:#x} channel={:#x} runlist={} chid={} chram={:#010x} quiet_ms={}",
            BIND, client, r535_vas::VAS_HANDLE, channel, route.runlist, CHID, bar0.read(chram),
            vtd_guard::QUIET_MS
        );
        check_events(session, bar0, &mut clock)
            .unwrap_or_else(|error| stop(BIND, "pre_bind_events", error));
        let bound = unsafe { owner.bind_channel_fresh(session, bar0, &mut clock) }
            .unwrap_or_else(|error| stop(BIND, "bind", error));
        log!(
            "{} phase=bind_reply client={:#x} channel={:#x} engine={} command=0xa06f0104 status=0 params=4 correlated=1",
            BIND, bound.client(), bound.channel(), bound.engine()
        );
        wait_child_quiet(session, bar0, &mut clock)
            .unwrap_or_else(|error| stop(BIND, "post_bind_quiet", error));
        #[cfg(not(feature = "diagnostic-compute-gr-fresh-schedule"))]
        log!(
            "{} complete client={:#x} channel={:#x} engine={} chram={:#010x} c56f=bound schedule_rpc=none child_promotion=none c7c0=unallocated quiet_ms={} backing=retained submission=none",
            BIND, bound.client(), bound.channel(), bound.engine(), bar0.read(chram),
            vtd_guard::QUIET_MS
        );
        #[cfg(feature = "diagnostic-compute-gr-fresh-schedule")]
        {
            const SCHEDULE: &str = "[nvidia.compute.fresh_schedule]";
            log!(
                "{} phase=schedule_attempt client={:#x} channel={:#x} engine={} runlist={} chid={} chram_before={:#010x}",
                SCHEDULE, bound.client(), bound.channel(), bound.engine(), route.runlist, CHID,
                bar0.read(chram)
            );
            check_events(session, bar0, &mut clock)
                .unwrap_or_else(|error| stop(SCHEDULE, "pre_schedule_events", error));
            // SAFETY: the bind receipt came from this retained child owner and
            // session. Every backing lease stays live through the final park.
            let scheduled = unsafe { session.schedule_gr_channel(bar0, &mut clock, bound) }
                .unwrap_or_else(|error| stop(SCHEDULE, "schedule", error));
            log!(
                "{} phase=schedule_reply client={:#x} channel={:#x} engine={} command=0xa06f0103 status=0 params=2 echo=0100 correlated=1",
                SCHEDULE, scheduled.client(), scheduled.channel(), scheduled.engine()
            );
            wait_child_quiet(session, bar0, &mut clock)
                .unwrap_or_else(|error| stop(SCHEDULE, "post_schedule_quiet", error));
            #[cfg(not(feature = "diagnostic-compute-gr-fresh-promote"))]
            log!(
                "{} complete client={:#x} channel={:#x} engine={} runlist={} chid={} chram_after={:#010x} schedule_rpc=acknowledged child_promotion=none c7c0=unallocated quiet_ms={} backing=retained submission=none",
                SCHEDULE, scheduled.client(), scheduled.channel(), scheduled.engine(),
                route.runlist, CHID, bar0.read(chram), vtd_guard::QUIET_MS
            );
            #[cfg(feature = "diagnostic-compute-gr-fresh-promote")]
            {
                const PROMOTE: &str = "[nvidia.compute.fresh_promote]";
                let subdevice = rm_tree::FRESH_SUBDEVICE;
                log!(
                    "{} phase=promotion_attempt client={:#x} subdevice={:#x} vas={:#x} channel={:#x} chram_before={:#010x}",
                    PROMOTE, scheduled.client(), subdevice, r535_vas::VAS_HANDLE,
                    scheduled.channel(), bar0.read(chram)
                );
                check_events(session, bar0, &mut clock)
                    .unwrap_or_else(|error| stop(PROMOTE, "pre_promotion_events", error));
                // SAFETY: this scheduled receipt refers to the retained child,
                // its VAS, and the same live session used for allocation.
                let receipt = unsafe { owner.promote(
                    session, bar0, &mut clock, subdevice, scheduled
                ) }.unwrap_or_else(|error| stop(PROMOTE, "promotion", error));
                log!(
                    "{} phase=promotion_reply client={:#x} subdevice={:#x} channel={:#x} command=0x2080012b status=0 params={} entries={} echo=exact correlated=1",
                    PROMOTE, receipt.client(), subdevice, receipt.channel(),
                    gr_context::PROMOTE_BYTES, receipt.entries()
                );
                wait_child_quiet(session, bar0, &mut clock)
                    .unwrap_or_else(|error| stop(PROMOTE, "post_promotion_quiet", error));
                #[cfg(not(any(
                    feature = "diagnostic-compute-gr-fresh-c7c0",
                    feature = "diagnostic-graphics-gr-fresh-c797",
                )))]
                log!(
                    "{} complete client={:#x} vas={:#x} channel={:#x} entries={} runlist={} chid={} chram_after={:#010x} child_promotion=acknowledged c7c0=unallocated quiet_ms={} backing=retained submission=none",
                    PROMOTE, receipt.client(), r535_vas::VAS_HANDLE, receipt.channel(),
                    receipt.entries(), route.runlist, CHID, bar0.read(chram), vtd_guard::QUIET_MS
                );
                #[cfg(feature = "diagnostic-graphics-gr-fresh-c797")]
                {
                    use sex_gpu_nv::graphics_offscreen::GraphicsObjectReceipt;

                    const C797: &str = "[nvidia.graphics.fresh_c797]";
                    const OBJECT: u32 = 0xbeff_003d;
                    let promoted = owner.promoted_identity().unwrap_or_else(|| stop(
                        C797, "promotion_identity", Error::Gsp("fresh GR child promotion missing"),
                    ));
                    log!(
                        "{} phase=c797_attempt client={:#x} vas={:#x} channel={:#x} object={:#x} chram_before={:#010x}",
                        C797, scheduled.client(), r535_vas::VAS_HANDLE, scheduled.channel(),
                        OBJECT, bar0.read(chram)
                    );
                    check_events(session, bar0, &mut clock)
                        .unwrap_or_else(|error| stop(C797, "pre_c797_events", error));
                    // SAFETY: the scheduled and promoted receipts name the same live
                    // child. This diagnostic retains its RM and DMA ownership through park.
                    let object = unsafe { GraphicsObjectReceipt::allocate(
                        session, bar0, &mut clock, promoted, scheduled, OBJECT
                    ) }.unwrap_or_else(|error| stop(C797, "c797_alloc", error));
                    log!(
                        "{} phase=c797_reply client={:#x} channel={:#x} object={:#x} class=0xc797 status=0 params=0 body=32 echo=exact correlated=1",
                        C797, object.client(), object.channel(), object.object()
                    );
                    wait_child_quiet(session, bar0, &mut clock)
                        .unwrap_or_else(|error| stop(C797, "post_c797_quiet", error));
                    #[cfg(not(feature = "diagnostic-graphics-gr-fresh-control"))]
                    log!(
                        "{} complete client={:#x} vas={:#x} channel={:#x} object={:#x} runlist={} chid={} chram_after={:#010x} c797=allocated quiet_ms={} backing=retained submission=none",
                        C797, object.client(), r535_vas::VAS_HANDLE, object.channel(),
                        object.object(), route.runlist, CHID, bar0.read(chram), vtd_guard::QUIET_MS
                    );
                    #[cfg(feature = "diagnostic-graphics-gr-fresh-control")]
                    {
                        const CONTROL: &str = "[nvidia.graphics.fresh_control]";
                        check_events(session, bar0, &mut clock)
                            .unwrap_or_else(|error| stop(CONTROL, "pre_token_events", error));
                        let (get, put) = owner.observe_fresh_graphics_userd(&reservation, &route, object)
                            .unwrap_or_else(|error| stop(CONTROL, "pre_token_userd", error));
                        let before = bar0.read(chram);
                        super::token_serial::owner(
                            CONTROL, object.client(), r535_vas::VAS_HANDLE, object.channel(),
                            object.object(), (route.runlist, CHID), sex_pdx::write_serial_record
                        );
                        super::token_serial::state(
                            CONTROL, "before", before, Some((get, put)), sex_pdx::write_serial_record
                        );
                        if (get, put) != (0, 0) || route.runlist >= 128
                            || !sex_gpu_nv::fifo::gr_channel_ready(before)
                                .unwrap_or_else(|error| stop(CONTROL, "pre_token_chram", error))
                        {
                            stop(CONTROL, "pre_token_state", Error::Gsp("fresh C797 requires an idle empty channel"));
                        }
                        let pf_candidate = (route.runlist << 16) | u32::from(CHID);
                        let mut trace = sex_gpu_nv::rm::WorkSubmitTokenTrace::new(
                            object.client(), object.channel()
                        );
                        log!(
                            "{} phase=token_request function=76 command=0xc36f0108 pf_candidate={:#010x} layer=rm_body",
                            CONTROL, pf_candidate
                        );
                        super::token_serial::body(
                            CONTROL, "request", Some(trace.request().len()), Some(trace.request()),
                            sex_pdx::write_serial_record
                        );
                        let result = session.channel_work_submit_token_observed(bar0, &mut clock, &mut trace);
                        let userd_after = owner.observe_fresh_graphics_userd(&reservation, &route, object);
                        let after = bar0.read(chram);
                        log!("{} phase=token_reply layer=rm_body", CONTROL);
                        super::token_serial::body(
                            CONTROL, "reply", trace.reply_len(), trace.reply(), sex_pdx::write_serial_record
                        );
                        log!("{} phase=token_result result={:x?}", CONTROL, result);
                        super::token_serial::state(
                            CONTROL, "after", after, userd_after.as_ref().ok().copied(),
                            sex_pdx::write_serial_record
                        );
                        if let (Err(error), None) = (&result, trace.reply_len()) {
                            stop(CONTROL, "token_transport", *error);
                        }
                        // RM can change token state during this RPC. Observe a quiet
                        // window before rejecting any outcome with a captured reply.
                        wait_child_quiet(session, bar0, &mut clock)
                            .unwrap_or_else(|error| stop(CONTROL, "post_token_quiet", error));
                        let token = result.unwrap_or_else(|error| stop(CONTROL, "token_rpc", error));
                        if token != 0 && token != pf_candidate {
                            stop(CONTROL, "token_conflict", Error::Gsp("fresh C797 token differs from PF route"));
                        }
                        let (get, put) = userd_after
                            .unwrap_or_else(|error| stop(CONTROL, "post_token_userd", error));
                        if (get, put) != (0, 0) || !sex_gpu_nv::fifo::gr_channel_ready(after)
                            .unwrap_or_else(|error| stop(CONTROL, "post_token_chram", error))
                        {
                            stop(CONTROL, "post_token_state", Error::Gsp("fresh C797 state changed after token query"));
                        }
                        super::token_serial::control_attempt(
                            CONTROL, object.channel(), route.runlist, CHID, pf_candidate,
                            sex_pdx::write_serial_record
                        );
                        // SAFETY: the C797 receipt and token identify this same retained
                        // fresh VAS and reservation. Every backing lease survives park.
                        let control = unsafe { owner.submit_fresh_graphics_control(
                            bar0, chip, &vas, &reservation, &route, object, token
                        ) }.unwrap_or_else(|error| stop_control(CONTROL, "publication", error, false));
                        let started = sex_pdx::get_ticks();
                        log!(
                            "{} phase=control_published slot=0 entry={:#018x} push_bytes={} put=1 shader_dispatches=0",
                            CONTROL, control.ring_entry(), sex_gpu_nv::graphics_probe::PACKET_BYTES
                        );
                        wait_fresh_control(CONTROL, session, bar0, &mut clock, &control,
                            started, chip, &route);
                        log!("{} complete c797=allocated shader_dispatches=0 backing=retained submission=control_fenced", CONTROL);
                        #[cfg(feature = "diagnostic-graphics-gr-fresh-stop")]
                        {
                            const STOP: &str = "[nvidia.graphics.fresh_stop]";
                            check_events(session, bar0, &mut clock)
                                .unwrap_or_else(|error| stop_control(STOP, "pre_stop_events", error, true));
                            let before = route.ga104_channel_state(bar0, chip, CHID)
                                .unwrap_or_else(|error| stop_control(STOP, "pre_stop_chram", error, true));
                            log!("{} phase=attempt client={:#x} channel={:#x} command=0xa06f0112 b_immediate=0 chram_before={:#010x} backing=retained",
                                STOP, object.client(), object.channel(), before);
                            stop_fresh_gr_channel(session, bar0, &mut clock, object.client(), object.channel())
                                .unwrap_or_else(|error| stop_control(STOP, "stop_rpc", error, true));
                            log!("{} phase=ack client={:#x} channel={:#x} command=0xa06f0112 status=0 params=1 echo=exact backing=retained",
                                STOP, object.client(), object.channel());
                            wait_child_quiet(session, bar0, &mut clock)
                                .unwrap_or_else(|error| stop_control(STOP, "post_stop_quiet", error, true));
                            let after = route.ga104_channel_state(bar0, chip, CHID)
                                .unwrap_or_else(|error| stop_control(STOP, "post_stop_chram", error, true));
                            let sample = control.sample(bar0)
                                .unwrap_or_else(|error| stop_control(STOP, "post_stop_fence", error, true));
                            log!("{} complete chram_before={:#010x} chram_after={:#010x} get={} put={} fence={:#x} guard={:#x} quiet_ms={} backing=retained object_free=none channel_free=none",
                                STOP, before, after, sample.gp_get, sample.gp_put, sample.fence,
                                sample.guard, vtd_guard::QUIET_MS);
                            #[cfg(feature = "diagnostic-graphics-gr-fresh-close")]
                            {
                                const CLOSE: &str = "[nvidia.graphics.fresh_close]";
                                if after != 0 || !sample.completed {
                                    stop_control(CLOSE, "pre_close_state", Error::Gsp("fresh GR channel did not stop cleanly"), true);
                                }
                                log!("{} phase=object_attempt client={:#x} object={:#x} backing=retained",
                                    CLOSE, object.client(), object.object());
                                let object_free = session.free_receipt(bar0, &mut clock, object.client(), object.object())
                                    .unwrap_or_else(|error| stop_control(CLOSE, "object_free", error, true));
                                let object_identified = matches!(object_free,
                                    sex_gpu_nv::rm::FreeReply::Object { client, object: handle }
                                    if client == object.client() && handle == object.object());
                                check_events(session, bar0, &mut clock)
                                    .unwrap_or_else(|error| stop_control(CLOSE, "object_events", error, true));
                                log!("{} phase=object_ack identified={} backing=retained", CLOSE, object_identified as u8);
                                if !object_identified {
                                    stop_control(CLOSE, "object_identity", Error::Gsp("fresh GR object FREE reply did not identify its handle"), true);
                                }
                                log!("{} phase=channel_attempt client={:#x} channel={:#x} backing=retained",
                                    CLOSE, object.client(), object.channel());
                                let channel_free = session.free_receipt(bar0, &mut clock, object.client(), object.channel())
                                    .unwrap_or_else(|error| stop_control(CLOSE, "channel_free", error, true));
                                let channel_identified = matches!(channel_free,
                                    sex_gpu_nv::rm::FreeReply::Object { client, object: handle }
                                    if client == object.client() && handle == object.channel());
                                if !channel_identified {
                                    stop_control(CLOSE, "channel_identity", Error::Gsp("fresh GR channel FREE reply did not identify its handle"), true);
                                }
                                wait_child_quiet(session, bar0, &mut clock)
                                    .unwrap_or_else(|error| stop_control(CLOSE, "post_close_quiet", error, true));
                                let chram = route.ga104_channel_state(bar0, chip, CHID)
                                    .unwrap_or_else(|error| stop_control(CLOSE, "post_close_chram", error, true));
                                let sample = control.sample(bar0)
                                    .unwrap_or_else(|error| stop_control(CLOSE, "post_close_fence", error, true));
                                log!("{} complete object_id={} channel_id={} chram={:#010x} get={} put={} fence={:#x} guard={:#x} backing=retained",
                                    CLOSE, object_identified as u8, channel_identified as u8, chram, sample.gp_get,
                                    sample.gp_put, sample.fence, sample.guard);
                                #[cfg(feature = "diagnostic-graphics-gr-fresh-free-vas")]
                                {
                                    const VAS_FREE: &str = "[nvidia.graphics.fresh_vas_free]";
                                    if !object_identified || !channel_identified || chram != 0
                                        || !sample.completed
                                        || vas.attached_identity() != Some((object.client(), r535_vas::VAS_HANDLE))
                                    {
                                        stop_control(VAS_FREE, "pre_vas_free", Error::Gsp("fresh GR close is not qualified for VAS FREE"), true);
                                    }
                                    log!("{} phase=attempt client={:#x} vas={:#x} backing=retained",
                                        VAS_FREE, object.client(), r535_vas::VAS_HANDLE);
                                    let freed = session.free_receipt(bar0, &mut clock, object.client(), r535_vas::VAS_HANDLE)
                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "rm_free", error, true));
                                    let identified = matches!(freed,
                                        sex_gpu_nv::rm::FreeReply::Object { client, object: handle }
                                        if client == object.client() && handle == r535_vas::VAS_HANDLE);
                                    log!("{} phase=ack identified={} backing=retained", VAS_FREE, identified as u8);
                                    if !identified {
                                        stop_control(VAS_FREE, "vas_identity", Error::Gsp("fresh GR VAS FREE reply did not identify its handle"), true);
                                    }
                                    wait_child_quiet(session, bar0, &mut clock)
                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_quiet", error, true));
                                    let chram = route.ga104_channel_state(bar0, chip, CHID)
                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_chram", error, true));
                                    let sample = control.sample(bar0)
                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_fence", error, true));
                                    log!("{} complete identified={} chram={:#010x} get={} put={} fence={:#x} guard={:#x} backing=retained root_free=none",
                                        VAS_FREE, identified as u8, chram, sample.gp_get,
                                        sample.gp_put, sample.fence, sample.guard);
                                    #[cfg(feature = "diagnostic-graphics-gr-fresh-free-root")]
                                    {
                                        const ROOT_FREE: &str = "[nvidia.graphics.fresh_root_free]";
                                        if !identified || chram != 0 || !sample.completed
                                            || tree.identity().map(|identity| identity.0) != Some(object.client())
                                        {
                                            stop_control(ROOT_FREE, "pre_root_free", Error::Gsp("fresh GR VAS free is not qualified for root FREE"), true);
                                        }
                                        log!("{} phase=attempt client={:#x} root={:#x} backing=retained",
                                            ROOT_FREE, object.client(), object.client());
                                        let freed = session.free_receipt(bar0, &mut clock, object.client(), object.client())
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "rm_free", error, true));
                                        let identified = matches!(freed,
                                            sex_gpu_nv::rm::FreeReply::Object { client, object: handle }
                                            if client == object.client() && handle == object.client());
                                        log!("{} phase=ack identified={} backing=retained", ROOT_FREE, identified as u8);
                                        if !identified {
                                            stop_control(ROOT_FREE, "root_identity", Error::Gsp("fresh GR root FREE reply did not identify its handle"), true);
                                        }
                                        wait_child_quiet(session, bar0, &mut clock)
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_quiet", error, true));
                                        let chram = route.ga104_channel_state(bar0, chip, CHID)
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_chram", error, true));
                                        let sample = control.sample(bar0)
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_fence", error, true));
                                        if chram != 0 || !sample.completed {
                                            stop_control(ROOT_FREE, "post_free_state", Error::Gsp("fresh GR root FREE left channel or fence active"), true);
                                        }
                                        check_events(session, bar0, &mut clock)
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_events", error, true));
                                        graphics_smoke::clean_vtd()
                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_vtd", error, true));
                                        log!("{} complete identified={} chram={:#010x} get={} put={} fence={:#x} guard={:#x} backing=retained",
                                            ROOT_FREE, identified as u8, chram, sample.gp_get,
                                            sample.gp_put, sample.fence, sample.guard);
                                        #[cfg(feature = "diagnostic-graphics-gr-fresh-golden-observe")]
                                        {
                                            const GOLDEN: &str = "[nvidia.graphics.golden_observe]";
                                            if _golden_channel != 0xf1f0_0000 {
                                                stop_control(GOLDEN, "owner", Error::Gsp("fresh golden GR owner changed"), true);
                                            }
                                            let chram = _golden_route.ga104_channel_state(bar0, chip, 0)
                                                .unwrap_or_else(|error| stop_control(GOLDEN, "chram", error, true));
                                            check_events(session, bar0, &mut clock)
                                                .unwrap_or_else(|error| stop_control(GOLDEN, "events", error, true));
                                            graphics_smoke::clean_vtd()
                                                .unwrap_or_else(|error| stop_control(GOLDEN, "vtd", error, true));
                                            log!("{} complete client={:#x} channel={:#x} runlist={} chid=0 chram={:#010x} lease=ready submission=none backing=retained",
                                                GOLDEN, rm_tree::FRESH_CLIENT, _golden_channel,
                                                _golden_route.runlist, chram);
                                            #[cfg(feature = "diagnostic-graphics-gr-fresh-golden-free")]
                                            {
                                                const FREE: &str = "[nvidia.graphics.golden_free]";
                                                if chram != 0 {
                                                    stop_control(FREE, "pre_free_chram", Error::Gsp("golden GR channel is resident before FREE"), true);
                                                }
                                                log!("{} phase=attempt client={:#x} channel={:#x} chram=0 submission=none backing=retained",
                                                    FREE, rm_tree::FRESH_CLIENT, _golden_channel);
                                                let reply = session.free_receipt(bar0, &mut clock,
                                                    rm_tree::FRESH_CLIENT, _golden_channel)
                                                    .unwrap_or_else(|error| stop_control(FREE, "rm_free", error, true));
                                                if !matches!(reply, sex_gpu_nv::rm::FreeReply::Object { client, object }
                                                    if client == rm_tree::FRESH_CLIENT && object == _golden_channel)
                                                {
                                                    stop_control(FREE, "identity", Error::Gsp("golden GR channel FREE reply did not identify its handle"), true);
                                                }
                                                wait_child_quiet(session, bar0, &mut clock)
                                                    .unwrap_or_else(|error| stop_control(FREE, "post_free_quiet", error, true));
                                                let after = _golden_route.ga104_channel_state(bar0, chip, 0)
                                                    .unwrap_or_else(|error| stop_control(FREE, "post_free_chram", error, true));
                                                if after != 0 {
                                                    stop_control(FREE, "post_free_state", Error::Gsp("golden GR channel remained resident after FREE"), true);
                                                }
                                                check_events(session, bar0, &mut clock)
                                                    .unwrap_or_else(|error| stop_control(FREE, "post_free_events", error, true));
                                                graphics_smoke::clean_vtd()
                                                    .unwrap_or_else(|error| stop_control(FREE, "post_free_vtd", error, true));
                                                log!("{} complete client={:#x} channel={:#x} identified=1 chram={:#010x} backing=retained vas_free=none",
                                                    FREE, rm_tree::FRESH_CLIENT, _golden_channel, after);
                                                #[cfg(feature = "diagnostic-graphics-gr-fresh-golden-vas-free")]
                                                {
                                                    const VAS_FREE: &str = "[nvidia.graphics.golden_vas_free]";
                                                    if _golden_vas.attached_identity()
                                                        != Some((rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE))
                                                    {
                                                        stop_control(VAS_FREE, "identity", Error::Gsp("golden GR VAS identity changed"), true);
                                                    }
                                                    log!("{} phase=attempt client={:#x} vas={:#x} golden_channel=freed backing=retained",
                                                        VAS_FREE, rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE);
                                                    let reply = session.free_receipt(bar0, &mut clock,
                                                        rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE)
                                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "rm_free", error, true));
                                                    if !matches!(reply, sex_gpu_nv::rm::FreeReply::Object { client, object }
                                                        if client == rm_tree::FRESH_CLIENT && object == r535_vas::VAS_HANDLE)
                                                    {
                                                        stop_control(VAS_FREE, "free_identity", Error::Gsp("golden GR VAS FREE reply did not identify its handle"), true);
                                                    }
                                                    wait_child_quiet(session, bar0, &mut clock)
                                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_quiet", error, true));
                                                    let after = _golden_route.ga104_channel_state(bar0, chip, 0)
                                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_chram", error, true));
                                                    if after != 0 {
                                                        stop_control(VAS_FREE, "post_free_state", Error::Gsp("golden GR channel resident after VAS FREE"), true);
                                                    }
                                                    check_events(session, bar0, &mut clock)
                                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_events", error, true));
                                                    graphics_smoke::clean_vtd()
                                                        .unwrap_or_else(|error| stop_control(VAS_FREE, "post_free_vtd", error, true));
                                                    log!("{} complete client={:#x} vas={:#x} identified=1 chram={:#010x} backing=retained root_free=none",
                                                        VAS_FREE, rm_tree::FRESH_CLIENT, r535_vas::VAS_HANDLE, after);
                                                    #[cfg(feature = "diagnostic-graphics-gr-fresh-golden-root-free")]
                                                    {
                                                        const ROOT_FREE: &str = "[nvidia.graphics.golden_root_free]";
                                                        if golden_tree.identity().map(|identity| identity.0)
                                                            != Some(rm_tree::FRESH_CLIENT)
                                                        {
                                                            stop_control(ROOT_FREE, "root_identity", Error::Gsp("golden GR root identity changed"), true);
                                                        }
                                                        log!("{} phase=attempt client={:#x} root={:#x} golden_vas=freed chram=0 backing=retained",
                                                            ROOT_FREE, rm_tree::FRESH_CLIENT, rm_tree::FRESH_CLIENT);
                                                        let reply = session.free_receipt(bar0, &mut clock,
                                                            rm_tree::FRESH_CLIENT, rm_tree::FRESH_CLIENT)
                                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "rm_free", error, true));
                                                        if !matches!(reply, sex_gpu_nv::rm::FreeReply::Object { client, object }
                                                            if client == rm_tree::FRESH_CLIENT && object == rm_tree::FRESH_CLIENT)
                                                        {
                                                            stop_control(ROOT_FREE, "free_identity", Error::Gsp("golden GR root FREE reply did not identify its handle"), true);
                                                        }
                                                        wait_child_quiet(session, bar0, &mut clock)
                                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_quiet", error, true));
                                                        let after = _golden_route.ga104_channel_state(bar0, chip, 0)
                                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_chram", error, true));
                                                        if after != 0 {
                                                            stop_control(ROOT_FREE, "post_free_state", Error::Gsp("golden GR channel resident after root FREE"), true);
                                                        }
                                                        check_events(session, bar0, &mut clock)
                                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_events", error, true));
                                                        graphics_smoke::clean_vtd()
                                                            .unwrap_or_else(|error| stop_control(ROOT_FREE, "post_free_vtd", error, true));
                                                        log!("{} complete client={:#x} root={:#x} identified=1 chram={:#010x} backing=retained gsp=retained",
                                                            ROOT_FREE, rm_tree::FRESH_CLIENT, rm_tree::FRESH_CLIENT, after);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        core::hint::black_box(&control);
                    }
                }
                #[cfg(feature = "diagnostic-compute-gr-fresh-c7c0")]
                {
                    const C7C0: &str = "[nvidia.compute.fresh_c7c0]";
                    const OBJECT: u32 = 0xbeff_00c0;
                    let promoted = owner.promoted_identity().unwrap_or_else(|| stop(
                        C7C0, "promotion_identity", Error::Gsp("fresh GR child promotion missing"),
                    ));
                    log!(
                        "{} phase=c7c0_attempt client={:#x} vas={:#x} channel={:#x} object={:#x} chram_before={:#010x}",
                        C7C0, scheduled.client(), r535_vas::VAS_HANDLE, scheduled.channel(),
                        OBJECT, bar0.read(chram)
                    );
                    check_events(session, bar0, &mut clock)
                        .unwrap_or_else(|error| stop(C7C0, "pre_c7c0_events", error));
                    // SAFETY: both receipts refer to the same live adopted child,
                    // with its channel, context, VAS and backing retained through park.
                    let object = unsafe { session.alloc_compute_object(
                        bar0, &mut clock, scheduled, promoted, OBJECT
                    ) }.unwrap_or_else(|error| stop(C7C0, "c7c0_alloc", error));
                    log!(
                        "{} phase=c7c0_reply client={:#x} channel={:#x} object={:#x} class=0xc7c0 status=0 params=0 body=32 echo=exact correlated=1",
                        C7C0, object.client(), object.channel(), object.object()
                    );
                    wait_child_quiet(session, bar0, &mut clock)
                        .unwrap_or_else(|error| stop(C7C0, "post_c7c0_quiet", error));
                    #[cfg(not(feature = "diagnostic-compute-gr-fresh-userd"))]
                    log!(
                        "{} complete client={:#x} vas={:#x} channel={:#x} object={:#x} runlist={} chid={} chram_after={:#010x} c7c0=allocated quiet_ms={} backing=retained submission=none",
                        C7C0, object.client(), r535_vas::VAS_HANDLE, object.channel(),
                        object.object(), route.runlist, CHID, bar0.read(chram),
                        vtd_guard::QUIET_MS
                    );
                    #[cfg(feature = "diagnostic-compute-gr-fresh-userd")]
                    {
                        const USERD: &str = "[nvidia.compute.fresh_userd]";
                        #[cfg(feature = "diagnostic-compute-gr-fresh-token")]
                        const TOKEN: &str = "[nvidia.compute.fresh_token]";
                        #[cfg(feature = "diagnostic-compute-gr-fresh-token")]
                        check_events(session, bar0, &mut clock)
                            .unwrap_or_else(|error| stop(TOKEN, "before_events", error));
                        let (gp_get, gp_put) = owner.observe_fresh_compute_userd(
                            &reservation, &route, object
                        ).unwrap_or_else(|error| stop(USERD, "observe_userd", error));
                        #[cfg(not(feature = "diagnostic-compute-gr-fresh-token"))]
                        log!(
                            "{} complete client={:#x} vas={:#x} channel={:#x} object={:#x} runlist={} chid={} chram={:#010x} gp_get={} gp_put={} token_rpc=none backing=retained submission=none",
                            USERD, object.client(), r535_vas::VAS_HANDLE, object.channel(),
                            object.object(), route.runlist, CHID, bar0.read(chram), gp_get, gp_put
                        );
                        #[cfg(feature = "diagnostic-compute-gr-fresh-token")]
                        {
                            let chram_before = bar0.read(chram);
                            super::token_serial::owner(
                                TOKEN, object.client(), r535_vas::VAS_HANDLE, object.channel(),
                                object.object(), (route.runlist, CHID), sex_pdx::write_serial_record
                            );
                            super::token_serial::state(
                                TOKEN, "before", chram_before, Some((gp_get, gp_put)),
                                sex_pdx::write_serial_record
                            );
                            if route.runlist >= 128 || (gp_get, gp_put) != (0, 0)
                                || !sex_gpu_nv::fifo::gr_channel_ready(chram_before)
                                    .unwrap_or_else(|error| stop(TOKEN, "before_chram", error))
                            {
                                stop(TOKEN, "before_state", Error::Gsp("fresh GR token requires idle empty channel"));
                            }
                            let pf_candidate = (route.runlist << 16) | u32::from(CHID);
                            let mut trace = sex_gpu_nv::rm::WorkSubmitTokenTrace::new(
                                object.client(), object.channel()
                            );
                            log!(
                                "{} phase=token_request function=76 command=0xc36f0108 pf_candidate={:#010x} layer=rm_body",
                                TOKEN, pf_candidate
                            );
                            super::token_serial::body(
                                TOKEN, "request", Some(trace.request().len()), Some(trace.request()),
                                sex_pdx::write_serial_record
                            );
                            // This control may generate internal token state. No
                            // subsequent operation publishes work or consumes it.
                            let result = session.channel_work_submit_token_observed(
                                bar0, &mut clock, &mut trace
                            );
                            // Sample immediately after the RPC, before serial
                            // output delays either read. Preserve the trace even
                            // if the USERD observation itself fails.
                            let userd_after = owner.observe_fresh_compute_userd(
                                &reservation, &route, object
                            );
                            let chram_after = bar0.read(chram);
                            log!("{} phase=token_reply layer=rm_body", TOKEN);
                            super::token_serial::body(
                                TOKEN, "reply", trace.reply_len(), trace.reply(),
                                sex_pdx::write_serial_record
                            );
                            log!("{} phase=token_result result={:x?}", TOKEN, result);
                            let (get_after, put_after) = userd_after
                                .unwrap_or_else(|error| stop(TOKEN, "after_userd", error));
                            super::token_serial::state(
                                TOKEN, "after", chram_after, Some((get_after, put_after)),
                                sex_pdx::write_serial_record
                            );
                            let token = result.unwrap_or_else(|error| stop(TOKEN, "token_rpc", error));
                            let conflict = token != 0 && token != pf_candidate;
                            if conflict {
                                log!(
                                    "{} phase=token_conflict rm_token={:#010x} pf_candidate={:#010x}",
                                    TOKEN, token, pf_candidate
                                );
                            }
                            wait_child_quiet(session, bar0, &mut clock)
                                .unwrap_or_else(|error| stop(TOKEN, "post_token_quiet", error));
                            if conflict {
                                log!(
                                    "{} phase=token_conflict_park quiet_ms={} backing=retained submission=none",
                                    TOKEN, vtd_guard::QUIET_MS
                                );
                                park();
                            }
                            if (get_after, put_after) != (0, 0)
                                || !sex_gpu_nv::fifo::gr_channel_ready(chram_after)
                                    .unwrap_or_else(|error| stop(TOKEN, "after_chram", error))
                            {
                                stop(TOKEN, "after_state", Error::Gsp("GR state changed after token query"));
                            }
                            #[cfg(not(any(feature = "diagnostic-compute-gr-fresh-control", feature = "diagnostic-compute-gr-mesa-add-one", feature = "diagnostic-compute-gr-vram-add-one")))]
                            log!(
                                "{} complete rm_token={:#010x} pf_candidate={:#010x} quiet_ms={} backing=retained submission=none",
                                TOKEN, token, pf_candidate, vtd_guard::QUIET_MS
                            );
                            #[cfg(feature = "diagnostic-compute-gr-fresh-control")]
                            {
                                const CONTROL: &str = "[nvidia.compute.fresh_control]";
                                super::token_serial::control_attempt(
                                    CONTROL, object.channel(), route.runlist, CHID, pf_candidate,
                                    sex_pdx::write_serial_record
                                );
                                check_events(session, bar0, &mut clock)
                                    .unwrap_or_else(|error| stop(CONTROL, "pre_control_events", error));
                                // SAFETY: the fresh VAS, admitted object, token and
                                // host reservation still refer to this child. All
                                // owners remain live through the terminal park.
                                let control = unsafe { owner.submit_fresh_compute_control(
                                    bar0, chip, &vas, &reservation, &route, object, token
                                ) }.unwrap_or_else(|error| stop_control(CONTROL, "publication", error, false));
                                let started = sex_pdx::get_ticks();
                                log!(
                                    "{} phase=control_published slot=0 entry={:#018x} push_bytes=32 put=1 shader_dispatches=0",
                                    CONTROL, control.ring_entry()
                                );
                                wait_fresh_control(CONTROL, session, bar0, &mut clock, &control,
                                    started, chip, &route);
                                log!(
                                    "{} complete c7c0=allocated shader_dispatches=0 backing=retained submission=control_fenced",
                                    CONTROL
                                );
                                core::hint::black_box(&control);
                            }
                            #[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
                            {
                                require_first_execution_epoch()
                                    .and_then(|()| check_events(session, bar0, &mut clock))
                                    .unwrap_or_else(|error| stop(VRAM_SHADER, "before_submit", error));
                                // The child consumed the physical directories just verified
                                // with this plan. The allocator, channel, scratch and resource
                                // owners all remain live through the terminal park.
                                let launch = unsafe { owner.submit_external_add_one(
                                    bar0, chip, &vas, &reservation, &route, object, token,
                                    &external, &shader_scratch, &mut shader_readback,
                                ) }.unwrap_or_else(|error| {
                                    stop_vram_shader("publication", error, "uncertain")
                                });
                                let started = sex_pdx::get_ticks();
                                log!("{} phase=published put=1 dispatches=1 backing=retained", VRAM_SHADER);
                                wait_vram_shader(session, bar0, &mut clock, &launch, &mut shader_readback,
                                    started, chip, &route)
                                    .unwrap_or_else(|(phase, error)| {
                                        stop_vram_shader(phase, error, "shader_published")
                                    });
                                core::hint::black_box((&launch, &external, &shader_vram, &shader_scratch));
                            }
                            #[cfg(feature = "diagnostic-compute-gr-mesa-add-one")]
                            {
                                const SHADER: &str = "[nvidia.compute.mesa_add_one]";
                                #[cfg(all(feature = "nvk-submit-service", not(feature = "nvk-resource-service")))]
                                let mut queue = {
                                    let epoch = sex_pdx::crash_log::self_epoch().ok();
                                    if epoch != Some(1) {
                                        stop_mesa_shader(SHADER, "service_epoch",
                                            Error::Gsp("NVK fixture requires first boot epoch"), "none");
                                    }
                                    let mut queue = super::nvk_submit::Queue::await_context(1);
                                    queue.await_submit();
                                    queue
                                };
                                #[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
                                let mut queue = {
                                    dispatcher.await_submit(session, bar0, &mut clock)
                                        .unwrap_or_else(|error| stop_mesa_shader(
                                            SHADER, "shared_dispatch", error, "none"));
                                    dispatcher
                                };
                                // The fresh VAS, promoted object, token, and host
                                // reservation still identify this private child.
                                let launch = check_events(session, bar0, &mut clock)
                                    .and_then(|()| unsafe { owner.submit_add_one(
                                        bar0, chip, &vas, &reservation, &route, object, token,
                                        &shader_plan, &shader_scratch,
                                    ) });
                                let launch = match launch {
                                    Ok(launch) => launch,
                                    Err(error) => {
                                        #[cfg(feature = "nvk-submit-service")]
                                        {
                                            log!("{} stopped phase=publication reason={:?} backing=retained submission=uncertain", SHADER, error);
                                            queue.finish(false);
                                            queue.acknowledge(false);
                                            queue.serve_terminal();
                                        }
                                        #[cfg(not(feature = "nvk-submit-service"))]
                                        stop_mesa_shader(SHADER, "publication", error, "uncertain");
                                    }
                                };
                                let started = sex_pdx::get_ticks();
                                #[cfg(feature = "nvk-submit-service")]
                                queue.acknowledge(true);
                                log!("{} phase=published slot=0 put=1 dispatches=1 input={:#010x} expected={:#010x} backing=retained",
                                    SHADER, sex_gpu_nv::compute_owned::R535_ORACLE_INPUT,
                                    sex_gpu_nv::compute_owned::R535_ORACLE_OUTPUT);
                                let result = wait_mesa_shader(SHADER, session, bar0, &mut clock, &launch,
                                    started, chip, &route,
                                    #[cfg(feature = "nvk-submit-service")]
                                    || queue.service_one());
                                #[cfg(feature = "nvk-submit-service")]
                                let verified = result.is_ok();
                                match result {
                                    Ok(()) => log!("{} complete dispatches=1 result={:#010x} backing=retained submission=shader_completed",
                                        SHADER, sex_gpu_nv::compute_owned::R535_ORACLE_OUTPUT),
                                    Err((phase, error)) => {
                                        #[cfg(feature = "nvk-submit-service")]
                                        log!("{} stopped phase={} reason={:?} backing=retained submission=shader_published",
                                            SHADER, phase, error);
                                        #[cfg(not(feature = "nvk-submit-service"))]
                                        {
                                            // Read-only receipts for the triage table: the first RM
                                            // fault notice, the ring indices and output words, and the
                                            // raw channel state. These repeat reads the wait loop
                                            // already makes; no RPC and no second submission.
                                            log!("{} phase=stop_detail fault={:?} other_events={}",
                                                SHADER, session.first_fault(), session.other_events);
                                            log!("{} phase=stop_error_log {:?}", SHADER, session.first_error_log());
                                            match launch.sample(bar0) {
                                                Ok(sample) => log!("{} phase=stop_sample get={} put={} input={:#010x} output={:#010x} fence={:#010x} guard={:#010x}",
                                                    SHADER, sample.gp_get, sample.gp_put, sample.input, sample.output, sample.fence, sample.guard),
                                                Err(sample_error) => log!("{} phase=stop_sample error={:?}", SHADER, sample_error),
                                            }
                                            match route.ga104_channel_state(bar0, chip, super::compute_child::CHID) {
                                                Ok(chram) => log!("{} phase=stop_chram chram={:#010x}", SHADER, chram),
                                                Err(chram_error) => log!("{} phase=stop_chram error={:?}", SHADER, chram_error),
                                            }
                                            stop_mesa_shader(SHADER, phase, error, "shader_published");
                                        }
                                    }
                                }
                                core::hint::black_box((&launch, &shader_scratch));
                                #[cfg(feature = "nvk-submit-service")]
                                {
                                    queue.finish(verified);
                                    queue.serve_terminal();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(feature = "nvk-submit-service"))]
    {
        #[cfg(not(feature = "diagnostic-compute-gr-vram-add-one"))]
        core::hint::black_box(&image);
        core::hint::black_box((&owner, &tree, &vas, &tables, &channels, &reservation));
        park()
    }
}

#[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
fn open_child_tree(
    label: &str, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock, image: &R535LocalImage<'_>,
) -> RmTree {
    use super::vtd_guard::check_events;
    stage_pages(bar0, image).unwrap_or_else(|error| stop(label, "table_write", error));

    check_events(session, bar0, clock)
        .unwrap_or_else(|error| stop(label, "pre_tree_events", error));
    let mut tree = RmTree::claim_child().unwrap_or_else(|error| stop(label, "claim_tree", error));
    tree.open(session, bar0, clock)
        .unwrap_or_else(|error| stop(label, "rm_tree", error));
    let client = rm_tree::CHILD_CLIENT;
    log!("{} phase=rm_tree client={:#x} correlated=1", label, client);

    tree
}

#[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
fn stage_child_vas<'a>(
    label: &str, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock, tree: &'a RmTree,
    tables: &'a GrVramReservation, image: &R535LocalImage<'_>,
) -> R535Vas<'a> {
    use super::vtd_guard::check_events;
    let client = rm_tree::CHILD_CLIENT;
    let mut vas = R535Vas::from_local_image(tree, tables, image)
        .unwrap_or_else(|error| stop(label, "vas_create", error));
    // Keep the tree, local directories and mapped backing through park even on
    // incomplete replies. The pre-control callback verifies each physical page.
    unsafe {
        vas.stage_with_pre_control(session, bar0, clock, |bar0| {
            image.verify_before_control(|address, page| read(bar0, image, address, page))
        })
    }
    .unwrap_or_else(|error| stop(label, "vas_stage", error));
    let reserved_word = image.capture_after_control(|address, page| read(bar0, image, address, page))
        .unwrap_or_else(|error| stop(label, "vas_readback", error));
    check_events(session, bar0, clock)
        .unwrap_or_else(|error| stop(label, "post_vas_events", error));
    log!(
        "{} phase=vas_verified client={:#x} vas={:#x} root={:#x} pages={} reserved_word={:#018x}",
        label, client, r535_vas::VAS_HANDLE, image.levels()[0].physical,
        gr_vm::TABLE_PAGES, reserved_word
    );

    vas
}

#[cfg(feature = "diagnostic-nvk-execution-preflight")]
#[allow(clippy::too_many_arguments)]
fn run_execution_preflight(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut super::vtd_guard::GuardClock,
    tables: &GrVramReservation, owner: &ChannelContextOwner<'_, '_, '_>, command: &Dma<'_>,
    plan: &sex_gpu_nv::compute_owned::PreparedPlan, scratch: &ScratchPages<'_>,
    cpu_tables: &mut [u8], lease: &sex_gpu_nv::display_vram::CopyVramReservation, chram: u32,
) -> ! {
    use super::{nvk_execution_preflight as preflight, vtd_guard::check_events};
    const PREFLIGHT: &str = "[nvidia.nvk.execution_preflight]";

    let resources = [preflight::resource(lease)
        .unwrap_or_else(|error| stop(PREFLIGHT, "resource", error))];
    let execution = gr_vm::ExecutionMappings::build(plan, command, scratch, owner.plan(), &resources)
        .unwrap_or_else(|error| stop(PREFLIGHT, "plan", error));
    let image = execution.stage(cpu_tables, tables)
        .unwrap_or_else(|error| stop(PREFLIGHT, "image", error));
    let leaf = preflight::verify_leaf(&image, lease)
        .unwrap_or_else(|error| stop(PREFLIGHT, "leaf", error));
    if bar0.read(chram) != 0 {
        stop(PREFLIGHT, "pre_control_chram", Error::Gsp("private GR CHRAM slot changed"));
    }
    require_first_execution_epoch()
        .and_then(|()| check_events(session, bar0, clock))
        .unwrap_or_else(|error| stop(PREFLIGHT, "pre_control_epoch", error));
    let tree = open_child_tree(PREFLIGHT, session, bar0, clock, &image);
    let vas = stage_child_vas(PREFLIGHT, session, bar0, clock, &tree, tables, &image);
    if vas.attached_identity() != Some((rm_tree::CHILD_CLIENT, r535_vas::VAS_HANDLE)) {
        stop(PREFLIGHT, "vas_identity", Error::Gsp("execution VAS does not match the staged tree"));
    }
    wait_child_quiet(session, bar0, clock)
        .unwrap_or_else(|error| stop(PREFLIGHT, "quiet", error));
    image.capture_after_control(|address, page| read(bar0, &image, address, page))
        .unwrap_or_else(|error| stop(PREFLIGHT, "post_quiet_readback", error));
    require_first_execution_epoch()
        .and_then(|()| check_events(session, bar0, clock))
        .unwrap_or_else(|error| stop(PREFLIGHT, "postflight", error));
    if bar0.read(chram) != 0 {
        stop(PREFLIGHT, "postflight_chram", Error::Gsp("private GR CHRAM slot changed"));
    }
    log!("{} complete root={:#x} va={:#x} vram={:#x} bytes={} leaf={:#018x} tables_verified=1 child_channel=none backing=retained",
        PREFLIGHT, image.levels()[0].physical, preflight::VA, lease.extent().addr, PAGE, leaf);
    // The child VAS, root, and all data backing stay live in the boot owner.
    core::hint::black_box((&tree, &vas, &image, lease, owner, command, scratch));
    park()
}

#[cfg(feature = "diagnostic-compute-gr-fresh-c56f")]
fn wait_child_quiet(
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock,
) -> Result<(), Error> {
    use super::vtd_guard::{check_events, QUIET_MS};

    let started = sex_pdx::get_ticks();
    loop {
        check_events(session, bar0, clock)?;
        if sex_pdx::get_ticks().wrapping_sub(started) >= QUIET_MS {
            return Ok(());
        }
        clock.pause()?;
    }
}

fn prepare<'a>(
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut Tsc,
    report: &Report,
    chip: Chip,
    info: &'a StaticInfo,
    vendor: u16,
    product: u16,
    bars: n::Bars,
    framebuffer_disjoint: Option<bool>,
    owner: &'a mut DisplayVram,
) -> Result<Prepared<'a>, Error> {
    let route = graphics_smoke::preflight(session, bar0, report, chip, info, vendor, product, bars)?;
    let host = qualify_boot_copy_pool(info, report)?;
    let display = session.display_static_info(bar0, clock, info)?;
    let heads = session.ga104_head_modes(bar0, clock, chip, info, &display)?;
    let pramin = observe_headless_copy_pool(
        bar0,
        info,
        report,
        framebuffer_disjoint,
        heads,
        session.first_fault().is_some(),
    )?;
    let raw =
        session.gr_context_info(bar0, clock, info.internal_client, info.internal_subdevice)?;
    let plan = GoldenPlan::from_kgr(gr_context::parse(raw, 0)?)?;
    // SAFETY: first native GPU epoch, qualified complete firmware partition,
    // disjoint boot framebuffers, sleeping heads, and no previous runtime owner.
    let mut epoch =
        unsafe { HostVramEpoch::establish(owner, info, report, framebuffer_disjoint, heads, &[]) }?;
    let tables = epoch.reserve_gr_context(IMAGE_BYTES as u64, PAGE as u64)?;
    #[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one", all(feature = "nvk-resource-service", feature = "nvk-submit-service")))]
    let resource_vram = super::vram_memlist::reserve_from_epoch(&mut epoch, host)?;
    let golden = GoldenContext::reserve(epoch, plan)?;
    #[cfg(any(
        feature = "diagnostic-gr-golden-fresh-c56f",
        feature = "diagnostic-gr-golden-fresh-promotion"
    ))]
    let mut golden = golden;
    let local = tables.extent();
    let mapping = golden.mapping_plan(GOLDEN_VA)?;
    let backing = golden.channel_backing();
    if local.addr < host.addr
        || local.end() > host.end()
        || backing.addr < host.addr
        || backing.end() > host.end()
        || golden.plan().slots.iter().any(|slot| {
            golden
                .extent(slot.id)
                .is_none_or(|extent| extent.addr < host.addr || extent.end() > host.end())
        })
    {
        return Err(Error::Gsp(
            "fresh golden reservation outside qualified host VRAM",
        ));
    }
    #[cfg(any(
        feature = "diagnostic-gr-golden-fresh-c56f",
        feature = "diagnostic-gr-golden-fresh-promotion"
    ))]
    {
        // This happens before the fresh RM tree and VAS are published. No
        // firmware client or channel can reference the KGR extents yet.
        let scratch = unsafe { &mut *core::ptr::addr_of_mut!(ZERO_PAGE) };
        unsafe { golden.stage_initial_memory(bar0, scratch) }?;
        graphics_smoke::clean_vtd()?;
        log!("{} phase=golden_zero verified=1 pre_vas=1", LABEL);
    }
    log!("{} phase=custody epoch=1 pci={:04x}:{:04x} bdf={:02x}:{:02x}.{} host={:#x}+{:#x} selector_base={:#x} table_slot={}",
        LABEL, vendor, product, bars.bus, bars.devfn >> 3, bars.devfn & 7,
        host.addr, host.size, pramin.current_pramin_base, tables.slot());
    for (id, span) in golden
        .plan()
        .slots
        .iter()
        .filter(|slot| slot.id != 10)
        .map(|slot| slot.id)
        .zip(&mapping.spans)
    {
        log!(
            "{} phase=mapping id={} va={:#x} phys={:#x} bytes={:#x} privileged={} access={:?}",
            LABEL,
            id,
            span.gpu_va,
            span.backing.start,
            span.backing.end - span.backing.start,
            span.privileged as u8,
            span.access
        );
    }
    // SAFETY: main enters this branch once, and it parks for the rest of
    // the service epoch. This CPU staging image is never passed to the GPU.
    let scratch = unsafe { &mut (*core::ptr::addr_of_mut!(STAGING)).0 };
    let image = gr_vm::stage_r535_local_image(scratch, local.addr..local.end(), &mapping.spans)?;
    stage_pages(bar0, &image)?;
    Ok(Prepared {
        tables,
        golden,
        image,
        route,
        #[cfg(any(feature = "diagnostic-nvk-execution-preflight", feature = "diagnostic-compute-gr-vram-add-one", all(feature = "nvk-resource-service", feature = "nvk-submit-service")))]
        resource_vram,
    })
}

fn stage_pages(bar0: &mut Bar0, image: &R535LocalImage<'_>) -> Result<(), Error> {
    let local = image.local_extent();
    for (index, page) in image.bytes().chunks_exact(PAGE).enumerate() {
        // SAFETY: these table pages are exclusive, unpublished and within
        // the qualified local PRAMIN aperture. No other path uses the selector.
        unsafe {
            pramin::stage_page(
                bar0,
                local.clone(),
                local.start + (index * PAGE) as u64,
                page.try_into().unwrap(),
            )
        }?;
    }
    Ok(())
}

fn read(
    bar0: &mut Bar0,
    image: &R535LocalImage<'_>,
    address: u64,
    page: &mut [u8; PAGE],
) -> Result<(), Error> {
    // SAFETY: the pre-control read precedes publication and the post-control
    // read follows a correlated reply. No host writes follow the initial stage.
    unsafe { pramin::read_page(bar0, image.local_extent(), address, page) }
}

fn stopped(phase: &str, error: Error) -> ! {
    stop(LABEL, phase, error)
}

fn stop(label: &str, phase: &str, error: Error) -> ! {
    log!(
        "{} stopped phase={} reason={:?} backing=retained submission=none",
        label,
        phase,
        error
    );
    park()
}


#[cfg(any(
    feature = "diagnostic-compute-gr-fresh-control",
    feature = "diagnostic-graphics-gr-fresh-control",
))]
#[allow(clippy::too_many_arguments)]
fn wait_fresh_control(
    label: &str, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock, control: &sex_gpu_nv::gr_compute_control::GrControl<'_>,
    started: u64, chip: Chip, route: &GrRoute,
) {
    use super::{compute_child::CHID, vtd_guard::{check_events, QUIET_MS}};

    let mut quiet_since = None;
    loop {
        check_events(session, bar0, clock)
            .unwrap_or_else(|error| stop_control(label, "control_events", error, true));
        let sample = control.sample(bar0)
            .unwrap_or_else(|error| stop_control(label, "control_fence", error, true));
        let chram = route.ga104_channel_state(bar0, chip, CHID)
            .unwrap_or_else(|error| stop_control(label, "control_chram", error, true));
        let idle = sex_gpu_nv::fifo::gr_channel_fence_quiet(chram)
            .unwrap_or_else(|error| stop_control(label, "control_chram", error, true));
        let now = sex_pdx::get_ticks();
        if now.wrapping_sub(started) >= 1_000 {
            // Keep the first failed submission's fetch evidence before park.
            // These reads do not acknowledge interrupts or alter the channel.
            log!(
                "{} phase=control_timeout get={} put={} fence={:#x} guard={:#x} chram={:#010x} idle={} entry={:#018x}",
                label, sample.gp_get, sample.gp_put, sample.fence, sample.guard,
                chram, idle as u8, control.ring_entry()
            );
            match route.ga104_geometry(bar0, chip) {
                Ok(geometry) => {
                    log!("{} phase=control_timeout_runlist runlist={} base={:#x} channel_ram={:#x} pbdma={:?}",
                        label, route.runlist, route.runlist_base, geometry.channel_ram, geometry.pbdma);
                    for (slot, base) in geometry.pbdma.into_iter().enumerate() {
                        if let Some(base) = base {
                            log!(
                                "{} phase=control_timeout_pbdma slot={} base={:#x} status={:#010x} sched={:#010x} intr0={:#010x} intr1={:#010x}",
                                label, slot, base, bar0.read(base + 0x100),
                                bar0.read(base + 0x15c), bar0.read(base + 0x108),
                                bar0.read(base + 0x148)
                            );
                            if chram & (1 << 6) != 0 {
                                log!("{} phase=control_timeout_pbdma_indices slot={} hw_get={:#010x} hw_put={:#010x}",
                                    label, slot, bar0.read(base + 0x14), bar0.read(base));
                            }
                        }
                    }
                }
                Err(error) => log!("{} phase=control_timeout_runlist error={:?}", label, error),
            }
            stop_control(label, "control_wait", Error::Gsp("fresh GR control completion timeout"), true);
        }
        if sample.completed && idle {
            let since = *quiet_since.get_or_insert(now);
            if now.wrapping_sub(since) >= QUIET_MS {
                log!(
                    "{} phase=control_fenced get={} put={} fence={:#x} guard={:#x} chram={:#010x} quiet_ms={}",
                    label, sample.gp_get, sample.gp_put, sample.fence, sample.guard, chram, QUIET_MS
                );
                return;
            }
        } else {
            quiet_since = None;
        }
        clock.pause()
            .unwrap_or_else(|error| stop_control(label, "control_wait", error, true));
    }
}

#[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
#[allow(clippy::too_many_arguments)]
fn wait_vram_shader(
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock,
    launch: &sex_gpu_nv::compute_owned::ExternalAddOneLaunch<'_, '_>,
    readback: &mut [u8; PAGE],
    started: u64,
    chip: Chip,
    route: &GrRoute,
) -> Result<(), (&'static str, Error)> {
    use super::{compute_child::CHID, vtd_guard::{check_events, QUIET_MS}};
    use sex_gpu_nv::fifo::gr_channel_fence_quiet;

    let mut quiet_since = None;
    loop {
        require_first_execution_epoch().map_err(|error| ("dispatch_epoch", error))?;
        check_events(session, bar0, clock).map_err(|error| ("dispatch_events", error))?;
        let chram = route.ga104_channel_state(bar0, chip, CHID)
            .map_err(|error| ("dispatch_chram", error))?;
        let idle = gr_channel_fence_quiet(chram).map_err(|error| ("dispatch_chram", error))?;
        let now = sex_pdx::get_ticks();
        if now.wrapping_sub(started) >= 1_000 {
            log!("{} phase=timeout chram={:#010x} idle={} backing=retained", VRAM_SHADER, chram, idle as u8);
            return Err(("dispatch_timeout", Error::Gsp("VRAM add-one completion timeout")));
        }
        // The route identifies the original live child. The sampler also
        // requires GET=PUT=1 before reading the page through PRAMIN.
        let sample = unsafe { launch.sample(bar0, idle, readback) }
            .map_err(|error| ("dispatch_readback", error))?;
        if let Some(sample) = sample {
            let quiet_ms = now.wrapping_sub(*quiet_since.get_or_insert(now));
            if quiet_ms >= QUIET_MS {
                require_first_execution_epoch().map_err(|error| ("dispatch_epoch", error))?;
                check_events(session, bar0, clock).map_err(|error| ("dispatch_events", error))?;
                log!("{} phase=completed get={} put={} input={:#010x} output={:#010x} chram={:#010x} page_verified=1 fence=0 quiet_ms={} rm_fault_delta=0 vtd_delta=0 backing=retained",
                    VRAM_SHADER, sample.gp_get, sample.gp_put, sample.input, sample.output, chram, quiet_ms);
                return Ok(());
            }
        } else {
            quiet_since = None;
        }
        clock.pause().map_err(|error| ("dispatch_wait", error))?;
    }
}

#[cfg(feature = "diagnostic-compute-gr-vram-add-one")]
fn stop_vram_shader(phase: &str, error: Error, submission: &str) -> ! {
    log!("{} stopped phase={} reason={:?} backing=retained submission={}",
        VRAM_SHADER, phase, error, submission);
    park()
}

#[cfg(feature = "diagnostic-compute-gr-mesa-add-one")]
#[allow(clippy::too_many_arguments)]
fn wait_mesa_shader(
    label: &str,
    session: &mut Session<'_, '_>,
    bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock,
    launch: &sex_gpu_nv::compute_owned::ShaderLaunch<'_>,
    started: u64,
    chip: Chip,
    route: &GrRoute,
    #[cfg(feature = "nvk-submit-service")] mut service_request: impl FnMut(),
) -> Result<(), (&'static str, Error)> {
    use super::{compute_child::CHID, vtd_guard::{check_events, QUIET_MS}};
    use sex_gpu_nv::fifo::gr_channel_fence_quiet;

    let mut quiet_since = None;
    loop {
        #[cfg(all(feature = "nvk-resource-service", feature = "nvk-submit-service"))]
        super::nvk_resource::first_epoch().map_err(|error| ("dispatch_epoch", error))?;
        check_events(session, bar0, clock).map_err(|error| ("dispatch_events", error))?;
        let sample = launch.sample(bar0).map_err(|error| ("dispatch_readback", error))?;
        let chram = route.ga104_channel_state(bar0, chip, CHID)
            .map_err(|error| ("dispatch_chram", error))?;
        let idle = gr_channel_fence_quiet(chram).map_err(|error| {
            log!("{} phase=chram_fault get={} put={} input={:#010x} output={:#010x} fence={:#010x} guard={:#010x} chram={:#010x}",
                label, sample.gp_get, sample.gp_put, sample.input, sample.output, sample.fence, sample.guard, chram);
            ("dispatch_chram", error)
        })?;
        let now = sex_pdx::get_ticks();
        if now.wrapping_sub(started) >= 1_000 {
            log!("{} phase=timeout get={} put={} input={:#010x} output={:#010x} fence={:#010x} guard={:#010x} chram={:#010x} idle={} backing=retained unmap=none",
                label, sample.gp_get, sample.gp_put, sample.input, sample.output,
                sample.fence, sample.guard, chram, idle as u8);
            return Err(("dispatch_timeout", Error::Gsp("Mesa add-one completion timeout")));
        }
        if sample.completed && idle {
            let since = *quiet_since.get_or_insert(now);
            let quiet_ms = now.wrapping_sub(since);
            if quiet_ms >= QUIET_MS {
                check_events(session, bar0, clock).map_err(|error| ("dispatch_events", error))?;
                log!("{} phase=completed get={} put={} input={:#010x} output={:#010x} fence={:#010x} guard={:#010x} chram={:#010x} quiet_ms={} rm_fault_delta=0 vtd_delta=0",
                    label, sample.gp_get, sample.gp_put, sample.input, sample.output,
                    sample.fence, sample.guard, chram, quiet_ms);
                return Ok(());
            }
        } else {
            quiet_since = None;
        }
        #[cfg(feature = "nvk-submit-service")]
        {
            service_request();
            clock.wait().map_err(|error| ("dispatch_wait", error))?;
        }
        #[cfg(not(feature = "nvk-submit-service"))]
        clock.pause().map_err(|error| ("dispatch_wait", error))?;
    }
}

#[cfg(feature = "diagnostic-compute-gr-mesa-add-one")]
fn stop_mesa_shader(label: &str, phase: &str, error: Error, submission: &str) -> ! {
    log!("{} stopped phase={} reason={:?} backing=retained submission={}",
        label, phase, error, submission);
    park()
}

/// Mirror the R535 completed-channel STOP control used by CE2. An ACK alone
/// never releases the fresh GR channel's DMA or RM object backing.
#[cfg(feature = "diagnostic-graphics-gr-fresh-stop")]
fn stop_fresh_gr_channel(
    session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut super::vtd_guard::GuardClock, client: u32, channel: u32,
) -> Result<(), Error> {
    use sex_gpu_nv::rm;
    const STOP_CHANNEL: u32 = 0xa06f_0112;
    let mut request = [0u8; rm::CONTROL_HDR + 1];
    rm::control_request(&mut request, client, channel, STOP_CHANNEL, &[0]);
    let reply = session.call(bar0, clock, rm::FN_GSP_RM_CONTROL, &request)?;
    if reply.len() != request.len() || reply.get(..12) != Some(&request[..12])
        || reply.get(16..) != Some(&request[16..])
    {
        return Err(Error::Gsp("uncorrelated fresh GR STOP_CHANNEL reply"));
    }
    let status = u32::from_le_bytes(reply[12..16].try_into().unwrap());
    if status != 0 {
        return Err(Error::Rm { what: STOP_CHANNEL, status });
    }
    if session.first_fault().is_some() {
        return Err(Error::Gsp("GSP fault during fresh GR channel stop"));
    }
    Ok(())
}

#[cfg(any(
    feature = "diagnostic-compute-gr-fresh-control",
    feature = "diagnostic-graphics-gr-fresh-control",
))]
fn stop_control(label: &str, phase: &str, error: Error, published: bool) -> ! {
    let submission = if published { "control_published" } else { "uncertain" };
    log!("{} phase=control_error reason={:?}", label, error);
    log!(
        "{} stopped phase={} backing=retained submission={}",
        label, phase, submission
    );
    park()
}
