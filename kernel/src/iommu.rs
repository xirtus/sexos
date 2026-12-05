// SPDX-License-Identifier: GPL-3.0-only
//! DMA isolation through the IOMMU (Intel VT-d and AMD-Vi).
//!
//! Each driver service that holds a device lease gets a DMA domain of its own.
//! Its devices reach exactly: the service's BOOT DMA pool (at its physical
//! address, so drivers keep programming the addresses they always did), the
//! firmware-reserved memory (RMRR) of those devices, and whatever the service
//! lends later through syscall 90. Every other device on a translated unit,
//! leased or not, cannot reach memory at all. Stray DMA becomes a logged
//! fault instead of a write into someone else's memory.
//!
//! BOOT builds every table and the lending window's page tables before the
//! capability graph is sealed; at runtime lending only fills prepared leaves.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use sex_iommu::amdvi;
use sex_iommu::dmar::Dmar;
use sex_iommu::ivrs::Ivrs;
use sex_iommu::table::{Format, Frames, Table, READ, WRITE};
use sex_iommu::vtd::{self, Cap, Ecap};
use sex_iommu::Fault;
use sex_iommu::window::{self, Window};
use sex_iommu::{Bdf, PAGE};
use sex_pdx::dma_lend as abi;
use spin::Mutex;

use crate::capability::CapabilityData;
use crate::serial_println;

/// Physical RSDP, recorded by early boot.
pub static RSDP: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);
static FAULTS_LOGGED: AtomicU32 = AtomicU32::new(0);
const FAULT_LOG_LIMIT: u32 = 64;
/// 32768 pages: the 128 MiB lending window of each domain.
const WINDOW_WORDS: usize = (abi::WINDOW_BYTES / PAGE / 64) as usize;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vendor { Intel, Amd }

impl Vendor {
    fn name(self) -> &'static str { match self { Vendor::Intel => "intel", Vendor::Amd => "amd" } }
    fn format(self) -> Format { match self { Vendor::Intel => Format::Vtd, Vendor::Amd => Format::AmdVi } }
}

struct Unit {
    phys: u64,
    va: u64,
    hhdm: u64,
    enabled: bool,
    vtd_fault_overflows: u64,
    hw: Hw,
}

enum Hw {
    Vtd { cap: Cap, ecap: Ecap, root: u64, contexts: [u64; 256] },
    /// `devices` is the device table every AMD unit shares; `blocked` an empty
    /// page table that every device nobody leased points at (domain 0), so its
    /// DMA faults and is logged. `commands` is the ring page, followed by the
    /// completion-wait semaphore page.
    Amd { features: u64, devices: u64, blocked: u64, commands: u64, tail: u64, events: u64 },
}
/// `client` != 0: a program's heap pages, lent by `lender` (Files) for one read.
struct Loan { address: u64, pages: u64, lender: u32, client: u32, frames: Vec<u64> }

struct Domain {
    pd: u32,
    did: u16,
    table: Table,
    window: Window<WINDOW_WORDS>,
    loans: Vec<Loan>,
    faults: u64,
    page_zero_reads: u64,
    /// Every unit translating this service's devices is on. Only then do
    /// device addresses from loans mean anything; otherwise LEND is refused.
    active: bool,
    /// Pages whose IOTLB flush did not complete: never handed out again.
    stuck: u64,
}

struct Device {
    bdf: Bdf,
    pd: u32,
    unit: usize,
    fault_window: vtd::FaultWindow,
    unit_mismatch_logged: bool,
}

impl Device {
    fn new(bdf: Bdf, pd: u32, unit: usize) -> Self {
        Self { bdf, pd, unit, fault_window: vtd::FaultWindow::default(), unit_mismatch_logged: false }
    }

    fn observe_vtd_fault(&mut self, unit: usize, unit_base: u64, fault: Fault) {
        if self.unit != unit {
            if !self.unit_mismatch_logged {
                self.unit_mismatch_logged = true;
                let (bus, dev, function) = fmt(fault.source);
                serial_println!("[iommu.fault.unit_mismatch] device={:02x}:{:02x}.{} pd={} actual={} expected={} base={:#x}",
                    bus, dev, function, self.pd, unit, self.unit, unit_base);
            }
            return;
        }
        if let Some(run) = self.fault_window.record(fault) {
            let (bus, dev, function) = fmt(fault.source);
            serial_println!("[iommu.fault.window] device={:02x}:{:02x}.{} pd={} unit={:#x} records={}-{} page_zero={} same={} first={:#x}/{:#x}/{} last={:#x}/{:#x}/{}",
                bus, dev, function, self.pd, unit_base, run.first_record, run.last_record,
                run.page_zero_reads, run.matching_first, run.first.address, run.first.reason,
                if run.first.write { "W" } else { "R" }, run.last.address, run.last.reason,
                if run.last.write { "W" } else { "R" });
        }
    }
}

struct State {
    vendor: Vendor,
    units: Vec<Unit>,
    domains: Vec<Domain>,
    /// Requester-scoped domains which deliberately split one service's devices.
    /// They have no lending window: runtime loans remain on the service domain.
    isolated: Vec<(Bdf, u16, Table)>,
    devices: Vec<Device>,
    levels: u8,
    frames: KernelFrames,
    /// Next free domain id (services, firmware-reserved devices, self-test).
    next_did: u16,
    /// The page a client loan points at once its program ended (`end_client`).
    sink: u64,
    /// (program, address, bytes) a program offered for one direct read (OP_OFFER).
    offers: Vec<(u32, u64, u64)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Table frames come from one BOOT reservation, sized for the domains found.
struct KernelFrames { hhdm: u64, coherent: bool, base: u64, next: u64, count: u64 }

impl Frames for KernelFrames {
    fn alloc(&mut self) -> Option<u64> {
        // Tables are BOOT memory; the runtime path only fills prepared leaves.
        if crate::ipc::BOOT_PHASE.load(Ordering::Acquire) != crate::ipc::BootPhase::RegistryBuild as u8 { return None; }
        if self.next >= self.count { return None; }
        self.next += 1;
        Some(self.base + (self.next - 1) * PAGE)
    }
    fn read(&self, table: u64, index: usize) -> u64 {
        unsafe { core::ptr::read_volatile((self.hhdm + table + index as u64 * 8) as *const u64) }
    }
    fn write(&mut self, table: u64, index: usize, value: u64) {
        let p = (self.hhdm + table + index as u64 * 8) as *mut u64;
        unsafe { core::ptr::write_volatile(p, value); }
        if !self.coherent { flush(p as *const u8); }
    }
}

fn flush(p: *const u8) {
    unsafe { core::arch::x86_64::_mm_clflush(p); core::arch::x86_64::_mm_mfence(); }
}

impl Unit {
    fn r32(&self, off: usize) -> u32 { unsafe { core::ptr::read_volatile((self.va + off as u64) as *const u32) } }
    fn w32(&self, off: usize, v: u32) { unsafe { core::ptr::write_volatile((self.va + off as u64) as *mut u32, v) } }
    fn r64(&self, off: usize) -> u64 { unsafe { core::ptr::read_volatile((self.va + off as u64) as *const u64) } }
    fn w64(&self, off: usize, v: u64) { unsafe { core::ptr::write_volatile((self.va + off as u64) as *mut u64, v) } }
    fn mem(&self, pa: u64) -> *mut u64 { (self.hhdm + pa) as *mut u64 }

    fn wait(&self, off: usize, mask: u64, set: bool, wide: bool) -> bool {
        for _ in 0..50_000_000u32 {
            let v = if wide { self.r64(off) } else { self.r32(off) as u64 };
            if (v & mask != 0) == set { return true; }
            core::hint::spin_loop();
        }
        false
    }

    fn cap(&self) -> Cap { match self.hw { Hw::Vtd { cap, .. } => cap, Hw::Amd { .. } => Cap(0) } }
    fn ecap(&self) -> Ecap { match self.hw { Hw::Vtd { ecap, .. } => ecap, Hw::Amd { .. } => Ecap(0) } }

    /// Issue a VT-d global command bit and wait for the hardware to show it.
    fn command(&self, bit: u32, on: bool) -> bool {
        let status = self.r32(vtd::GSTS);
        self.w32(vtd::GCMD, vtd::command(status, bit, on));
        self.wait(vtd::GSTS, bit as u64, on, false)
    }

    fn flush_write_buffer(&self) {
        if !self.cap().required_write_buffer_flush() { return; }
        let status = self.r32(vtd::GSTS);
        self.w32(vtd::GCMD, (status & vtd::GSTS_PERSISTENT) | vtd::WBF);
        self.wait(vtd::GSTS, vtd::WBF as u64, false, false);
    }

    fn invalidate_context(&self) -> bool {
        self.flush_write_buffer();
        self.w64(vtd::CCMD, vtd::CCMD_ICC | vtd::CCMD_GLOBAL);
        self.wait(vtd::CCMD, vtd::CCMD_ICC, false, true)
    }

    fn invalidate_iotlb(&self, did: Option<u16>) -> bool {
        self.flush_write_buffer();
        let reg = self.ecap().iotlb_offset() + 8;
        self.w64(reg, match did { Some(d) => vtd::iotlb_domain(d), None => vtd::IOTLB_IVT | vtd::IOTLB_GLOBAL | vtd::IOTLB_DRAIN });
        self.wait(reg, vtd::IOTLB_IVT, false, true)
    }

    /// Queue one AMD-Vi command, waiting while the ring is full.
    fn submit(&mut self, cmd: [u64; 2]) -> bool {
        let Hw::Amd { commands, tail, .. } = &mut self.hw else { return false };
        let (ring, at) = (*commands, *tail);
        let next = (at + 16) % amdvi::RING_BYTES;
        let va = self.va;
        let head = || unsafe { core::ptr::read_volatile((va + amdvi::COMMAND_HEAD as u64) as *const u64) } & 0x7fff0;
        let mut spins = 0u32;
        while head() == next {
            spins += 1;
            if spins > 50_000_000 { return false; }
            core::hint::spin_loop();
        }
        let slot = (self.hhdm + ring + at) as *mut u64;
        unsafe { core::ptr::write_volatile(slot, cmd[0]); core::ptr::write_volatile(slot.add(1), cmd[1]); }
        core::sync::atomic::fence(Ordering::SeqCst);
        *tail = next;
        self.w64(amdvi::COMMAND_TAIL, next);
        true
    }

    /// Every AMD-Vi command queued so far has finished.
    fn sync(&mut self) -> bool {
        let Hw::Amd { commands, .. } = self.hw else { return true };
        let semaphore = commands + amdvi::RING_BYTES;
        unsafe { core::ptr::write_volatile(self.mem(semaphore), 0); }
        if !self.submit(amdvi::completion_wait(semaphore, 1)) { return false; }
        for _ in 0..50_000_000u32 {
            if unsafe { core::ptr::read_volatile(self.mem(semaphore)) } == 1 { return true; }
            core::hint::spin_loop();
        }
        false
    }

    /// Point `bdf` at a domain's page table, or at nothing. Takes effect at
    /// once on a running unit; at BOOT the enable step flushes everything.
    fn attach(&mut self, frames: &mut KernelFrames, bdf: Bdf, entry: Option<(u64, u16)>, levels: u8) -> bool {
        match &mut self.hw {
            Hw::Vtd { root, contexts, .. } => {
                let bus = bdf.bus as usize;
                if contexts[bus] == 0 {
                    let Some(table) = frames.alloc() else { return false };
                    contexts[bus] = table;
                    frames.write(*root, bus * 2, vtd::root_entry(table));
                }
                let at = bdf.devfn() as usize * 2;
                let aw = if levels == 4 { 2 } else { 1 };
                let (lo, hi) = entry.map(|(t, did)| vtd::context_entry(t, aw, did)).unwrap_or((0, 0));
                // Clear present first, fill the high word, then publish the low word.
                let table = contexts[bus];
                frames.write(table, at, 0);
                frames.write(table, at + 1, hi);
                frames.write(table, at, lo);
                !self.enabled || (self.invalidate_context() && self.invalidate_iotlb(None))
            }
            Hw::Amd { devices, blocked, .. } => {
                let (table, did) = entry.unwrap_or((*blocked, 0));
                let words = amdvi::dte(Some(table), levels, did);
                let dte = (self.hhdm + *devices + bdf.sid() as u64 * 32) as *mut u64;
                // The valid word last, so the IOMMU never sees half an entry.
                unsafe {
                    for w in (1..4).rev() { core::ptr::write_volatile(dte.add(w), words[w]); }
                    core::ptr::write_volatile(dte, words[0]);
                }
                core::sync::atomic::fence(Ordering::SeqCst);
                !self.enabled || (self.submit(amdvi::invalidate_device(bdf.sid())) && self.submit(amdvi::invalidate_domain(did)) && self.sync())
            }
        }
    }

    /// Forget cached translations of one domain; false if the unit did not confirm.
    fn invalidate_domain(&mut self, did: u16) -> bool {
        match self.hw {
            Hw::Vtd { .. } => self.invalidate_iotlb(Some(did)),
            Hw::Amd { .. } => self.submit(amdvi::invalidate_domain(did)) && self.sync(),
        }
    }

    /// Does a new mapping need a flush (the unit may cache "not present")?
    fn flush_after_map(&self) -> bool {
        match self.hw { Hw::Vtd { cap, .. } => cap.caching_mode(), Hw::Amd { .. } => true }
    }

    /// Program the root of translation and turn translation on.
    fn enable(&mut self, max_bus: u8, dids: u16) -> (bool, usize) {
        let mut stale = Vec::new();
        match self.hw {
            Hw::Vtd { root, .. } => {
                self.w32(vtd::FECTL, vtd::FECTL_IM);
                self.w64(vtd::RTADDR, root);
                let ok = self.command(vtd::SRTP, true) && self.invalidate_context() && self.invalidate_iotlb(None);
                self.take_faults(|fault| stale.push(fault));
                let ok = ok && self.command(vtd::TE, true);
                if ok && self.r32(vtd::PMEN) & (1 << 31) != 0 {
                    // Firmware's boot-time DMA protection; our tables replace it.
                    self.w32(vtd::PMEN, 0);
                    self.wait(vtd::PMEN, 1, false, false);
                }
                self.enabled = ok;
            }
            Hw::Amd { features, devices, commands, events, .. } => {
                // Firmware may have left it on; base registers change only while it is off.
                self.w64(amdvi::CONTROL, 0);
                self.w64(amdvi::DEVICE_TABLE, amdvi::device_table(devices, amdvi::DEVICE_TABLE_BYTES));
                self.w64(amdvi::COMMAND_BUFFER, amdvi::ring(commands));
                self.w64(amdvi::EVENT_LOG, amdvi::ring(events));
                for r in [amdvi::COMMAND_HEAD, amdvi::COMMAND_TAIL, amdvi::EVENT_HEAD, amdvi::EVENT_TAIL] { self.w64(r, 0); }
                if let Hw::Amd { tail, .. } = &mut self.hw { *tail = 0; }
                self.w64(amdvi::EXCLUSION_BASE, 0);
                self.w64(amdvi::STATUS, amdvi::STATUS_EVENT_OVERFLOW | 0b110);
                let control = amdvi::CONTROL_COMMAND_BUFFER | amdvi::CONTROL_EVENT_LOG | amdvi::CONTROL_COHERENT | amdvi::CONTROL_TIMEOUT_1MS;
                self.w64(amdvi::CONTROL, control);
                // Some implementations (QEMU) start the command ring only once translation is on.
                self.w64(amdvi::CONTROL, control | amdvi::CONTROL_IOMMU);
                let running = self.wait(amdvi::STATUS, amdvi::STATUS_COMMAND_RUN, true, true);
                self.enabled = true;
                // Nothing cached from firmware's tables may survive.
                let mut ok = running;
                if features & amdvi::FEATURE_INVALIDATE_ALL != 0 { ok &= self.submit(amdvi::invalidate_all()); } else {
                    for sid in 0..=((max_bus as u32) << 8 | 0xff) { ok &= self.submit(amdvi::invalidate_device(sid as u16)); }
                    for did in 0..dids { ok &= self.submit(amdvi::invalidate_domain(did)); }
                }
                ok = ok && self.sync();
                self.take_faults(|fault| stale.push(fault));
                if !ok { self.w64(amdvi::CONTROL, 0); }
                self.enabled = ok;
            }
        }
        (self.enabled, stale.len())
    }

    fn take_faults(&mut self, mut record: impl FnMut(Fault)) {
        match self.hw {
            Hw::Vtd { cap, .. } => {
                let status = self.r32(vtd::FSTS);
                if status & (vtd::FSTS_PPF | vtd::FSTS_PFO) == 0 { return; }
                let mut batch = 0;
                let mut first_sid = None;
                let mut differing = 0;
                let records = cap.fault_records();
                let first = ((status >> 8) & 0xff) as usize;
                for n in 0..records {
                    let at = cap.fault_offset() + ((first + n) % records) * 16;
                    let high = self.r64(at + 8);
                    let Some(fault) = vtd::decode_fault(self.r64(at), high) else { continue };
                    if status & vtd::FSTS_PFO != 0 {
                        batch += 1;
                        let sid = fault.source.sid();
                        if *first_sid.get_or_insert(sid) != sid { differing += 1; }
                    }
                    record(fault);
                    // F is write-one-to-clear, in the record's top dword.
                    self.w32(at + 12, 1 << 31);
                }
                if status & vtd::FSTS_PFO != 0 {
                    self.w32(vtd::FSTS, vtd::FSTS_PFO);
                    self.vtd_fault_overflows = self.vtd_fault_overflows.saturating_add(1);
                    if self.vtd_fault_overflows.is_power_of_two() {
                        // Report only the records recovered in this drain.
                        // PFO itself carries no requester ID for lost records.
                        serial_println!("[iommu.fault.overflow] unit_base={:#x} observations={} drained_batch={} sample_sid={:04x?} other_sid_records={}",
                            self.phys, self.vtd_fault_overflows, batch, first_sid, differing);
                    }
                }
            }
            Hw::Amd { events, .. } => {
                let tail = self.r64(amdvi::EVENT_TAIL) & 0x7fff0;
                let mut head = self.r64(amdvi::EVENT_HEAD) & 0x7fff0;
                while head != tail {
                    let e = self.mem(events + head);
                    let (lo, hi) = unsafe { (core::ptr::read_volatile(e), core::ptr::read_volatile(e.add(1))) };
                    unsafe { core::ptr::write_volatile(e, 0); core::ptr::write_volatile(e.add(1), 0); }
                    if let Some(f) = amdvi::decode_event(lo, hi) { record(f); }
                    head = (head + 16) % amdvi::RING_BYTES;
                }
                self.w64(amdvi::EVENT_HEAD, head);
                if self.r64(amdvi::STATUS) & amdvi::STATUS_EVENT_OVERFLOW != 0 {
                    // An overflowed log stops; clear and restart it.
                    let control = self.r64(amdvi::CONTROL);
                    self.w64(amdvi::CONTROL, control & !amdvi::CONTROL_EVENT_LOG);
                    self.w64(amdvi::STATUS, amdvi::STATUS_EVENT_OVERFLOW);
                    self.w64(amdvi::EVENT_HEAD, 0);
                    self.w64(amdvi::EVENT_TAIL, 0);
                    self.w64(amdvi::CONTROL, control);
                }
            }
        }
    }
}

fn find_table(signature: &[u8; 4]) -> Option<&'static [u8]> {
    let rsdp = RSDP.load(Ordering::Acquire);
    if rsdp == 0 { return None; }
    let hhdm = crate::HHDM_REQUEST.response()?.offset;
    let at = |pa: u64| (hhdm + pa) as *const u8;
    let read = |pa: u64, len: usize| unsafe { core::slice::from_raw_parts(at(pa), len) };
    let r = read(rsdp, 36);
    let (sdt, wide) = if r[15] >= 2 && u64::from_le_bytes(r[24..32].try_into().ok()?) != 0 {
        (u64::from_le_bytes(r[24..32].try_into().ok()?), true)
    } else {
        (u32::from_le_bytes(r[16..20].try_into().ok()?) as u64, false)
    };
    let len = u32::from_le_bytes(read(sdt, 8)[4..8].try_into().ok()?) as usize;
    let entries = read(sdt, len.max(36));
    let step = if wide { 8 } else { 4 };
    for e in entries[36..].chunks_exact(step) {
        let pa = if wide { u64::from_le_bytes(e.try_into().ok()?) } else { u32::from_le_bytes(e.try_into().ok()?) as u64 };
        let head = read(pa, 8);
        if &head[0..4] == signature {
            let n = u32::from_le_bytes(head[4..8].try_into().ok()?) as usize;
            let table = read(pa, n);
            return sex_iommu::checksum_ok(table).then_some(table);
        }
    }
    None
}

fn map_registers(phys: u64, bytes: u64) -> u64 {
    use x86_64::structures::paging::PageTableFlags as F;
    let va = crate::memory::va_allocator::allocate_va(bytes as usize).expect("IOMMU_REGISTER_VA");
    crate::memory::manager::GLOBAL_VAS.lock().as_mut().expect("IOMMU_REGISTER_VAS")
        .map_physical_range(x86_64::VirtAddr::new(va), phys, bytes,
            F::PRESENT | F::WRITABLE | F::NO_CACHE | F::WRITE_THROUGH | F::NO_EXECUTE, 0)
        .expect("IOMMU_REGISTER_MAP");
    va
}

/// A bridge's (secondary, subordinate) bus numbers.
fn secondary_bus(b: Bdf) -> Option<(u8, u8)> {
    let header = unsafe { crate::hal::pci::pci_config_read(b.bus, b.dev, b.func, 0x0c) } >> 16 & 0x7f;
    if header != 1 { return None; }
    let buses = unsafe { crate::hal::pci::pci_config_read(b.bus, b.dev, b.func, 0x18) };
    Some(((buses >> 8) as u8, (buses >> 16) as u8))
}

fn fmt(b: Bdf) -> (u8, u8, u8) { (b.bus, b.dev, b.func) }

/// Who leases what: every device lease with registers, and every BOOT DMA pool.
fn leases() -> (Vec<(Bdf, u32)>, Vec<(u32, u32, u64, u64)>) {
    let (mut devices, mut pools) = (Vec::new(), Vec::new());
    for id in 1..crate::ipc::MAX_DOMAINS as u32 {
        let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(id) else { continue };
        for slot in 1..=1024u32 {
            match pd.find_capability(slot).map(|c| c.data) {
                Some(CapabilityData::Pci(d)) if d.bar0_view.is_some() =>
                    devices.push((Bdf::new(d.bus, d.dev, d.func), id)),
                Some(CapabilityData::Region(g)) => if let Some(base) = g.dma_base {
                    pools.push((id, g.region_id, base, g.length));
                },
                _ => {}
            }
        }
    }
    (devices, pools)
}

/// Memory firmware keeps using for DMA by requester ids first..=last.
struct Reserved { start: u64, end: u64, first: u16, last: u16, rights: u8 }

/// What the firmware tables say: units, which unit translates a device, reserved memory.
enum Firmware { Intel(Dmar<'static>), Amd(Ivrs<'static>) }

impl Firmware {
    fn find() -> Result<Self, &'static str> {
        if let Some(t) = find_table(sex_iommu::dmar::SIGNATURE) {
            return Dmar::parse(t).map(Firmware::Intel).map_err(|_| "dmar_malformed");
        }
        match find_table(sex_iommu::ivrs::SIGNATURE) {
            Some(t) => Ivrs::parse(t).map(Firmware::Amd).map_err(|_| "ivrs_malformed"),
            None => Err("no_dmar_or_ivrs"),
        }
    }

    /// Register base of the unit translating `bdf`.
    fn unit_base(&self, bdf: Bdf) -> Option<u64> {
        match self {
            Firmware::Intel(d) => d.unit_for(0, bdf, &secondary_bus).map(|u| u.register_base),
            Firmware::Amd(i) => i.unit_for(bdf.sid()).map(|u| u.register_base),
        }
    }

    /// The requester id a device's DMA arrives with, if firmware says it differs.
    fn alias(&self, bdf: Bdf) -> Option<Bdf> {
        match self {
            Firmware::Intel(_) => None,
            Firmware::Amd(i) => i.unit_for(bdf.sid())?.alias(bdf.sid()).map(Bdf::from_sid).filter(|a| *a != bdf),
        }
    }

    fn reserved(&self) -> Vec<Reserved> {
        let mut out = Vec::new();
        match self {
            Firmware::Intel(d) => for r in d.reserved() {
                let Some((start, end)) = r.span() else { continue };
                for t in r.scopes().filter_map(|s| s.resolve(&secondary_bus)) {
                    out.push(Reserved { start, end, first: t.sid(), last: t.sid(), rights: READ | WRITE });
                }
            },
            Firmware::Amd(i) => for r in i.reserved() {
                let rights = if r.read { READ } else { 0 } | if r.write { WRITE } else { 0 };
                if rights != 0 { out.push(Reserved { start: r.start, end: r.end, first: r.first, last: r.last, rights }); }
            },
        }
        out
    }
}

fn unit_index(units: &[Unit], firmware: &Firmware, bdf: Bdf) -> Option<usize> {
    let base = firmware.unit_base(bdf)?;
    units.iter().position(|u| u.phys == base)
}

/// Read and map every unit the firmware lists; None (after logging) when none is usable.
fn find_units(firmware: &Firmware, hhdm: u64) -> Option<(Vec<Unit>, u8, u32, bool)> {
    let mut units = Vec::new();
    match firmware {
        Firmware::Intel(dmar) => {
            for d in dmar.units() {
                if d.segment != 0 { serial_println!("[iommu.unit.skip] base={:#x} segment={} reason=segment", d.register_base, d.segment); continue; }
                let va = map_registers(d.register_base, d.register_bytes.max(PAGE));
                let mut u = Unit { phys: d.register_base, va, hhdm, enabled: false, vtd_fault_overflows: 0,
                    hw: Hw::Vtd { cap: Cap(0), ecap: Ecap(0), root: 0, contexts: [0; 256] } };
                let (cap, ecap) = (Cap(u.r64(vtd::CAP)), Ecap(u.r64(vtd::ECAP)));
                u.hw = Hw::Vtd { cap, ecap, root: 0, contexts: [0; 256] };
                serial_println!("[iommu.unit] index={} vendor=intel base={:#x} version={:#x} include_all={} sagaw={:#x} mgaw={} domains={} coherent={} pass_through={} queued_invalidation={} interrupt_remap={} caching_mode={} firmware_te={}",
                    units.len(), u.phys, u.r32(vtd::VER), d.include_all as u8, cap.sagaw(), cap.mgaw(), cap.domains(),
                    ecap.coherent() as u8, ecap.pass_through() as u8, ecap.queued_invalidation() as u8,
                    ecap.interrupt_remapping() as u8, cap.caching_mode() as u8, (u.r32(vtd::GSTS) & vtd::TE != 0) as u8);
                units.push(u);
            }
            let levels = if units.iter().all(|u| u.cap().sagaw() & 4 != 0) { 4 }
                else if units.iter().all(|u| u.cap().sagaw() & 2 != 0) { 3 } else { 0 };
            let dids = units.iter().map(|u| u.cap().domains()).min().unwrap_or(16);
            let coherent = units.iter().all(|u| u.ecap().coherent());
            if units.is_empty() || levels == 0 {
                serial_println!("[iommu.absent] vendor=intel reason=no_usable_unit units={} translation=off dma=boot_pools", units.len());
                return None;
            }
            Some((units, levels, dids, coherent))
        }
        Firmware::Amd(ivrs) => {
            for d in ivrs.units() {
                if d.segment != 0 { serial_println!("[iommu.unit.skip] base={:#x} segment={} reason=segment", d.register_base, d.segment); continue; }
                let va = map_registers(d.register_base, 0x4000);
                let mut u = Unit { phys: d.register_base, va, hhdm, enabled: false, vtd_fault_overflows: 0,
                    hw: Hw::Amd { features: 0, devices: 0, blocked: 0, commands: 0, tail: 0, events: 0 } };
                let features = u.r64(amdvi::EXTENDED_FEATURES);
                if let Hw::Amd { features: f, .. } = &mut u.hw { *f = features; }
                serial_println!("[iommu.unit] index={} vendor=amd base={:#x} ivhd={:#x} device={:04x} features={:#x} invalidate_all={} va_bits={} firmware_on={}",
                    units.len(), u.phys, d.kind, d.device_id, features, (features & amdvi::FEATURE_INVALIDATE_ALL != 0) as u8,
                    ivrs.virtual_address_bits(), (u.r64(amdvi::CONTROL) & amdvi::CONTROL_IOMMU) as u8);
                units.push(u);
            }
            // Host page tables: 4 levels (48-bit device addresses) unless the table says fewer bits.
            let levels = match ivrs.virtual_address_bits() { 1..=47 => 3, _ => 4 };
            if units.is_empty() {
                serial_println!("[iommu.absent] vendor=amd reason=no_usable_unit translation=off dma=boot_pools");
                return None;
            }
            Some((units, levels, 65536, true))
        }
    }
}

/// BOOT, after every lease and DMA pool exists and before the seal.
pub fn init_boot() {
    // A way out on a machine whose firmware tables or IOMMU misbehave: the
    // "without DMA protection" boot entry. Drivers then keep their pools.
    let cmdline = boot_cmdline();
    if !cmdline.is_empty() { serial_println!("[iommu.boot_options] cmdline=\"{}\"", cmdline); }
    if boot_option("iommu=off") {
        serial_println!("[iommu.absent] reason=boot_option_iommu_off translation=off dma=boot_pools");
        return;
    }
    if crate::safe_start() {
        serial_println!("[iommu.absent] reason=safe_start translation=off dma=boot_pools");
        return;
    }
    let firmware = match Firmware::find() {
        Ok(f) => f,
        Err(reason) => { serial_println!("[iommu.absent] reason={} translation=off dma=boot_pools", reason); return; }
    };
    let vendor = match firmware { Firmware::Intel(_) => Vendor::Intel, Firmware::Amd(_) => Vendor::Amd };
    let hhdm = crate::HHDM_REQUEST.response().expect("IOMMU_HHDM").offset;
    let Some((mut units, levels, max_did, coherent)) = find_units(&firmware, hhdm) else { return };
    let format = vendor.format();
    let (leased, pools) = leases();
    let reserved = firmware.reserved();
    let pci = crate::hal::pci::enumerate_bus();
    let present: Vec<Bdf> = pci.iter().map(|d| Bdf::new(d.bus, d.dev, d.func)).collect();
    // Only isolate the actual GA104 HDA requester, and only when devmgr gave
    // its service the dedicated display DMA pool. Other machines keep the
    // ordinary service-domain mapping, including that pool if present.
    let display_hda_pd = leased.iter().find_map(|&(bdf, pd)| {
        (bdf == Bdf::new(1, 0, 1)
            && pci.iter().any(|d| d.bus == 1 && d.dev == 0 && d.func == 1
                && d.vendor_id == 0x10de && d.device_id == 0x228b)
            && pools.iter().any(|p| p.0 == pd && p.1 == sex_pdx::pci_command::DISPLAY_HDA_DMA_REGION_ID))
            .then_some(pd)
    });
    let max_bus = present.iter().map(|b| b.bus).max().unwrap_or(0);
    let vmd: Vec<Bdf> = pci.iter()
        .filter(|d| sex_hwdb::is_vmd(sex_hwdb::Id { vendor: d.vendor_id, device: d.device_id, class: d.class_id, subclass: d.subclass_id, prog_if: d.prog_if }))
        .map(|d| Bdf::new(d.bus, d.dev, d.func)).collect();
    let covers = |r: &Reserved, b: Bdf| r.first <= b.sid() && b.sid() <= r.last;
    // Upper bound on 4 KiB page-table frames for units, leased services, firmware RMRRs, and self-test.
    let range_tables = |start: u64, len: u64| -> u64 {
        if len == 0 { return 0; }
        let end = start.saturating_add(len);
        [21u32, 30, 39].into_iter().map(|s| end.div_ceil(1u64 << s).saturating_sub(start >> s)).sum()
    };
    let mut service_pds: Vec<u32> = leased.iter().map(|l| l.1).collect();
    service_pds.sort(); service_pds.dedup();
    let window_frames = range_tables(0, abi::WINDOW_BYTES) + 3;
    let mut need: u64 = 64 + units.len() as u64 + (leased.len() as u64) * 2;
    for &pd in &service_pds {
        need += 1 + window_frames + pools.iter().filter(|p| p.0 == pd).map(|&(_, _, b, l)| range_tables(b, l)).sum::<u64>()
            + reserved.iter().filter(|r| leased.iter().any(|&(lb, lp)| lp == pd && covers(r, lb))).map(|r| range_tables(r.start, r.end.saturating_sub(r.start))).sum::<u64>();
    }
    // The x17 display-audio requester gets a second root/table hierarchy,
    // not merely another region in Bell's ordinary service domain.
    need += pools.iter().filter(|p| p.1 == sex_pdx::pci_command::DISPLAY_HDA_DMA_REGION_ID)
        .map(|&(_, _, base, length)| 1 + range_tables(base, length)).sum::<u64>();
    for r in &reserved {
        let targets = if r.first == r.last { 1 } else { present.iter().filter(|b| covers(r, **b)).count() as u64 };
        need += targets * (2 + range_tables(r.start, r.end.saturating_sub(r.start)));
    }
    let count = need.next_power_of_two();
    let base = crate::boot_memory::backing(count * PAGE);
    let mut frames = KernelFrames { hhdm, coherent, base, next: 0, count };
    if vendor == Vendor::Amd {
        // One device table for the segment, every entry blocked until a lease says otherwise.
        let devices = crate::boot_memory::backing(amdvi::DEVICE_TABLE_BYTES);
        let blocked = frames.alloc().expect("IOMMU_BLOCKED_TABLE");
        let entry = amdvi::dte(Some(blocked), levels, 0);
        for sid in 0..amdvi::DEVICE_TABLE_BYTES / 32 {
            let dte = (hhdm + devices + sid * 32) as *mut u64;
            for (w, v) in entry.iter().enumerate() { unsafe { core::ptr::write_volatile(dte.add(w), *v); } }
        }
        for u in units.iter_mut() {
            let commands = crate::boot_memory::backing(2 * PAGE);
            let events = crate::boot_memory::backing(PAGE);
            if let Hw::Amd { devices: d, blocked: b, commands: c, events: e, .. } = &mut u.hw { (*d, *b, *c, *e) = (devices, blocked, commands, events); }
        }
    } else {
        for u in units.iter_mut() {
            let table = frames.alloc().expect("IOMMU_ROOT");
            if let Hw::Vtd { root, .. } = &mut u.hw { *root = table; }
        }
    }
    let mut state = State { vendor, units, domains: Vec::new(), isolated: Vec::new(), devices: Vec::new(), levels, frames, next_did: 1, sink: 0, offers: Vec::new() };

    // One domain per service with at least one translated device.
    for &(bdf, pd) in &leased {
        let (b, d, f) = fmt(bdf);
        // A drive behind Intel VMD ("RAID On") is not on the real bus: its DMA
        // arrives with the VMD endpoint's requester id, so that id joins the domain.
        let behind_vmd = (!present.contains(&bdf)).then(|| vmd.first().copied()).flatten();
        let Some(unit) = unit_index(&state.units, &firmware, bdf).or_else(|| unit_index(&state.units, &firmware, behind_vmd?)) else {
            serial_println!("[iommu.device] {:02x}:{:02x}.{} pd={} unit=none translation=off", b, d, f, pd);
            continue;
        };
        if state.domains.iter().all(|x| x.pd != pd) {
            let did = state.next_did;
            if did as u32 >= max_did { serial_println!("[iommu.domain.skip] pd={} reason=domain_ids", pd); continue; }
            let table = Table::new(&mut state.frames, levels, format).expect("IOMMU_DOMAIN_TABLE");
            let mut busy: Vec<(u64, u64)> = Vec::new();
            for &(owner, region, base, length) in pools.iter().filter(|p| p.0 == pd
                && (Some(pd) != display_hda_pd || p.1 != sex_pdx::pci_command::DISPLAY_HDA_DMA_REGION_ID)) {
                table.map_range(&mut state.frames, base, base, length, READ | WRITE).expect("IOMMU_POOL_MAP");
                busy.push((base, base + length));
                serial_println!("[iommu.domain.pool] pd={} did={} region={:#x} base={:#x} bytes={} identity=1", owner, did, region, base, length);
            }
            for r in &reserved {
                if !leased.iter().any(|&(lb, lp)| lp == pd && covers(r, lb)) || busy.iter().any(|&(s, e)| s < r.end && r.start < e) { continue; }
                if table.map_range(&mut state.frames, r.start, r.start, r.end - r.start, r.rights).is_ok() {
                    busy.push((r.start, r.end));
                    serial_println!("[iommu.domain.reserved] pd={} did={} base={:#x} bytes={}", pd, did, r.start, r.end - r.start);
                }
            }
            let limit = table.limit();
            let base = window::place(&busy, abi::WINDOW_BYTES, 1 << 30, 1 << 30, limit.min(1 << 32))
                .or_else(|| window::place(&busy, abi::WINDOW_BYTES, 1 << 30, 1 << 32, limit))
                .expect("IOMMU_WINDOW_PLACE");
            table.prepare(&mut state.frames, base, abi::WINDOW_BYTES).expect("IOMMU_WINDOW_TABLES");
            serial_println!("[iommu.domain] pd={} did={} levels={} lend_window={:#x} lend_bytes={}", pd, did, levels, base, abi::WINDOW_BYTES);
            state.next_did += 1;
            state.domains.push(Domain { pd, did, table, window: Window::new(base), loans: Vec::new(), faults: 0, page_zero_reads: 0, active: false, stuck: 0 });
        }
        // An unrelated device at this BDF on another machine must keep the
        // ordinary service domain when the exact GA104 pool was not granted.
        let isolated_hda = bdf == Bdf::new(1, 0, 1) && display_hda_pd == Some(pd);
        if isolated_hda && !state.isolated.iter().any(|x| x.0 == bdf) {
            let Some(&(_, _, base, length)) = pools.iter().find(|p| p.0 == pd && p.1 == sex_pdx::pci_command::DISPLAY_HDA_DMA_REGION_ID) else {
                serial_println!("[iommu.domain.skip] device=01:00.1 pd={} reason=no_display_hda_pool", pd);
                continue;
            };
            let did = state.next_did;
            if did as u32 >= max_did { serial_println!("[iommu.domain.skip] device=01:00.1 pd={} reason=domain_ids", pd); continue; }
            let table = Table::new(&mut state.frames, levels, format).expect("IOMMU_ISOLATED_HDA_TABLE");
            table.map_range(&mut state.frames, base, base, length, READ | WRITE).expect("IOMMU_ISOLATED_HDA_POOL");
            state.next_did += 1;
            serial_println!("[iommu.domain.isolated] device=01:00.1 pd={} did={} region={:#x} base={:#x} bytes={} lending=refused", pd, did, sex_pdx::pci_command::DISPLAY_HDA_DMA_REGION_ID, base, length);
            state.isolated.push((bdf, did, table));
        }
        let (root, did) = if isolated_hda {
            let Some((_, did, table)) = state.isolated.iter().find(|x| x.0 == bdf) else { continue };
            (table.root, *did)
        } else {
            let Some(dom) = state.domains.iter().find(|x| x.pd == pd) else { continue };
            (dom.table.root, dom.did)
        };
        for (source, how) in [(Some(bdf), ""), (firmware.alias(bdf), " alias=1"), (behind_vmd, " vmd_endpoint=1")] {
            let Some(source) = source else { continue };
            if let Some(other) = state.devices.iter().find(|d| d.bdf == source) {
                if other.pd != pd { let (b, d, f) = fmt(source); serial_println!("[iommu.device.shared] {:02x}:{:02x}.{} pd={} kept_pd={} reason=one_requester_id_one_domain", b, d, f, pd, other.pd); }
                continue;
            }
            let unit = unit_index(&state.units, &firmware, source).unwrap_or(unit);
            assert!(state.units[unit].attach(&mut state.frames, source, Some((root, did)), levels), "IOMMU_CONTEXT");
            state.devices.push(Device::new(source, pd, unit));
            let (b, d, f) = fmt(source);
            serial_println!("[iommu.device] {:02x}:{:02x}.{} pd={} did={} unit={} translation={}{}", b, d, f, pd, did, unit, if isolated_hda { "requester_isolated" } else { "domain" }, how);
        }
    }

    // Reserved memory of devices nobody leased stays reachable by them alone:
    // each such device gets its own domain holding only its own reserved memory.
    let mut firmware_domains: Vec<(Bdf, u16, Table)> = Vec::new();
    for r in &reserved {
        let targets: Vec<Bdf> = if r.first == r.last { alloc::vec![Bdf::from_sid(r.first)] }
            else { present.iter().copied().filter(|b| covers(r, *b)).collect() };
        for target in targets {
            if leased.iter().any(|&(b, _)| b == target) || state.devices.iter().any(|d| d.bdf == target && d.pd != 0) { continue; }
            let Some(unit) = unit_index(&state.units, &firmware, target) else { continue };
            if !firmware_domains.iter().any(|f| f.0 == target) {
                let did = state.next_did;
                if did as u32 >= max_did { serial_println!("[iommu.domain.skip] firmware_device reason=domain_ids"); continue; }
                state.next_did += 1;
                firmware_domains.push((target, did, Table::new(&mut state.frames, levels, format).expect("IOMMU_FIRMWARE_TABLE")));
            }
            let (_, did, table) = firmware_domains.iter().find(|f| f.0 == target).unwrap();
            let _ = table.map_range(&mut state.frames, r.start, r.start, r.end - r.start, r.rights);
            state.units[unit].attach(&mut state.frames, target, Some((table.root, *did)), levels);
            if !state.devices.iter().any(|d| d.bdf == target) { state.devices.push(Device::new(target, 0, unit)); }
            let (b, d, fu) = fmt(target);
            serial_println!("[iommu.device] {:02x}:{:02x}.{} pd=0 did={} translation=firmware_reserved base={:#x} bytes={}", b, d, fu, did, r.start, r.end - r.start);
        }
    }

    // Turn on the units that translate something; leave the rest as firmware set them.
    let mut enabled = 0;
    let dids = state.next_did;
    for i in 0..state.units.len() {
        let u = &mut state.units[i];
        if !state.devices.iter().any(|d| d.unit == i) {
            serial_println!("[iommu.unit.idle] index={} base={:#x} translation=off reason=no_leased_devices", i, u.phys);
            continue;
        }
        let (ok, stale) = u.enable(max_bus, dids);
        if ok { enabled += 1; }
        serial_println!("[iommu.unit.enable] index={} base={:#x} translation={} stale_faults={}", i, u.phys, if ok { "on" } else { "failed" }, stale);
    }
    for dom in state.domains.iter_mut() {
        let pd = dom.pd;
        dom.active = state.devices.iter().filter(|d| d.pd == pd).all(|d| state.units[d.unit].enabled);
        if !dom.active { serial_println!("[iommu.domain.inactive] pd={} did={} lending=refused reason=unit_not_enabled", pd, dom.did); }
    }
    serial_println!("[iommu.enabled] vendor={} units={} enabled={} domains={} devices={} levels={} coherent={} table_frames={}/{} unleased=blocked lend_syscall={}",
        vendor.name(), state.units.len(), enabled, state.domains.len(), state.devices.len(), state.levels, state.frames.coherent as u8,
        state.frames.next, state.frames.count, abi::SYS_DMA);
    *STATE.lock() = Some(state);
    if enabled > 0 { crate::iommu_selftest::run(); }
}

use crate::{boot_cmdline, boot_option};

/// From the timer with IF masked: log and attribute faults, rate-limited.
pub fn poll() {
    if TICKS.fetch_add(1, Ordering::Relaxed) % 16 != 0 { return; }
    let Some(mut guard) = STATE.try_lock() else { return };
    let Some(state) = guard.as_mut() else { return };
    drain_faults(state);
}

fn drain_faults(state: &mut State) -> usize {
    let mut faults = Vec::new();
    for (index, unit) in state.units.iter_mut().enumerate().filter(|(_, unit)| unit.enabled) {
        unit.take_faults(|fault| faults.push((index, fault)));
    }
    for &(index, f) in &faults {
        let owner = match state.devices.iter_mut().find(|d| d.bdf == f.source) {
            Some(device) => {
                if state.vendor == Vendor::Intel {
                    device.observe_vtd_fault(index, state.units[index].phys, f);
                }
                device.pd
            }
            None => 0,
        };
        if let Some(dom) = state.domains.iter_mut().find(|d| d.pd == owner && owner != 0) {
            dom.faults = dom.faults.saturating_add(1);
            if state.vendor == Vendor::Intel && vtd::is_page_zero_read(f) {
                dom.page_zero_reads = dom.page_zero_reads.saturating_add(1);
            }
        }
        if FAULTS_LOGGED.fetch_add(1, Ordering::Relaxed) < FAULT_LOG_LIMIT {
            let (b, d, fu) = fmt(f.source);
            serial_println!("[iommu.fault] device={:02x}:{:02x}.{} owner_pd={} address={:#x} access={} reason={:#x} {} blocked=1",
                b, d, fu, owner, f.address, if f.write { "write" } else { "read" }, f.reason, f.reason_text());
        }
    }
    faults.len()
}

/// Syscall 90: lend memory a service holds to its own devices, or end a loan.
pub fn call(pd: &crate::capability::ProtectionDomain, op: u64, a: u64, b: u64, c: u64, d: u64) -> [u64; 5] {
    let deny = [abi::DENIED, 0, 0, 0, 0];
    if op == abi::OP_OFFER { return offer(pd, a, b, c | d); }
    if op == abi::OP_LEND_CLIENT { return lend_client(pd, a, b as u32, c, d); }
    let mut guard = STATE.lock();
    let state = guard.as_mut();
    let domain = state.as_ref().and_then(|s| s.domains.iter().position(|x| x.pd == pd.id));
    match op {
        abi::OP_VTD_FAULT_COUNTS => {
            if a > abi::VTD_DRAIN_AND_CHECK || b | c | d != 0 { return deny; }
            match (state, domain) {
                (Some(s), Some(i)) if s.vendor == Vendor::Intel && s.domains[i].active => {
                    let require_drained = a == abi::VTD_DRAIN_AND_CHECK;
                    if require_drained {
                        if s.domains[i].window.pages_used() != 0 {
                            return [abi::VTD_ACTIVE_LOANS, 0, 0, 0, 0];
                        }
                        drain_faults(s);
                    }
                    let dom = &s.domains[i];
                    // PFO belongs to the remapping unit, not to a requester.
                    // Count each applicable unit once and preserve a pending PFO
                    // between this read and the next timer drain.
                    let mut epoch = 1u64;
                    let mut has_unit = false;
                    for (unit_index, unit) in s.units.iter().enumerate() {
                        if s.devices.iter().any(|device| device.pd == dom.pd && device.unit == unit_index) {
                            has_unit = true;
                            if require_drained && !unit.enabled { return [abi::NO_IOMMU, 0, 0, 0, 0]; }
                            let status = unit.r32(vtd::FSTS);
                            if require_drained && status & vtd::FSTS_PPF != 0 {
                                return [abi::VTD_PENDING, 0, 0, 0, 0];
                            }
                            let pending = u64::from(status & vtd::FSTS_PFO != 0);
                            epoch = epoch.saturating_add(unit.vtd_fault_overflows).saturating_add(pending);
                        }
                    }
                    [0, dom.did as u64, dom.faults, dom.page_zero_reads, if has_unit { epoch } else { 0 }]
                }
                _ => [abi::NO_IOMMU, 0, 0, 0, 0],
            }
        }
        abi::OP_INFO => {
            if a | b | c | d != 0 { return deny; }
            match (state, domain) {
                (Some(s), Some(i)) if s.domains[i].active => {
                    let x = &s.domains[i];
                    [0, 1, x.did as u64, x.faults, x.window.pages_used()]
                }
                _ => [0, 0, 0, 0, 0],
            }
        }
        abi::OP_LEND => {
            let (Some(s), Some(i)) = (state, domain) else { return [abi::NO_IOMMU, 0, 0, 0, 0] };
            if !s.domains[i].active { return [abi::NO_IOMMU, 0, 0, 0, 0]; }
            lend(s, i, pd, a, b, c, d)
        }
        abi::OP_RETURN_CLIENT => {
            let (Some(s), Some(driver)) = (state, driver_of(pd, a)) else { return deny };
            let Some(i) = s.domains.iter().position(|x| x.pd == driver) else { return deny };
            if b == 0 || c | d != 0 || !s.domains[i].loans.iter().any(|l| l.address == b && l.lender == pd.id) { return deny; }
            match end_loan(s, i, b) { Some(Ok(pages)) => [0, pages, 0, 0, 0], Some(Err(_)) => [abi::UNCERTAIN, 0, 0, 0, 0], None => deny }
        }
        abi::OP_RETURN => {
            let (Some(s), Some(i)) = (state, domain) else { return [abi::NO_IOMMU, 0, 0, 0, 0] };
            if b | c | d != 0 { return deny; }
            match end_loan(s, i, a) { Some(Ok(pages)) => [0, pages, 0, 0, 0], Some(Err(_)) => [abi::UNCERTAIN, 0, 0, 0, 0], None => deny }
        }
        _ => deny,
    }
}

fn lend(s: &mut State, i: usize, pd: &crate::capability::ProtectionDomain, slot: u64, offset: u64, length: u64, access: u64) -> [u64; 5] {
    use sex_pdx::memory_region as m;
    let deny = [abi::DENIED, 0, 0, 0, 0];
    if access == 0 || access & !(abi::DEVICE_READ | abi::DEVICE_WRITE) != 0 { return deny; }
    if offset % PAGE != 0 || length % PAGE != 0 || length == 0 || length > abi::WINDOW_BYTES { return deny; }
    let Some(slot) = crate::capability_slot::decode_capability_slot(slot) else { return deny };
    let Some(CapabilityData::Region(grant)) = pd.find_capability(slot).map(|c| c.data) else { return deny };
    // The device gets no more than the service: reading needs READ, writing WRITE.
    let rights = m::QUERY_VIEW | m::READ | if access & abi::DEVICE_WRITE != 0 { m::WRITE } else { 0 };
    let Ok(view) = m::resolve_view(Some(&grant), m::ViewRequest { offset, length, rights }) else { return deny };
    if s.domains[i].loans.len() >= abi::MAX_LOANS { return [abi::EXHAUSTED, 0, 0, 0, 0]; }
    let pages = length / PAGE;
    // Every page must be mapped for this service now; collect the frames first.
    let mut frames = Vec::with_capacity(pages as usize);
    for n in 0..pages {
        let Some(leaf) = crate::boot_memory::existing_leaf_address(view.virtual_address + n * PAGE) else { return deny };
        let pte = unsafe { core::ptr::read_volatile(leaf as *const u64) };
        let writable = pte & 2 != 0;
        if pte & 5 != 5 || ((pte >> 59) & 15) as u8 != pd.pku_key || (access & abi::DEVICE_WRITE != 0 && !writable) { return deny; }
        frames.push(pte & 0x000f_ffff_ffff_f000);
    }
    let dom = &mut s.domains[i];
    let Some(address) = dom.window.take(pages) else { return [abi::EXHAUSTED, 0, 0, 0, 0] };
    let r = (if access & abi::DEVICE_READ != 0 { READ } else { 0 }) | (if access & abi::DEVICE_WRITE != 0 { WRITE } else { 0 });
    for (n, frame) in frames.iter().enumerate() {
        if dom.table.map(&mut s.frames, address + n as u64 * PAGE, *frame, r, false).is_err() {
            for undo in 0..n as u64 { dom.table.unmap(&mut s.frames, address + undo * PAGE); }
            dom.window.give(address, pages);
            return deny;
        }
    }
    dom.loans.push(Loan { address, pages, lender: 0, client: 0, frames: Vec::new() });
    // Units that cache not-present entries must forget them.
    let did = dom.did;
    for u in s.units.iter_mut().filter(|u| u.enabled && u.flush_after_map()) { u.invalidate_domain(did); }
    [0, address, pages, 0, 0]
}

/// Ok(pages) once no unit can still use the loan; Err(pages) when an IOTLB
/// flush did not complete: the device may still hold the old translation, so
/// its device addresses are never reused and the caller must not trust the memory.
fn end_loan(s: &mut State, i: usize, address: u64) -> Option<Result<u64, u64>> {
    let dom = &mut s.domains[i];
    let at = dom.loans.iter().position(|l| l.address == address)?;
    let loan = dom.loans.swap_remove(at);
    for n in 0..loan.pages { dom.table.unmap(&mut s.frames, loan.address + n * PAGE); }
    let did = dom.did;
    let mut flushed = true;
    for u in s.units.iter_mut().filter(|u| u.enabled) { flushed &= u.invalidate_domain(did); }
    if !flushed {
        s.domains[i].stuck += loan.pages;
        serial_println!("[iommu.loan.uncertain] pd={} did={} device_address={:#x} pages={} reason=iotlb_flush_timeout window_kept=1",
            s.domains[i].pd, did, loan.address, loan.pages);
        return Some(Err(loan.pages));
    }
    s.domains[i].window.give(loan.address, loan.pages);
    Some(Ok(loan.pages))
}

/// OP_OFFER: any program, for its own memory: `bytes` at `va` the next direct read may
/// fill (replacing an earlier offer; 0 bytes withdraws it). Files can lend a program's
/// pages to a driver only within such an offer, once.
fn offer(pd: &crate::capability::ProtectionDomain, va: u64, bytes: u64, rest: u64) -> [u64; 5] {
    let mut guard = STATE.lock();
    let Some(s) = guard.as_mut() else { return [abi::NO_IOMMU, 0, 0, 0, 0] };
    s.offers.retain(|o| o.0 != pd.id);
    if va % PAGE != 0 || bytes % PAGE != 0 || bytes > abi::WINDOW_BYTES || rest != 0 || s.offers.len() >= 256 {
        return [abi::DENIED, 0, 0, 0, 0];
    }
    if bytes != 0 { s.offers.push((pd.id, va, bytes)); }
    [0, 0, 0, 0, 0]
}

/// The driver behind region `slot` of the caller (Files' block buffer: SexDrive).
fn driver_of(pd: &crate::capability::ProtectionDomain, slot: u64) -> Option<u32> {
    let slot = crate::capability_slot::decode_capability_slot(slot)?;
    match pd.find_capability(slot)?.data { CapabilityData::Region(grant) => grant.peer_pd, _ => None }
}

/// OP_LEND_CLIENT: the caller (Files) lends `bytes` of `client`'s heap at `va` to the
/// devices of the driver it shares region `slot` with, so a read lands straight in the
/// program's memory. Only memory the client offered for it (OP_OFFER, used up here),
/// only pages `grow` gave the client, device-write only.
fn lend_client(pd: &crate::capability::ProtectionDomain, slot: u64, client: u32, va: u64, bytes: u64) -> [u64; 5] {
    let deny = [abi::DENIED, 0, 0, 0, 0];
    if va % PAGE != 0 || bytes % PAGE != 0 || bytes == 0 || bytes > abi::WINDOW_BYTES || client == pd.id { return deny; }
    let Some(driver) = driver_of(pd, slot) else { return deny };
    {
        let mut guard = STATE.lock();
        let Some(s) = guard.as_mut() else { return [abi::NO_IOMMU, 0, 0, 0, 0] };
        let Some(at) = s.offers.iter().position(|o| o.0 == client && o.1 == va && bytes <= o.2) else { return deny };
        s.offers.swap_remove(at);
    }
    let Some(owner) = crate::ipc::DOMAIN_REGISTRY.get(client) else { return deny };
    let pages = bytes / PAGE;
    let mut frames = Vec::new();
    if frames.try_reserve(pages as usize).is_err() { return [abi::EXHAUSTED, 0, 0, 0, 0]; }
    // The program table stays held until the loan is recorded (`client_lent`, `end_client`).
    let lent = crate::app_resources::heap_frames(owner, va, pages as usize, true, &mut frames, |frames| {
        let mut guard = STATE.lock();
        let s = guard.as_mut().ok_or(abi::NO_IOMMU)?;
        let i = s.domains.iter().position(|x| x.pd == driver && x.active).ok_or(abi::NO_IOMMU)?;
        if s.domains[i].loans.len() >= abi::MAX_LOANS { return Err(abi::EXHAUSTED); }
        let dom = &mut s.domains[i];
        let address = dom.window.take(pages).ok_or(abi::EXHAUSTED)?;
        for (n, frame) in frames.iter().enumerate() {
            if dom.table.map(&mut s.frames, address + n as u64 * PAGE, *frame, WRITE, false).is_err() {
                for undo in 0..n as u64 { dom.table.unmap(&mut s.frames, address + undo * PAGE); }
                dom.window.give(address, pages);
                return Err(abi::DENIED);
            }
        }
        dom.loans.push(Loan { address, pages, lender: pd.id, client, frames: frames.to_vec() });
        let did = dom.did;
        for u in s.units.iter_mut().filter(|u| u.enabled && u.flush_after_map()) { u.invalidate_domain(did); }
        Ok(address)
    });
    match lent {
        Ok(address) => [0, address, pages, 0, 0],
        Err(e) if e == abi::NO_IOMMU || e == abi::EXHAUSTED => [e, 0, 0, 0, 0],
        Err(_) => deny,
    }
}

/// A frame of `pd`'s is lent to a device for a read (its pages must stay where they are).
pub fn client_lent(pd: u32, frame: u64) -> bool {
    let guard = STATE.lock();
    guard.as_ref().is_some_and(|s| s.domains.iter().any(|d| d.loans.iter().any(|l| l.client == pd && l.frames.contains(&frame))))
}

/// `pd`'s run ended: a read into its memory may still be in flight, so the device
/// addresses it was lent now reach one spare page instead, until the lender returns
/// the loan; and loans `pd` made as a lender end.
pub fn end_client(pd: u32) {
    let mut guard = STATE.lock();
    let Some(s) = guard.as_mut() else { return };
    s.offers.retain(|o| o.0 != pd);
    for i in 0..s.domains.len() {
        while let Some(address) = s.domains[i].loans.iter().find(|l| l.lender == pd && pd != 0).map(|l| l.address) {
            let _ = end_loan(s, i, address);
        }
        let mut moved = false;
        for n in 0..s.domains[i].loans.len() {
            if s.domains[i].loans[n].client != pd || pd == 0 { continue; }
            if s.sink == 0 { let Some(f) = s.frames.alloc() else { continue }; s.sink = f; }
            let (address, pages, sink) = (s.domains[i].loans[n].address, s.domains[i].loans[n].pages, s.sink);
            let dom = &mut s.domains[i];
            for k in 0..pages {
                dom.table.unmap(&mut s.frames, address + k * PAGE);
                let _ = dom.table.map(&mut s.frames, address + k * PAGE, sink, WRITE, false);
            }
            (dom.loans[n].client, dom.loans[n].frames) = (0, Vec::new());
            moved = true;
        }
        let did = s.domains[i].did;
        if moved { for u in s.units.iter_mut().filter(|u| u.enabled) { u.invalidate_domain(did); } }
    }
}

/// A parked lease's function reaches no memory: its requester id points at nothing
/// until the lease is claimed again, when it points at its owner's domain as BOOT set it.
pub fn requester(pd: u32, at: (u8, u8, u8), attached: bool) -> bool {
    let mut guard = STATE.lock();
    let Some(s) = guard.as_mut() else { return true };
    let bdf = Bdf::new(at.0, at.1, at.2);
    let Some(unit) = s.devices.iter().find(|d| d.bdf == bdf && d.pd == pd).map(|d| d.unit) else { return true };
    let entry = s.domains.iter().find(|d| d.pd == pd).map(|d| (d.table.root, d.did)).filter(|_| attached);
    if attached && entry.is_none() { return false; }
    let levels = s.levels;
    s.units[unit].attach(&mut s.frames, bdf, entry, levels)
}

/// A restarted service's old loans end with its old run (after its devices are quiesced).
pub fn revoke(pd_id: u32) {
    // Loans it made for its clients (Files restarting) end too.
    end_client(pd_id);
    let mut guard = STATE.lock();
    let Some(s) = guard.as_mut() else { return };
    let Some(i) = s.domains.iter().position(|d| d.pd == pd_id) else { return };
    let mut ended = 0;
    while let Some(address) = s.domains[i].loans.first().map(|l| l.address) {
        ended += match end_loan(s, i, address) { Some(Ok(p)) | Some(Err(p)) => p, None => 0 };
    }
    serial_println!("[iommu.loans.revoked] pd={} pages={}", pd_id, ended);
}

/// Snapshot BOOT pool custody after a GPU run exits. The whole fixed mapping
/// stays installed and quarantined; this observation never detaches a requester
/// or authorizes another PD 53 epoch.
pub struct GpuDmaCustodyReceipt {
    pub did: u16,
    pub requester_count: usize,
    pub pool_base: u64,
    pub pool_bytes: u64,
    pub pool_intact: bool,
    pub loans: usize,
    pub stuck_pages: u64,
    pub faults: u64,
    pub page_zero_reads: u64,
    pub overflows: u64,
    pub pending_fault: bool,
}

pub fn observe_gpu_dma_custody(bdf: Bdf) -> Result<GpuDmaCustodyReceipt, &'static str> {
    use sex_pdx::nvidia_gpu as gpu;

    let pd = crate::ipc::DOMAIN_REGISTRY.get(gpu::GPU_PD).ok_or("missing_gpu_domain")?;
    let Some(CapabilityData::Region(pool)) = pd.find_capability(gpu::SLOT_DMA as u32).map(|c| c.data)
        else { return Err("missing_gpu_pool"); };
    let base = pool.dma_base.ok_or("gpu_pool_without_dma_base")?;
    if pool.region_id != gpu::DMA_REGION_ID || pool.length != gpu::DMA_BYTES || pool.peer_pd.is_some() {
        return Err("wrong_gpu_pool");
    }
    let mut guard = STATE.lock();
    let s = guard.as_mut().ok_or("iommu_unavailable")?;
    let i = s.domains.iter().position(|d| d.pd == gpu::GPU_PD).ok_or("gpu_domain_unmapped")?;
    if !s.devices.iter().any(|d| d.pd == gpu::GPU_PD && d.bdf == bdf) {
        return Err("gpu_requester_unmapped");
    }
    let requesters: Vec<usize> = s.devices.iter().filter(|d| d.pd == gpu::GPU_PD).map(|d| d.unit).collect();
    if requesters.is_empty() || requesters.iter().any(|&u| !s.units[u].enabled) {
        return Err("gpu_unit_unavailable");
    }
    let pool_intact = {
        let (domains, frames) = (&s.domains, &mut s.frames);
        crate::gpu_dma_custody::pool_identity_mapped(base, pool.length, READ | WRITE,
            |at| domains[i].table.translate(frames, at))
    };
    let mut overflows = 0u64;
    let mut pending_fault = false;
    for (index, unit) in s.units.iter().enumerate() {
        if !requesters.contains(&index) { continue; }
        overflows = overflows.saturating_add(unit.vtd_fault_overflows);
        if matches!(unit.hw, Hw::Vtd { .. }) {
            pending_fault |= unit.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0;
        }
    }
    let dom = &s.domains[i];
    Ok(GpuDmaCustodyReceipt {
        did: dom.did, requester_count: requesters.len(), pool_base: base, pool_bytes: pool.length,
        pool_intact, loans: dom.loans.len(), stuck_pages: dom.stuck,
        faults: dom.faults, page_zero_reads: dom.page_zero_reads, overflows, pending_fault,
    })
}

/// Confirm that the live VT-d requester still reaches the original GPU pool.
#[cfg(feature = "diagnostic-gpu-bar3-page")]
pub(crate) fn gpu_bar3_vtd_ready() -> Option<()> {
    use sex_pdx::nvidia_gpu as gpu;
    let bdf = Bdf::new(1, 0, 0);
    let pd = crate::ipc::DOMAIN_REGISTRY.get(gpu::GPU_PD)?;
    let CapabilityData::Region(pool) = pd.find_capability(gpu::SLOT_DMA as u32)?.data else { return None; };
    let base = pool.dma_base?;
    if pool.region_id != gpu::DMA_REGION_ID || pool.length != gpu::DMA_BYTES || pool.peer_pd.is_some() {
        return None;
    }
    let mut guard = STATE.lock();
    let s = guard.as_mut()?;
    let mut requesters = s.devices.iter().filter(|d| d.pd == gpu::GPU_PD || d.bdf == bdf);
    let requester = requesters.next()?;
    if requester.bdf != bdf || requester.pd != gpu::GPU_PD || requesters.next().is_some() {
        return None;
    }
    let domain = s.domains.iter().find(|d| d.pd == gpu::GPU_PD)?;
    let unit = s.units.get(requester.unit)?;
    let Hw::Vtd { contexts, .. } = &unit.hw else { return None; };
    if !unit.enabled || unit.r32(vtd::GSTS) & vtd::TE == 0
        || unit.vtd_fault_overflows != 0 || unit.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0
        || !domain.active || domain.faults != 0 || domain.page_zero_reads != 0 || domain.stuck != 0
    {
        return None;
    }
    let context = contexts[bdf.bus as usize];
    let at = bdf.devfn() as usize * 2;
    let aw = if s.levels == 4 { 2 } else { 1 };
    let expected = vtd::context_entry(domain.table.root, aw, domain.did);
    if context == 0 || (s.frames.read(context, at), s.frames.read(context, at + 1)) != expected {
        return None;
    }
    crate::gpu_dma_custody::pool_identity_mapped(base, pool.length, READ | WRITE,
        |at| domain.table.translate(&mut s.frames, at)).then_some(())
}

/// After a separately proven GA104 FLR and BAR0 postflight, invalidate the
/// GPU requester's VT-d context and IOTLB. The BOOT DMA pool and its page
/// tables stay allocated: no new driver generation is admitted here.
pub(crate) fn detach_x17_gpu_requester_after_reset(
    bdf: Bdf,
) -> Result<crate::gpu_iommu_detach::GpuDetachReceipt, &'static str> {
    use crate::gpu_iommu_detach as model;
    use core::cell::RefCell;
    if (bdf.bus, bdf.dev, bdf.func) != (1, 0, 0) { return Err("wrong_gpu_requester"); }
    let custody = observe_gpu_dma_custody(bdf)?;
    if !custody.pool_intact || custody.requester_count != 1 || custody.loans != 0
        || custody.stuck_pages != 0 || custody.faults != 0
        || custody.page_zero_reads != 0 || custody.overflows != 0 || custody.pending_fault
    { return Err("gpu_dma_custody_not_quiet"); }
    let mut guard = STATE.lock();
    let s = guard.as_mut().ok_or("iommu_unavailable")?;
    if s.vendor != Vendor::Intel { return Err("x17_vtd_only"); }
    let domains: Vec<_> = s.domains.iter().map(|d| model::DomainEntry { pd: d.pd, did: d.did }).collect();
    let devices: Vec<_> = s.devices.iter().map(|d| model::RequesterEntry {
        bdf: d.bdf.sid(), pd: d.pd, unit: d.unit,
    }).collect();
    let units: Vec<_> = s.units.iter().enumerate().map(|(index, u)| model::UnitStatus {
        unit: index,
        enabled: u.enabled,
        faults: s.domains.iter().find(|d| d.did == custody.did).map_or(u64::MAX, |d| d.faults),
        overflows: u.vtd_fault_overflows,
        pending_fault: u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0,
    }).collect();
    let cell = RefCell::new(s);
    model::detach_gpu_requesters(
        model::GPU_PD, bdf.sid(), true, &domains, &devices, &units,
        |raw, unit, did| {
            if raw != bdf.sid() || did != custody.did {
                return model::DetachOutcome::Rejected;
            }
            let mut borrow = cell.borrow_mut();
            let s: &mut State = &mut borrow;
            if unit >= s.units.len() || !s.units[unit].enabled {
                return model::DetachOutcome::Rejected;
            }
            let levels = s.levels;
            let (units, frames) = (&mut s.units, &mut s.frames);
            if !units[unit].attach(frames, bdf, None, levels) {
                return model::DetachOutcome::TimedOut;
            }
            let Hw::Vtd { contexts, .. } = &units[unit].hw else {
                return model::DetachOutcome::Rejected;
            };
            let table = contexts[bdf.bus as usize];
            let at = bdf.devfn() as usize * 2;
            if table == 0 || frames.read(table, at) != 0 || frames.read(table, at + 1) != 0 {
                return model::DetachOutcome::Rejected;
            }
            model::DetachOutcome::Confirmed
        },
        |unit| {
            let borrow = cell.borrow();
            let s: &State = &borrow;
            let u = s.units.get(unit)?;
            Some(model::UnitStatus {
                unit,
                enabled: u.enabled,
                faults: s.domains.iter().find(|d| d.did == custody.did)?.faults,
                overflows: u.vtd_fault_overflows,
                pending_fault: u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0,
            })
        },
    ).map_err(|e| e.reason())
}

/// Restore only the exact BOOT GPU domain context after a confirmed detach.
/// The caller must keep PCI Bus Master off and retain every old pool page.
pub(crate) fn reattach_x17_gpu_requester_after_reset(
    bdf: Bdf,
) -> Result<(u16, usize), &'static str> {
    use sex_pdx::nvidia_gpu as gpu;
    if (bdf.bus, bdf.dev, bdf.func) != (1, 0, 0) { return Err("wrong_gpu_requester"); }
    let custody = observe_gpu_dma_custody(bdf)?;
    if custody.requester_count != 1 || !custody.pool_intact || custody.loans != 0
        || custody.stuck_pages != 0 || custody.faults != 0
        || custody.page_zero_reads != 0 || custody.overflows != 0 || custody.pending_fault
    { return Err("gpu_dma_custody_not_quiet"); }
    let mut guard = STATE.lock();
    let s = guard.as_mut().ok_or("iommu_unavailable")?;
    if s.vendor != Vendor::Intel { return Err("x17_vtd_only"); }
    let domain = s.domains.iter().find(|d| d.pd == gpu::GPU_PD && d.did == custody.did)
        .ok_or("gpu_domain_changed")?;
    let root = domain.table.root;
    let did = domain.did;
    let targets: Vec<_> = s.devices.iter().filter(|d| d.pd == gpu::GPU_PD).collect();
    if targets.len() != 1 || targets[0].bdf != bdf { return Err("gpu_requester_set_changed"); }
    let unit = targets[0].unit;
    if s.devices.iter().any(|d| d.pd != gpu::GPU_PD && d.bdf == bdf)
        || !s.units.get(unit).is_some_and(|u| u.enabled && u.vtd_fault_overflows == 0)
    { return Err("gpu_requester_or_unit_changed"); }
    let levels = s.levels;
    let (units, frames) = (&mut s.units, &mut s.frames);
    let u = &mut units[unit];
    let Hw::Vtd { contexts, .. } = &u.hw else { return Err("x17_vtd_only"); };
    let table = contexts[bdf.bus as usize];
    let at = bdf.devfn() as usize * 2;
    if table == 0 || frames.read(table, at) != 0 || frames.read(table, at + 1) != 0 {
        return Err("gpu_context_not_detached");
    }
    if !u.attach(frames, bdf, Some((root, did)), levels) {
        return Err("gpu_context_or_iotlb_invalidation_failed");
    }
    let aw = if levels == 4 { 2 } else { 1 };
    let expected = vtd::context_entry(root, aw, did);
    if frames.read(table, at) != expected.0 || frames.read(table, at + 1) != expected.1 {
        return Err("gpu_context_reattach_readback_mismatch");
    }
    if u.r32(vtd::FSTS) & (vtd::FSTS_PPF | vtd::FSTS_PFO) != 0
        || u.vtd_fault_overflows != 0
    { return Err("gpu_unit_fault_after_reattach"); }
    Ok((did, unit))
}

/// For the self-test: run `f` with the unit translating `bdf`, its frames and a fresh domain id.
pub(crate) fn with_unit<R>(bdf: Bdf, f: impl FnOnce(&mut TestAccess) -> R) -> Option<R> {
    let mut guard = STATE.lock();
    let s = guard.as_mut()?;
    let firmware = Firmware::find().ok()?;
    let unit = unit_index(&s.units, &firmware, bdf).filter(|&u| s.units[u].enabled)?;
    let did = s.next_did;
    let mut access = TestAccess { state: s, unit, did };
    Some(f(&mut access))
}

pub(crate) struct TestAccess<'a> { state: &'a mut State, unit: usize, did: u16 }

impl TestAccess<'_> {
    pub fn table(&mut self) -> Option<Table> { Table::new(&mut self.state.frames, self.state.levels, self.state.vendor.format()) }
    pub fn map(&mut self, t: &Table, iova: u64, frame: u64, rights: u8) -> bool { t.map(&mut self.state.frames, iova, frame, rights, true).is_ok() }
    pub fn attach(&mut self, bdf: Bdf, t: Option<&Table>) -> bool {
        let levels = self.state.levels;
        let entry = t.map(|t| (t.root, self.did));
        let u = &mut self.state.units[self.unit];
        u.attach(&mut self.state.frames, bdf, entry, levels) && (entry.is_none() || u.invalidate_domain(self.did))
    }
    /// Does this unit log every blocked DMA? QEMU's AMD-Vi model blocks
    /// without logging (empty entries, read-only pages), so there only the
    /// data proves isolation; real AMD hardware logs IO_PAGE_FAULT events.
    pub fn logs_every_fault(&self) -> bool { self.state.vendor == Vendor::Intel }
    pub fn faults_from(&mut self, bdf: Bdf) -> Vec<Fault> {
        let mut all = Vec::new();
        self.state.units[self.unit].take_faults(|fault| all.push(fault));
        for f in &all {
            let (b, d, fu) = fmt(f.source);
            serial_println!("[iommu.fault] device={:02x}:{:02x}.{} owner_pd=selftest address={:#x} access={} reason={:#x} {} blocked=1",
                b, d, fu, f.address, if f.write { "write" } else { "read" }, f.reason, f.reason_text());
        }
        all.into_iter().filter(|f| f.source == bdf).collect()
    }
}
