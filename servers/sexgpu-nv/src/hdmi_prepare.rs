// SPDX-License-Identifier: GPL-3.0-only
//! Fresh-epoch HDMI preparation. This stops before SOR acquisition or scanout
//! submission, retaining every VRAM and DMA allocation through service park.

use sex_gpu_nv::{
    boot::{self, Report}, chip::{Chip, GA104_LAPTOP_IDS},
    display_dma::ChannelStage,
    display_vram::{observe_headless_copy_pool, DisplayVram, HostVramEpoch},
    hdmi_diagnostic::{AcquiredHdmi, HdmiDiagnostic, HdmiInventory, HdmiMonitor, PreparedHdmi},
    rm::{Session, StaticInfo},
    vbios::Vbios, Clock, Dma, Error, Mmio,
};
use sex_pdx::{device, nvidia_gpu as n, pci_command::Identity, serial_record as log};
use super::{vtd_guard::{self, check_events, GuardClock, QUIET_MS}, Bar0};
#[cfg(feature = "diagnostic-hdmi-scanout")]
use sex_gpu_nv::hdmi::SinkCaps;
use sex_gpu_nv::pramin;
#[cfg(feature = "diagnostic-hdmi-scanout")]
use sex_gpu_nv::scdc;


const LABEL: &str = "[nvidia.hdmi.prepare]";

/// Observe three raster wraps without changing the HDMI source or sink. The
/// kernel tick is one millisecond, so two complete frames distinguish 60 Hz
/// (~33 ms total) from 30 Hz (~67 ms total), but do not measure a pixel clock.
#[cfg(feature = "diagnostic-hdmi-4k60-pattern")]
fn observe_frame_period(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut GuardClock, head: u8, display_id: u32) -> Result<Option<u64>, Error>
{
    let started = sex_pdx::get_ticks();
    let mut previous = None;
    let mut previous_tick = started;
    let mut wraps = [0u64; 3];
    let mut count = 0usize;
    for sample in 0..80 {
        let tick = sex_pdx::get_ticks();
        if tick.wrapping_sub(started) >= 160 { break; }
        let line = session.active_scanline(bar0, clock, head, display_id)?
            .ok_or(Error::Gsp("4K60 raster disappeared during period observation"))?.line;
        // A slow RM reply could skip an entire frame and make the inferred
        // period false. Report that run as inconclusive instead.
        if previous.is_some() && tick.wrapping_sub(previous_tick) > 12 {
            return Ok(None);
        }
        if let Some(old) = previous {
            if line < old {
                wraps[count] = tick;
                log!("{} phase=frame_wrap sample={} tick_ms={} old_line={} line={}",
                    LABEL, sample, tick, old, line);
                count += 1;
                if count == wraps.len() {
                    return Ok(Some(wraps[2].wrapping_sub(wraps[0]) * 1000 / 2));
                }
            }
        }
        previous = Some(line);
        previous_tick = tick;
        clock.pause_for(2)?;
    }
    Ok(None)
}

#[cfg(feature = "diagnostic-hdmi-4k60-pattern")]
fn wait_until_sample(clock: &GuardClock, started: u64, target_ms: u64) -> Result<(), Error> {
    loop {
        let elapsed = sex_pdx::get_ticks().wrapping_sub(started);
        if elapsed >= target_ms { return Ok(()); }
        clock.pause_for((target_ms - elapsed).min(10))?;
    }
}

#[cfg(all(feature = "diagnostic-hdmi-hda-persistent", feature = "diagnostic-hdmi-hda-silent"))]
compile_error!("persistent HDMI routing and one-shot HDA PCM qualification cannot share a controller");

struct ProbeState {
    prepared: PreparedHdmi,
    acquired: Option<AcquiredHdmi>,
}

/// Leave the NV40_I2C object open until source staging succeeds. On a failed
/// stage, the caller can restore the previous sink configuration before any
/// display update is published.
#[cfg(feature = "diagnostic-hdmi-scanout")]
fn prepare_tmds_scdc(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    monitor: &HdmiMonitor, high_rate: bool, mut hpd: impl FnMut(&mut Bar0) -> bool,
) -> Result<Option<(u8, u8, u8)>, Error> {
    if !monitor.edid.hdmi_forum.is_some_and(|caps| caps.scdc) {
        if high_rate { return Err(Error::Gsp("4K60 sink lacks SCDC")); }
        return Ok(None);
    }
    session.nv402c_open(bar0, clock)?;
    let mut changed = None;
    let result = (|| {
        let port = super::i2c_402c_read::match_active_edid_port(session, bar0, clock, monitor)?;
        session.verify_tmds_snapshot(bar0, clock, monitor.display_id,
            monitor.edid_bytes, monitor.edid_fingerprint)?;
        if !hpd(bar0) { return Err(Error::Gsp("HDMI HPD lost before SCDC setup")); }
        clock.check()?;
        check_events(session, bar0, clock)?;
        let previous = session.nv402c_smbus_byte_read_open(bar0, clock,
            port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
        let requested = if high_rate {
            scdc::plan_lg_4k60(&monitor.edid, previous)?.requested
        } else {
            scdc::plain_tmds_config(previous)
        };
        if requested != previous {
            changed = Some((port, previous));
            session.nv402c_tmds_config_write_open(bar0, clock, port, requested)?;
        }
        let observed = session.nv402c_smbus_byte_read_open(bar0, clock,
            port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
        scdc::verify_tmds_config_readback(requested, observed)?;
        clock.check()?;
        if !hpd(bar0) { return Err(Error::Gsp("HDMI HPD lost after SCDC setup")); }
        log!("{} phase=scdc_ready rate={} port={} previous={:#04x} requested={:#04x} readback={:#04x} changed={}",
            LABEL, if high_rate { "high" } else { "plain" }, port, previous, requested, observed, changed.is_some() as u8);
        Ok(Some((port, previous, requested)))
    })();
    if result.is_err() {
        if let Some((port, previous)) = changed {
            let restored = restore_tmds_scdc(session, bar0, clock, port, previous);
            log!("{} phase=scdc_prepare_rollback result={:?}", LABEL, restored);
            if restored.is_err() {
                let _ = session.nv402c_close(bar0, clock);
                return Err(Error::Gsp("HDMI SCDC prepare failed and sink restore unverified"));
            }
        }
        let _ = session.nv402c_close(bar0, clock);
    }
    result
}

#[cfg(feature = "diagnostic-hdmi-scanout")]
fn restore_tmds_scdc(session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut GuardClock, port: u8, previous: u8) -> Result<(), Error>
{
    session.nv402c_tmds_config_write_open(bar0, clock, port, previous)?;
    let observed = session.nv402c_smbus_byte_read_open(bar0, clock,
        port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
    if observed != previous { return Err(Error::Gsp("HDMI SCDC rollback mismatch")); }
    Ok(())
}

pub(super) fn probe(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars, framebuffer_disjoint: Option<bool>,
    rom: &[u8], runtime_dma: Dma<'static>,
) -> ! {
    let mut owner = DisplayVram::default();
    let state = match run_once(session, bar0, report, chip, info, id, bars,
        framebuffer_disjoint, rom, runtime_dma, &mut owner)
    {
        Ok(state) => {
            #[cfg(feature = "diagnostic-hdmi-notifier-isolation")]
            log!("{} finished stage=isolated_core_trial result=see_phase_receipt scanout=not_submitted vram=retained dma=retained", LABEL);
            #[cfg(all(not(feature = "diagnostic-hdmi-scanout"), not(feature = "diagnostic-hdmi-notifier-isolation")))]
            log!("{} complete stage=prepared sor=unassigned update=not_submitted vram=retained dma=retained", LABEL);
            #[cfg(feature = "diagnostic-hdmi-scanout")]
            log!("{} complete stage=scanout_committed source=qualified vram=retained dma=retained", LABEL);
            Some(state)
        }
        Err(error) => {
            #[cfg(feature = "diagnostic-hdmi-hda-persistent")]
            {
                let (status, _) = sex_pdx::pdx_call(sex_pdx::SLOT_BELL,
                    sex_pdx::nvidia_gpu::HDA_ROUTE_CLOSE_OP,
                    sex_pdx::nvidia_gpu::HDA_ELD_VERIFY_VERSION, 0, 0);
                log!("{} phase=hda_route_close requested={} reason=probe_error", LABEL, (status == 0) as u8);
            }
            log!("{} stopped reason={:?} stage=see_phase_receipts vram=retained dma=retained", LABEL, error);
            None
        }
    };
    // GSP and display objects can retain the instance, scanout and DMA pages
    // after any partial RPC failure. The BOOT lease keeps them mapped here.
    loop {
        core::hint::black_box((&owner, &state));
        super::reject_unimplemented_requests();
        sex_pdx::sys_wait_self();
    }
}

fn run_once(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars, framebuffer_disjoint: Option<bool>,
    rom: &[u8], runtime_dma: Dma<'static>, owner: &mut DisplayVram,
) -> Result<ProbeState, Error> {
    let lease = device::at_slot(n::SLOT).ok_or(Error::Gsp("missing NVIDIA BOOT PCI lease"))?;
    if id.vendor != 0x10de || !GA104_LAPTOP_IDS.contains(&id.product)
        || lease.vendor != id.vendor || lease.device != id.product || lease.class >> 16 != 3
        || lease.bus != bars.bus || (lease.dev << 3 | lease.func) != bars.devfn
        || n::bars(n::SLOT) != Ok(bars) || chip.chipset != 0x174
        || report.chipset != chip.chipset || report.boot0 != chip.boot0
        || bar0.read(sex_gpu_nv::regs::PMC_BOOT_0) != chip.boot0
        || report.boot_fault_seen || report.unloaded_wpr2 || !report.init_done
        || boot::FW_VERSION != "535.113.01" || !info.vbios_valid
        || info.fb_length != report.fb_size || session.first_fault().is_some()
        || framebuffer_disjoint != Some(true)
    {
        return Err(Error::Gsp("unqualified fresh GA104/R535 HDMI lease"));
    }
    let service_epoch = sex_pdx::crash_log::self_epoch()
        .map_err(|_| Error::Gsp("missing HDMI allocator service epoch"))?;
    let gpu_epoch = n::current_epoch(n::SLOT)
        .map_err(|_| Error::Gsp("missing HDMI allocator GPU epoch"))?;
    if service_epoch != 1 || gpu_epoch != 1 {
        return Err(Error::Gsp("HDMI preparation requires the original GPU epoch"));
    }
    if runtime_dma.bus & 0xfff != 0 || runtime_dma.len() < 8192 {
        return Err(Error::Gsp("HDMI preparation requires two mapped DMA pages"));
    }
    let vbios = Vbios::parse(rom)?;
    let topology = vbios.digital_topology()?;
    let mut paths = topology.paths.iter().copied().filter(|path| path.is_hdmi_tmds());
    let path = paths.next().ok_or(Error::Gsp("no physical HDMI TMDS path"))?;
    if paths.next().is_some() {
        return Err(Error::Gsp("ambiguous physical HDMI TMDS paths"));
    }
    let hpd = path.hpd_gpio.ok_or(Error::Gsp("HDMI HPD GPIO unavailable"))?
        .sample_ga104(bar0);
    if hpd.asserted != Some(true) {
        return Err(Error::Gsp("powered HDMI sink not asserted"));
    }
    let mut clock = GuardClock(vtd_guard::establish_baseline(session, bar0, LABEL)?, LABEL);
    let display = session.display_static_info(bar0, &mut clock, info)?;
    let heads = session.ga104_head_modes(bar0, &mut clock, chip, info, &display)?;
    check_events(session, bar0, &mut clock)?;
    let aperture = observe_headless_copy_pool(
        bar0, info, report, framebuffer_disjoint, heads, session.first_fault().is_some(),
    )?;
    log!("{} pramin_local_base={:#x} firmware_pool_candidate={:#x}+{:#x}",
        LABEL, aperture.current_pramin_base, aperture.firmware_pool_candidate.addr,
        aperture.firmware_pool_candidate.size);

    // This branch starts on the first exclusive BOOT GPU lease. GSP's FB
    // region table and boot report describe firmware allocations; the boot
    // framebuffer aperture is disjoint, all NVIDIA heads are asleep, and no
    // host VRAM allocator or display submission runs before this point.
    // SAFETY: this is the sole host allocator of this fresh GPU generation;
    // no host GPU-local allocations are inherited. Retain `owner` in probe.
    let epoch = unsafe { HostVramEpoch::establish(
        owner, info, report, framebuffer_disjoint, heads, &[],
    ) }?;
    drop(epoch);
    log!("{} admitted epoch=1 head_sleep={:#x} framebuffer_disjoint=1 host_vram_inherited=0",
        LABEL, heads.sleep);

    let mut inventory = HdmiInventory::default();
    let mut monitor = None;
    // Some sinks assert HPD before RM reports CONNECTED. Keep this read-only
    // retry bounded; each probe closes its temporary display-common object.
    for attempt in 0..6 {
        let candidate = inventory.probe(session, bar0, &mut clock, path, |connection| {
            log!("{} inventory attempt={} connection={:?}", LABEL, attempt, connection);
        })?;
        let hpd_after = path.hpd_gpio.map(|gpio| gpio.sample_ga104(bar0));
        log!("{} inventory attempt={} hpd_after={:?}", LABEL, attempt, hpd_after);
        if candidate.is_some() {
            monitor = candidate;
            break;
        }
        if hpd_after.and_then(|sample| sample.asserted) != Some(true) {
            break;
        }
        if attempt < 5 {
            clock.delay_us(100_000);
            check_events(session, bar0, &mut clock)?;
        }
    }
    let monitor = monitor
        .ok_or(Error::Gsp("HDMI monitor disconnected during inventory"))?;
    if !monitor.dfp.hdmi_capable() || !monitor.dfp.hdmi_allowed() {
        return Err(Error::Gsp("HDMI monitor not admitted"));
    }
    let mode = if cfg!(any(feature = "diagnostic-hdmi-4k30-pattern", feature = "diagnostic-hdmi-4k60-pattern")) {
        if cfg!(any(feature = "diagnostic-hdmi-instance-oracle",
            feature = "diagnostic-hdmi-desktop-snapshot",
            feature = "diagnostic-hdmi-notifier-isolation",
            feature = "diagnostic-hdmi-same-mode-second-pass",
            feature = "diagnostic-hdmi-live-crc"))
        {
            return Err(Error::Gsp("4K pattern requires the single-image diagnostic profile"));
        }
        if cfg!(feature = "diagnostic-hdmi-4k60-pattern") {
            sex_gpu_nv::scanout::qualify_scrambled_tmds_4k60(&monitor.edid)?
        } else {
            sex_gpu_nv::scanout::qualify_plain_tmds_4k30(&monitor.edid)?
        }
    } else {
        monitor.mode.ok_or(Error::Gsp("TMDS mode not admitted"))?
    };
    let possible = path.possible_heads & heads.present & heads.sleep;
    let head = u8::try_from(possible.trailing_zeros())
        .ok().filter(|head| *head < 4)
        .ok_or(Error::Gsp("no sleeping head for HDMI path"))?;
    let windows = display.window_mask & (3 << (u32::from(head) * 2));
    let window = u8::try_from(windows.trailing_zeros())
        .ok().filter(|window| *window < 8)
        .ok_or(Error::Gsp("no window for HDMI head"))?;
    check_events(session, bar0, &mut clock)?;
    log!("{} route path={} connector={} display={:#x} head={} window={} mode={:?} edid_fnv64={:016x}",
        LABEL, path.dcb_index, path.connector_index, monitor.display_id, head, window,
        mode, monitor.edid_fingerprint);

    let bus = runtime_dma.bus;
    let (core_cpu, rest) = runtime_dma.cpu.split_at_mut(4096);
    let (window_cpu, _upload_tail) = rest.split_at_mut(4096);
    let core_page = Dma::new(core_cpu, bus);
    let window_page = Dma::new(window_cpu, bus + 4096);
    let request = HdmiDiagnostic {
        path, connector: monitor.connector, display_id: monitor.display_id,
        head, window, present_heads: heads.present,
        present_windows: display.window_mask, boot_report: report,
        live_vram: &[], plain_tmds_4k30: cfg!(feature = "diagnostic-hdmi-4k30-pattern"),
        high_tmds_4k60: cfg!(feature = "diagnostic-hdmi-4k60-pattern"),
        image_handle: 0xfb00_0000, sync_handle: 0xf000_0000,
        instance_override: if cfg!(feature = "diagnostic-hdmi-instance-oracle") {
            Some(0x1_f262_0000)
        } else { None },
        scanout_override: if cfg!(feature = "diagnostic-hdmi-oracle-image-placement") {
            Some(0x220_0000)
        } else { None },
        // LG's visible 1080p frame used 0x4200000 after a 4K startup. This
        // comparator keeps the ONN 1080p window-only second packet; it does
        // not reproduce the LG 4K-to-1080 C67D/C67E paired modeset.
        second_scanout_override: if cfg!(feature = "diagnostic-hdmi-desktop-refresh") {
            Some(0x420_0000)
        } else if cfg!(feature = "diagnostic-hdmi-desktop-snapshot") {
            None
        } else if cfg!(feature = "diagnostic-hdmi-lg-second-address") {
            Some(0x420_0000)
        } else if cfg!(feature = "diagnostic-hdmi-onn-two-image") {
            Some(0x2a0_0000)
        } else { None },
        native_bar_flush: cfg!(feature = "diagnostic-hdmi-bar-flush"),
    };
    if request.native_bar_flush {
        log!("{} comparator=native_bar0_flush stage=after_ramht_before_reserve", LABEL);
    }
    let mut scratch = [0u8; 4096];
    // SAFETY: fresh exclusive GPU/host VRAM epoch qualified above, and both
    // coherent pages are within the BOOT-pinned, IOMMU-mapped runtime pool.
    // `owner` stays live through the diverging probe/park path on all results.
    #[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
    let mut first_snapshot = None;
    #[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
    let mut prepared = unsafe { request.prepare_with_image(owner, session, bar0, &mut clock,
        info, &mut scratch, core_page, window_page, |owner, bar0, clock, scratch, mode| {
            first_snapshot = Some(stage_desktop_snapshot(owner, bar0, clock, scratch, mode, 0, None, None, |_, _| Ok(()))?);
            Ok(())
        }) }?;
    #[cfg(not(feature = "diagnostic-hdmi-desktop-snapshot"))]
    let mut prepared = unsafe { request.prepare(owner, session, bar0, &mut clock,
        info, &mut scratch, core_page, window_page) }?;
    #[cfg(any(feature = "diagnostic-hdmi-4k30-pattern", feature = "diagnostic-hdmi-4k60-pattern"))]
    {
        let (vram, pitch, width) = owner.staged_scanout_layout()
            .ok_or(Error::Gsp("missing verified 4K pattern"))?;
        let timing = prepared.plan.mode().timing();
        log!("{} phase=4k_pattern width={} height={} pitch={} clock_khz={} image={:#x} bytes={} readback=verified",
            LABEL, width, timing.vdisplay, pitch, timing.clock_khz, vram.addr, vram.size);
    }
    #[cfg(feature = "diagnostic-hdmi-identity-luts")]
    log!("{} identity_luts readback=verified ilut={:#x} olut={:#x}", LABEL,
        prepared.identity_lut_addresses[0], prepared.identity_lut_addresses[1]);
    if let Some(status) = prepared.native_bar_flush_status {
        log!("{} comparator=native_bar0_flush result=complete status={:#010x}", LABEL, status);
    }
    if prepared.channels.stage() != ChannelStage::Reserved {
        return Err(Error::Gsp("HDMI channels not retained after preparation"));
    }
    check_events(session, bar0, &mut clock)?;
    let start = sex_pdx::get_ticks();
    while sex_pdx::get_ticks().wrapping_sub(start) < QUIET_MS {
        check_events(session, bar0, &mut clock)?;
        clock.pause()?;
    }
    log!("{} prepared mode={:?} instance={:#x} core_dma={:#x} window_dma={:#x} channels={:?}",
        LABEL, prepared.plan.mode(), owner.instance().unwrap().address(), bus, bus + 4096,
        prepared.channels.stage());

    #[cfg(feature = "diagnostic-hdmi-notifier-isolation")]
    {
        log!("{} phase=isolated_core begin route=not_acquired sor=not_configured window=not_open scanout=not_submitted", LABEL);
        let outcome = if cfg!(feature = "diagnostic-hdmi-notifier-core-init") {
            unsafe { prepared.probe_core_init_notifier(owner, session, bar0, &mut clock, info,
                cfg!(feature = "diagnostic-hdmi-notifier-core-idle"),
                cfg!(feature = "diagnostic-hdmi-notifier-fe-trace")) }
        } else {
            unsafe { prepared.probe_isolated_core_notifier(owner, session, bar0, &mut clock,
                info, cfg!(feature = "diagnostic-hdmi-notifier-split-arm")) }
        };
        log!("{} phase=isolated_core_init enabled={} readback={:08x?}", LABEL,
            cfg!(feature = "diagnostic-hdmi-notifier-core-init"), prepared.channels.isolated_init());
        log!("{} phase=isolated_core_init_idle enabled={} readback={:08x?}", LABEL,
            cfg!(feature = "diagnostic-hdmi-notifier-core-idle"), prepared.channels.isolated_init_idle());
        log!("{} phase=isolated_core_fe_trace enabled={} readback={:08x?}", LABEL,
            cfg!(feature = "diagnostic-hdmi-notifier-fe-trace"), prepared.channels.isolated_fe_trace());
        log!("{} phase=isolated_core_arm split={} readback={:08x?}", LABEL,
            cfg!(feature = "diagnostic-hdmi-notifier-split-arm"), prepared.channels.isolated_arm());
        let core_put = sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680000));
        let core_get = sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680004));
        let fe = bar0.read(0x610630);
        let exception = [bar0.read(0x611020), bar0.read(0x611024), bar0.read(0x611028)];
        let blocks = bar0.read(0x611408);
        let supervisor = [bar0.read(0x6107a8), bar0.read(0x6107ac)];
        let event_error = bar0.read(0x611848);
        let notifier = owner.sync_page().map(|sync| unsafe { sync.core_words(bar0) });
        log!("{} phase=isolated_core outcome={:?} stage={:?} put={} get={} fe={:#010x} exception={:08x?} blocks={:#010x} supervisor={:08x?} event_error={:#010x} notifier={:?} vtd_fault={}",
            LABEL, outcome, prepared.channels.stage(), core_put, core_get, fe,
            exception, blocks, supervisor, event_error, notifier,
            session.first_fault().is_some());

        // Inspect the binding only after the core method stream has drained.
        // Read only the pinned instance's RAMHT entry and sync descriptor.
        if core_put == core_get && fe & 0xf == 0 && (fe >> 16) & 0x1f == 0xb {
            if let Some(instance) = owner.instance() {
                let base = instance.address();
                let owned = base..base + sex_gpu_nv::display_vram::INSTANCE_SIZE;
                let binding = (|| {
                    unsafe { pramin::read_page(bar0, owned.clone(), base, &mut scratch) }?;
                    let entry = [0x918usize, 0x91c].map(|at| u32::from_le_bytes(
                        scratch[at..at + 4].try_into().unwrap()));
                    unsafe { pramin::read_page(bar0, owned, base + 0x2000, &mut scratch) }?;
                    let descriptor = [0usize, 4, 8, 12, 16].map(|at| u32::from_le_bytes(
                        scratch[0x20 + at..0x24 + at].try_into().unwrap()));
                    Ok::<_, Error>((entry, descriptor))
                })();
                log!("{} phase=isolated_core_binding ramht_slot=0x123 descriptor_offset=0x2020 readback={:08x?}",
                    LABEL, binding);
            }
        } else {
            log!("{} phase=isolated_core_binding skipped=channel_not_idle vram=retained", LABEL);
        }
        return Ok(ProbeState { prepared, acquired: None });
    }

    #[cfg(feature = "diagnostic-hdmi-scanout")]
    {
        if prepared.plan.mode().timing().clock_khz > 340_000
            && !cfg!(feature = "diagnostic-hdmi-4k60-pattern") {
            return Err(Error::Gsp("first HDMI scanout requires plain TMDS clock"));
        }
        // The full PRAMIN upload can outlast a sink change. Recheck before
        // taking a SOR or configuring either plain or high-rate TMDS.
        if request.plain_tmds_4k30 || request.high_tmds_4k60 {
            if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                return Err(Error::Gsp("4K pattern lost HPD after staging"));
            }
            session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                monitor.edid_bytes, monitor.edid_fingerprint)?;
            clock.check()?;
            check_events(session, bar0, &mut clock)?;
        }
        let scdc = monitor.edid.hdmi_forum.is_some_and(|caps| caps.scdc);
        let sink_caps = SinkCaps { scdc, scrambling: request.high_tmds_4k60,
            scramble_low_rates: false };
        log!("{} phase=acquire attempt=1 excluded=0x0 panel_reserved=rm_inventory",
            LABEL);
        let mut acquired = unsafe {
            prepared.acquire_tmds(owner, session, bar0, &mut clock, &heads, 0)
        }?;
        check_events(session, bar0, &mut clock)?;
        log!("{} phase=acquire complete sor={} link={:?}", LABEL,
            acquired.sor(), acquired.link());

        let scdc_stage = prepare_tmds_scdc(session, bar0, &mut clock, &monitor,
            request.high_tmds_4k60,
            |bar0| path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) == Some(true))?;
        log!("{} phase=stage_channels attempt=1", LABEL);
        let staged = unsafe {
            prepared.stage_acquired(&mut acquired, session, bar0, &mut clock, info, sink_caps)
        };
        let puts = match staged {
            Ok(puts) => puts,
            Err(error) => {
                if let Some((port, previous, _)) = scdc_stage {
                    let rollback = restore_tmds_scdc(session, bar0, &mut clock, port, previous);
                    let closed = session.nv402c_close(bar0, &mut clock);
                    log!("{} phase=scdc_stage_rollback restore={:?} close={:?}", LABEL, rollback, closed);
                    if rollback.is_err() {
                        return Err(Error::Gsp("HDMI stage failed and sink restore unverified"));
                    }
                }
                return Err(error);
            }
        };
        // Keep NV40_I2C open through every fallible pre-publish check. Once
        // the first owner UPDATE is kicked, failure no longer proves that the
        // source is idle, so a sink restore would be unsafe without teardown.
        let pre_publish = (|| {
            check_events(session, bar0, &mut clock)?;
            log!("{} phase=stage_channels complete puts={:?} channels={:?}", LABEL,
                (puts.core_init, puts.owner_update, puts.window_update, puts.core_update), prepared.channels.stage());

            #[cfg(feature = "diagnostic-hdmi-raw-push")]
            {
                let (core, window) = prepared.channels.staged_notified_push_bytes(puts)?;
                super::hdmi_raw_push::staged(puts, core, window, |args| log!("{}", args))?;
            }

            session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                monitor.edid_bytes, monitor.edid_fingerprint)?;
            check_events(session, bar0, &mut clock)?;
            if let Some((port, _previous, requested)) = scdc_stage {
                let observed = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
                    port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
                scdc::verify_tmds_config_readback(requested, observed)?;
                log!("{} phase=scdc_pre_publish_verified port={} requested={:#04x} observed={:#04x}",
                    LABEL, port, requested, observed);
            }
            Ok::<(), Error>(())
        })();
        let pre_publish = scdc::pre_publish_or_restore(pre_publish, || {
            let restored = if let Some((port, previous, _)) = scdc_stage {
                restore_tmds_scdc(session, bar0, &mut clock, port, previous)
            } else { Ok(()) };
            log!("{} phase=scdc_pre_publish_rollback restore={:?}", LABEL, restored);
            restored
        });
        if let Err(error) = pre_publish {
            if scdc_stage.is_some() {
                let closed = session.nv402c_close(bar0, &mut clock);
                log!("{} phase=scdc_pre_publish_close result={:?}", LABEL, closed);
            }
            return Err(error);
        }
        if let Some((port, previous, _)) = scdc_stage {
            if let Err(error) = session.nv402c_close(bar0, &mut clock) {
                let rollback = restore_tmds_scdc(session, bar0, &mut clock, port, previous);
                log!("{} phase=scdc_close_error rollback={:?}", LABEL, rollback);
                if rollback.is_err() {
                    return Err(Error::Gsp("HDMI I2C close failed and sink restore unverified"));
                }
                return Err(error);
            }
        }

        log!("{} phase=publish attempt=1 mode={:?} sor={} scrambled={}",
            LABEL, prepared.plan.mode(), acquired.sor(), request.high_tmds_4k60 as u8);
        let published = unsafe { prepared.publish_staged_observed(owner, session, bar0, &mut clock,
            false, monitor.edid.hdmi_forum.is_some(),
            cfg!(feature = "diagnostic-hdmi-owner-fe-trace")) };
        if let Some(trace) = prepared.channels.owner_fe_trace() {
            log!("{} phase=publish_owner_fe_summary first={:#010x} last={:#010x} samples={} transitions={} notify_pending={}",
                LABEL, trace.first, trace.last, trace.samples, trace.transitions,
                trace.notifier_write_pending_seen);
            log!("{} phase=publish_owner_fe_states stage1={:#06x} stage2={:#06x} channel={:#010x} get={}",
                LABEL, trace.stage1_seen, trace.stage2_seen, trace.channel_state_seen, trace.get);
            log!("{} phase=publish_owner_fe_fault exception={:08x?} event_error={:#010x}",
                LABEL, trace.exception, trace.event_error);
        }
        if let Err(error) = published {
            if scdc_stage.is_some() {
                log!("{} phase=scdc_post_kick_quarantine reason=publish_failed sink_restored=0 teardown_required=1", LABEL);
            }
            log!("{} phase=publish_owner_kick sample={:08x?} block_after={:#010x}",
                LABEL, prepared.channels.owner_kick(), bar0.read(0x611408));
            if let Some(sync) = owner.sync_page() {
                match unsafe { sync.core_words(bar0) } {
                    Ok(words) => log!("{} phase=publish_core_notifier words={:08x?}", LABEL, words),
                    Err(read_error) => log!("{} phase=publish_core_notifier error={:?}", LABEL, read_error),
                }
                let record = sex_gpu_nv::display_notifier::Record::Window {
                    id: window, alternate: false,
                };
                match unsafe { sync.record_words(bar0, record) } {
                    Ok(words) => log!("{} phase=publish_window_notifier window={} words={:08x?}", LABEL, window, words),
                    Err(read_error) => log!("{} phase=publish_window_notifier window={} error={:?}", LABEL, window, read_error),
                }
            }
            let win_fe = 0x610664 + u32::from(window) * 4;
            let win_except = 0x611020 + (1 + u32::from(window)) * 12;
            log!("{} phase=publish_window_fe window={} state={:#010x} exception={:08x?}",
                LABEL, window, bar0.read(win_fe), [
                    bar0.read(win_except), bar0.read(win_except + 4), bar0.read(win_except + 8),
                ]);
            // Nouveau gv100_disp_exception decodes chid 0 from these three
            // registers; leave them untouched so GSP-RM retains custody.
            log!("{} phase=publish_exception intr={:#010x} other={:#010x} core_stat={:#010x} core_data={:#010x} core_code={:#010x} ctrl={:#010x}",
                LABEL, bar0.read(0x611ec0), bar0.read(0x611854),
                bar0.read(0x611020), bar0.read(0x611024), bar0.read(0x611028),
                bar0.read(0x611c30));
            log!("{} phase=publish_core_channel channel={:#010x} fe_state={:#010x} instance_cfg={:#010x} instance_base={:#010x}",
                LABEL, bar0.read(0x6104e0), bar0.read(0x610630),
                bar0.read(0x610010), bar0.read(0x610014));
            log!("{} phase=publish_core_push pb_base_lo={:#010x} pb_base_hi={:#010x} pb_ctrl={:#010x} client={:#010x}",
                LABEL, bar0.read(0x610b24), bar0.read(0x610b20), bar0.read(0x610b28),
                bar0.read(0x610b2c));
            log!("{} phase=publish_core_methods update={:#010x} context={:#010x} notify={:#010x} interlock={:#010x}",
                LABEL, bar0.read(0x680200), bar0.read(0x680208),
                bar0.read(0x68020c), bar0.read(0x68021c));
            log!("{} phase=publish_core_owner owner={:#010x} head={:#010x}",
                LABEL, bar0.read(0x681000), bar0.read(0x613878));
            let core_put = sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680000));
            let core_get = sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680004));
            let fe = bar0.read(0x610630);
            if core_put == core_get && fe & 0xf == 0 && (fe >> 16) & 0x1f == 0xb {
                if let Some(instance) = owner.instance() {
                    let base = instance.address();
                    let owned = base..base + sex_gpu_nv::display_vram::INSTANCE_SIZE;
                    // The v4 R535 startup capture installed these 19 slots
                    // before the first owner UPDATE. Read the GPU-visible
                    // image only after this timed-out channel has drained.
                    const SLOTS: [usize; 19] = [
                        0x303, 0x302, 0x343, 0x342, 0x383, 0x382,
                        0x3c3, 0x3c2, 0x203, 0x202, 0x243, 0x242,
                        0x283, 0x282, 0x2c3, 0x2c2, 0x103, 0x102, 0x3f3,
                    ];
                    let binding = (|| {
                        let mut entries = [[0u32; 2]; 19];
                        for page in 0..2usize {
                            unsafe { pramin::read_page(bar0, owned.clone(), base + (page * 4096) as u64, &mut scratch) }?;
                            for (index, slot) in SLOTS.iter().copied().enumerate() {
                                let byte = slot * 8;
                                if byte / 4096 != page { continue; }
                                let at = byte % 4096;
                                entries[index] = [0usize, 4].map(|word| u32::from_le_bytes(
                                    scratch[at + word..at + word + 4].try_into().unwrap()));
                            }
                        }
                        unsafe { pramin::read_page(bar0, owned, base + 0x2000, &mut scratch) }?;
                        let descriptors = core::array::from_fn::<_, 19, _>(|index| {
                            let at = index * 32;
                            [0usize, 4, 8, 12, 16].map(|word| u32::from_le_bytes(
                                scratch[at + word..at + word + 4].try_into().unwrap()))
                        });
                        Ok::<_, Error>((entries, descriptors))
                    })();
                    match binding {
                        Ok((entries, descriptors)) => {
                            for index in 0..SLOTS.len() {
                                log!("{} phase=publish_r535_binding index={} slot={:#x} entry={:08x?} descriptor={:08x?}",
                                    LABEL, index, SLOTS[index], entries[index], descriptors[index]);
                            }
                        }
                        Err(e) => log!("{} phase=publish_r535_binding readback_error={:?}", LABEL, e),
                    }
                }
            }
            let window_base = 0x690000 + u32::from(window) * 0x1000;
            for sample in 0..3 {
                let core_raw = [bar0.read(0x680000), bar0.read(0x680004)];
                let window_raw = [bar0.read(window_base), bar0.read(window_base + 4)];
                let [core_put, core_get] = core_raw.map(sex_gpu_nv::display_dma::user_cursor);
                let [window_put, window_get] = window_raw.map(sex_gpu_nv::display_dma::user_cursor);
                log!("{} phase=publish_cursor_raw sample={} core={:08x?} window={:08x?}",
                    LABEL, sample, core_raw, window_raw);
                log!("{} phase=publish_readback sample={} core_put={} core_get={} window_put={} window_get={} expected_owner_put={} expected_window_put={} expected_core_put={}",
                    LABEL, sample, core_put, core_get, window_put, window_get,
                    puts.owner_update, puts.window_update, puts.core_update);
                clock.pause()?;
            }
            return Err(error);
        }
        check_events(session, bar0, &mut clock)?;
        log!("{} phase=publish complete channels={:?}", LABEL, prepared.channels.stage());
        #[cfg(any(feature = "diagnostic-hdmi-gcp-unmute", feature = "diagnostic-hdmi-4k30-pattern", feature = "diagnostic-hdmi-4k60-pattern"))]
        log!("{} phase=gcp_unmute hdmi_ctrl={:#010x} avi_ctrl={:#010x} avi_status={:#010x}",
            LABEL, bar0.read(0x6165c0), bar0.read(0x6f0000), bar0.read(0x6f0004));

        let post_heads = session.ga104_head_modes(bar0, &mut clock, chip, info, &display)?;
        let source = prepared.qualify_source(&acquired, &topology, &post_heads,
            session, bar0, &mut clock)?;
        check_events(session, bar0, &mut clock)?;
        log!("{} phase=source complete display={:#x} head={} sor={} mode={:?} scanlines={:?}",
            LABEL, source.display_id, source.head, source.sor, source.mode, source.scanlines);
        #[cfg(feature = "diagnostic-hdmi-4k60-pattern")]
        if let Some((port, _, _)) = scdc_stage {
            let started = sex_pdx::get_ticks();
            for target_ms in [0, 250, 1000] {
                wait_until_sample(&clock, started, target_ms)?;
                let hpd = path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted);
                let sample = (|| {
                    if hpd != Some(true) { return Err(Error::Gsp("HDMI HPD lost during SCDC observation")); }
                    session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                        monitor.edid_bytes, monitor.edid_fingerprint)?;
                    session.nv402c_open(bar0, &mut clock)?;
                    let reads = (|| {
                        let config = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
                            port, scdc::I2C_ADDRESS, scdc::TMDS_CONFIG)?;
                        let scrambler = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
                            port, scdc::I2C_ADDRESS, scdc::SCRAMBLER_STATUS)?;
                        let locks = session.nv402c_smbus_byte_read_open(bar0, &mut clock,
                            port, scdc::I2C_ADDRESS, scdc::STATUS_FLAGS_0)?;
                        Ok((config, scrambler, locks))
                    })();
                    let closed = session.nv402c_close(bar0, &mut clock);
                    closed?;
                    reads
                })();
                log!("{} phase=scdc_post_link_sample target_ms={} actual_ms={} port={} hpd={:?} registers_20_21_40={:?} writes=0",
                    LABEL, target_ms, sex_pdx::get_ticks().wrapping_sub(started), port, hpd, sample);
                if target_ms == 0 {
                    log!("{} phase=scdc_post_link_status port={} register=0x21 read={:?} writes=0",
                        LABEL, port, sample.as_ref().map(|values| values.1));
                }
                if hpd != Some(true) { break; }
            }
            let period = observe_frame_period(session, bar0, &mut clock,
                source.head, source.display_id);
            log!("{} phase=frame_period observed_ms_x1000={:?} source_clock_khz=unmeasured",
                LABEL, period);
        }
        #[cfg(feature = "diagnostic-hdmi-hda-eld")]
        {
            session.set_eld_audio_caps(bar0, &mut clock, source.display_id, source.head,
                &monitor.edid)?;
            log!("{} phase=hda_eld complete display={:#x} head={} sor={} transport=HDMI command={:#010x} device_entry={} pcm=2ch_48k pin_nid=rm_routed",
                LABEL, source.display_id, source.head, source.sor,
                sex_gpu_nv::hdmi::SET_ELD_AUDIO_CAPS, source.head);
            let (status, _) = sex_pdx::pdx_call_wait(sex_pdx::SLOT_BELL,
                sex_pdx::nvidia_gpu::HDA_ELD_VERIFY_OP,
                sex_pdx::nvidia_gpu::HDA_ELD_VERIFY_VERSION,
                u64::from(source.display_id), u64::from(source.head));
            if status != 0 { return Err(Error::Gsp("Bell HDA ELD verification call failed")); }
            let reply = sex_pdx::pdx_listen_raw(0);
            if reply.type_id != 1 || reply.arg0 & sex_pdx::nvidia_gpu::HDA_ELD_REPLY_MASK
                != sex_pdx::nvidia_gpu::HDA_ELD_VERIFIED
            {
                return Err(Error::Gsp("Bell did not verify routed 48-kHz HDMI ELD"));
            }
            log!("{} phase=hda_eld_verify complete reply={:#018x} pins={} routed={} nid={} dma=0 bus_master=0",
                LABEL, reply.arg0, reply.arg0 >> 16 & 0xff, reply.arg0 >> 8 & 0xff,
                reply.arg0 & 0xff);
            #[cfg(feature = "diagnostic-hdmi-hda-audio-enable")]
            {
                session.set_audio_enable(bar0, &mut clock, source.display_id, true)?;
                log!("{} phase=hda_audio_enable complete display={:#x} command={:#010x} enable=1 dma=0 bus_master=0",
                    LABEL, source.display_id, sex_gpu_nv::hdmi::SET_AUDIO_ENABLE);
                #[cfg(feature = "diagnostic-hdmi-hda-persistent")]
                {
                    let (status, _) = sex_pdx::pdx_call_wait(sex_pdx::SLOT_BELL,
                        sex_pdx::nvidia_gpu::HDA_ROUTE_OPEN_OP,
                        sex_pdx::nvidia_gpu::HDA_ELD_VERIFY_VERSION,
                        u64::from(source.display_id), u64::from(source.head));
                    if status != 0 { return Err(Error::Gsp("Bell persistent HDMI route call failed")); }
                    let reply = sex_pdx::pdx_listen_raw(0);
                    if reply.type_id != 1 || reply.arg0 & sex_pdx::nvidia_gpu::HDA_ELD_REPLY_MASK
                        != sex_pdx::nvidia_gpu::HDA_ROUTE_READY
                    { return Err(Error::Gsp("Bell persistent HDMI route refused")); }
                    log!("{} phase=hda_route_open complete display={:#x} head={} gpu_epoch={} dma=isolated",
                        LABEL, source.display_id, source.head,
                        reply.arg0 & !sex_pdx::nvidia_gpu::HDA_ELD_REPLY_MASK);
                }
                #[cfg(feature = "diagnostic-hdmi-hda-silent")]
                {
                    let mode = if cfg!(feature = "diagnostic-hdmi-hda-tone") {
                        sex_pdx::nvidia_gpu::HDA_PCM_TONE
                    } else { sex_pdx::nvidia_gpu::HDA_PCM_SILENT };
                    let (status, _) = sex_pdx::pdx_call_wait(sex_pdx::SLOT_BELL,
                        sex_pdx::nvidia_gpu::HDA_PCM_QUALIFY_OP,
                        sex_pdx::nvidia_gpu::HDA_ELD_VERIFY_VERSION, mode, 0);
                    let pcm = (status == 0).then(|| sex_pdx::pdx_listen_raw(0));
                    session.set_audio_enable(bar0, &mut clock, source.display_id, false)?;
                    log!("{} phase=hda_audio_disable complete display={:#x} command={:#010x} enable=0",
                        LABEL, source.display_id, sex_gpu_nv::hdmi::SET_AUDIO_ENABLE);
                    let Some(pcm) = pcm else { return Err(Error::Gsp("Bell GA104 PCM qualification call failed")); };
                    if pcm.type_id != 1 || pcm.arg0 & 0xffff_ff00_0000_0000
                        != sex_pdx::nvidia_gpu::HDA_PCM_QUALIFIED
                    { return Err(Error::Gsp("Bell GA104 PCM qualification failed")); }
                    if mode == sex_pdx::nvidia_gpu::HDA_PCM_TONE && pcm.arg0 & (1 << 31) == 0 {
                        return Err(Error::Gsp("Bell HDMI tone stream did not qualify"));
                    }
                    log!("{} phase=hda_pcm complete mode={} reply={:#018x} teardown=1 bus_master=0",
                        LABEL, mode, pcm.arg0);
                }
            }
        }
        #[cfg(feature = "diagnostic-hdmi-post-commit-health")]
        post_commit_health(owner, session, bar0, &mut clock, &prepared, &acquired,
            &topology, &post_heads, &monitor, path, source.head, window, &mut scratch);
        // Qualify A first. PRAMIN verification of an entire second frame can
        // outlast the bounded CRC reader, so arm its capture after staging B.
        #[cfg(feature = "diagnostic-hdmi-desktop-refresh")]
        let second_snapshot = {
            let fresh = stage_desktop_snapshot(owner, bar0, &mut clock, &mut scratch, source.mode, 1, None, None,
                |bar0, clock| {
                    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                        return Err(Error::Gsp("desktop refresh lost HPD"));
                    }
                    prepared.channels.check_window_exception(bar0)?;
                    check_events(session, bar0, clock)
                })?;
            if first_snapshot.as_ref().is_none_or(|first| first.frame.qualification_hash == fresh.frame.qualification_hash) {
                return Err(Error::Gsp("desktop refresh pixels unchanged"));
            }
            check_events(session, bar0, &mut clock)?;
            fresh
        };
        #[cfg(feature = "diagnostic-hdmi-live-crc")]
        let crc_progress = {
            if source.sor != 0 || source.head != 0 {
                return Err(Error::Gsp("live CRC probe only admits head0 SOR0"));
            }
            session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                monitor.edid_bytes, monitor.edid_fingerprint)?;
            let crc = owner.crc_page().ok_or(Error::Gsp("CRC notifier not retained"))?;
            let handle = request.sync_handle.checked_add(2)
                .ok_or(Error::Gsp("CRC handle overflow"))?;
            let crc_commit = unsafe { prepared.channels.commit_crc_probe(
                bar0, &mut clock, crc, source.head, handle,
                sex_gpu_nv::display_crc::Source::Sor0) };
            if let Err(error) = &crc_commit {
                log!("{} phase=crc_fault reason={:?} trace={:?} notifier_extent={:?} handle={:#x} core_raw=[{:08x},{:08x}] fe=[{:08x},{:08x},{:08x}] event={:08x}",
                    LABEL, error, prepared.channels.crc_probe_trace(), crc.extent(), handle,
                    bar0.read(0x680000), bar0.read(0x680004),
                    bar0.read(0x611020), bar0.read(0x611024), bar0.read(0x611028),
                    bar0.read(0x611848));
                log_crc_ramht_readback(owner, bar0, &mut scratch, window,
                    request.image_handle, request.sync_handle, handle, info.fb_length);
            }
            let core_put = crc_commit?;
            log_crc_ramht_readback(owner, bar0, &mut scratch, window,
                request.image_handle, request.sync_handle, handle, info.fb_length);
            log!("{} phase=crc_arm core_put={} core_get={} exception={:08x?} trace={:?}",
                LABEL, core_put,
                sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680004)),
                [bar0.read(0x611020), bar0.read(0x611024), bar0.read(0x611028)],
                prepared.channels.crc_probe_trace());
            check_events(session, bar0, &mut clock)?;
            log_window_fetch_sweep(bar0, &mut clock, "first_image", window)?;
            let progress = crc_snapshot(owner, bar0, &mut clock,
                "first_image", CrcProgress::default(), window, false)?;
            check_events(session, bar0, &mut clock)?;
            progress
        };
        #[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
        {
            let (image, _, _, generation) = owner.staged_desktop_layout()
                .ok_or(Error::Gsp("committed desktop backing missing"))?;
            let hash = first_snapshot.ok_or(Error::Gsp("missing first desktop receipt"))?.frame.qualification_hash;
            log!("{} phase=desktop_committed generation={} image={:#x} crc_records={} crc={:08x?} argb_fnv64={:016x}",
                LABEL, generation, image.addr, crc_progress.next, crc_progress.latest, hash);
        }
        #[cfg(feature = "diagnostic-hdmi-desktop-refresh")]
        {
            let baseline = crc_progress.latest.ok_or(Error::Gsp("desktop A CRC unavailable"))?;
            if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                return Err(Error::Gsp("desktop refresh lost HPD"));
            }
            session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                monitor.edid_bytes, monitor.edid_fingerprint)?;
            check_events(session, bar0, &mut clock)?;
            let sync = owner.sync_page().ok_or(Error::Gsp("desktop refresh sync unavailable"))?;
            let address = owner.require_complete_second_scanout()?.addr;
            let crc = owner.crc_page().ok_or(Error::Gsp("desktop refresh CRC unavailable"))?;
            if unsafe { crc.status_word(bar0) }? & 0x7f != 0 {
                return Err(Error::Gsp("desktop refresh CRC context ended or overflowed"));
            }
            prepared.channels.check_window_exception(bar0)?;
            let put = unsafe { prepared.channels.commit_same_mode_second_window_at(
                bar0, &mut clock, sync, &prepared.plan, request.sync_handle, Some(address)) }?;
            let post = crc_snapshot(owner, bar0, &mut clock, "desktop_refresh", crc_progress, window, true)?;
            check_events(session, bar0, &mut clock)?;
            prepared.channels.check_window_exception(bar0)?;
            if post.next <= crc_progress.next || !post.alt_begun || post.latest.is_none_or(|v| v[2] == baseline[2])
                || unsafe { crc.status_word(bar0) }? & 0x7f != 0 {
                return Err(Error::Gsp("second desktop missing fresh changed output CRC"));
            }
            log!("{} phase=desktop_refresh generation={} argb_fnv64={:016x} image={:#x} put={} crc_first={:08x?} crc_second={:08x?}",
                LABEL, second_snapshot.frame.generation, second_snapshot.frame.qualification_hash, address, put, baseline, post.latest);
            #[cfg(feature = "diagnostic-hdmi-desktop-continuous")]
            {
                let stop_put = unsafe { prepared.channels.stop_crc_probe(bar0, &mut clock, crc, source.head) }?;
                check_events(session, bar0, &mut clock)?;
                log!("{} phase=desktop_crc_stop put={} finished=true overflow=false", LABEL, stop_put);
                #[cfg(feature = "diagnostic-hdmi-desktop-ce2")]
                let mut ce2 = {
                    use sex_gpu_nv::{channel::HostCopyChannels, copy_probe::{CoherentConfig, desktop}, rm};
                    if !super::copy_preflight::fault_free(clock.0.drained, clock.0.page_zero_reads, clock.0.unit_overflows) {
                        return Err(Error::Gsp("desktop CE2 requires clean VT-d baseline"));
                    }
                    let classes = session.device_classes(bar0, &mut clock, rm::CLIENT, rm::DEVICE)?;
                    if ![0xc56f, 0xc7b5].iter().all(|c| classes.entries().contains(c)) {
                        return Err(Error::Gsp("desktop CE2 classes unavailable"));
                    }
                    let route = super::copy_route::select_route(session, bar0, &mut clock, info, chip, Some(2), LABEL)?
                        .ok_or(Error::Gsp("desktop CE2 route unavailable"))?;
                    if route.runlist != 1 || route.ga104_channel_state(bar0, chip, 0)? != 0 {
                        return Err(Error::Gsp("desktop CE2 fixed channel unavailable"));
                    }
                    // The HDMI diagnostic has allocated only display channels. This
                    // is the epoch's first and only host FIFO channel allocation.
                    let mut host = unsafe { HostCopyChannels::new() };
                    let config = CoherentConfig { vaspace: 0x90fe0002,
                        channel: host.reserve(bar0, chip, &route, 0)?, runqueue: 0, copy_object: 0x7777,
                        method_bytes: session.copy_fault_method_buffer_size(bar0, &mut clock, info)?, window: 0x400000 };
                    let pair = [owner.staged_desktop_layout().ok_or(Error::Gsp("missing A"))?.0,
                        owner.require_complete_second_scanout()?];
                    let upload = unsafe { desktop::prepare(session, bar0, &mut clock, config,
                        Dma::new(_upload_tail, bus + 8192), pair) }?;
                    check_events(session, bar0, &mut clock)?;
                    log!("{} phase=desktop_ce2_ready chid=0 runlist=1 chunk_bytes={} images={:x?}",
                        LABEL, desktop::STRIP_BYTES, pair);
                    Some(upload)
                };
                #[cfg(not(feature = "diagnostic-hdmi-desktop-ce2"))]
                let mut ce2 = None;
                let mut front = address;
                let mut completed = 2u64;
                let mut last_begun = sex_pdx::get_ticks();
                let mut sample_at = last_begun;
                let mut sample_request = completed;
                let mut sample_max_gap = 0u64;
                let mut sample_capture = 0u64;
                let mut sample_upload = 0u64;
                let mut sample_wait = 0u64;
                let mut sample_sink = 0u64;
                let mut sample_flip = 0u64;
                let mut sample_input_delay = 0u64;
                let mut sample_max_input_delay = 0u64;
                let mut sample_sink_checks = 0u64;
                let mut sink_verified_at = None;
                // Once the current BOOT snapshot is consumed, request the next
                // Intel frame before the HDMI flip waits for vblank. Its bank
                // remains producer-owned until the next iteration consumes it.
                let mut prefetched_snapshot: Option<(u64, u64)> = None;
                let mut sample_prefetches = 0u64;
                let mut sample_consumer_wait = 0u64;
                loop {
                    unsafe { owner.retire_desktop_front(front) }?;
                    let mut health = |bar0: &mut Bar0, clock: &mut GuardClock| {
                        if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                            return Err(Error::Gsp("continuous desktop lost HPD"));
                        }
                        prepared.channels.check_window_exception(bar0)?;
                        check_events(session, bar0, clock)
                    };
                    let staged = stage_desktop_snapshot(owner, bar0, &mut clock,
                        &mut scratch, source.mode, completed, prefetched_snapshot.take(),
                        ce2.as_mut(), &mut health)?;
                    health(bar0, &mut clock)?;
                    let sink_start = sex_pdx::get_ticks();
                    // The physical HPD, channel exception and GSP event path
                    // above run for every frame. A full EDID+connection RPC
                    // costs about 5 ms on x17, so refresh the unchanged sink
                    // identity on the first frame and at least once a second.
                    // Any failed check parks this display epoch before flip.
                    if sink_verified_at.is_none_or(|last: u64| sink_start.wrapping_sub(last) >= 1000) {
                        session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                            monitor.edid_bytes, monitor.edid_fingerprint)?;
                        sink_verified_at = Some(sex_pdx::get_ticks());
                        sample_sink_checks = sample_sink_checks.saturating_add(1);
                    }
                    let sink_done = sex_pdx::get_ticks();
                    let next = owner.require_complete_second_scanout()?.addr;
                    let sync = owner.sync_page().ok_or(Error::Gsp("desktop lost sync page"))?;
                    // The previous snapshot has been fully uploaded and ACKed.
                    // Asking for completed+2 now overlaps the producer's work
                    // with the pending flip without giving it the retired VRAM.
                    if let Some(current) = completed.checked_add(1) {
                        prefetched_snapshot = prefetch_desktop_snapshot(current);
                        sample_prefetches += u64::from(prefetched_snapshot.is_some());
                    }
                    let put = unsafe { prepared.channels.flip_desktop(bar0, &mut clock,
                        sync, &prepared.plan, request.sync_handle, next) }?;
                    let begun = sex_pdx::get_ticks();
                    check_events(session, bar0, &mut clock)?;
                    completed = completed.checked_add(1).ok_or(Error::Gsp("desktop request exhausted"))?;
                    sample_max_gap = sample_max_gap.max(begun.wrapping_sub(last_begun));
                    sample_capture = sample_capture.saturating_add(staged.frame.published_ticks.wrapping_sub(staged.frame.capture_ticks));
                    sample_upload = sample_upload.saturating_add(staged.upload_ticks);
                    sample_wait = sample_wait.saturating_add(staged.producer_wait_ticks);
                    sample_sink = sample_sink.saturating_add(sink_done.wrapping_sub(sink_start));
                    sample_flip = sample_flip.saturating_add(begun.wrapping_sub(sink_done));
                    sample_input_delay = sample_input_delay.saturating_add(staged.request_to_capture_ticks);
                    sample_consumer_wait = sample_consumer_wait.saturating_add(staged.consumer_wait_ticks);
                    sample_max_input_delay = sample_max_input_delay.max(staged.request_to_capture_ticks);
                    if desktop_receipt_due(completed) {
                        log!("{} phase=desktop_flip request={} generation={} image={:#x} retired={:#x} put={} begun=true capture_to_begun_ticks={} ready_to_begun_ticks={} sink_check_ticks={} flip_wait_ticks={} inter_flip_ticks={} sample_frames={} sample_ticks={}",
                            LABEL, completed, staged.frame.generation, next, front, put,
                            begun.wrapping_sub(staged.frame.capture_ticks), begun.wrapping_sub(staged.ready_at),
                            sink_done.wrapping_sub(sink_start), begun.wrapping_sub(sink_done),
                            begun.wrapping_sub(last_begun), completed - sample_request, begun.wrapping_sub(sample_at));
                        log!("[nvidia.hdmi.pace] f={} t={} max={} cap={} up={} wait={} sink={} flip={}",
                            completed - sample_request, begun.wrapping_sub(sample_at), sample_max_gap,
                            sample_capture, sample_upload, sample_wait, sample_sink, sample_flip);
                        log!("[nvidia.hdmi.input] f={} req={} reqmax={} checks={}",
                            completed - sample_request, sample_input_delay, sample_max_input_delay,
                            sample_sink_checks);
                        log!("[nvidia.hdmi.prefetch] f={} hits={} wait={}", completed - sample_request,
                            sample_prefetches, sample_consumer_wait);
                        sample_at = begun;
                        sample_request = completed;
                        sample_max_gap = 0;
                        sample_capture = 0;
                        sample_upload = 0;
                        sample_wait = 0;
                        sample_sink = 0;
                        sample_flip = 0;
                        sample_input_delay = 0;
                        sample_max_input_delay = 0;
                        sample_sink_checks = 0;
                        sample_prefetches = 0;
                        sample_consumer_wait = 0;
                    }
                    last_begun = begun;
                    front = next;
                }
            }
        }
        #[cfg(all(feature = "diagnostic-hdmi-same-mode-second-pass", not(feature = "diagnostic-hdmi-desktop-snapshot")))]
        {
            session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                monitor.edid_bytes, monitor.edid_fingerprint)?;
            let sync = owner.sync_page()
                .ok_or(Error::Gsp("same-mode window has no retained sync page"))?;
            log!("{} phase=same_mode_second begin first_window_put={} alternate_notifier=0x70",
                LABEL, puts.window_update);
            let second_offset = if cfg!(feature = "diagnostic-hdmi-onn-two-image") {
                Some(owner.require_complete_second_scanout()?.addr)
            } else { None };
            log!("{} phase=same_mode_second image_offset={:?}", LABEL, second_offset);
            let second_put = unsafe { prepared.channels.commit_same_mode_second_window_at(
                bar0, &mut clock, sync, &prepared.plan, request.sync_handle,
                second_offset) }?;
            log!("{} phase=same_mode_second complete window_put={} window_get={} notifier={:?} exception={:08x?}",
                LABEL, second_put,
                sex_gpu_nv::display_dma::user_cursor(bar0.read(0x690004 + u32::from(window) * 0x1000)),
                unsafe { sync.record_words(bar0,
                    sex_gpu_nv::display_notifier::Record::Window { id: window, alternate: true }) },
                [bar0.read(0x611020 + (1 + u32::from(window)) * 12),
                 bar0.read(0x611024 + (1 + u32::from(window)) * 12),
                 bar0.read(0x611028 + (1 + u32::from(window)) * 12)]);
            #[cfg(feature = "diagnostic-hdmi-live-crc")]
            {
                check_events(session, bar0, &mut clock)?;
                log_window_fetch_sweep(bar0, &mut clock, "second_image", window)?;
                let post = crc_snapshot(owner, bar0, &mut clock,
                    "second_image", crc_progress, window, true)?;
                log!("{} phase=crc_compare baseline={:08x?} latest={:08x?} changed={} fresh_after_flip={} alt_begun={} frontier={} conclusion={}",
                    LABEL, crc_progress.latest, post.latest,
                    post.changed_from_baseline, post.next.saturating_sub(crc_progress.next),
                    post.alt_begun, post.next,
                    if post.alt_begun && post.next > crc_progress.next {
                        if post.changed_from_baseline { "crc_changed_after_accepted_flip" }
                        else { "crc_unchanged_after_accepted_flip" }
                    } else { "inconclusive" });
                check_events(session, bar0, &mut clock)?;
                #[cfg(feature = "diagnostic-hdmi-return-flip")]
                {
                    // The two unmodified v261 bar images produced these three
                    // CRCs on both successful LG boots. Only this diagnostic
                    // treats those exact values as evidence for image identity.
                    const A: [u32; 3] = [0x20dd7f75, 0x48857edd, 0xdb3509a3];
                    const B: [u32; 3] = [0xf1bd8287, 0x0e656630, 0x1f7fe23e];
                    if crc_progress.latest != Some(A) || post.latest != Some(B)
                        || post.next <= crc_progress.next || !post.alt_begun {
                        return Err(Error::Gsp("return flip requires fresh v261 A and B CRCs"));
                    }
                    let crc = owner.crc_page().ok_or(Error::Gsp("return flip lost CRC page"))?;
                    if unsafe { crc.status_word(bar0) }? & 0x7f != 0 {
                        return Err(Error::Gsp("return flip CRC context ended or overflowed"));
                    }
                    if path.hpd_gpio.and_then(|gpio| gpio.sample_ga104(bar0).asserted) != Some(true) {
                        return Err(Error::Gsp("return flip lost HDMI HPD"));
                    }
                    session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                        monitor.edid_bytes, monitor.edid_fingerprint)?;
                    check_events(session, bar0, &mut clock)?;
                    let put = unsafe { prepared.channels.return_to_first_window(
                        bar0, &mut clock, sync, &prepared.plan, request.sync_handle) }?;
                    let from = CrcProgress { next: post.next, ..CrcProgress::default() };
                    let back = crc_snapshot(owner, bar0, &mut clock, "first_image_return",
                        from, window, false)?;
                    session.verify_tmds_snapshot(bar0, &mut clock, monitor.display_id,
                        monitor.edid_bytes, monitor.edid_fingerprint)?;
                    check_events(session, bar0, &mut clock)?;
                    if back.next <= post.next || back.latest != Some(A)
                        || unsafe { crc.status_word(bar0) }? & 0x7f != 0 {
                        return Err(Error::Gsp("return flip missing fresh original image CRC"));
                    }
                    log!("{} phase=return_flip put={} notifier=0x60 fresh={} crc={:08x?}",
                        LABEL, put, back.next - post.next, A);
                }
            }
            #[cfg(feature = "diagnostic-hdmi-onn-two-image")]
            for (name, layout) in [("first", owner.staged_scanout_layout()),
                                   ("second", owner.staged_second_scanout_layout())] {
                if let Some((extent, pitch, width)) = layout {
                    let pixels = core::array::from_fn::<_, 8, _>(|bar| {
                        let x = ((2 * bar + 1) * usize::from(width) / 16) as u64;
                        let address = extent.addr + x * 4;
                        let page = address & !4095;
                        unsafe { pramin::read_page(bar0, extent.addr..extent.end(), page, &mut scratch) }
                            .map(|()| u32::from_le_bytes(
                                scratch[(address - page) as usize..(address - page) as usize + 4]
                                    .try_into().unwrap()))
                    });
                    log!("{} phase=same_mode_second_readback image={} base={:#x} pitch={} pixels={:?}",
                        LABEL, name, extent.addr, pitch, pixels);
                } else {
                    log!("{} phase=same_mode_second_readback image={} skipped=incomplete", LABEL, name);
                }
            }
        }
        #[cfg(not(feature = "diagnostic-hdmi-desktop-continuous"))]
        return Ok(ProbeState { prepared, acquired: Some(acquired) });
    }
    #[cfg(all(not(feature = "diagnostic-hdmi-scanout"), not(feature = "diagnostic-hdmi-notifier-isolation")))]
    Ok(ProbeState { prepared, acquired: None })
}

/// Advance an indexed CRC frontier so old first-image entries are never
/// mistaken for fresh post-flip evidence. `output_crc[0] != 0` follows
/// Nouveau's entry-publication sentinel; two equal PRAMIN reads avoid a torn
/// record while the GPU writes this page.
#[cfg(feature = "diagnostic-hdmi-live-crc")]
#[derive(Clone, Copy, Default)]
struct CrcProgress {
    next: usize,
    latest: Option<[u32; 3]>,
    baseline: Option<[u32; 3]>,
    changed_from_baseline: bool,
    alt_begun: bool,
}

/// One bounded 20 ms observation across a 60 Hz frame. GA102 documents
/// IHUB_WINDOW_REQ.LINE as a read-only field, but does not promise that it
/// counts every memory fetch; static values must not be called a fetch fault.
/// SWITCH_CTLB.STATUS_IN_WINDOW and THREAD_GROUP.ENABLE are documented bits
/// of 0x628034 and 0x628074 respectively (window stride 0x200).
/// Source: NVIDIA open-gpu-doc, `manuals/ampere/ga102/dev_display_withoffset.ref.txt`,
/// `NV_PDISP_IHUB_WINDOW_REQ`, `NV_PDISP_IHUB_WINDOW_SWITCH_CTLB`, and
/// `NV_PDISP_IHUB_WINDOW_THREAD_GROUP`.
#[cfg(feature = "diagnostic-hdmi-live-crc")]
fn log_window_fetch_sweep(bar0: &mut Bar0, clock: &mut GuardClock,
    image: &str, window: u8) -> Result<(), Error> {
    if window >= 32 { return Err(Error::Gsp("invalid window fetch probe index")); }
    let base = 0x628000 + u32::from(window) * 512;
    let mut first = 0u16;
    let mut last = 0u16;
    let mut min = u16::MAX;
    let mut max = 0u16;
    let mut transitions = 0u8;
    let mut in_window = 0u8;
    let mut group_enabled = 0u8;
    let mut switch_last = 0u32;
    let mut group_last = 0u32;
    for sample in 0..80 {
        let line = (bar0.read(base + 0x78) & 0xffff) as u16;
        switch_last = bar0.read(base + 0x34);
        group_last = bar0.read(base + 0x74);
        if sample == 0 { first = line; }
        else if line != last { transitions += 1; }
        last = line;
        min = min.min(line);
        max = max.max(line);
        in_window += (switch_last >> 31) as u8;
        group_enabled += (group_last & 1) as u8;
        clock.delay_us(250);
    }
    log!("{} phase=crc_window_sweep image={} win={} line={:04x}>{:04x} range={:04x}..{:04x} changes={} in_window={} group_enable={} switch={:08x} group={:08x}",
        LABEL, image, window, first, last, min, max, transitions,
        in_window, group_enabled, switch_last, group_last);
    Ok(())
}

#[cfg(feature = "diagnostic-hdmi-live-crc")]
fn crc_snapshot(owner: &DisplayVram, bar0: &mut Bar0,
    clock: &mut GuardClock, image: &str, mut progress: CrcProgress,
    window: u8, second_window: bool) -> Result<CrcProgress, Error> {
    let crc = owner.crc_page().ok_or(Error::Gsp("CRC notifier not retained"))?;
    for sample in 0..10 {
        // The selected EDID mode is 60 Hz; 50 ms spans at least two frames.
        clock.delay_us(50_000);
        let status = unsafe { crc.status_word(bar0) }?;
        let first_new = progress.next;
        let mut first_crc = None;
        let mut first_changed = None;
        while progress.next < 128 {
            let index = progress.next;
            let words = unsafe { crc.entry_words(bar0, index) }?;
            let published = sex_gpu_nv::display_crc::published_sor_triple(words);
            if published.is_none() || unsafe { crc.entry_words(bar0, index) }? != words {
                break;
            }
            let triple = published.unwrap();
            first_crc.get_or_insert(triple);
            progress.latest = Some(triple);
            if progress.baseline.is_some_and(|before| before != triple) {
                progress.changed_from_baseline = true;
                first_changed.get_or_insert(index);
            }
            progress.next += 1;
        }
        let alt = second_window.then(|| owner.sync_page()).flatten().map(|sync| unsafe {
            sync.status(bar0, sex_gpu_nv::display_notifier::Record::Window {
                id: window, alternate: true,
            })
        });
        // Nouveau's C67E path deliberately waits for BEGUN, not FINISHED.
        // The observed 0x40000000 is the expected accepted-update receipt.
        progress.alt_begun |= matches!(&alt, Some(Ok(
            sex_gpu_nv::display_notifier::Status::Begun |
            sex_gpu_nv::display_notifier::Status::Finished)));
        // GA102's documented, read-only FE state and IHUB window request
        // line show whether the selected window is still processing methods
        // and issuing surface fetches after each flip. A 1 ms pair avoids
        // treating a static line sampled once per three frames as inactivity.
        let window_fe = bar0.read(0x610664 + u32::from(window) * 4);
        let request_register = 0x628078 + u32::from(window) * 512;
        let request_before = bar0.read(request_register);
        clock.delay_us(1_000);
        let request_after = bar0.read(request_register);
        let exception_register = 0x611020 + (1 + u32::from(window)) * 12;
        let window_exception = bar0.read(exception_register);
        log!("{} phase=crc_snapshot image={} sample={} header={:08x} new_range={}..{} first_crc={:08x?} latest={:08x?} first_changed={:?} alt_notifier={:?} core_put={} core_get={}",
            LABEL, image, sample, status, first_new, progress.next,
            first_crc, progress.latest, first_changed, alt,
            sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680000)),
            sex_gpu_nv::display_dma::user_cursor(bar0.read(0x680004)));
        log!("{} phase=crc_window_hw image={} sample={} fe={:08x} req={:04x}>{:04x} ex={:08x}",
            LABEL, image, sample, window_fe, request_before & 0xffff,
            request_after & 0xffff, window_exception);
    }
    if !second_window { progress.baseline = progress.latest; }
    Ok(progress)
}

#[cfg(feature = "diagnostic-hdmi-live-crc")]
fn log_crc_ramht_readback(owner: &DisplayVram, bar0: &mut Bar0,
    scratch: &mut [u8; 4096], window: u8, image_handle: u32,
    sync_handle: u32, crc_handle: u32, fb_bytes: u64) {
    use sex_gpu_nv::{display_ramht, rm};
    let Some(instance) = owner.instance() else {
        log!("{} phase=crc_ramht_readback skipped=missing_instance", LABEL);
        return;
    };
    let Some(image) = owner.staged_scanout_layout().map(|layout| layout.0)
        .or_else(|| owner.staged_desktop_layout().map(|layout| layout.0)) else {
        log!("{} phase=crc_ramht_readback skipped=missing_image", LABEL);
        return;
    };
    let (Some(sync), Some(crc)) = (owner.sync_page(), owner.crc_page()) else {
        log!("{} phase=crc_ramht_readback skipped=missing_owned_pages", LABEL);
        return;
    };
    let expected = match display_ramht::fresh_r535_bindings_with_crc(window,
        image_handle, sync_handle, crc_handle, rm::CLIENT, image, sync.extent(),
        crc.extent(), fb_bytes) {
        Ok(bindings) => bindings[19],
        Err(error) => {
            log!("{} phase=crc_ramht_readback expected_error={:?}", LABEL, error);
            return;
        }
    };
    let extent = instance.extent();
    let owned = extent.addr..extent.end();
    let desc_page = extent.addr + 0x2000;
    let read_word = |bytes: &[u8; 4096], at: usize| -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    };
    let descriptor = match unsafe { pramin::read_page(bar0, owned.clone(), desc_page, scratch) } {
        Ok(()) => core::array::from_fn::<_, 5, _>(|i| read_word(scratch, 0x260 + i * 4)),
        Err(error) => {
            log!("{} phase=crc_ramht_readback descriptor_error={:?}", LABEL, error);
            return;
        }
    };
    let table_offset = expected.slot * 8;
    let table_page = extent.addr + (table_offset & !4095) as u64;
    let entry = match unsafe { pramin::read_page(bar0, owned, table_page, scratch) } {
        Ok(()) => [read_word(scratch, table_offset & 4095),
                   read_word(scratch, (table_offset & 4095) + 4)],
        Err(error) => {
            log!("{} phase=crc_ramht_readback entry_error={:?}", LABEL, error);
            return;
        }
    };
    log!("{} phase=crc_ramht_readback handle={:#x} slot={} descriptor_expected={:08x?} descriptor_actual={:08x?} entry_expected={:08x?} entry_actual={:08x?}",
        LABEL, crc_handle, expected.slot, expected.descriptor, descriptor,
        expected.entry, entry);
}

/// Collect a single PD1 generation before publishing an image context.
#[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
struct StagedDesktop {
    frame: sex_pdx::nvidia_desktop_strip::Frame,
    ready_at: u64,
    upload_ticks: u64,
    producer_wait_ticks: u64,
    request_to_capture_ticks: u64,
    consumer_wait_ticks: u64,
}

#[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
fn desktop_receipt_due(request: u64) -> bool {
    // Include the initial CE2 sanity flips and first CE ring wrap.
    request <= 4 || request == 18 || request % 60 == 0
}

#[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
fn prefetch_desktop_snapshot(completed: u64) -> Option<(u64, u64)> {
    use sex_pdx::nvidia_desktop_strip::Consumer;
    // The current snapshot has already been consumed. This opens only the
    // request/ACK page and grants Display the next CPU snapshot bank; it never
    // touches the GPU's retained image or DMA mappings.
    let mut bank = unsafe { Consumer::open() }?;
    let at = sex_pdx::get_ticks();
    bank.request_after(completed).map(|request| (request, at))
}

#[cfg(feature = "diagnostic-hdmi-desktop-snapshot")]
fn stage_desktop_snapshot(
    owner: &mut DisplayVram, bar0: &mut Bar0, clock: &mut GuardClock,
    scratch: &mut [u8; 4096], mode: sex_gpu_nv::scanout::HdmiMode, completed: u64,
    prefetched: Option<(u64, u64)>,
    mut ce2: Option<&mut sex_gpu_nv::copy_probe::desktop::Upload<'_>>,
    mut health: impl FnMut(&mut Bar0, &mut GuardClock) -> Result<(), Error>,
) -> Result<StagedDesktop, Error> {
    use sex_pdx::nvidia_desktop_strip::{hash_opaque_pixels, Consumer, HASH_SEED,
        MAX_HEIGHT, MAX_ROWS, MAX_WIDTH};
    if mode != sex_gpu_nv::scanout::HdmiMode::P1080p60 {
        return Err(Error::Gsp("desktop snapshot requires 1080p60"));
    }
    // SAFETY: Desktop staging runs sequentially on the exclusive HDMI
    // service thread and drops its consumer before the next request.
    let mut bank = unsafe { Consumer::open() }.ok_or(Error::Gsp("desktop snapshot CPU grants unavailable"))?;
    let refresh = completed != 0;
    let entered_at = sex_pdx::get_ticks();
    let (request, requested_at) = if let Some((request, at)) = prefetched {
        if completed.checked_add(1) != Some(request) {
            return Err(Error::Gsp("desktop prefetch sequence mismatch"));
        }
        (request, at)
    } else {
        let at = sex_pdx::get_ticks();
        (bank.request_after(completed).ok_or(Error::Gsp("desktop request unavailable"))?, at)
    };
    let mut last_health = requested_at;
    loop {
        let now = sex_pdx::get_ticks();
        if now.wrapping_sub(last_health) >= 250 {
            health(bar0, clock)?;
            last_health = now;
        }
        let staged = bank.consume(request, |frame, pixels| {
            let start = sex_pdx::get_ticks();
            // Keep independent hash verification for the initial A/B qualification.
            // The release/acquire handoff keeps later captures immutable through upload.
            if completed < 2 && hash_opaque_pixels(HASH_SEED, pixels) != frame.qualification_hash {
                return Err(Error::Gsp("desktop snapshot hash mismatch"));
            }
            let mut uploaded_bytes = 0;
            let mut uploaded_chunks = 0;
            for first_row in (0..MAX_HEIGHT).step_by(MAX_ROWS) {
                let now = sex_pdx::get_ticks();
                if now.wrapping_sub(last_health) >= 250 {
                    health(bar0, clock)?;
                    last_health = now;
                }
                let rows = (MAX_HEIGHT - first_row).min(MAX_ROWS);
                let copied = &pixels[first_row * MAX_WIDTH..(first_row + rows) * MAX_WIDTH];
                let complete = if let Some(upload) = ce2.as_deref_mut() {
                    // Each successful loop flip retires the image from request N-2.
                    // The first CE2 pass still writes and reads back every page.
                    let retained = completed > 2 && frame.retained_strips & (1 << (first_row / MAX_ROWS)) != 0;
                    if !retained {
                        uploaded_bytes += core::mem::size_of_val(copied);
                        uploaded_chunks += 1;
                    }
                    unsafe { owner.stage_retired_desktop_ce2(upload, bar0, clock,
                        (completed == 2).then_some(&mut *scratch), frame.generation,
                        first_row as u16, rows as u16, copied, retained) }?
                } else if refresh {
                    unsafe { owner.stage_unpublished_second_desktop_strip(bar0, scratch,
                        frame.generation, first_row as u16, rows as u16, copied) }?
                } else {
                    unsafe { owner.stage_scanout_desktop_strip(bar0, scratch, frame.generation,
                        first_row as u16, rows as u16, copied) }?
                };
                if complete != (first_row + rows == MAX_HEIGHT) {
                    return Err(Error::Gsp("desktop snapshot completion mismatch"));
                }
                clock.check()?;
            }
            if !refresh && owner.staged_desktop_layout().map(|(_, _, _, generation)| generation) != Some(frame.generation) {
                return Err(Error::Gsp("desktop snapshot generation mismatch"));
            }
            let ready_at = sex_pdx::get_ticks();
            if desktop_receipt_due(request) {
                if let Some(upload) = ce2.as_deref() {
                    log!("{} phase=desktop_ce2_upload request={} bytes={} chunks={} fence={} full_readback={} upload_ticks={} first_strip_to_ready_ticks={} request_to_capture_ticks={} capture_ticks={} ready_wait_ticks={} early_fences={}",
                        LABEL, request, uploaded_bytes, uploaded_chunks, upload.terminal_token(), completed == 2,
                        ready_at.wrapping_sub(start), ready_at.wrapping_sub(start),
                        frame.capture_ticks.wrapping_sub(requested_at),
                        frame.published_ticks.wrapping_sub(frame.capture_ticks),
                        start.wrapping_sub(frame.published_ticks), upload.early_completions());
                } else if completed < 2 {
                    log!("{} phase=desktop_snapshot generation={} rows={} argb_fnv64={:016x} vram=verified refresh={}",
                        LABEL, frame.generation, MAX_HEIGHT, frame.qualification_hash, refresh);
                }
            }
            let upload_ticks = ready_at.wrapping_sub(start);
            let producer_wait_ticks = start.wrapping_sub(frame.published_ticks);
            let request_to_capture_ticks = frame.capture_ticks.wrapping_sub(requested_at);
            Ok(StagedDesktop { frame, ready_at, upload_ticks, producer_wait_ticks,
                request_to_capture_ticks, consumer_wait_ticks: start.wrapping_sub(entered_at) })
        })?;
        if let Some(staged) = staged {
            return Ok(staged);
        }
        let elapsed = now.wrapping_sub(requested_at);
        let idle_desktop = cfg!(feature = "diagnostic-hdmi-desktop-continuous") && refresh;
        if !idle_desktop && elapsed >= 5000 {
            return Err(Error::Gsp("desktop snapshot producer timed out"));
        }
        if ce2.is_some() && elapsed < 20 {
            // A fresh request often finds active rendering. Poll quickly during
            // that window, then fall back to the idle diagnostic cadence.
            clock.pause_for(1)?;
        } else {
            clock.pause()?;
        }
    }
}

/// Optional observation after source qualification. Failures are logged rather
/// than changing ownership or the already committed display state.
#[cfg(feature = "diagnostic-hdmi-post-commit-health")]
fn post_commit_health(
    owner: &DisplayVram, session: &mut Session<'_, '_>, bar0: &mut Bar0,
    clock: &mut GuardClock, prepared: &PreparedHdmi, acquired: &AcquiredHdmi,
    topology: &sex_gpu_nv::dcb::DigitalTopology,
    heads: &sex_gpu_nv::head_state::HeadModes,
    monitor: &sex_gpu_nv::hdmi_diagnostic::HdmiMonitor,
    path: sex_gpu_nv::dcb::DigitalPath, head: u8, window: u8,
    scratch: &mut [u8; 4096],
) {
    let hpd = path.hpd_gpio.map(|gpio| gpio.sample_ga104(bar0));
    let sink = session.verify_tmds_snapshot(bar0, clock, monitor.display_id,
        monitor.edid_bytes, monitor.edid_fingerprint);
    let route = prepared.qualify_source(acquired, topology, heads, session, bar0, clock);
    log!("{} phase=post_health_sink hpd={:?} connection_edid={:?} route_scanlines={:?} gsp_fault={}",
        LABEL, hpd, sink, route, session.first_fault().is_some());

    // SOR power is indexed by SOR. Nouveau's R535/GV100 AVI path indexes SF
    // by active head, not SOR. These bits do not prove visible pixels.
    let sor = acquired.sor();
    if sor == 0 {
        let sor_power = bar0.read(0x61c004);
        log!("{} phase=post_health_sor sor=0 power={:#010x}", LABEL, sor_power);
    } else {
        log!("{} phase=post_health_sor sor={} skipped=nonzero_sor", LABEL, sor);
    }
    if head == 0 {
        let avi_status = bar0.read(0x6f0004);
        log!("{} phase=post_health_hdmi head=0 avi_status={:#010x} avi_sent_done={}",
            LABEL, avi_status, avi_status & 1 != 0);
        // R535 Nouveau programs SF0 directly after mode set. Distinguish an
        // accepted RM SET_OD_PACKET reply from an enabled hardware packet.
        log!("{} phase=post_health_avi_sf0 ctrl={:#010x} status={:#010x} header={:#010x} payload={:08x?} hdmi_ctrl={:#010x}",
            LABEL, bar0.read(0x6f0000), avi_status, bar0.read(0x6f0008),
            [bar0.read(0x6f000c), bar0.read(0x6f0010),
             bar0.read(0x6f0014), bar0.read(0x6f0018)], bar0.read(0x6165c0));
    } else {
        log!("{} phase=post_health_hdmi head={} skipped=nonzero_head_sf_index", LABEL, head);
    }
    let window_fe = bar0.read(0x610664 + u32::from(window) * 4);
    let window_base = 0x690000 + u32::from(window) * 0x1000;
    let window_exception = 0x611020 + (1 + u32::from(window)) * 12;
    log!("{} phase=post_health_hw fe_core={:#010x} fe_window={:#010x} core_cursor={:08x?} window_cursor={:08x?}",
        LABEL,
        bar0.read(0x610630), window_fe,
        [bar0.read(0x680000), bar0.read(0x680004)],
        [bar0.read(window_base), bar0.read(window_base + 4)]);
    log!("{} phase=post_health_exception core={:08x?} window={} record={:08x?} event_error={:#010x}",
        LABEL, [bar0.read(0x611020), bar0.read(0x611024), bar0.read(0x611028)],
        window, [bar0.read(window_exception), bar0.read(window_exception + 4),
                 bar0.read(window_exception + 8)], bar0.read(0x611848));

    if let Some(sync) = owner.sync_page() {
        let core = unsafe { sync.core_words(bar0) };
        let window_record = sex_gpu_nv::display_notifier::Record::Window {
            id: window, alternate: false,
        };
        let win = unsafe { sync.record_words(bar0, window_record) };
        log!("{} phase=post_health_notifier core={:?} window={} record={:?}", LABEL, core, window, win);
    } else {
        log!("{} phase=post_health_notifier skipped=no_owned_sync_page", LABEL);
    }

    // Read the GPU-visible image descriptor after the completed display
    // commit. This is observational: the instance remains owned and no DMA
    // mapping or display method is changed by the readback.
    #[cfg(feature = "diagnostic-hdmi-r535-full-fb-image")]
    if let Some(instance) = owner.instance() {
        let base = instance.address();
        let owned = base..base + sex_gpu_nv::display_vram::INSTANCE_SIZE;
        let descriptor = unsafe { pramin::read_page(bar0, owned, base + 0x2000, scratch) }
            .map(|()| {
                let at = 0x240usize; // R535 selected-window image descriptor.
                core::array::from_fn::<_, 5, _>(|i| u32::from_le_bytes(
                    scratch[at + i * 4..at + i * 4 + 4].try_into().unwrap()))
            });
        log!("{} phase=post_health_image_descriptor offset=0x2240 words={:08x?}", LABEL, descriptor);
    }

    // Sample one first-row pixel near the center of every RGB bar. Each page
    // read is constrained to the retained surface and restores PRAMIN's selector.
    if let Some((extent, pitch, width)) = owner.staged_scanout_layout() {
        let end = extent.addr + extent.size;
        let pixels = core::array::from_fn::<_, 8, _>(|bar| {
            let x = ((2 * bar + 1) * usize::from(width) / 16) as u64;
            let address = extent.addr + x * 4;
            let page = address & !4095;
            let at = (address - page) as usize;
            unsafe { pramin::read_page(bar0, extent.addr..end, page, scratch) }
                .map(|()| u32::from_le_bytes(scratch[at..at + 4].try_into().unwrap()))
        });
        log!("{} phase=post_health_pixels base={:#x} pitch={} width={} rgb_bar_centers={:?}",
            LABEL, extent.addr, pitch, width, pixels);
    } else if let Some((image, pitch, width, generation)) = owner.staged_desktop_layout() {
        log!("{} phase=post_health_pixels source=desktop base={:#x} pitch={} width={} generation={}",
            LABEL, image.addr, pitch, width, generation);
    } else {
        log!("{} phase=post_health_pixels skipped=no_complete_owned_scanout", LABEL);
    }
}
