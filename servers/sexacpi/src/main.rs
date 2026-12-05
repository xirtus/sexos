// SPDX-License-Identifier: GPL-3.0-only
//! SexACPI: the firmware's AML, run in ring 3 instead of the kernel.
//!
//! ACPI firmware describes batteries, the lid, thermal zones, CPU idle states and the
//! sleep sequence as AML byte code. Running that interpreter in the kernel puts untrusted
//! firmware (and a large parser) where PKU does not apply. Here it runs in its own domain
//! in the Senses organ. The kernel keeps the fixed hardware (S5 from the table bytes,
//! reset, the power button), so shutting down never depends on this service.
//!
//! The service holds the `Power` capability with the `FIRMWARE` right and nothing else.
//! It reads the AML tables through `FW_TABLE`, and every register access the firmware asks
//! for goes through `FW_IO`, `FW_MEM` or `FW_PCI`, where the kernel refuses RAM, its own
//! ports and PCI BARs. It reports what it found (`FW_INVENTORY`, `FW_IDLE`), publishes the
//! sensors every two seconds (`FW_SENSORS`), and runs `\_PTS` when the kernel tells it the
//! machine is about to go off.
//!
//! A firmware bug that panics the interpreter, or a method that loops on hardware that never
//! answers (each pass has a work budget), stops this service only: it reports AML as set
//! aside and parks.
#![no_std]
#![no_main]
extern crate alloc;

use acpi::aml::namespace::{AmlName, NamespaceLevelKind};
use acpi::aml::object::{Object, WrappedObject};
use acpi::aml::{AmlError, Interpreter};
use acpi::registers::FixedRegisters;
use acpi::sdt::fadt::Fadt;
use acpi::{Handle, PciAddress, PhysicalMapping};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::str::FromStr;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use sex_pdx::power as w;
use sex_laptop::dgpu_policy::{Action, Mode, Policy};
use sex_pdx::serial_println;

mod fadt_check;
#[allow(dead_code)]
mod fan_curve;
mod hotplug;
mod laptop;
#[allow(dead_code)]
mod power_governor;
#[allow(dead_code)]
mod power_profile;
#[allow(dead_code)]
mod sleep_state;
mod touchpad;
mod wmi;

// ── Memory ─────────────────────────────────────────────────────────────────

const HEAP_BYTES: usize = 3 * 1024 * 1024;
#[repr(align(4096))]
#[allow(dead_code)]
struct HeapBytes([u8; HEAP_BYTES]);
static mut HEAP: HeapBytes = HeapBytes([0; HEAP_BYTES]);
#[global_allocator]
static ALLOCATOR: linked_list_allocator::LockedHeap = linked_list_allocator::LockedHeap::empty();

/// The interpreter gets its own stack: deep firmware call chains outgrow the 64 KiB one.
const AML_STACK_BYTES: usize = 512 * 1024;
#[repr(C, align(16))]
struct AmlStack([u8; AML_STACK_BYTES]);
static mut AML_STACK: AmlStack = AmlStack([0; AML_STACK_BYTES]);

core::arch::global_asm!(r#"
.global sexacpi_on_stack
sexacpi_on_stack:
    push rbp
    mov rbp, rsp
    mov rsp, rdx
    mov rax, rdi
    mov rdi, rsi
    call rax
    mov rsp, rbp
    pop rbp
    ret
"#);
extern "C" { fn sexacpi_on_stack(f: extern "C" fn(*mut u8), arg: *mut u8, stack_top: u64); }

/// Runs `f` on the AML stack.
fn on_aml_stack<R, F: FnOnce() -> R>(f: F) -> R {
    struct Call<F, R> { f: Option<F>, r: Option<R> }
    extern "C" fn trampoline<F: FnOnce() -> R, R>(p: *mut u8) {
        let call = unsafe { &mut *(p as *mut Call<F, R>) };
        if let Some(f) = call.f.take() { call.r = Some(f()); }
    }
    let mut call = Call { f: Some(f), r: None };
    let top = unsafe { (core::ptr::addr_of_mut!(AML_STACK.0) as *mut u8).add(AML_STACK_BYTES) as u64 } & !15;
    unsafe { sexacpi_on_stack(trampoline::<F, R>, &mut call as *mut _ as *mut u8, top) };
    call.r.expect("AML_STACK_RETURN")
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    serial_println!("[sexacpi.aml.panic] {}", info);
    // AML is set aside for the rest of the boot; the kernel keeps S5, reset and the button.
    let _ = w::call4(w::FW_INVENTORY, 0, u64::MAX, 1);
    loop { let _ = sex_pdx::sys_wait_self_ticks(64); }
}

// ── Time ───────────────────────────────────────────────────────────────────

static TSC_PER_US: AtomicU64 = AtomicU64::new(1000);
fn rdtsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
/// Measures the TSC against the kernel's millisecond tick.
fn calibrate() {
    let start_tick = sex_pdx::get_ticks();
    let mut t = start_tick;
    while t == start_tick { core::hint::spin_loop(); t = sex_pdx::get_ticks(); }
    let (t0, c0) = (t, rdtsc());
    while sex_pdx::get_ticks() < t0 + 20 { core::hint::spin_loop(); }
    let per_us = (rdtsc() - c0) / 20_000;
    TSC_PER_US.store(per_us.clamp(100, 10_000), Ordering::Relaxed);
}
pub(crate) fn stall_us(us: u64) {
    let end = rdtsc().saturating_add(us.saturating_mul(TSC_PER_US.load(Ordering::Relaxed)));
    while rdtsc() < end { core::hint::spin_loop(); }
}

// ── Work budget ────────────────────────────────────────────────────────────

/// Work one AML pass may do: one unit per register access, one per microsecond stalled.
/// The interpreter has no loop limit, so a method waiting on hardware that never answers
/// would hang the service; running out panics instead, and AML is set aside.
static BUDGET: AtomicU64 = AtomicU64::new(u64::MAX);
/// About ten seconds of register access and stalls, `_INI` included.
const PASS_BUDGET: u64 = 10_000_000;
pub(crate) fn spend(units: u64) {
    let left = BUDGET.load(Ordering::Relaxed);
    if left == u64::MAX { return; }
    if left < units { BUDGET.store(u64::MAX, Ordering::Relaxed); panic!("AML work budget spent"); }
    BUDGET.store(left - units, Ordering::Relaxed);
}
/// Set while a call runs on `AML_STACK`: a nested `bounded` (a WMI method called from a
/// discovery pass that is already bounded) stays on the current stack and inside the outer
/// budget, since switching again would restart at the stack's top over the live frames.
static ON_AML_STACK: AtomicBool = AtomicBool::new(false);
pub(crate) fn bounded<R>(f: impl FnOnce() -> R) -> R {
    if ON_AML_STACK.load(Ordering::Relaxed) { return f(); }
    BUDGET.store(PASS_BUDGET, Ordering::Relaxed);
    ON_AML_STACK.store(true, Ordering::Relaxed);
    let r = on_aml_stack(f);
    ON_AML_STACK.store(false, Ordering::Relaxed);
    BUDGET.store(u64::MAX, Ordering::Relaxed);
    r
}

// ── Hardware, through the kernel's firmware window ────────────────────────

static DENIED: AtomicU64 = AtomicU64::new(0);
fn window(reply: [u64; 5], what: &str, at: u64) -> u64 {
    if reply[0] != w::OK {
        if DENIED.fetch_add(1, Ordering::Relaxed) < 8 { serial_println!("[sexacpi.window.refused] {}={:#x} status={:#x}", what, at, reply[0]); }
        return u64::MAX;
    }
    reply[1]
}
pub(crate) fn io(port: u16, width: u64, write: Option<u64>) -> u64 {
    spend(1);
    let arg = port as u64 | width << 16 | (write.is_some() as u64) << 24;
    window(w::call4(w::FW_IO, arg, write.unwrap_or(0), 0), "port", port as u64)
}
fn mem(address: usize, width: u64, write: Option<u64>) -> u64 {
    spend(1);
    window(w::call4(w::FW_MEM, address as u64, width | (write.is_some() as u64) << 8, write.unwrap_or(0)), "memory", address as u64)
}
fn pci(a: PciAddress, offset: u16, width: u64, write: Option<u64>) -> u64 {
    spend(1);
    let at = w::pci_address(a.segment(), a.bus(), a.device(), a.function(), offset);
    window(w::call4(w::FW_PCI, at, width | (write.is_some() as u64) << 8, write.unwrap_or(0)), "pci", at)
}

#[derive(Clone, Copy)]
struct Fw;
impl acpi::Handler for Fw {
    unsafe fn map_physical_region<T>(&self, physical_address: usize, _size: usize) -> PhysicalMapping<Self, T> {
        // Nothing here maps physical memory: tables come through FW_TABLE and registers
        // through the read/write calls below.
        panic!("map_physical_region({:#x}) has no ring-3 meaning", physical_address)
    }
    fn unmap_physical_region<T>(_region: &PhysicalMapping<Self, T>) {}
    fn read_u8(&self, a: usize) -> u8 { mem(a, 1, None) as u8 }
    fn read_u16(&self, a: usize) -> u16 { mem(a, 2, None) as u16 }
    fn read_u32(&self, a: usize) -> u32 { mem(a, 4, None) as u32 }
    fn read_u64(&self, a: usize) -> u64 { mem(a, 8, None) }
    fn write_u8(&self, a: usize, v: u8) { mem(a, 1, Some(v as u64)); }
    fn write_u16(&self, a: usize, v: u16) { mem(a, 2, Some(v as u64)); }
    fn write_u32(&self, a: usize, v: u32) { mem(a, 4, Some(v as u64)); }
    fn write_u64(&self, a: usize, v: u64) { mem(a, 8, Some(v)); }
    fn read_io_u8(&self, p: u16) -> u8 { io(p, 1, None) as u8 }
    fn read_io_u16(&self, p: u16) -> u16 { io(p, 2, None) as u16 }
    fn read_io_u32(&self, p: u16) -> u32 { io(p, 4, None) as u32 }
    fn write_io_u8(&self, p: u16, v: u8) { io(p, 1, Some(v as u64)); }
    fn write_io_u16(&self, p: u16, v: u16) { io(p, 2, Some(v as u64)); }
    fn write_io_u32(&self, p: u16, v: u32) { io(p, 4, Some(v as u64)); }
    fn read_pci_u8(&self, a: PciAddress, o: u16) -> u8 { pci(a, o, 1, None) as u8 }
    fn read_pci_u16(&self, a: PciAddress, o: u16) -> u16 { pci(a, o, 2, None) as u16 }
    fn read_pci_u32(&self, a: PciAddress, o: u16) -> u32 { pci(a, o, 4, None) as u32 }
    fn write_pci_u8(&self, a: PciAddress, o: u16, v: u8) { pci(a, o, 1, Some(v as u64)); }
    fn write_pci_u16(&self, a: PciAddress, o: u16, v: u16) { pci(a, o, 2, Some(v as u64)); }
    fn write_pci_u32(&self, a: PciAddress, o: u16, v: u32) { pci(a, o, 4, Some(v as u64)); }
    fn nanos_since_boot(&self) -> u64 { sex_pdx::get_ticks().saturating_mul(1_000_000) }
    fn stall(&self, us: u64) { let us = us.min(100_000); spend(us); stall_us(us) }
    fn sleep(&self, ms: u64) {
        let ms = ms.min(2_000);
        spend(ms * 1000);
        let end = sex_pdx::get_ticks() + ms;
        while sex_pdx::get_ticks() < end { let _ = sex_pdx::sys_wait_self_ticks((end - sex_pdx::get_ticks()).clamp(1, 64)); }
    }
    // One task runs AML; its mutexes never contend.
    fn create_mutex(&self) -> Handle { static NEXT: AtomicU64 = AtomicU64::new(1); Handle(NEXT.fetch_add(1, Ordering::Relaxed) as u32) }
    fn acquire(&self, _: Handle, _: u16) -> Result<(), AmlError> { Ok(()) }
    fn release(&self, _: Handle) {}
    fn handle_notify(&self, target: &WrappedObject, value: u64) { laptop::on_notify(target, value) }
    fn handle_fatal_error(&self, kind: u8, code: u32, arg: u64) {
        serial_println!("[sexacpi.aml.fatal] type={} code={:#x} arg={:#x}", kind, code, arg);
    }
}

// ── Tables ─────────────────────────────────────────────────────────────────

/// Table `index` (0 FADT, 1 DSDT, 2.. SSDTs) as bytes, header included.
fn table(index: u64) -> Option<(u32, Vec<u8>)> {
    let first = w::call4(w::FW_TABLE, index, 0, 0);
    if first[0] != w::OK { return None; }
    let (length, signature) = (first[1] as u32 as usize, (first[1] >> 32) as u32);
    if length > 4 * 1024 * 1024 { return None; }
    let mut bytes = Vec::with_capacity(length);
    let mut offset = 0;
    while offset < length {
        let r = if offset == 0 { first } else { w::call4(w::FW_TABLE, index, offset as u64, 0) };
        if r[0] != w::OK { return None; }
        for word in &r[2..5] { bytes.extend_from_slice(&word.to_le_bytes()); }
        offset += 24;
    }
    bytes.truncate(length);
    Some((signature, bytes))
}

fn table_signature(index: u64) -> Option<u32> {
    let r = w::call4(w::FW_TABLE, index, 0, 0);
    (r[0] == w::OK).then_some((r[1] >> 32) as u32)
}

/// The SMBIOS structure table, when the kernel found a readable one.
pub(crate) fn smbios() -> Option<Vec<u8>> {
    (2..200).take_while(|i| table_signature(*i).is_some())
        .find(|i| table_signature(*i) == Some(u32::from_le_bytes(*b"SMBI")))
        .and_then(table).map(|(_, t)| t)
}

// ── Helpers ────────────────────────────────────────────────────────────────

pub(crate) type Aml = Interpreter<Fw>;
pub(crate) fn name(path: &str) -> Option<AmlName> { AmlName::from_str(path).ok() }
pub(crate) fn int_of(o: &WrappedObject) -> Option<u64> {
    let o = o.clone().unwrap_transparent_reference();
    if let Object::Integer(v) = *o { Some(v) } else { None }
}
pub(crate) fn eval_result(aml: &Aml, path: &AmlName, method: &str, args: Vec<WrappedObject>) -> Result<Option<WrappedObject>, AmlError> {
    let Some(m) = name(method) else { return Ok(None) };
    let Ok(full) = m.resolve(path) else { return Ok(None) };
    aml.evaluate_if_present(full, args)
}
pub(crate) fn eval(aml: &Aml, path: &AmlName, method: &str, args: Vec<WrappedObject>) -> Option<WrappedObject> {
    eval_result(aml, path, method, args).ok().flatten()
}
pub(crate) fn eval_int(aml: &Aml, path: &AmlName, method: &str) -> Option<u64> { eval(aml, path, method, Vec::new()).and_then(|o| int_of(&o)) }
fn id_string(o: &WrappedObject) -> Option<String> {
    match &**o {
        Object::Integer(v) => Some(String::from_utf8_lossy(&w::eisa_id(*v as u32)).into_owned()),
        Object::String(s) => Some(s.clone()),
        _ => None,
    }
}
pub(crate) fn ids_of(aml: &Aml, path: &AmlName) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(h) = eval(aml, path, "_HID", Vec::new()).and_then(|o| id_string(&o)) { ids.push(h); }
    if let Some(c) = eval(aml, path, "_CID", Vec::new()) {
        match &*c { Object::Package(items) => ids.extend(items.iter().filter_map(id_string)), _ => ids.extend(id_string(&c)) }
    }
    ids
}
fn present(aml: &Aml, path: &AmlName) -> bool { eval_int(aml, path, "_STA").map_or(true, |s| s & 1 != 0) }

#[derive(Default)]
pub(crate) struct Devices {
    pub batteries: Vec<AmlName>,
    pub ac: Vec<AmlName>,
    pub lids: Vec<AmlName>,
    pub thermal: Vec<AmlName>,
    pub processors: Vec<AmlName>,
    pub i2c_hid: Vec<AmlName>,
}

fn inventory(aml: &Aml) -> Devices {
    let mut found: Vec<(AmlName, NamespaceLevelKind)> = Vec::new();
    let mut ns = aml.namespace.lock().clone();
    let _ = ns.traverse(|path, level| {
        match level.kind {
            NamespaceLevelKind::Device | NamespaceLevelKind::Processor | NamespaceLevelKind::ThermalZone => found.push((path.clone(), level.kind)),
            _ => {}
        }
        Ok(true)
    });
    drop(ns);
    let mut d = Devices::default();
    for (path, kind) in found.into_iter().take(1024) {
        match kind {
            NamespaceLevelKind::ThermalZone => d.thermal.push(path),
            NamespaceLevelKind::Processor => d.processors.push(path),
            _ => {
                let ids = ids_of(aml, &path);
                let has = |x: &str| ids.iter().any(|i| i.eq_ignore_ascii_case(x));
                if has("ACPI0007") { d.processors.push(path.clone()); }
                if !present(aml, &path) { continue; }
                if has("PNP0C0A") { d.batteries.push(path); }
                else if has("ACPI0003") { d.ac.push(path); }
                else if has("PNP0C0D") { d.lids.push(path); }
                else if has("PNP0C50") || has("ACPI0C50") {
                    serial_println!("[sexacpi.i2c_hid] path={} ids={:?}", path, ids);
                    d.i2c_hid.push(path);
                }
            }
        }
    }
    d
}

/// Why `_CST` produced no usable MWAIT states, for `[sexacpi.idle.fallback]`.
enum CstDiag {
    NoCst,
    NotPackage,
    Filtered { entries: usize, first_space: u8, first_width: u8, first_offset: u8, first_kind: u64, first_latency: u64 },
}

/// Every `_CST` state entered with MWAIT (functional fixed hardware, Intel class),
/// as (type, exit latency in us, MWAIT hint). The kernel picks among them per idle period.
fn cstates(aml: &Aml, cpu: &AmlName) -> (Vec<(u8, u16, u32)>, Option<CstDiag>) {
    let mut out = Vec::new();
    let Some(cst) = eval(aml, cpu, "_CST", Vec::new()) else { return (out, Some(CstDiag::NoCst)); };
    let Object::Package(items) = &*cst else { return (out, Some(CstDiag::NotPackage)); };
    let mut entries = 0usize;
    let mut first = (0u8, 0u8, 0u8, 0u64, 0u64);
    for item in items.iter().skip(1) {
        let Object::Package(state) = &**item else { continue };
        if state.len() < 4 { continue; }
        let Object::Buffer(reg) = &*state[0] else { continue };
        let (Some(kind), Some(latency)) = (int_of(&state[1]), int_of(&state[2])) else { continue };
        if entries == 0 && reg.len() >= 6 { first = (reg[3], reg[4], reg[5], kind, latency); }
        entries += 1;
        // Generic register descriptor: 0x82, len(2), space, width, offset, access, address(8).
        if reg.len() < 12 || reg[0] != 0x82 || reg[3] != 0x7F || reg[4] != 1 || reg[5] != 2 { continue; }
        let hint = u32::from_le_bytes([reg[7], reg[8], reg[9], reg[10]]);
        if kind >= 2 && latency <= 1000 { out.push((kind as u8, latency as u16, hint)); }
    }
    let diag = if out.is_empty() {
        Some(CstDiag::Filtered { entries, first_space: first.0, first_width: first.1, first_offset: first.2, first_kind: first.3, first_latency: first.4 })
    } else { None };
    (out, diag)
}

// ── Discrete GPU power (D3cold) ────────────────────────────────────────────
//
// The kernel parks a discrete GPU nothing drives in D3hot at boot and lists it under
// `FW_DGPU`. Here the firmware finishes the job: the GPU's `_PS3`, then `_OFF` for the
// power resources its `_PR0`..`_PR3` name that no other device needs; then, when the GPU
// is all that is behind its root port, the port the same way. On Ampere and later laptops
// the port's resource (`\_SB.PC00.PEG1` with `_PR3 = {PG01}` and the like) is what cuts
// the power.

/// A firmware name that marks a test GPU: the gate's SSDT defines it on the GPU node, and
/// then the GPU is powered back on and off again to check the restore path. Real firmware
/// never defines it.
const GATE_NAME: &str = "SXGT";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bdf { bus: u8, dev: u8, func: u8 }
impl core::fmt::Display for Bdf {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { write!(f, "{:02x}:{:02x}.{}", self.bus, self.dev, self.func) }
}
fn unpack(v: u64) -> Bdf { Bdf { bus: (v >> 8) as u8, dev: ((v >> 3) & 31) as u8, func: (v & 7) as u8 } }
fn dgpu(op: u64, index: usize, arg2: u64, arg3: u64) -> [u64; 5] { w::call4(w::FW_DGPU, op | (index as u64) << 8, arg2, arg3) }
/// Whether a function answers configuration reads (it does not once power is cut).
fn answers(b: Bdf) -> bool {
    pci(PciAddress::new(0, b.bus, b.dev, b.func), 0, 4, None) & 0xFFFF != 0xFFFF
}

/// ACPI `_ADR` of a PCI function: device in the high word, function in the low.
fn adr_matches(adr: u64, b: Bdf) -> bool {
    (adr >> 16) as u8 == b.dev && (adr & 0xFFFF == b.func as u64 || adr & 0xFFFF == 0xFFFF)
}
/// Every ACPI device.
pub(crate) fn acpi_devices(aml: &Aml) -> Vec<AmlName> {
    let mut found = Vec::new();
    let mut ns = aml.namespace.lock().clone();
    let _ = ns.traverse(|path, level| { if matches!(level.kind, NamespaceLevelKind::Device) { found.push(path.clone()); } Ok(true) });
    found.truncate(4096);
    found
}
fn parent_is(path: &AmlName, parent: &AmlName) -> bool { path.parent().map_or(false, |p| &p == parent) }

/// The ACPI nodes for a chain of PCI functions from the root bus down (root port first).
/// Firmware (and QEMU) may describe one slot twice; the description that reaches the GPU
/// and names power resources wins.
fn nodes(aml: &Aml, all: &[AmlName], root_bus: u8, chain: &[Bdf]) -> Option<Vec<AmlName>> {
    fn walk(aml: &Aml, all: &[AmlName], at: &AmlName, chain: &[Bdf]) -> Option<Vec<AmlName>> {
        let Some((hop, rest)) = chain.split_first() else { return Some(Vec::new()) };
        let mut best: Option<Vec<AmlName>> = None;
        for p in all.iter().filter(|p| parent_is(p, at)) {
            if !eval_int(aml, p, "_ADR").map_or(false, |a| adr_matches(a, *hop)) { continue; }
            let Some(tail) = walk(aml, all, p, rest) else { continue };
            let mut path = alloc::vec![p.clone()];
            path.extend(tail);
            if path.iter().any(|n| !resources(aml, n).is_empty()) { return Some(path); }
            best.get_or_insert(path);
        }
        best
    }
    all.iter().filter(|p| {
        let ids = ids_of(aml, p);
        ids.iter().any(|i| i == "PNP0A08" || i == "PNP0A03") && eval_int(aml, p, "_BBN").unwrap_or(0) as u8 == root_bus
    }).find_map(|host| walk(aml, all, host, chain))
}

/// The power resources a device's `_PR0`..`_PR3` name, as full paths, first-listed first.
fn resources(aml: &Aml, dev: &AmlName) -> Vec<AmlName> {
    let mut out: Vec<AmlName> = Vec::new();
    for m in ["_PR0", "_PR1", "_PR2", "_PR3"] {
        let Some(list) = eval(aml, dev, m, Vec::new()) else { continue };
        let Object::Package(items) = &*list else { continue };
        for item in items.iter() {
            let Object::String(s) = &**item else { continue };
            let Ok(n) = AmlName::from_str(s) else { continue };
            let Ok((full, obj)) = aml.namespace.lock().search(&n, dev) else { continue };
            if matches!(*obj, Object::PowerResource { .. }) && !out.contains(&full) { out.push(full); }
        }
    }
    out
}
/// Resources some other device (outside `ours`) needs in D0.
fn needed_elsewhere(aml: &Aml, all: &[AmlName], ours: &[AmlName], res: &AmlName) -> bool {
    all.iter().filter(|d| !ours.iter().any(|o| *d == o || d.as_string().starts_with(&(o.as_string() + "."))))
        .any(|d| {
            let Some(list) = eval(aml, d, "_PR0", Vec::new()) else { return false };
            let Object::Package(items) = &*list else { return false };
            items.iter().any(|i| match &**i {
                Object::String(s) => AmlName::from_str(s).ok().and_then(|n| aml.namespace.lock().search(&n, d).ok()).map_or(false, |(f, _)| &f == res),
                _ => false,
            })
        })
}
fn resource_on(aml: &Aml, r: &AmlName) -> Option<bool> { eval_int(aml, r, "_STA").map(|s| s & 1 != 0) }

/// One device's ACPI part of going to D3cold: `_PS3`, then its unshared resources off.
/// Every resource it runs `_OFF` on goes into `cut`, so power-on runs `_ON` for it whatever
/// `_STA` says (Linux tracks its own reference counts the same way): on the x17 `PG00._STA`
/// still reads 1 after `_OFF`, and a power-on that trusted it never ran `_ON`.
/// Where the last failed AML evaluation stopped: " at=METHOD+PC", or "".
fn site(aml: &Aml) -> String {
    match aml.take_last_error_site() {
        Some((m, pc)) => alloc::format!(" at={}+{}", m.map_or(String::from("table"), |m| m.as_string()), pc),
        None => String::new(),
    }
}

fn acpi_off(aml: &Aml, all: &[AmlName], ours: &[AmlName], dev: &AmlName, log: &mut String, cut: &mut Vec<AmlName>) -> usize {
    use core::fmt::Write;
    match eval_result(aml, dev, "_PS3", Vec::new()) {
        Ok(Some(_)) => { let _ = write!(log, " {}._PS3", dev); }
        Ok(None) => {}
        Err(e) => { let mut m = alloc::format!("{:?}", e); m.truncate(120); let _ = write!(log, " {}._PS3=err \"{}\"", dev, m); }
    }
    let mut off = 0;
    for r in resources(aml, dev).iter().rev() {
        if needed_elsewhere(aml, all, ours, r) { let _ = write!(log, " {}=shared", r); continue; }
        if resource_on(aml, r) == Some(false) { let _ = write!(log, " {}=already_off", r); off += 1; continue; }
        let res = eval_result(aml, r, "_OFF", Vec::new());
        let sta = resource_on(aml, r);
        let sta = match sta { Some(true) => "1", Some(false) => "0", None => "none" };
        let _ = write!(log, " {}._OFF sta={} ok={}", r, sta, res.is_ok() as u8);
        // Its own line too: the x17's log viewer cuts a long steps line short, and v331
        // lost exactly this error that way.
        let err = res.as_ref().err().map(|e| { let mut m = alloc::format!("{:?}", e); m.truncate(160); m });
        let at = if err.is_some() { site(aml) } else { String::new() };
        serial_println!("[sexacpi.gpu.step] {}._OFF sta={} ok={}{} err=\"{}\"", r, sta, res.is_ok() as u8, at, err.as_deref().unwrap_or(""));
        if let Some(m) = &err { let _ = write!(log, " err=\"{}\"", m); }
        if res.is_ok() { off += 1; }
        // Even a failed `_OFF` may have cut the power half way (the x17's PGOF drives its
        // GPIOs first), so power-on runs `_ON` for every resource `_OFF` ran on.
        cut.push(r.clone());
    }
    off
}
/// One device's ACPI part of leaving D3cold: `_ON` for every resource the power-off cut
/// (and any other of its resources that reads off), then `_PS0`. Logs each step.
fn acpi_on(aml: &Aml, dev: &AmlName, cut: &[AmlName], log: &mut String) {
    use core::fmt::Write;
    let sta = |r: &AmlName| match resource_on(aml, r) { Some(true) => "1", Some(false) => "0", None => "none" };
    for r in resources(aml, dev) {
        let before = sta(&r);
        if !cut.contains(&r) && resource_on(aml, &r) == Some(true) { let _ = write!(log, " {}=on", r); continue; }
        let res = eval_result(aml, &r, "_ON", Vec::new());
        let _ = write!(log, " {}._ON ok={} sta={}>{}", r, res.is_ok() as u8, before, sta(&r));
        let err = res.as_ref().err().map(|e| { let mut m = alloc::format!("{:?}", e); m.truncate(160); m });
        let at = if err.is_some() { site(aml) } else { String::new() };
        serial_println!("[sexacpi.gpu.step] {}._ON ok={} sta={}>{}{} err=\"{}\"", r, res.is_ok() as u8, before, sta(&r), at, err.as_deref().unwrap_or(""));
        if let Some(m) = &err { let _ = write!(log, " err=\"{}\"", m); }
    }
    match eval_result(aml, dev, "_PS0", Vec::new()) {
        Ok(_) => { let _ = write!(log, " {}._PS0=ok", dev); }
        Err(e) => { let mut m = alloc::format!("{:?}", e); m.truncate(120); let _ = write!(log, " {}._PS0=err \"{}\"", dev, m); }
    }
}

/// The firmware state the x17's dGPU power methods (`PG00._ON/_OFF` -> `PGON/PGOF`) branch
/// on, and the levels of the power and reset GPIOs they drive. Read only; logged around
/// every power step so a failed step shows what the firmware saw.
const FW_NAMES: [&str; 22] = ["TDGC", "DGCX", "OSYS", "SGGP", "P1GP", "OPCE", "DGPS", "GPRF", "CTXT", "S1B1", "SCB1",
    "P1L0", "P1VI", "IVD1", "PWE1", "PWG1", "PWA1", "HRE1", "HRG1", "HRA1", "VEID", "PG00._STA"];
fn fw_state(aml: &Aml, dev: &AmlName, phase: &str) {
    use core::fmt::Write;
    let mut line = String::new();
    for n in FW_NAMES {
        match aml.read_value(n, dev) {
            Some(v) => { let _ = write!(line, " {}={:#x}", n, v); }
            None => { let _ = write!(line, " {}=none", n); }
        }
    }
    // Two lines: the x17's log viewer cuts an entry after three screen rows.
    serial_println!("[sexacpi.gpu.fw] phase={}{}", phase, line);
    line.clear();
    // \_SB.GGOV (pad) = the output level of a GPIO pad: power enable and reset.
    for (what, pad) in [("power", "PWG1"), ("reset", "HRG1")] {
        let level = aml.read_value(pad, dev).and_then(|p| {
            let ggov = AmlName::from_str("\\_SB.GGOV").ok()?;
            aml.evaluate_if_present(ggov, alloc::vec![WrappedObject::new(Object::Integer(p))]).ok().flatten()
        }).and_then(|o| int_of(&o));
        let _ = write!(line, " {}_gpio={}", what, level.map_or(String::from("none"), |v| alloc::format!("{}", v)));
    }
    serial_println!("[sexacpi.gpu.fw] phase={} gpio:{}", phase, line);
}

struct Gpu { index: usize, gpu: Bdf, label: &'static str, chain: Vec<Bdf>, port_alone: bool }

/// The ACPI half of one power-off; returns the nodes used, for a later power-on.
fn gpu_off(aml: &Aml, g: &Gpu) -> (Option<AmlName>, Option<AmlName>, bool, Vec<AmlName>) {
    let mut path = g.chain.clone();
    path.push(g.gpu);
    let port = *g.chain.last().expect("DGPU_CHAIN");
    let found = bounded(|| {
        let all = acpi_devices(aml);
        let found = nodes(aml, &all, g.chain[0].bus, &path)?;
        let gpu_node = found.last().cloned()?;
        let port_node = found.get(found.len().wrapping_sub(2)).cloned();
        let ours: Vec<AmlName> = [Some(gpu_node.clone()), if g.port_alone { port_node.clone() } else { None }].into_iter().flatten().collect();
        let (mut log, mut cut) = (String::new(), Vec::new());
        fw_state(aml, &gpu_node, "before_off");
        let mut off = acpi_off(aml, &all, &ours, &gpu_node, &mut log, &mut cut);
        if g.port_alone {
            let _ = dgpu(w::DGPU_PORT_D3, g.index, 0, 0);
            if let Some(p) = &port_node { off += acpi_off(aml, &all, &ours, p, &mut log, &mut cut); }
        }
        fw_state(aml, &gpu_node, "after_off");
        let gate = eval_int(aml, &gpu_node, GATE_NAME).unwrap_or(0) != 0;
        Some((gpu_node, port_node.filter(|_| g.port_alone), off, log, gate, cut))
    });
    let Some((gpu_node, port_node, off, log, gate, cut)) = found else {
        // No ACPI path to the power: the kernel's D3hot stays.
        let _ = dgpu(w::DGPU_DONE, g.index, 0, 0);
        serial_println!("[gpu.power] at={} name=\"{}\" action=off state=d3hot acpi=no_node resources_off=0", g.gpu, g.label);
        return (None, None, false, Vec::new());
    };
    let _ = dgpu(w::DGPU_DONE, g.index, off as u64, 1);
    let gone = !answers(g.gpu);
    let state = if gone { "d3cold" } else if off > 0 { "d3cold_requested" } else { "d3hot" };
    serial_println!("[gpu.power] at={} name=\"{}\" action=off state={} gpu_node={} port={} port_node={} resources_off={} config_gone={} steps:{}",
        g.gpu, g.label, state, gpu_node, port, port_node.as_ref().map_or(String::from("kept_on"), |p| p.as_string()), off, gone as u8, log);
    (Some(gpu_node), port_node, gate, cut)
}

/// A GPU the kernel parked at boot, with the ACPI nodes its power-off used, so it can be
/// turned back on (and off again) at run time.
pub(crate) struct Parked { g: Gpu, gpu_node: Option<AmlName>, port_node: Option<AmlName>, cut: Vec<AmlName>, on: bool, policy: Policy }

/// Every discrete GPU the kernel parked: firmware power off (and, for the gate's test
/// GPU, back on and off again).
fn power_off_gpus(aml: &Aml) -> Vec<Parked> {
    let mut parked = Vec::new();
    for index in 0..16 {
        let info = dgpu(w::DGPU_INFO, index, 0, 0);
        if info[0] != w::OK { break; }
        // DGPU_INFO bit 17 marks a driver-owned GPU enrolled for crash recovery.
        // Its firmware power methods must stay idle during boot enumeration.
        if info[1] & (1 << 17) != 0 {
            serial_println!("[gpu.power] at={} action=keep reason=driver recovery_enrolled=1", unpack(info[1] & 0xFFFF));
            continue;
        }
        let len = ((info[1] >> 20) & 15) as usize;
        if len == 0 { continue; }
        let chain = (0..len.min(8)).map(|i| unpack(info[2 + i / 4] >> ((i % 4) * 16) & 0xFFFF)).collect();
        let g = Gpu { index, gpu: unpack(info[1] & 0xFFFF), label: w::gpu_product((info[1] >> 32) as u16, info[4] as u16), chain, port_alone: (info[1] >> 16) & 1 != 0 };
        let (gpu_node, port_node, gate, cut) = gpu_off(aml, &g);
        let mut p = Parked { g, gpu_node, port_node, cut, on: false, policy: Policy::new() };
        if gate && gpu_on(aml, &mut p, "gate") {
            // The gate's GPU may carry a function whose lease changes hands: its driver
            // claims it once powered and keeps it until the kernel refuses a power cut.
            if (info[1] >> 19) & 1 != 0 {
                let (mut held, mut refused, mut prepared) = (false, false, false);
                for _ in 0..2000 {
                    held = held || (dgpu(w::DGPU_INFO, index, 0, 0)[1] >> 18) & 1 != 0;
                    if held { match dgpu(w::DGPU_PREPARE, index, 0, 0)[0] { w::BUSY => refused = true, status => { prepared = status == w::OK; break } } }
                    stall_us(10_000);
                }
                serial_println!("[sexacpi.gpu.gate] at={} lease_claimed={} cut_refused_while_held={} cut_after_release={}", p.g.gpu, held as u8, refused as u8, prepared as u8);
                if prepared { let (gpu_node, port_node, _, cut) = gpu_off(aml, &p.g); (p.gpu_node, p.port_node, p.cut, p.on) = (gpu_node, port_node, cut, false); }
            }
            gpu_park(aml, &mut p, "gate");
        }
        parked.push(p);
    }
    parked
}

fn cfg(b: Bdf, offset: u16, width: u64, write: Option<u64>) -> u64 { pci(PciAddress::new(0, b.bus, b.dev, b.func), offset, width, write) }
/// The PCI Express capability's offset.
fn pcie_cap(b: Bdf) -> Option<u16> {
    let mut at = cfg(b, 0x34, 1, None) as u16 & 0xFC;
    for _ in 0..48 {
        if at < 0x40 || at > 0xFC { return None; }
        let v = cfg(b, at, 2, None);
        if v & 0xFF == 0x10 { return Some(at); }
        at = (v >> 8) as u16 & 0xFC;
    }
    None
}
/// The root port's link, for the power-on record: (PM control/status, link control, link
/// status). Link status bit 13 = data link layer active, bit 11 = training.
fn port_link(port: Bdf) -> (u64, u64, u64) {
    let pm = { let mut at = cfg(port, 0x34, 1, None) as u16 & 0xFC; let mut pm = u64::MAX;
        for _ in 0..48 { if at < 0x40 || at > 0xFC { break; } let v = cfg(port, at, 2, None); if v & 0xFF == 1 { pm = cfg(port, at + 4, 2, None); break; } at = (v >> 8) as u16 & 0xFC; } pm };
    match pcie_cap(port) { Some(c) => (pm, cfg(port, c + 0x10, 2, None), cfg(port, c + 0x12, 2, None)), None => (pm, u64::MAX, u64::MAX) }
}

/// Power back on: firmware `_ON` (port first), then the kernel restores the headers.
fn gpu_on(aml: &Aml, p: &mut Parked, why: &str) -> bool {
    if p.on { serial_println!("[sexacpi.gpu] at={} action=on ok=1 already=1 by={}", p.g.gpu, why); return true; }
    let port = *p.g.chain.last().expect("DGPU_CHAIN");
    let mut log = String::new();
    bounded(|| {
        if let Some(n) = &p.gpu_node { fw_state(aml, n, "before_on"); }
        if let Some(n) = &p.port_node { acpi_on(aml, n, &p.cut, &mut log); }
        if let Some(n) = &p.gpu_node { acpi_on(aml, n, &p.cut, &mut log); }
        if let Some(n) = &p.gpu_node { fw_state(aml, n, "after_on"); }
    });
    let (pm, ctl, sta) = port_link(port);
    serial_println!("[sexacpi.gpu.on] at={} port={} pm={:#x} lnkctl={:#x} lnksta={:#x} steps:{}", p.g.gpu, port, pm, ctl, sta, log);
    let mut r = dgpu(w::DGPU_RESTORE, p.g.index, 0, 0);
    if !(r[0] == w::OK && r[1] != 0) {
        // Some firmware's `_OFF` sets Link Disable on the root port and only its `_ON`
        // clears it. If the link is still disabled, clear it, retrain, and try once more.
        let (pm, ctl, sta) = port_link(port);
        let cap = pcie_cap(port);
        let disabled = ctl != u64::MAX && ctl & 0x10 != 0;
        if let (true, Some(c)) = (disabled, cap) {
            cfg(port, c + 0x10, 2, Some((ctl & !0x10) | 0x20));
            stall_us(100_000);
            r = dgpu(w::DGPU_RESTORE, p.g.index, 0, 0);
        }
        let (_, ctl2, sta2) = port_link(port);
        serial_println!("[sexacpi.gpu.on.retry] at={} port={} pm={:#x} lnkctl={:#x} lnksta={:#x} link_disabled={} retried={} after_lnkctl={:#x} after_lnksta={:#x} ok={}",
            p.g.gpu, port, pm, ctl, sta, disabled as u8, (disabled && cap.is_some()) as u8, ctl2, sta2, (r[0] == w::OK && r[1] != 0) as u8);
    }
    p.on = r[0] == w::OK && r[1] != 0;
    let restored = p.on && r[2] != 0;
    if p.on { wake_driver(p.g.gpu, r[3]); }
    serial_println!("[gpu.power.cycle] at={} on={} restored={}", p.g.gpu, p.on as u8, restored as u8);
    serial_println!("[sexacpi.gpu] at={} name=\"{}\" action=on ok={} restored={} answers={} by={}", p.g.gpu, p.g.label,
        p.on as u8, restored as u8, answers(p.g.gpu) as u8, why);
    // The power came on but the GPU never answered: cut it again, so it is not left
    // powered with nothing able to turn it off.
    if !p.on { let (gpu_node, port_node, _, cut) = gpu_off(aml, &p.g); p.gpu_node = gpu_node; p.port_node = port_node; p.cut = cut; }
    p.on
}

/// Hybrid graphics: the GPU is powered at `generation`; its driver, waiting dormant, takes
/// the lease now. No route (no NVIDIA driver in this boot entry): nothing to wake.
fn wake_driver(gpu: Bdf, generation: u64) {
    use sex_pdx::nvidia_gpu as nv;
    if generation == 0 { return; }
    let answer = sex_pdx::pdx_call_checked(nv::ACPI_SLOT, nv::WAKE_OP, nv::WAKE_VERSION, generation, 0);
    serial_println!("[sexacpi.gpu.wake] at={} generation={} answer={:?}", gpu, generation, answer);
}

/// Back to D3cold the way boot does it.
fn gpu_park(aml: &Aml, p: &mut Parked, why: &str) {
    if !p.on { serial_println!("[sexacpi.gpu] at={} action=off ok=1 already=1 by={}", p.g.gpu, why); return; }
    let ok = dgpu(w::DGPU_PREPARE, p.g.index, 0, 0)[0] == w::OK;
    if ok { let (gpu_node, port_node, _, cut) = gpu_off(aml, &p.g); p.gpu_node = gpu_node; p.port_node = port_node; p.cut = cut; p.on = false; }
    serial_println!("[sexacpi.gpu] at={} name=\"{}\" action=off ok={} answers={} by={}", p.g.gpu, p.g.label, ok as u8, answers(p.g.gpu) as u8, why);
}

/// `CTL_DGPU` from the desktop (Spindle's `gpu nvidia auto|on|off|aml`): the mode the
/// broker follows, or the firmware dump.
pub(crate) fn dgpu_control(aml: &Aml, parked: &mut [Parked], value: u8) {
    let (mode, index) = (value & 3, (value >> 2) as usize);
    if mode == w::DGPU_AML {
        if let Some(p) = parked.first() { dump_power_aml(aml, p, index); }
        return;
    }
    let Some(p) = parked.iter_mut().find(|p| p.g.index == index) else {
        serial_println!("[sexacpi.gpu] index={} mode={} ok=0 reason=not_parked_at_boot", index, mode);
        return;
    };
    let now = sex_pdx::get_ticks();
    let m = match mode {
        w::DGPU_ON => Mode::On,
        w::DGPU_OFF => Mode::Off,
        w::DGPU_AUTO => Mode::Auto,
        // `aml`: index bits carry the page of the dump instead (one discrete GPU).
        _ => { return; }
    };
    p.policy.set_mode(m, now);
    serial_println!("[sexacpi.gpu.policy] at={} mode={:?} by=desktop", p.g.gpu, m);
    drive(aml, p, now);
}
/// `CTL_DGPU_USE`: a reporter's absolute count of one kind of use.
pub(crate) fn dgpu_use(aml: &Aml, parked: &mut [Parked], value: u8) {
    let (what, count) = sex_laptop::dgpu_policy::decode_use(value);
    let now = sex_pdx::get_ticks();
    // One discrete GPU per laptop: uses go to the first parked one.
    let Some(p) = parked.first_mut() else { return };
    if p.policy.uses[what as usize] != count {
        serial_println!("[sexacpi.gpu.use] at={} what={:?} count={}", p.g.gpu, what, count);
    }
    p.policy.report(what, count, now);
    drive(aml, p, now);
}
/// Runs the broker until it has nothing more to do now (called after each request and on
/// the service's timer).
pub(crate) fn drive(aml: &Aml, p: &mut Parked, now: u64) {
    for _ in 0..6 {
        let Some(action) = p.policy.next(now) else { return };
        serial_println!("[sexacpi.gpu.policy] at={} action={:?} mode={:?} uses={:?}", p.g.gpu, action, p.policy.mode, p.policy.uses);
        match action {
            Action::Wake => { let ok = gpu_on(aml, p, "broker"); p.policy.woke(ok, sex_pdx::get_ticks()); }
            Action::Park => { gpu_park(aml, p, "broker"); p.policy.parked(sex_pdx::get_ticks()); }
            // The driver half (stage 3: sexgpu-nv claims a powered GPU and gives it back)
            // and the kernel's lease revoke (stage 1) are not wired yet: the record says
            // what would be asked.
            Action::Start | Action::Release | Action::Revoke => {}
        }
    }
}
/// Every discrete GPU the broker runs, on the service's timer.
pub(crate) fn drive_all(aml: &Aml, parked: &mut [Parked]) {
    let now = sex_pdx::get_ticks();
    for p in parked.iter_mut() { drive(aml, p, now); }
}

/// One namespace object, for the firmware dump: kind and what it reads or writes.
fn describe(o: &Object) -> String {
    use acpi::aml::object::FieldUnitKind as K;
    let mut d = match o {
        Object::FieldUnit(f) => {
            let region = match &f.kind { K::Normal { region } | K::Bank { region, .. } => alloc::format!("{}", **region), K::Index { .. } => String::from("index_field") };
            alloc::format!("FieldUnit bit={} len={} flags={:#x} region={}", f.bit_index, f.bit_length, f.flags.0, region)
        }
        other => alloc::format!("{}", other),
    };
    d.truncate(240);
    d
}
/// 4-character name segments (and dual names) a method's bytecode mentions.
fn names_in(code: &[u8]) -> Vec<String> {
    let seg = |b: &[u8]| b.len() >= 4 && (b[0].is_ascii_uppercase() || b[0] == b'_') && b[1..4].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_');
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 4 <= code.len() {
        if code[i] == 0x2E && i + 9 <= code.len() && seg(&code[i + 1..]) && seg(&code[i + 5..]) {
            let root = i > 0 && code[i - 1] == b'\\';
            let n = alloc::format!("{}{}.{}", if root { "\\" } else { "" }, String::from_utf8_lossy(&code[i + 1..i + 5]), String::from_utf8_lossy(&code[i + 5..i + 9]));
            if !out.contains(&n) { out.push(n); }
            i += 9;
            continue;
        }
        if seg(&code[i..]) {
            let root = i > 0 && code[i - 1] == b'\\';
            let n = alloc::format!("{}{}", if root { "\\" } else { "" }, String::from_utf8_lossy(&code[i..i + 4]));
            if !out.contains(&n) { out.push(n); }
            i += 4;
            continue;
        }
        i += 1;
    }
    out
}

/// `gpu nvidia aml`: the bytecode of the firmware methods the GPU's power uses, and of
/// every method, field and region they name (two levels down), for a power path that
/// does not come back. Lines `[sexacpi.gpu.aml] name= kind=` then `name= at= hex=`.
/// The serial log keeps its first 512 KiB and newest 64 KiB, so the dump comes in pages
/// of `PAGE_LINES` (about 50 KiB): `gpu nvidia aml 0`, `1`, ..., each read back at once.
const PAGE_LINES: usize = 250;
/// Pages from `HELPER_PAGES` on dump the GPIO/clock helpers the x17's `PGON`/`PGOF` call
/// (defined in other tables, so the first dump stopped short of them), three calls deep.
const HELPER_PAGES: usize = 32;
const HELPERS: [&str; 7] = ["SGPO", "SGPI", "SPCO", "RTDS", "DIWK", "SAVR", "RTEN"];
fn dump_power_aml(aml: &Aml, p: &Parked, page: usize) {
    use core::fmt::Write;
    let mut todo: Vec<(AmlName, u8)> = Vec::new();
    let (helpers, page) = if page >= HELPER_PAGES { (true, page - HELPER_PAGES) } else { (false, page) };
    let max_depth = if helpers { 3 } else { 2 };
    if helpers {
        let pc00 = AmlName::from_str("\\_SB.PC00").unwrap_or_else(|_| AmlName::root());
        for h in HELPERS {
            let Ok(rel) = AmlName::from_str(h) else { continue };
            match aml.namespace.lock().search(&rel, &pc00) {
                Ok((full, _)) => todo.push((full, 0)),
                Err(_) => serial_println!("[sexacpi.gpu.aml] helper={} absent=1", h),
            }
        }
    }
    for node in [&p.port_node, &p.gpu_node].into_iter().flatten().filter(|_| !helpers) {
        for m in ["_PS0", "_PS3", "_PR0", "_PR3", "_STA", "_S0W", "_DSM", "_PRW"] {
            if let Ok(n) = AmlName::from_str(&alloc::format!("{}.{}", node.as_string(), m)) { todo.push((n, 0)); }
        }
    }
    let res: Vec<AmlName> = bounded(|| [&p.port_node, &p.gpu_node].into_iter().flatten().flat_map(|n| resources(aml, n)).collect());
    for r in res.iter().filter(|_| !helpers) { for m in ["_ON", "_OFF", "_STA"] { if let Ok(n) = AmlName::from_str(&alloc::format!("{}.{}", r.as_string(), m)) { todo.push((n, 0)); } } }
    let mut seen: Vec<AmlName> = Vec::new();
    let mut lines = 0usize;
    let (first, end) = (page * PAGE_LINES, (page + 1) * PAGE_LINES);
    // Every line is numbered; only this page's lines are written.
    macro_rules! out { ($($t:tt)*) => {{ if (first..end).contains(&lines) { serial_println!($($t)*); } lines += 1; }} }
    while let Some((n, depth)) = (!todo.is_empty()).then(|| todo.remove(0)) {
        if seen.contains(&n) || seen.len() >= 160 || lines >= 4000 { continue; }
        seen.push(n.clone());
        let got = aml.namespace.lock().get(n.clone()).ok();
        let Some(o) = got else { out!("[sexacpi.gpu.aml] n={} name={} absent=1", lines, n); continue };
        let (kind, code) = match &*o {
            Object::Method { code, flags } => (alloc::format!("Method args={} serialized={}", flags.arg_count(), (flags.0 >> 3) & 1), Some(code.clone())),
            other => (describe(other), None),
        };
        out!("[sexacpi.gpu.aml] n={} name={} depth={} kind=\"{}\" len={}", lines, n, depth, kind, code.as_ref().map_or(0, |c| c.len()));
        let Some(code) = code else { continue };
        for (i, chunk) in code.chunks(64).enumerate().take(48) {
            let mut hex = String::new();
            for b in chunk { let _ = write!(hex, "{:02x}", b); }
            out!("[sexacpi.gpu.aml] n={} name={} at={} hex={}", lines, n, i * 64, hex);
        }
        if depth >= max_depth { continue; }
        let scope = n.parent().unwrap_or_else(|_| AmlName::root());
        for word in names_in(&code) {
            let Ok(rel) = AmlName::from_str(&word) else { continue };
            if let Ok((full, _)) = aml.namespace.lock().search(&rel, &scope) {
                if !seen.contains(&full) { todo.push((full, depth + 1)); }
            }
        }
    }
    serial_println!("[sexacpi.gpu.aml] page={} of={} objects={} lines={} helpers={}", page, lines.div_ceil(PAGE_LINES), seen.len(), lines, helpers as u8);
}

// ── Bring-up ───────────────────────────────────────────────────────────────

fn load() -> Option<&'static Aml> {
    let (sig, fadt_bytes) = table(0)?;
    if sig != u32::from_le_bytes(*b"FACP") { return None; }
    let mut raw = [0u8; core::mem::size_of::<Fadt>()];
    let n = raw.len().min(fadt_bytes.len());
    raw[..n].copy_from_slice(&fadt_bytes[..n]);
    let fadt: Fadt = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const Fadt) };
    if let Some(block) = fadt_check::pm1_not_io(&fadt) {
        serial_println!("[sexacpi.fadt.refused] block={} reason=not_io_space", block);
        return None;
    }
    let registers = FixedRegisters::new(&fadt, Fw).ok()?;
    let (sig, dsdt) = table(1)?;
    if sig != u32::from_le_bytes(*b"DSDT") || dsdt.len() < 36 { return None; }
    let aml: &'static Aml = Box::leak(Box::new(Interpreter::new(Fw, dsdt[8], Arc::new(registers), None)));
    // The interpreter keeps pointers into each table's byte stream: they live for good.
    let mut streams: Vec<&'static [u8]> = Vec::new();
    streams.push(Box::leak(dsdt.into_boxed_slice()));
    let mut index = 2;
    while let Some(sig) = table_signature(index) {
        // Only SSDTs are read whole here; the SMBIOS table ("SMBI") is read by `smbios`.
        if sig == u32::from_le_bytes(*b"SSDT") {
            if let Some((_, ssdt)) = table(index).filter(|(_, t)| t.len() >= 36) { streams.push(Box::leak(ssdt.into_boxed_slice())); }
        }
        index += 1;
    }
    let tables = streams.len();
    let mut loaded = 0;
    for (i, stream) in streams.into_iter().enumerate() {
        match bounded(|| aml.load_table(&stream[36..])) {
            Ok(()) => loaded += 1,
            Err(e) => {
                // ACPI SDT header bytes 16..24 hold the 8-byte OEM Table ID.
                let oem = core::str::from_utf8(&stream[16..24]).unwrap_or("?").trim_end_matches(['\0', ' ']);
                serial_println!("[sexacpi.table.err] index={} oem={} len={} err={:?}", i, oem, stream.len(), e);
            }
        }
    }
    serial_println!("[sexacpi.tables] loaded={} of={}", loaded, tables);
    (loaded > 0).then_some(aml)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe { ALLOCATOR.lock().init(core::ptr::addr_of_mut!(HEAP) as *mut u8, HEAP_BYTES); }
    serial_println!("[sexacpi.start] ring=3 aml_in_kernel=0");
    calibrate();
    // PCIe hot-plug needs no AML: it starts before the tables and runs without them.
    let mut plug = hotplug::Hotplug::start();
    let Some(aml) = load() else {
        serial_println!("[sexacpi.ready] aml=0 reason=no_tables");
        let _ = w::call4(w::FW_INVENTORY, 0, u64::MAX, 1);
        loop {
            if let Some(p) = plug.as_mut() { p.tick(sex_pdx::get_ticks()); }
            let _ = sex_pdx::sys_wait_self_ticks(64);
        }
    };
    let (devices, s5, cstate, cst_diag, ec, mut light) = bounded(|| {
        // The embedded controller first: `_INI` and `_REG` may already read it.
        let ec = laptop::ec_install(aml, &acpi_devices(aml));
        // Interrupts go through the APIC: tell the firmware before _INI runs.
        if let Some(pic) = name("\\_PIC") { let _ = aml.evaluate_if_present(pic, alloc::vec![WrappedObject::new(Object::Integer(1))]); }
        aml.initialize_namespace();
        if let Some(dev) = &ec { laptop::ec_connect(aml, dev); }
        let mut s5 = u64::MAX;
        if let Some(o) = eval(aml, &AmlName::root(), "\\_S5", Vec::new()) {
            if let Object::Package(items) = &*o {
                if let (Some(a), Some(b)) = (items.first().and_then(int_of), items.get(1).and_then(int_of)) { s5 = (a & 7) | (b & 7) << 8; }
            }
        }
        let devices = inventory(aml);
        let (cstate, cst_diag) = match devices.processors.first() {
            Some(cpu) => cstates(aml, cpu),
            None => (Vec::new(), None),
        };
        let light = laptop::Backlight::find(aml, &acpi_devices(aml));
        (devices, s5, cstate, cst_diag, ec, light)
    });
    let counts = devices.batteries.len().min(255) as u64 | (devices.lids.len().min(255) as u64) << 8
        | (devices.thermal.len().min(255) as u64) << 16 | (devices.i2c_hid.len().min(255) as u64) << 24 | 1 << 32;
    let _ = w::call4(w::FW_INVENTORY, counts, s5, 0);
    let mut last_idle_err = w::OK;
    let idle = cstate.iter().fold(u64::MAX, |any, &(kind, latency, hint)| {
        let r = w::call4(w::FW_IDLE, kind as u64 | (latency as u64) << 8 | (hint as u64) << 32, 0, 0)[0];
        if r == w::OK { r } else { last_idle_err = r; any }
    });
    if idle != w::OK {
        if devices.processors.is_empty() {
            serial_println!("[sexacpi.idle.fallback] idle=hlt reason=no_processors");
        } else if cstate.is_empty() {
            let cpu = &devices.processors[0];
            match cst_diag {
                Some(CstDiag::NoCst) | None => serial_println!("[sexacpi.idle.fallback] idle=hlt reason=no_cst cpu={}", cpu),
                Some(CstDiag::NotPackage) => serial_println!("[sexacpi.idle.fallback] idle=hlt reason=cst_not_package cpu={}", cpu),
                Some(CstDiag::Filtered { entries, first_space, first_width, first_offset, first_kind, first_latency }) => {
                    serial_println!("[sexacpi.idle.fallback] idle=hlt reason=cst_filtered cpu={} entries={} first_space={:#x} first_width={} first_offset={} first_kind={} first_latency={}",
                        cpu, entries, first_space, first_width, first_offset, first_kind, first_latency);
                }
            }
        } else {
            serial_println!("[sexacpi.idle.fallback] idle=hlt reason=fw_idle_rejected states={} err={:#x}", cstate.len(), last_idle_err);
        }
    }
    serial_println!("[sexacpi.ready] aml=1 batteries={} ac={} lids={} thermal={} processors={} i2c_hid={} s5={:#x} idle={} ec={} backlight={}",
        devices.batteries.len(), devices.ac.len(), devices.lids.len(), devices.thermal.len(), devices.processors.len(), devices.i2c_hid.len(),
        s5, if idle == w::OK { "mwait" } else { "hlt" }, ec.is_some() as u8, light.output.is_some() as u8);

    let mut parked_gpus = power_off_gpus(aml);
    let mut touchpads = bounded(|| touchpad::find(aml, &devices.i2c_hid));
    // Vendor extras over WMI: Alienware fans and thermal profiles, Dell hotkeys and
    // battery charge modes (tokens from the SMBIOS table).
    let smbios_table = smbios();
    let (mut awcc, hotkeys, mut charge) = bounded(|| {
        let wmi_devices = wmi::find(aml, &acpi_devices(aml));
        let charge = wmi::Charging::find(aml, &wmi_devices, smbios_table.as_deref());
        (wmi::Awcc::find(aml, &wmi_devices), wmi::Hotkeys::find(&wmi_devices), charge)
    });
    serial_println!("[sexacpi.vendor] awcc={} hotkeys={} charge={} smbios={}", awcc.is_some() as u8, hotkeys.is_some() as u8,
        charge.is_some() as u8, smbios_table.as_ref().map_or(0, |t| t.len()));

    let mut next_read = 0u64;
    let mut last = w::Sensors::default();
    let mut mic_mute_events = 0u8;
    loop {
        while let Some(msg) = sex_pdx::pdx_try_listen_raw(0) {
            if msg.type_id == w::OP_PREPARE && msg.caller_pd == 0 {
                // \_PTS(5) lets the firmware prepare for off (Files flushes meanwhile).
                if msg.arg0 == w::OFF {
                    let ok = bounded(|| name("\\_PTS").map_or(false, |p| aml.evaluate_if_present(p, alloc::vec![WrappedObject::new(Object::Integer(5))]).is_ok()));
                    serial_println!("[sexacpi.pts] state=5 ok={}", ok as u8);
                }
            }
        }
        if !touchpads.is_empty() { touchpad::send(&mut touchpads); }
        // Firmware events: EC queries run `_Qxx`, which notify devices.
        if let Some(dev) = &ec { laptop::ec_events(aml, dev); }
        let mut refresh = laptop::controls(aml, &mut light, &mut awcc, &mut charge, &mut parked_gpus);
        drive_all(aml, &mut parked_gpus);
        for event in laptop::notifications(aml, &devices, &light, hotkeys.as_ref()) {
            match event {
                laptop::Event::Brightness(up) => {
                    // Through Input to Shell, which steps the GPU's own backlight and ACPI's
                    // (on Intel, `_BCM` alone only asks a graphics driver). ACPI's alone
                    // when Input does not take it.
                    let usage = if up { 0xEE } else { 0xED };
                    let (status, _) = sex_pdx::pdx_call(sex_pdx::touchpad::ROUTE_SLOT, sex_pdx::touchpad::OP_HOTKEY, usage, 0, 0);
                    serial_println!("[sexacpi.hotkey.brightness] up={} input_status={}", up as u8, status);
                    if status != 0 { light.step(aml, up, "key"); }
                    refresh = true;
                }
                laptop::Event::GModeToggle => {
                    if let Some(a) = awcc.as_mut() {
                        let next = match a.last.profile.and_then(sex_laptop::awcc::kind) {
                            Some(sex_laptop::awcc::Kind::GMode) => sex_laptop::awcc::Kind::Balanced,
                            _ => sex_laptop::awcc::Kind::GMode,
                        };
                        a.set_kind(aml, next);
                        refresh = true;
                    }
                }
                laptop::Event::MicMute => {
                    mic_mute_events = mic_mute_events.wrapping_add(1);
                    refresh = true;
                }
                laptop::Event::Refresh => refresh = true,
                laptop::Event::None => {}
            }
        }
        let now = sex_pdx::get_ticks();
        if refresh || now >= next_read {
            let mut s = bounded(|| {
                light.refresh(aml);
                if let Some(a) = awcc.as_mut() { a.refresh(aml); }
                laptop::read(aml, &devices, &light, awcc.as_ref())
            });
            s.mic_mute_events = mic_mute_events;
            // Notifications raised while reading (firmware often notifies from _BST) wait
            // for the next pass.
            if s != last {
                serial_println!("[sexacpi.sensors] battery={} charging={} minutes={} health={} ac={} lid={} temp_dk={} crit_dk={} brightness={} critical={}",
                    s.battery_percent.map_or(-1, |v| v as i32), s.charging as u8, s.battery_minutes.map_or(-1, |v| v as i32), s.battery_health.map_or(-1, |v| v as i32),
                    s.on_ac.map_or(-1, |v| v as i32), s.lid_open.map_or(-1, |v| v as i32), s.hottest_decikelvin.map_or(0, |v| v),
                    s.critical_decikelvin.map_or(0, |v| v as u32), s.brightness.map_or(-1, |v| v as i32), (s.battery_critical || s.thermal_critical) as u8);
                last = s;
            }
            let words = s.encode();
            let _ = w::call4(w::FW_SENSORS, words[1], words[2], words[3]);
            next_read = now + 1000;
        }
        if let Some(p) = plug.as_mut() { p.tick(sex_pdx::get_ticks()); }
        let _ = sex_pdx::sys_wait_self_ticks(64);
    }
}
