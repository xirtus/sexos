// SPDX-License-Identifier: GPL-3.0-only
//! One-shot registration of an exclusively reserved 32 KiB VRAM range.
//! The host does not write the selected VRAM range, map it into a GPU VAS,
//! create a channel, or submit CE work. GSP-RM may update its own metadata.

use sex_gpu_nv::{
    boot::Report, chip::Chip,
    display_vram::{CopyVramReservation, DisplayVram, HostVramEpoch},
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
) -> ! {
    let mut owner = DisplayVram::default();
    match run_once(session, bar0, report, chip, info, id, bars, framebuffer_disjoint, &mut owner) {
        Ok(free) => log!("{} complete registration=correlated free={:?} range=retained_by_owner", LABEL, free),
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
) -> Result<FreeReply, Error> {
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
    // SAFETY: this branch has the sole fresh BOOT GPU lease and no host
    // allocations have run. The caller retains the owner through park().
    let reservation = unsafe {
        reserve(session, bar0, &mut clock, report, chip, info, framebuffer_disjoint, owner)
    }?;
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
    check_events(session, bar0, &mut clock)?;
    log!("{} attempt function={} class={:#x} client={:#x} device={:#x} handle={:#x} addr={:#x} bytes={} pages={} request_bytes={}",
        LABEL, memory_list::FUNCTION, memory_list::CLASS, registration.client, registration.device,
        HANDLE, extent.addr, extent.size, extent.size / memory_list::PAGE_BYTES, len);
    let reply = session.call(bar0, &mut clock, memory_list::FUNCTION, &request[..len])?;
    let shape = registration.decode_reply(reply).map_err(|error| {
        log!("{} reply_rejected handle={:#x} reply_bytes={} reason={:?}", LABEL, HANDLE, reply.len(), error);
        Error::Gsp("uncorrelated VRAM memory-list reply")
    })?;
    log!("{} registered handle={:#x} reply_bytes={} reply={:?} physical_custody=host_epoch",
        LABEL, HANDLE, reply.len(), shape);
    check_events(session, bar0, &mut clock)?;

    // Observe a quiet postflight before freeing this never-mapped registration.
    let start = sex_pdx::get_ticks();
    while sex_pdx::get_ticks().wrapping_sub(start) < QUIET_MS {
        check_events(session, bar0, &mut clock)?;
        clock.pause()?;
    }
    log!("{} free_attempt client={:#x} handle={:#x}", LABEL, rm::CLIENT, HANDLE);
    let free = session.free_receipt(bar0, &mut clock, rm::CLIENT, HANDLE)?;
    match free {
        FreeReply::Object { client, object } if (client, object) == (rm::CLIENT, HANDLE) => {
            check_events(session, bar0, &mut clock)?;
            log!("{} freed client={:#x} handle={:#x} receipt=object never_mapped=1 never_submitted=1",
                LABEL, client, object);
            Ok(free)
        }
        FreeReply::HeaderOnly => {
            // Nouveau R535 also accepts a function-10 acknowledgment with no
            // payload. This is the only FREE in this fresh, one-shot branch;
            // the session matched the function and zero result. The host
            // reservation still remains occupied until reset.
            check_events(session, bar0, &mut clock)?;
            log!("{} freed handle={:#x} receipt=header_only never_mapped=1 never_submitted=1",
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
    let display = session.display_static_info(bar0, clock, info)?;
    let heads = session.ga104_head_modes(bar0, clock, chip, info, &display)?;
    check_events(session, bar0, clock)?;
    log!("{} reservation_preflight boot_framebuffers_disjoint={:?} ip={:#x} present={:#x} sleep={:#x} snooze={:#x} awake={:#x}",
        LABEL, framebuffer_disjoint, heads.ip_version, heads.present, heads.sleep, heads.snooze, heads.awake);

    // BOOT grants this GPU to PD 53 instead of Display (nvidia_gpu.rs:5-8).
    // This feature enters immediately after native boot and RM's read-only
    // inventory/open_device path; no copy or display allocation branch runs.
    // Firmware-owned extents are excluded by HostVramEpoch's report checks.
    // Therefore the fresh SexOS host allocation inventory is explicitly empty.
    let inherited = [];
    // SAFETY: one-shot branch under the sole BOOT GPU lease; no other host
    // VRAM allocator has run in this generation. Keep `owner` through park().
    unsafe {
        HostVramEpoch::establish(owner, info, report, framebuffer_disjoint, heads, &inherited)?
    }.reserve_copy_batch()
}
