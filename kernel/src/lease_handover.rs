// SPDX-License-Identifier: GPL-3.0-only
//! Leases that change hands without a reboot: a function behind switched power (a
//! laptop's discrete GPU) is parked or held, and carries a reset generation. The rules
//! and the table are `sex_pcipm::handover`; this is the hardware half. BOOT still makes
//! every capability, view and domain: a claim only switches a prepared lease back on.
//!
//! Parked means, however it was reached (release or the holder's death): bus mastering
//! off, interrupts off, the requester id pointing at no memory, the register view not
//! present. Nothing here knows which device it is.
use crate::capability::{CapabilityData, ProtectionDomain};
use core::sync::atomic::{AtomicU32, Ordering};
use sex_pcipm::handover::{State, Table};
use sex_pdx::pci_command as w;

const ROWS: usize = 8;
/// What parking a row touches: its function and its register view (address, bytes).
#[derive(Clone, Copy)]
struct Hw { slot: u32, at: (u8, u8, u8), view: (u64, u64) }
static TABLE: spin::Mutex<(Table<ROWS>, [Option<Hw>; ROWS])> = spin::Mutex::new((Table::new(), [None; ROWS]));
/// How many leases are enrolled: every other lease answers without the lock.
static ENROLLED: AtomicU32 = AtomicU32::new(0);

/// The restart path runs in the timer, so no holder of the table may be interrupted, and
/// nothing slow (a shootdown, a config write) happens under it.
fn table<R>(f: impl FnOnce(&mut (Table<ROWS>, [Option<Hw>; ROWS])) -> R) -> Option<R> {
    if ENROLLED.load(Ordering::Acquire) == 0 { return None; }
    Some(x86_64::instructions::interrupts::without_interrupts(|| f(&mut TABLE.lock())))
}

/// BOOT, as a class lease is granted: a function behind switched power is enrolled, held
/// when its driver boots it, parked when the power is off.
pub fn enroll(pd: &ProtectionDomain, slot: u64, dev: &crate::hal::pci::PciDevice, view: &sex_pdx::memory_region::RegionGrant) {
    let Some((group, on)) = crate::hal::dgpu::group(dev.bus) else { return };
    let hw = Hw { slot: slot as u32, at: (dev.bus, dev.dev, dev.func), view: (view.virtual_base, view.length) };
    let mut t = TABLE.lock();
    let Some(row) = t.0.enroll(pd.id, slot as u32, group, on, on) else {
        crate::serial_println!("[lease.handover.skip] pd={} slot={} reason=table_full", pd.id, slot);
        return;
    };
    t.1[row] = Some(hw);
    drop(t);
    ENROLLED.fetch_add(1, Ordering::AcqRel);
    if !on { park(pd, &hw); }
    crate::serial_println!("[lease.handover] pd={} slot={} {:02x}:{:02x}.{} group={} state={} generation=1 runtime_mint=0",
        pd.id, slot, dev.bus, dev.dev, dev.func, group, if on { "held" } else { "parked" });
}

/// May `pd` drive the lease in `slot` now? True for every lease that is never handed over.
pub fn held(pd: u32, slot: u32) -> bool { table(|t| t.0.held(pd, slot)).unwrap_or(true) }

/// The register view's leaves, present or not: the frames stay in place.
fn show(view: (u64, u64), present: bool) {
    let pages = (view.0..view.0 + view.1).step_by(4096);
    for va in pages.clone() {
        let Some(leaf) = crate::boot_memory::existing_leaf_address(va) else { continue };
        let leaf = leaf as *mut u64;
        unsafe { leaf.write_volatile(if present { leaf.read_volatile() | 1 } else { leaf.read_volatile() & !1 }); }
    }
    if !present { crate::smp::tlb::flush_pages((view.1 / 4096) as usize, pages); }
}

/// The one way into `Parked`.
fn park(pd: &ProtectionDomain, hw: &Hw) {
    crate::pci_command::quiesce_slot(pd, hw.slot);
    crate::device_irq::park(pd.id, hw.slot as u64);
    let detached = crate::iommu::requester(pd.id, hw.at, false);
    show(hw.view, false);
    crate::serial_println!("[lease.handover.park] pd={} slot={} bus_master=0 irq=0 requester_detached={} view=0", pd.id, hw.slot, detached as u8);
}

/// The holder's run ended (service restart): its held leases park, dirty until a power
/// cut (or until a driver that resets its controller itself claims them).
pub fn holder_died(pd: &ProtectionDomain) {
    let Some((dead, hw)) = table(|t| (t.0.holder_died(pd.id), t.1)) else { return };
    for hw in hw.iter().enumerate().filter(|(i, _)| dead & 1 << i != 0).filter_map(|(_, hw)| hw.as_ref()) {
        park(pd, hw);
        crate::serial_println!("[lease.handover.died] pd={} slot={}", pd.id, hw.slot);
    }
}

/// The power broker asks to cut a group's power: only while every lease in it is parked.
pub fn power_cut(group: u8) -> bool { table(|t| t.0.power_cut(group)).unwrap_or(true) }
/// The group's power is back and its functions answer.
/// Power is back on the group: its generation, for the driver the broker wakes.
pub fn power_restored(group: u8) -> u32 { table(|t| t.0.power_restored(group)).unwrap_or(0) }
/// (leases enrolled in the group, one of them held), for the broker's record.
pub fn group_state(group: u8) -> (bool, bool) { table(|t| t.0.group_state(group)).unwrap_or((false, false)) }

/// `LEASE_STATE`, `LEASE_CLAIM`, `LEASE_RELEASE` on the caller's own lease slot.
pub fn call(pd: &ProtectionDomain, slot: u32, op: u64, seen: u64, flags: u64) -> [u64; 5] {
    // Only a lease BOOT gave this domain, with a command grant of its own.
    let Some(CapabilityData::Pci(device)) = pd.find_capability(slot).map(|c| c.data) else { return [w::DENIED, 0, 0, 0, 0] };
    if !device.command.is_some_and(|g| g.subject == pd.id) { return [w::DENIED, 0, 0, 0, 0]; }
    let answer = |r: Result<(usize, u32), (u64, u32)>| match r { Ok((_, g)) => [0, g as u64, 0, 0, 0], Err((status, g)) => [status, g as u64, 0, 0, 0] };
    match op {
        // A lease that is never handed over is always held, at generation 1.
        w::LEASE_STATE if flags == 0 => table(|t| t.0.find(pd.id, slot)).flatten().map_or([0, 1, 1, 1, 0], |(_, r)|
            [0, r.lease.generation() as u64, (r.lease.state() == State::Held) as u64 | (r.lease.dirty() as u64) << 1, r.lease.powered() as u64, r.wanted as u64]),
        w::LEASE_CLAIM if flags & !w::LEASE_RESETS_IT == 0 => {
            let claimed = table(|t| t.0.claim(pd.id, slot, seen as u32, flags == w::LEASE_RESETS_IT).map(|(i, g)| (i, g, t.1[i]))).unwrap_or(Err((w::DENIED, 0)));
            if let Ok((_, generation, Some(hw))) = claimed {
                let attached = crate::iommu::requester(pd.id, hw.at, true);
                crate::device_irq::rearm(pd.id, slot as u64);
                show(hw.view, true);
                crate::serial_println!("[lease.handover.claim] pd={} slot={} generation={} requester_attached={} view=1 runtime_mint=0", pd.id, slot, generation, attached as u8);
            }
            answer(claimed.map(|(i, g, _)| (i, g)))
        }
        w::LEASE_RELEASE if flags == 0 => {
            let released = table(|t| t.0.release(pd.id, slot).map(|(i, g)| (i, g, t.1[i]))).unwrap_or(Err((w::DENIED, 0)));
            if let Ok((_, _, Some(hw))) = released { park(pd, &hw); }
            answer(released.map(|(i, g, _)| (i, g)))
        }
        _ => [w::DENIED, 0, 0, 0, 0],
    }
}
