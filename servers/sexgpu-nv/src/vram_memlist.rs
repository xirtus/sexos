// SPDX-License-Identifier: GPL-3.0-only
//! One-shot registration of an exclusively reserved 32 KiB VRAM range.
//! The memory-list diagnostic leaves VRAM untouched. With the NVK resource
//! feature the requesting task can bind the allocation to a private GPU VAS.

use sex_gpu_nv::{
    boot::Report, chip::Chip,
    display_vram::{qualify_boot_copy_pool, CopyVramReservation, DisplayVram, HostVramEpoch},
    rm::{Session, StaticInfo}, Error,
};
use sex_pdx::serial_record as log;
use super::{vtd_guard::{check_events, GuardClock}, Bar0};

#[cfg(feature = "diagnostic-vram-memlist")]
use {
    sex_gpu_nv::{boot, chip::GA104_LAPTOP_IDS, display_vram::COPY_BATCH_BYTES,
        memory_list::{self, Registration}, rm::{self, FreeReply}, Mmio},
    sex_pdx::{device, nvidia_gpu as n, pci_command::Identity},
    super::{park, vtd_guard::{self, QUIET_MS}},
};

const LABEL: &str = "[nvidia.vram.memlist]";
#[cfg(feature = "diagnostic-vram-memlist")]
const HANDLE: u32 = memory_list::COPY_HANDLE;

#[cfg(feature = "diagnostic-vram-memlist")]
pub(super) fn probe(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars, framebuffer_disjoint: Option<bool>,
    #[cfg(feature = "nvk-resource-service")] runtime_dma: sex_gpu_nv::Dma,
) -> ! {
    let mut owner = DisplayVram::default();
    #[cfg(feature = "nvk-resource-service")]
    let Some(client) = super::nvk_resource::Client::await_allocation() else {
        log!("{} unavailable reason=resource_epoch", LABEL);
        park()
    };
    let result = run_once(session, bar0, report, chip, info, id, bars, framebuffer_disjoint, &mut owner,
        #[cfg(feature = "nvk-resource-service")] &client,
        #[cfg(feature = "nvk-resource-service")] runtime_dma);
    #[cfg(feature = "nvk-resource-service")]
    client.finish(result.is_ok());
    match result {
        Ok(Some(free)) => log!("{} complete registration=correlated free={:?} range=retained_by_owner", LABEL, free),
        Ok(None) => log!("{} complete memory=coherent_sysmem pool=retained_by_owner", LABEL),
        Err(e) => log!("{} stopped reason={:?} range=retained_by_owner", LABEL, e),
    }
    // The owner and its reservation remain live for this GPU generation even
    // if FREE returned an incomplete receipt or an RPC timed out.
    park()
}

#[cfg(feature = "diagnostic-vram-memlist")]
fn run_once(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, report: &Report, chip: Chip,
    info: &StaticInfo, id: Identity, bars: n::Bars, framebuffer_disjoint: Option<bool>,
    owner: &mut DisplayVram,
    #[cfg(feature = "nvk-resource-service")] client: &super::nvk_resource::Client,
    #[cfg(feature = "nvk-resource-service")] runtime_dma: sex_gpu_nv::Dma,
) -> Result<Option<FreeReply>, Error> {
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
    {
        return Err(Error::Gsp("unqualified fresh GA104/R535 memory-list lease"));
    }
    let mut clock = GuardClock(vtd_guard::establish_baseline(session, bar0, LABEL)?, LABEL);
    #[cfg(feature = "nvk-resource-service")]
    if client.memory() == n::resource::Memory::CoherentSystem {
        client.serve(session, bar0, &mut clock, None, runtime_dma)?;
        return Ok(None);
    }

    // SAFETY: this branch has the sole fresh BOOT GPU lease and no host
    // allocations have run. The caller retains the owner through park().
    let reservation = unsafe {
        reserve(session, bar0, &mut clock, report, chip, info, framebuffer_disjoint, owner)
    }?;
    register(session, bar0, &mut clock, &reservation)?;
    wait_registration_quiet(session, bar0, &mut clock, GuardClock::pause)?;
    #[cfg(feature = "nvk-resource-service")]
    {
        client.serve(session, bar0, &mut clock, Some(&reservation), runtime_dma)?;
        check_events(session, bar0, &mut clock)?;
    }
    retire_registration(session, bar0, &mut clock, false).map(Some)
}

#[cfg(feature = "diagnostic-vram-memlist")]
pub(super) fn register(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    reservation: &CopyVramReservation,
) -> Result<(), Error> {
    let extent = reservation.extent();
    if extent.size != COPY_BATCH_BYTES {
        return Err(Error::Gsp("unexpected memory-list reservation size"));
    }
    let registration = Registration {
        client: rm::CLIENT, device: rm::DEVICE, memory: HANDLE,
        physical: extent.addr, bytes: extent.size,
    };
    let mut request = [0; memory_list::MAX_BYTES];
    let len = registration.encode(&mut request)?;
    check_events(session, bar0, clock)?;
    log!("{} attempt function={} class={:#x} client={:#x} device={:#x} handle={:#x} addr={:#x} bytes={} pages={} request_bytes={}",
        LABEL, memory_list::FUNCTION, memory_list::CLASS, registration.client, registration.device,
        HANDLE, extent.addr, extent.size, extent.size / memory_list::PAGE_BYTES, len);
    let reply = session.call(bar0, clock, memory_list::FUNCTION, &request[..len])?;
    let shape = registration.decode_reply(reply).map_err(|error| {
        log!("{} reply_rejected handle={:#x} reply_bytes={} reason={:?}", LABEL, HANDLE, reply.len(), error);
        Error::Gsp("uncorrelated VRAM memory-list reply")
    })?;
    log!("{} registered handle={:#x} reply_bytes={} reply={:?} physical_custody=host_epoch",
        LABEL, HANDLE, reply.len(), shape);
    check_events(session, bar0, clock)
}

#[cfg(feature = "diagnostic-vram-memlist")]
pub(super) fn wait_registration_quiet(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    pause: impl Fn(&GuardClock) -> Result<(), Error>,
) -> Result<(), Error> {
    // Observe a quiet postflight before exposing or freeing the registration.
    let start = sex_pdx::get_ticks();
    while sex_pdx::get_ticks().wrapping_sub(start) < QUIET_MS {
        check_events(session, bar0, clock)?;
        pause(clock)?;
    }
    Ok(())
}

#[cfg(feature = "diagnostic-vram-memlist")]
pub(super) fn retire_registration(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    require_object_receipt: bool,
) -> Result<FreeReply, Error> {
    log!("{} free_attempt client={:#x} handle={:#x}", LABEL, rm::CLIENT, HANDLE);
    let free = session.free_receipt(bar0, clock, rm::CLIENT, HANDLE)?;
    match free {
        FreeReply::Object { client, object } if (client, object) == (rm::CLIENT, HANDLE) => {
            check_events(session, bar0, clock)?;
            log!("{} freed client={:#x} handle={:#x} receipt=object never_submitted=1",
                LABEL, client, object);
            Ok(free)
        }
        FreeReply::HeaderOnly if !require_object_receipt => {
            // Nouveau R535 also accepts a function-10 acknowledgment with no
            // payload. This is the only FREE in this fresh, one-shot branch;
            // the session matched the function and zero result. The host
            // reservation still remains occupied until reset.
            check_events(session, bar0, clock)?;
            log!("{} freed handle={:#x} receipt=header_only never_submitted=1",
                LABEL, HANDLE);
            Ok(free)
        }
        _ => Err(Error::Gsp("memory-list FREE identified a different object")),
    }
}

/// Reserve the boot-only copy batch after checking the boot framebuffer and
/// live display heads.
///
/// # Safety
/// Qualify the original exclusive lease and call before any host display or
/// VRAM allocations. Retain the owner and reservation until full GPU reset.
pub(super) unsafe fn reserve(
    session: &mut Session<'_, '_>, bar0: &mut Bar0, clock: &mut GuardClock,
    report: &Report, chip: Chip, info: &StaticInfo, framebuffer_disjoint: Option<bool>,
    owner: &mut DisplayVram,
) -> Result<CopyVramReservation, Error> {
    let service_epoch = sex_pdx::crash_log::self_epoch()
        .map_err(|_| Error::Gsp("missing VRAM allocator service epoch"))?;
    #[cfg(feature = "diagnostic-copy-elf-swap")]
    let gpu_epoch = sex_pdx::nvidia_gpu::current_epoch(sex_pdx::nvidia_gpu::SLOT)
        .map_err(|_| Error::Gsp("missing reset-admitted GPU epoch"))?;
    #[cfg(not(feature = "diagnostic-copy-elf-swap"))]
    let gpu_epoch = 1;
    // A replacement may establish a new host allocator only after the kernel
    // admits its post-FLR GPU epoch. The service incarnation must match that
    // admission, so a stale image cannot reclaim the previous VRAM range.
    if service_epoch != gpu_epoch || gpu_epoch == 0 || gpu_epoch > 3 {
        return Err(Error::Gsp("VRAM reservation requires the admitted driver epoch"));
    }
    let host_pool = qualify_boot_copy_pool(info, report)?;
    let display = session.display_static_info(bar0, clock, info)?;
    let heads = session.ga104_head_modes(bar0, clock, chip, info, &display)?;
    check_events(session, bar0, clock)?;
    log!("{} reservation_preflight boot_framebuffers_disjoint={:?} ip={:#x} present={:#x} sleep={:#x} snooze={:#x} awake={:#x}",
        LABEL, framebuffer_disjoint, heads.ip_version, heads.present, heads.sleep, heads.snooze, heads.awake);

    // The complete R535 partition identifies the host-managed region and
    // excludes firmware carveouts, including both BAR roots. BOOT grants the
    // initial NVIDIA lease to PD 53 instead of Display. The complete Limine
    // framebuffer inventory is disjoint and every present NVIDIA head is
    // asleep. This service has made no host VRAM allocations at this point.
    // SAFETY: each caller independently qualifies the original lease and
    // keeps this sole host allocator alive through park().
    let mut epoch = unsafe {
        HostVramEpoch::establish(owner, info, report, framebuffer_disjoint, heads, &[])?
    };
    let reservation = reserve_from_epoch(&mut epoch, host_pool)?;
    log!("{} host_pool addr={:#x} bytes={:#x} bar_roots=reserved driver_epoch={}",
        LABEL, host_pool.addr, host_pool.size, gpu_epoch);
    Ok(reservation)
}

/// Reserve the memlist extent from the caller's existing host allocator.
pub(super) fn reserve_from_epoch(
    epoch: &mut HostVramEpoch<'_>, host_pool: sex_gpu_nv::layout::Range,
) -> Result<CopyVramReservation, Error> {
    let reservation = epoch.reserve_copy_batch()?;
    let extent = reservation.extent();
    if extent.addr < host_pool.addr || extent.end() > host_pool.end() {
        return Err(Error::Gsp("copy reservation lies outside the boot VRAM host region"));
    }
    Ok(reservation)
}
