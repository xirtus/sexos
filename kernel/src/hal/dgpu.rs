// SPDX-License-Identifier: GPL-3.0-only
//! Discrete GPUs that nothing drives yet: name them, then power them off (D3cold).
//!
//! A gaming laptop's NVIDIA GPU (the Alienware x17 R1's RTX 30 laptop part, for one)
//! draws power and makes heat from the moment the machine starts, even when the Intel
//! GPU drives the panel. Until a SexOS driver owns it (GSP firmware boot, stage N2 in
//! docs/handoff/NVIDIA_GPU_PLAN_2026_11_09.md), BOOT turns it off the way Linux runtime
//! power management does:
//!
//! 1. every function in the GPU's slot goes to D3hot through its PCI PM registers (here,
//!    at boot);
//! 2. the GPU's ACPI node runs `_PS3`, then `_OFF` for the power resources its
//!    `_PR0`..`_PR3` name (skipping any resource another device needs in D0);
//! 3. the root port above it, when the GPU is all that is behind it, does the same.
//!
//! Steps 2 and 3 run firmware AML, so they happen in the ring-3 ACPI service
//! (`servers/sexacpi`), which drives this module through `sex_pdx::power::FW_DGPU`. That
//! op only reaches the GPUs listed here: the service never names a PCI function itself,
//! and the header save/restore (which writes BARs) stays in the kernel.
//!
//! What stays on: a GPU on the root bus (an integrated GPU), a GPU that holds the boot
//! framebuffer (BIOS "discrete only" mode or a mux set to the dGPU), and an NVIDIA GPU
//! when the boot entry starts `sexgpu-nv` (stage N4b), which boots it. Without the ACPI
//! service the GPU stays in D3hot, which every PCI device must accept.

use super::acpi::stall_us;
use crate::hal::pci::{pci_config_read, pci_config_write};
use crate::serial_println;
use alloc::string::String;
use alloc::vec::Vec;
use sex_pdx::power as w;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bdf { pub bus: u8, pub dev: u8, pub func: u8 }
impl core::fmt::Display for Bdf {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { write!(f, "{:02x}:{:02x}.{}", self.bus, self.dev, self.func) }
}
fn rd(b: Bdf, at: u8) -> u32 { unsafe { pci_config_read(b.bus, b.dev, b.func, at & 0xFC) } }
fn wr(b: Bdf, at: u8, v: u32) { unsafe { pci_config_write(b.bus, b.dev, b.func, at & 0xFC, v) } }
fn exists(b: Bdf) -> bool { rd(b, 0) & 0xFFFF != 0xFFFF }

/// Offset of a conventional PCI capability.
fn capability(b: Bdf, id: u8) -> Option<u8> {
    if (rd(b, 0x04) >> 16) & 0x10 == 0 { return None; }
    let mut at = (rd(b, 0x34) & 0xFC) as u8;
    for _ in 0..48 {
        if at < 0x40 { return None; }
        let v = rd(b, at);
        if v as u8 == id { return Some(at); }
        at = ((v >> 8) & 0xFC) as u8;
    }
    None
}
/// Sets D0 (0) or D3hot (3); returns the state it was in. PME status (bit 15) is
/// write-one-to-clear, so it is never written back.
fn set_pm_state(b: Bdf, state: u32) -> Option<u32> {
    let pmcsr = capability(b, 1)?.checked_add(4)?;
    let csr = rd(b, pmcsr);
    wr(b, pmcsr, (csr & 0x7FFC) | state);
    Some(csr & 3)
}
fn pm_state(b: Bdf) -> Option<u32> { capability(b, 1)?.checked_add(4).map(|at| rd(b, at) & 3) }

fn is_bridge(b: Bdf) -> bool { (rd(b, 0x0C) >> 16) & 0x7F == 1 }
fn secondary_bus(b: Bdf) -> u8 { (rd(b, 0x18) >> 8) as u8 }
fn functions(bus: u8, dev: u8) -> Vec<Bdf> {
    if !exists(Bdf { bus, dev, func: 0 }) { return Vec::new(); }
    let multi = (rd(Bdf { bus, dev, func: 0 }, 0x0C) >> 16) & 0x80 != 0;
    (0..if multi { 8 } else { 1 }).map(|func| Bdf { bus, dev, func }).filter(|b| exists(*b)).collect()
}

/// Is physical address `pa` inside the memory a bridge forwards to its secondary side?
fn bridge_forwards(b: Bdf, pa: u64) -> bool {
    let m = rd(b, 0x20);
    let (base, limit) = (((m & 0xFFF0) as u64) << 16, (m & 0xFFF0_0000) as u64 | 0xF_FFFF);
    if base <= limit && (base..=limit).contains(&pa) { return true; }
    let p = rd(b, 0x24);
    let wide = p & 0xF == 1;
    let base = ((p & 0xFFF0) as u64) << 16 | if wide { (rd(b, 0x28) as u64) << 32 } else { 0 };
    let limit = ((p & 0xFFF0_0000) as u64 | 0xF_FFFF) | if wide { (rd(b, 0x2C) as u64) << 32 } else { 0 };
    base <= limit && (base..=limit).contains(&pa)
}

/// The GPU's chip, from its own PMC_BOOT_0 register (BAR0 + 0). Read only when BAR0 is
/// below 4 GiB, memory decode is on and the kernel's direct map covers it.
fn nvidia_chip(gpu: Bdf, hhdm: u64) -> Option<(u32, &'static str)> {
    let bar = rd(gpu, 0x10);
    if bar & 1 != 0 || (bar >> 1) & 3 == 2 && rd(gpu, 0x14) != 0 { return None; }
    let pa = (bar & 0xFFFF_FFF0) as u64;
    if pa == 0 || rd(gpu, 0x04) & 2 == 0 { return None; }
    let va = hhdm + pa;
    let flags = crate::memory::manager::read_pte_flags(x86_64::VirtAddr::new(va)).ok()?;
    if flags & 1 == 0 { return None; }
    let boot0 = unsafe { core::ptr::read_volatile(va as *const u32) };
    if boot0 == u32::MAX || boot0 == 0 { return None; }
    let chip = (boot0 >> 20) & 0x1FF;
    let label = match chip {
        0x162 => "TU102", 0x164 => "TU104", 0x166 => "TU106", 0x167 => "TU117", 0x168 => "TU116",
        0x170 => "GA100", 0x172 => "GA102", 0x173 => "GA103", 0x174 => "GA104", 0x176 => "GA106", 0x177 => "GA107",
        0x192 => "AD102", 0x193 => "AD103", 0x194 => "AD104", 0x196 => "AD106", 0x197 => "AD107",
        0x1B2 => "GB202", 0x1B3 => "GB203", 0x1B5 => "GB205", 0x1B6 => "GB206", 0x1B7 => "GB207",
        _ => "unknown",
    };
    Some((chip, label))
}
// ── State kept for `power_on` ─────────────────────────────────────────────

struct Off {
    gpu: Bdf,
    vendor: u16,
    device: u16,
    /// The bridges above the GPU, root port first.
    chain: Vec<Bdf>,
    port: Bdf,
    /// The root port goes cold too only when this GPU is all that is behind it.
    port_alone: bool,
    port_d3: bool,
    /// Each function's configuration header (0x04..0x40), restored after power returns.
    saved: Vec<(Bdf, [u32; 16])>,
    port_saved: Option<[u32; 16]>,
    /// Active NVIDIA lease at boot: never park without crash containment.
    recovery_only: bool,
    cold: bool,
    /// Count only verified transitions where ACPI switched off a resource and
    /// the GPU's PCI configuration no longer answered.
    cold_generation: u64,
    on: bool,
}
static OFF: spin::Mutex<Vec<Off>> = spin::Mutex::new(Vec::new());

fn save(b: Bdf) -> [u32; 16] {
    let mut h = [0; 16];
    for (i, value) in h.iter_mut().enumerate() { *value = rd(b, (i * 4) as u8); }
    h
}

fn same_function(f: Bdf, h: &[u32; 16]) -> bool { rd(f, 0) == h[0] }

fn restore(b: Bdf, h: &[u32; 16]) {
    // BARs and the rest first, the command register (with its W1C status half cleared) last.
    let bridge = (h[3] >> 16) & 0x7f == 1;
    for (i, &value) in h.iter().enumerate().skip(2) {
        if i == 3 { continue; }
        // A Type 1 header pairs I/O base/limit with W1C Secondary Status.
        let value = if bridge && i == 7 { value & 0xffff } else { value };
        wr(b, (i * 4) as u8, value);
    }
    wr(b, 0x0C, h[3] & 0x0000_FFFF);
    wr(b, 0x04, h[1] & 0xFFFF);
}

struct Found { at: Bdf, vendor: u16, device: u16, class: u16 }
/// Config space, read only: the HAL's enumeration also runs boot NIC diagnostics.
fn scan() -> Vec<Found> {
    let mut out = Vec::new();
    for (bus, dev, func, id) in crate::hal::pci::present_functions() {
        let at = Bdf { bus, dev, func };
        out.push(Found { at, vendor: id as u16, device: (id >> 16) as u16, class: (rd(at, 0x08) >> 16) as u16 });
    }
    out
}


/// BOOT: find discrete GPUs and park the ones nothing will drive in D3hot.
/// `nvidia_driven`: the boot entry started `sexgpu-nv`, which boots NVIDIA GPUs
/// itself; those stay powered for it.
pub fn init(nvidia_driven: bool) {
    let Some(hhdm) = crate::HHDM_REQUEST.response().map(|r| r.offset) else { return };
    let fb = crate::FB_REQUEST.response().and_then(|r| r.framebuffers().iter().next().map(|f| (f.address() as u64).wrapping_sub(hhdm)));
    let all = scan();
    for d in all.iter().filter(|d| d.class >> 8 == 0x03 && d.at.func == 0) {
        let gpu = d.at;
        let name = w::gpu_product(d.vendor, d.device);
        let chip = if d.vendor == 0x10DE { nvidia_chip(gpu, hhdm) } else { None };
        serial_println!("[gpu.found] at={} vendor={:04x} device={:04x} class={:04x} name=\"{}\" chip={}", gpu, d.vendor, d.device, d.class,
            name, chip.map_or(String::from("unread"), |(c, l)| alloc::format!("{}:{:#x}", l, c)));
        // The bridges above it, root port first.
        let mut chain = Vec::new();
        let mut bus = gpu.bus;
        while chain.len() < 8 {
            let Some(up) = all.iter().find(|b| b.class == 0x0604 && is_bridge(b.at) && secondary_bus(b.at) == bus).map(|b| b.at) else { break };
            chain.insert(0, up);
            bus = up.bus;
        }
        if chain.is_empty() { serial_println!("[gpu.power] at={} action=keep reason=integrated", gpu); continue; }
        let recovery_only = nvidia_driven && d.vendor == 0x10DE;
        if crate::safe_start() { serial_println!("[gpu.power] at={} action=keep reason=safe_start", gpu); continue; }
        let port = *chain.last().unwrap();
        if let Some(pa) = fb.filter(|pa| bridge_forwards(port, *pa)) {
            serial_println!("[gpu.power] at={} action=keep reason=boot_framebuffer fb={:#x}", gpu, pa); continue;
        }
        let port_alone = (0..32u8).all(|dev| dev == gpu.dev || !exists(Bdf { bus: gpu.bus, dev, func: 0 }));
        let mut off = Off { gpu, vendor: d.vendor, device: d.device, chain, port, port_alone, port_d3: false,
            saved: Vec::new(), port_saved: None, recovery_only, cold: false, cold_generation: 0, on: true };
        if recovery_only {
            serial_println!("[gpu.power] at={} name=\"{}\" action=keep reason=driver service=sexgpu-nv recovery_enrolled=1", gpu, name);
            OFF.lock().push(off);
            continue;
        }
        if !prepare(&mut off) {
            serial_println!("[gpu.power] at={} action=off ok=0 reason=function_set_changed", gpu);
            continue;
        }
        serial_println!("[gpu.power] at={} name=\"{}\" action=off state=d3hot acpi=pending", gpu, name);
        OFF.lock().push(off);
    }
}

/// Saves every function's header (and the root port's) and puts the functions in D3hot.
fn prepare(o: &mut Off) -> bool {
    let funcs = functions(o.gpu.bus, o.gpu.dev);
    // Re-enumeration must not silently discard a sibling from the previous snapshot.
    if funcs.first() != Some(&o.gpu) || (!o.saved.is_empty() && !o.saved.iter().map(|(f, _)| f).eq(funcs.iter())) {
        return false;
    }
    let saved: Vec<_> = funcs.iter().map(|f| (*f, save(*f))).collect();
    let expected_gpu = u32::from(o.vendor) | (u32::from(o.device) << 16);
    if saved[0].1[0] != expected_gpu
        || saved.iter().any(|(_, h)| matches!(h[0] as u16, 0 | 1 | 0xffff))
        || o.saved.iter().zip(&saved).any(|((_, old), (_, new))| old[0] != new[0])
    {
        return false;
    }
    o.saved = saved;
    o.port_saved = o.port_alone.then(|| save(o.port));
    park_saved(o);
    true
}

/// Roll back a partial wake without saving the damaged configuration over our good copy.
fn park_saved(o: &mut Off) {
    for (f, h) in &o.saved { if same_function(*f, h) { set_pm_state(*f, 3); } }
    stall_us(10_000); // D0 -> D3hot needs 10 ms before the next access.
    o.port_d3 = false;
    o.cold = false;
    o.on = false;
}

/// Compare BAR readback for this PCI header layout. The upper word of a 64-bit
/// memory BAR is all address bits, even when its low bits resemble BAR flags.
fn bars_restored(f: Bdf, h: &[u32; 16]) -> bool {
    let end = match (h[3] >> 16) & 0x7f { 0 => 10, 1 => 6, 2 => 5, _ => return false };
    let mut i = 4;
    while i < end {
        let bar = h[i];
        // I/O BAR bit 1 and bits 31:20 of a below-1MiB memory BAR are reserved.
        let mask = if bar & 1 != 0 { !2 } else if bar & 6 == 2 { 0x000f_ffff } else { u32::MAX };
        if (rd(f, (i * 4) as u8) ^ bar) & mask != 0 { return false; }
        i += 1;
        if bar & 7 == 4 {
            if i == end || rd(f, (i * 4) as u8) != h[i] { return false; }
            i += 1;
        }
    }
    true
}

/// Compare config mechanisms for the known functions. Even an active
/// PCIe data link does not guarantee a configuration completion.
fn config_trace(at: Bdf, phase: &str, legacy: u32) {
    let ecam = crate::pci_power::read_ecam(sex_pcipm::Bdf::new(at.bus, at.dev, at.func), 0);
    serial_println!("[gpu.wake.config] phase={} at={} legacy={:08x} ecam={:08x?}", phase, at, legacy, ecam);
}

/// Read-only snapshots around parent restoration. Link Status is the raw PCIe
/// capability word (+0x12); missing capabilities are printed as None.
fn wake_port_trace(o: &Off, phase: &str) {
    let express = capability(o.port, 0x10);
    let link = express.and_then(|p| p.checked_add(0x10)).map(|at| rd(o.port, at) >> 16);
    let root_control = express.and_then(|p| p.checked_add(0x1c)).map(|at| rd(o.port, at));
    let port = sex_pcipm::Bdf::new(o.port.bus, o.port.dev, o.port.func);
    let before = crate::pci_power::dpc_status(port);
    let gpu = rd(o.gpu, 0);
    let after = crate::pci_power::dpc_status(port);
    serial_println!("[gpu.wake] phase={} port={} pm={:?} buses={:08x} link={:x?} gpu={}",
        phase, o.port, pm_state(o.port), rd(o.port, 0x18), link, (gpu as u16 != 0xffff) as u8);
    if let Some(link) = link.filter(|&value| value != 0xffff) {
        serial_println!("[gpu.wake.link] phase={} dll_active={} training={} speed_code={} lanes={}",
            phase, (link >> 13) & 1, (link >> 11) & 1, link & 0xf, (link >> 4) & 0x3f);
    }
    serial_println!("[gpu.wake.bridge] phase={} secondary_status={:04x} bridge_control={:04x} root_control_cap={:08x?}",
        phase, rd(o.port, 0x1c) >> 16, rd(o.port, 0x3c) >> 16, root_control);
    if let (Some((before_status, before_pio)), Some((after_status, after_pio))) = (before, after) {
        serial_println!("[gpu.wake.dpc] phase={} status={:04x}->{:04x} pio={:08x}->{:08x} config_errors_new={:x}",
            phase, before_status, after_status, before_pio, after_pio, (after_pio & !before_pio) & 7);
    }
    config_trace(o.port, phase, rd(o.port, 0));
    for (function, _) in &o.saved {
        let legacy = if *function == o.gpu { gpu } else { rd(*function, 0) };
        config_trace(*function, phase, legacy);
    }
}

/// Back to D0 with the configuration restored, once the ACPI service has turned the
/// power resources back on. False if it does not come back.
fn power_on(o: &mut Off) -> bool {
    wake_port_trace(o, "after_aml");
    if o.port_d3 {
        if let Some(h) = o.port_saved.as_ref() { set_pm_state(o.port, 0); stall_us(10_000); restore(o.port, h); }
        o.port_d3 = false;
        wake_port_trace(o, "port_restored");
    }
    // Wait for the original identity of every function. PCIe may return a
    // temporary CRS vendor ID (0x0001), and siblings can become ready later.
    let all_ready = || !o.saved.is_empty() && o.saved.iter().all(|(f, h)| same_function(*f, h));
    let mut waited = 0;
    while !all_ready() && waited < 1_000 { stall_us(1_000); waited += 1; }
    if !all_ready() { wake_port_trace(o, "no_answer"); serial_println!("[gpu.power] at={} action=on ok=0 reason=no_answer", o.gpu); return false; }
    for (f, h) in &o.saved {
        set_pm_state(*f, 0);
        stall_us(10_000);
        restore(*f, h);
    }
    let restored = !o.saved.is_empty() && o.saved.iter().all(|(f, h)|
        same_function(*f, h) && pm_state(*f).map_or(true, |s| s == 0) && bars_restored(*f, h));
    if !restored {
        park_saved(o);
        serial_println!("[gpu.power] at={} action=on ok=0 reason=restore_failed", o.gpu);
        return false;
    }
    o.on = true;
    // same_function checked every ID against this saved header after restore.
    for (function, header) in &o.saved {
        serial_println!("[gpu.wake.identity] at={} id={:04x}:{:04x}", function, header[0] as u16, header[0] >> 16);
    }
    serial_println!("[gpu.power] at={} action=on ok=1 cold={} waited_ms={}", o.gpu, o.cold as u8, waited);
    true
}

/// The power group (index in the `FW_DGPU` list) a function on `bus` belongs to, and
/// whether it is powered now.
pub fn group(bus: u8) -> Option<(u8, bool)> {
    OFF.lock().iter().enumerate().find(|(_, o)| o.gpu.bus == bus).map(|(i, o)| (i as u8, o.on))
}

fn pack(b: Bdf) -> u64 { w::bdf(b.bus, b.dev, b.func) as u64 }

fn quarantined_gpu_dma_quiet() -> bool {
    let Ok(dma) = crate::iommu::observe_gpu_dma_custody(sex_iommu::Bdf::new(1, 0, 0)) else { return false };
    dma.requester_count == 1 && dma.pool_intact && dma.loans == 0 && dma.stuck_pages == 0
        && dma.faults == 0 && dma.page_zero_reads == 0 && dma.overflows == 0 && !dma.pending_fault
}

fn crash_power_cut_qualified(o: &Off) -> bool {
    use sex_pdx::nvidia_gpu::GPU_PD;
    if !o.recovery_only || (o.gpu.bus, o.gpu.dev, o.gpu.func, o.vendor, o.device)
        != (1, 0, 0, 0x10de, 0x24dd)
        || !o.port_alone || !crate::service_restart::gpu_crash_power_cut_ready()
    { return false; }
    let Some(pd) = crate::ipc::DOMAIN_REGISTRY.get(GPU_PD) else { return false };
    let Ok(gpu) = crate::pci_command::observe_gpu_quiesce(pd) else { return false };
    if !gpu.contained || gpu.transaction_pending
        || (gpu.bus, gpu.device, gpu.function) != (1, 0, 0)
    { return false; }
    let Ok((1, 0, 1, sibling)) = crate::pci_command::observe_gpu_sibling(pd) else { return false };
    if sibling.bus_master || sibling.transactions_pending != Some(false) { return false; }
    quarantined_gpu_dma_quiet()
}

/// Snapshot the quarantined function group around the guarded BAR0 reads.
fn survivor_custody() -> Result<(
    crate::gpu_sibling_receipt::SiblingPciReceipt,
    crate::gpu_survivor_readback::Dma,
), &'static str> {
    if !crate::service_restart::gpu_crash_power_cut_ready() {
        return Err("quarantine_not_held");
    }
    let pd = crate::ipc::DOMAIN_REGISTRY.get(sex_pdx::nvidia_gpu::GPU_PD)
        .ok_or("missing_gpu_domain")?;
    let (bus, dev, func, sibling) = crate::pci_command::observe_gpu_sibling(pd)?;
    if (bus, dev, func) != (1, 0, 1) || !sibling.quiet_in_d0() {
        return Err("sibling_not_quiet_after_wake");
    }
    let dma = crate::iommu::observe_gpu_dma_custody(sex_iommu::Bdf::new(1, 0, 0))?;
    Ok((sibling, crate::gpu_survivor_readback::Dma {
        did: dma.did, requester_count: dma.requester_count,
        pool_base: dma.pool_base, pool_bytes: dma.pool_bytes,
        pool_intact: dma.pool_intact, loans: dma.loans, stuck_pages: dma.stuck_pages,
        faults: dma.faults, page_zero_reads: dma.page_zero_reads,
        overflows: dma.overflows, pending_fault: dma.pending_fault,
    }))
}

/// `FW_DGPU`, for the ACPI service (FIRMWARE right).
pub fn firmware_op(arg: u64, arg2: u64, arg3: u64) -> [u64; 5] {
    let (op, index) = (arg & 0xFF, (arg >> 8) as usize);
    let mut list = OFF.lock();
    let Some(o) = list.get_mut(index) else { return [w::INVALID, 0, 0, 0, 0] };
    match op {
        w::DGPU_INFO => {
            let (enrolled, held) = crate::lease_handover::group_state(index as u8);
            let mut words = [0u64; 2];
            for (i, b) in o.chain.iter().take(8).enumerate() { words[i / 4] |= pack(*b) << ((i % 4) * 16); }
            [w::OK, pack(o.gpu) | (o.port_alone as u64) << 16 | (o.recovery_only as u64) << 17 | (held as u64) << 18 | (enrolled as u64) << 19 | (o.chain.len().min(8) as u64) << 20 | (o.vendor as u64) << 32,
             words[0], words[1], o.device as u64]
        }
        w::DGPU_PORT_D3 if o.port_alone && !o.on => {
            wake_port_trace(o, "before_port_d3");
            set_pm_state(o.port, 3);
            stall_us(10_000);
            o.port_d3 = true;
            [w::OK, 0, 0, 0, 0]
        }
        w::DGPU_DONE => {
            // A hidden VGA function does not prove that the whole device lost
            // power. Keep the cold generation tied to every saved function,
            // including the x17's NVIDIA HDA sibling.
            let group_gone = !o.saved.is_empty()
                && o.saved.iter().all(|(f, _)| rd(*f, 0) as u16 == u16::MAX);
            let confirmed = !o.on && arg2 > 0 && arg3 != 0 && group_gone;
            if confirmed && !o.cold { o.cold_generation = o.cold_generation.saturating_add(1); }
            o.cold = confirmed;
            [w::OK, confirmed as u64, o.cold_generation, group_gone as u64, o.saved.len() as u64]
        }
        w::DGPU_RECOVERY_WAKE_READY if o.recovery_only && !o.on && o.cold
            && o.cold_generation > 0 && crate::service_restart::gpu_crash_power_cut_ready()
            && !o.saved.is_empty()
            && o.saved.iter().all(|(f, _)| rd(*f, 0) as u16 == u16::MAX)
            && quarantined_gpu_dma_quiet() => {
            [w::OK, 1, o.cold_generation, o.saved.len() as u64, 0]
        }
        w::DGPU_RESTORE if !o.on && (!o.recovery_only
            || (o.cold && o.cold_generation > 0 && crate::service_restart::gpu_crash_power_cut_ready()
                && quarantined_gpu_dma_quiet())) => {
            let on = power_on(o);
            if on { crate::lease_handover::power_restored(index as u8); }
            if on && o.recovery_only && cfg!(feature = "diagnostic-gpu-elf-swap") {
                // The explicit cold-wake diagnostic is past quarantine and
                // verified physical power loss. Observe reset state without
                // granting an epoch or changing the old DMA custody.
                use crate::gpu_survivor_readback as survivor;
                match survivor::measure(survivor_custody, || {
                    crate::gpu_bar0_boot_adapter::observe_runtime_bar0_after_containment(
                        o.gpu.bus, o.gpu.dev, o.gpu.func,
                    )
                }) {
                    Ok((s, dma)) => {
                        serial_println!(
                            "[gpu.recovery.bar0] boot0={:#010x} wpr2_lo={:#010x} wpr2_hi={:#010x} riscv_cpuctl={:#010x} flush_low={:#010x} flush_high={:#010x} reset_verified=0 quarantine_changed=0",
                            s.boot0, s.wpr2_lo, s.wpr2_hi, s.gsp_riscv_cpuctl, s.flush_low, s.flush_high,
                        );
                        let reason = survivor::classify(survivor::Bar0 {
                            boot0: s.boot0, wpr2_hi: s.wpr2_hi, riscv_cpuctl: s.gsp_riscv_cpuctl,
                            flush_low: s.flush_low, flush_high: s.flush_high,
                        });
                        serial_println!(
                            "[gpu.recovery.survivor] result={} cold_generation={} did={} pool={:#x}+{:#x} intact={} faults={} pending={} sibling_quiet=1 reset_verified=0 dma_reusable=0",
                            reason, o.cold_generation, dma.did, dma.pool_base, dma.pool_bytes,
                            dma.pool_intact as u8, dma.faults, dma.pending_fault as u8,
                        );
                    }
                    Err(reason) => {
                        serial_println!(
                            "[gpu.recovery.survivor] unavailable={} cold_generation={} reset_verified=0 dma_reusable=0",
                            reason, o.cold_generation,
                        );
                    }
                }
            }
            [w::OK, on as u64, on as u64, 0, 0]
        }
        // Admission for a power cut: refused while a driver holds a lease behind it.
        w::DGPU_PREPARE if o.on && (!o.recovery_only || crash_power_cut_qualified(o)) => {
            if !crate::lease_handover::power_cut(index as u8) {
                serial_println!("[gpu.power] at={} action=prepare ok=0 reason=lease_held", o.gpu);
                return [w::BUSY, 0, 0, 0, 0];
            }
            if prepare(o) { [w::OK, 0, 0, 0, 0] } else { [w::INVALID, 0, 0, 0, 0] }
        }
        _ => [w::INVALID, 0, 0, 0, 0],
    }
}
