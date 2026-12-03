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
use acpi::aml::op_region::OpRegion;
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
use sex_pdx::serial_println;

mod fadt_check;
mod gpu_branch_inputs;
mod laptop;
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
// AML runs on one service task. Scope the Dell GPIO receipt to PG00._ON/_OFF.
static TRACE_PG00_GPIO: AtomicBool = AtomicBool::new(false);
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
fn mem(address: usize, width: u64, write: Option<u64>, gpio_method: Option<&str>) -> u64 {
    spend(1);
    let reply = w::call4(w::FW_MEM, address as u64, width | (write.is_some() as u64) << 8, write.unwrap_or(0));
    if let Some(method) = gpio_method {
        let op = if write.is_some() { "write" } else { "read" };
        let value = write.unwrap_or(reply[1]);
        serial_println!("[gpu.gpio] method={} op={} addr={:#x} width={} value={:#x} status={:#x}",
            method, op, address, width, value, reply[0]);
    }
    window(reply, "memory", address as u64)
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
    fn read_u8(&self, a: usize) -> u8 { mem(a, 1, None, None) as u8 }
    fn read_u16(&self, a: usize) -> u16 { mem(a, 2, None, None) as u16 }
    fn read_u32(&self, a: usize) -> u32 { mem(a, 4, None, None) as u32 }
    fn read_u64(&self, a: usize) -> u64 { mem(a, 8, None, None) }
    fn write_u8(&self, a: usize, v: u8) { mem(a, 1, Some(v as u64), None); }
    fn write_u16(&self, a: usize, v: u16) { mem(a, 2, Some(v as u64), None); }
    fn write_u32(&self, a: usize, v: u32) { mem(a, 4, Some(v as u64), None); }
    fn write_u64(&self, a: usize, v: u64) { mem(a, 8, Some(v), None); }
    fn access_aml_memory(&self, region: &OpRegion, offset: usize, width: usize, write: Option<u64>) -> Result<u64, AmlError> {
        let mask = match width {
            1 => u8::MAX as u64,
            2 => u16::MAX as u64,
            4 => u32::MAX as u64,
            8 => u64::MAX,
            _ => return Err(AmlError::LibUnimplemented),
        };
        let method = if TRACE_PG00_GPIO.load(Ordering::Relaxed) {
            match region.parent_device_path.as_string().as_str() {
                r"\_SB_.GGOV" => Some("GGOV"),
                r"\_SB_.SGOV" => Some("SGOV"),
                _ => None,
            }
        } else {
            None
        };
        let value = mem(region.base as usize + offset, width as u64, write.map(|v| v & mask), method);
        Ok(value & mask)
    }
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
fn acpi_off(aml: &Aml, all: &[AmlName], ours: &[AmlName], dev: &AmlName, log: &mut String) -> usize {
    use core::fmt::Write;
    if power_method(aml, dev, "_PS3", "park") { let _ = write!(log, " {}._PS3", dev); }
    let mut off = 0;
    for r in resources(aml, dev).iter().rev() {
        if needed_elsewhere(aml, all, ours, r) { let _ = write!(log, " {}=shared", r); continue; }
        let before = resource_on(aml, r);
        serial_println!("[gpu.park] resource={} sta_before={} call_off={}", r, state_label(before), (before != Some(false)) as u8);
        if before == Some(false) { let _ = write!(log, " {}=already_off", r); off += 1; continue; }
        if r.as_string() == r"\_SB_.PC00.PEG1.PG00" { park_branch_inputs(aml); }
        power_method(aml, r, "_OFF", "park");
        let sta = resource_on(aml, r);
        serial_println!("[gpu.park] resource={} sta_after={}", r, state_label(sta));
        let _ = write!(log, " {}._OFF sta={}", r, match sta { Some(true) => "1", Some(false) => "0", None => "none" });
        if sta == Some(false) { off += 1; }
    }
    off
}
fn report_pc00_init(outcome: acpi::aml::DeviceInitOutcome) {
    use acpi::aml::DeviceInitOutcome as Init;
    let (status, error) = match outcome {
        Init::Skipped(sta) => {
            serial_println!("[gpu.park] pc00_ini=skipped sta={:#x}", sta);
            return;
        }
        Init::NotVisited => ("not_visited", None),
        Init::TraversalError(error) => ("traversal_error", Some(error)),
        Init::InvalidStatus => ("sta_invalid", None),
        Init::StatusError(error) => ("sta_error", Some(error)),
        Init::Absent => ("absent", None),
        Init::Completed => ("ok", None),
        Init::MethodError(error) => ("error", Some(error)),
    };
    let reason = match error {
        None => "none",
        Some(AmlError::UninitializedLogicalOperand { opcode, .. }) => {
            serial_println!("[gpu.park] pc00_ini={} reason=uninitialized_logical opcode_offset={:#x}", status, opcode);
            return;
        }
        Some(AmlError::ObjectDoesNotExist(_)) => "missing_object",
        Some(AmlError::InvalidOperationOnObject { .. }) => "invalid_operation",
        Some(AmlError::NoHandlerForRegionAccess(_)) => "region_handler",
        Some(AmlError::ObjectNotOfExpectedType { .. }) => "wrong_type",
        Some(AmlError::LibUnimplemented) => "unimplemented",
        Some(_) => "other",
    };
    serial_println!("[gpu.park] pc00_ini={} reason={}", status, reason);
}
fn park_branch_inputs(aml: &Aml) {
    let inputs = gpu_branch_inputs::sample(
        |path| aml.namespace.lock().get(name(path)?).ok(),
        |address, width| {
            spend(1);
            let reply = w::call4(w::FW_MEM, address, u64::from(width), 0);
            (reply[0] == w::OK).then_some(reply[1])
        },
    );
    if let Some(inputs) = inputs {
        serial_println!("[gpu.park] tdgc={} dgcx={} osys={:?} p1gp={:?} hgst={:?}",
            inputs.tdgc, inputs.dgcx, inputs.osys, inputs.p1gp, inputs.hgst);
    }
}
fn state_label(state: Option<bool>) -> &'static str {
    match state { Some(true) => "1", Some(false) => "0", None => "unknown" }
}
/// Report the result of the actual method invocation, including optional methods that
/// firmware did not define. Keep the method path on its own compact Tether line.
fn power_method(aml: &Aml, node: &AmlName, method: &str, phase: &str) -> bool {
    let before = DENIED.load(Ordering::Relaxed);
    let trace_gpio = matches!(method, "_ON" | "_OFF") && node.as_string() == r"\_SB_.PC00.PEG1.PG00";
    TRACE_PG00_GPIO.store(trace_gpio, Ordering::Relaxed);
    let result = eval_result(aml, node, method, Vec::new());
    TRACE_PG00_GPIO.store(false, Ordering::Relaxed);
    let refused = DENIED.load(Ordering::Relaxed).wrapping_sub(before);
    let outcome = match result { Ok(Some(_)) => "ok", Ok(None) => "absent", Err(_) => "error" };
    let completed = matches!(result, Ok(Some(_)));
    serial_println!("[gpu.{}] {}.{} result={} refused={}", phase, node, method, outcome, refused);
    if let Err(error) = result { power_error(aml, error, phase); }
    completed
}
fn power_error(aml: &Aml, error: AmlError, phase: &str) {
    let AmlError::UninitializedLogicalOperand { method, opcode, left, right, end } = error else {
        serial_println!("[gpu.{}] aml_error={:?}", phase, error);
        return;
    };
    serial_println!("[gpu.{}] logical_method={}", phase, method);
    serial_println!("[gpu.{}] op_at={:#x} lhs={:?}@{:#x} rhs={:?}@{:#x} end={:#x}",
        phase, opcode, left.1, left.0, right.1, right.0, end);
    let Ok(obj) = aml.namespace.lock().get(method) else { return };
    let Object::Method { code, .. } = &*obj else { return };
    // Exact offsets above remain available even when a compound operand is longer
    // than the excerpt. Include preceding instructions to help explain Local/Arg use.
    for (label, start, stop) in [("before", opcode.saturating_sub(48), opcode), ("op", opcode, left.0),
                                 ("lhs", left.0, right.0), ("rhs", right.0, end)] {
        let Some(bytes) = code.get(start..stop) else { continue };
        for (i, part) in bytes[..bytes.len().min(64)].chunks(24).enumerate() {
            use core::fmt::Write;
            let mut hex = String::new();
            for byte in part { let _ = write!(hex, "{:02x}", byte); }
            serial_println!("[gpu.{}] {}@{:#x} {}", phase, label, start + i * 24, hex);
        }
    }
}
fn acpi_on(aml: &Aml, dev: &AmlName) {
    for r in resources(aml, dev) {
        let state = resource_on(aml, &r);
        let label = state_label(state);
        serial_println!("[gpu.wake] resource={} sta={} call_on={}", r, label, (state != Some(true)) as u8);
        if state != Some(true) { power_method(aml, &r, "_ON", "wake"); }
    }
    power_method(aml, dev, "_PS0", "wake");
}

struct Gpu { index: usize, gpu: Bdf, label: &'static str, chain: Vec<Bdf>, port_alone: bool }

/// The ACPI half of one power-off; returns the nodes used, for a later power-on.
fn gpu_off(aml: &Aml, g: &Gpu) -> (Option<AmlName>, Option<AmlName>, bool) {
    let mut path = g.chain.clone();
    path.push(g.gpu);
    let port = *g.chain.last().expect("DGPU_CHAIN");
    let found = bounded(|| {
        let all = acpi_devices(aml);
        let found = nodes(aml, &all, g.chain[0].bus, &path)?;
        let gpu_node = found.last().cloned()?;
        let port_node = found.get(found.len().wrapping_sub(2)).cloned();
        let ours: Vec<AmlName> = [Some(gpu_node.clone()), if g.port_alone { port_node.clone() } else { None }].into_iter().flatten().collect();
        let mut log = String::new();
        let mut off = acpi_off(aml, &all, &ours, &gpu_node, &mut log);
        if g.port_alone {
            let _ = dgpu(w::DGPU_PORT_D3, g.index, 0, 0);
            if let Some(p) = &port_node { off += acpi_off(aml, &all, &ours, p, &mut log); }
        }
        let gate = eval_int(aml, &gpu_node, GATE_NAME).unwrap_or(0) != 0;
        Some((gpu_node, port_node.filter(|_| g.port_alone), off, log, gate))
    });
    let Some((gpu_node, port_node, off, log, gate)) = found else {
        // No ACPI path to the power: the kernel's D3hot stays.
        let _ = dgpu(w::DGPU_DONE, g.index, 0, 0);
        serial_println!("[gpu.power] at={} name=\"{}\" action=off state=d3hot acpi=no_node resources_off=0", g.gpu, g.label);
        return (None, None, false);
    };
    let gone = !answers(g.gpu);
    // Report cold custody only after both the ACPI resources were switched
    // off and PCI configuration stopped answering. A requested power cut is
    // insufficient evidence for releasing a prior GPU DMA generation.
    let receipt = dgpu(w::DGPU_DONE, g.index, off as u64, gone as u64);
    serial_println!("[gpu.power.custody] at={} status={:#x} cold={} generation={} group_gone={} functions={}",
        g.gpu, receipt[0], receipt[1], receipt[2], receipt[3], receipt[4]);
    // A dedicated bridge in D3hot can hide the endpoint even when its
    // power-resource method failed. Keep that observation distinct from cold.
    let state = match (gone, off > 0) {
        (true, true) => "d3cold",
        (false, true) => "d3cold_requested",
        (true, false) => "link_inaccessible",
        (false, false) => "d3hot",
    };
    serial_println!("[gpu.power] at={} name=\"{}\" action=off state={} gpu_node={} port={} port_node={} resources_off={} config_gone={} steps:{}",
        g.gpu, g.label, state, gpu_node, port, port_node.as_ref().map_or(String::from("kept_on"), |p| p.as_string()), off, gone as u8, log);
    (Some(gpu_node), port_node, gate)
}

/// A GPU the kernel parked at boot, with the ACPI nodes its power-off used, so it can be
/// turned back on (and off again) at run time.
pub(crate) struct Parked { g: Gpu, gpu_node: Option<AmlName>, port_node: Option<AmlName>, on: bool, recovery_only: bool }

/// GPUs in the kernel power list. Boot-parked GPUs go through firmware power
/// off here; an actively leased NVIDIA GPU is enrolled but left untouched.
fn power_off_gpus(aml: &Aml) -> Vec<Parked> {
    let mut parked = Vec::new();
    for index in 0..16 {
        let info = dgpu(w::DGPU_INFO, index, 0, 0);
        if info[0] != w::OK { break; }
        let len = ((info[1] >> 20) & 15) as usize;
        if len == 0 { continue; }
        let chain = (0..len.min(8)).map(|i| unpack(info[2 + i / 4] >> ((i % 4) * 16) & 0xFFFF)).collect();
        let g = Gpu { index, gpu: unpack(info[1] & 0xFFFF), label: w::gpu_product((info[1] >> 32) as u16, info[4] as u16), chain, port_alone: (info[1] >> 16) & 1 != 0 };
        if (info[1] >> 17) & 1 != 0 {
            // The NVIDIA entry owns this GPU at boot. Keep the ACPI handle
            // available for a later, kernel-qualified crash power cut only.
            serial_println!("[gpu.power] at={} action=keep reason=driver recovery_enrolled=1", g.gpu);
            parked.push(Parked { g, gpu_node: None, port_node: None, on: true, recovery_only: true });
            continue;
        }
        let (gpu_node, port_node, gate) = gpu_off(aml, &g);
        let mut p = Parked { g, gpu_node, port_node, on: false, recovery_only: false };
        if gate && gpu_on(aml, &mut p, "gate", 0) { gpu_park(aml, &mut p, "gate", 0); }
        parked.push(p);
    }
    parked
}

/// Power back on: firmware `_ON` (port first), then the kernel restores the headers.
fn gpu_on(aml: &Aml, p: &mut Parked, why: &str, request: u64) -> bool {
    if p.recovery_only {
        let ready = dgpu(w::DGPU_RECOVERY_WAKE_READY, p.g.index, 0, 0);
        if ready[0] != w::OK || ready[1] == 0 {
            serial_println!("[sexacpi.gpu] at={} action=on ok=0 reason=recovery_wake_unverified by={} request={}", p.g.gpu, why, request);
            return false;
        }
        serial_println!("[gpu.recovery.wake] at={} cold_generation={} functions={} pool=quarantined", p.g.gpu, ready[2], ready[3]);
    }
    if p.on { serial_println!("[sexacpi.gpu] at={} action=on ok=1 already=1 by={} request={}", p.g.gpu, why, request); return true; }
    bounded(|| {
        if let Some(n) = &p.port_node { acpi_on(aml, n); }
        if let Some(n) = &p.gpu_node { acpi_on(aml, n); }
    });
    let r = dgpu(w::DGPU_RESTORE, p.g.index, 0, 0);
    serial_println!("[gpu.wake] restore_status={:#x} on={} back={}", r[0], r[1], r[2]);
    p.on = r[0] == w::OK && r[1] != 0;
    let restored = p.on && r[2] != 0;
    serial_println!("[gpu.power.cycle] at={} on={} restored={}", p.g.gpu, p.on as u8, restored as u8);
    serial_println!("[sexacpi.gpu] at={} name=\"{}\" action=on ok={} restored={} answers={} by={} request={}", p.g.gpu, p.g.label,
        p.on as u8, restored as u8, answers(p.g.gpu) as u8, why, request);
    // The power came on but the GPU never answered: cut it again, so it is not left
    // powered with nothing able to turn it off.
    if !p.on { let (gpu_node, port_node, _) = gpu_off(aml, &p.g); p.gpu_node = gpu_node; p.port_node = port_node; }
    p.on
}

/// Back to D3cold the way boot does it.
fn gpu_park(aml: &Aml, p: &mut Parked, why: &str, request: u64) {
    if !p.on { serial_println!("[sexacpi.gpu] at={} action=off ok=1 already=1 by={} request={}", p.g.gpu, why, request); return; }
    let ok = dgpu(w::DGPU_PREPARE, p.g.index, 0, 0)[0] == w::OK;
    if ok { let (gpu_node, port_node, _) = gpu_off(aml, &p.g); p.gpu_node = gpu_node; p.port_node = port_node; p.on = false; }
    serial_println!("[sexacpi.gpu] at={} name=\"{}\" action=off ok={} answers={} by={} request={}", p.g.gpu, p.g.label, ok as u8, answers(p.g.gpu) as u8, why, request);
}

/// `CTL_DGPU` from the desktop (Spindle's `gpu nvidia on|off`).
pub(crate) fn dgpu_control(aml: &Aml, parked: &mut [Parked], value: u8) {
    let index = (value >> 1) as usize;
    let Some(p) = parked.iter_mut().find(|p| p.g.index == index) else {
        serial_println!("[sexacpi.gpu] index={} action={} ok=0 reason=not_parked_at_boot", index, if value & 1 == w::DGPU_ON { "on" } else { "off" });
        return;
    };
    static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
    let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    let on = value & 1 == w::DGPU_ON;
    serial_println!("[gpu.request] at={} action={} request={}", p.g.gpu, if on { "on" } else { "off" }, request);
    if on { gpu_on(aml, p, "desktop", request); } else { gpu_park(aml, p, "desktop", request); }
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
    let Some(aml) = load() else {
        serial_println!("[sexacpi.ready] aml=0 reason=no_tables");
        let _ = w::call4(w::FW_INVENTORY, 0, u64::MAX, 1);
        loop { let _ = sex_pdx::sys_wait_self_ticks(64); }
    };
    let (devices, s5, cstate, cst_diag, ec, mut light) = bounded(|| {
        // The embedded controller first: `_INI` and `_REG` may already read it.
        let ec = laptop::ec_install(aml, &acpi_devices(aml));
        // Interrupts go through the APIC: tell the firmware before _INI runs.
        if let Some(pic) = name("\\_PIC") { let _ = aml.evaluate_if_present(pic, alloc::vec![WrappedObject::new(Object::Integer(1))]); }
        let target = name(r"\_SB_.PC00");
        let outcome = aml.initialize_namespace_observing(target.as_ref());
        report_pc00_init(outcome);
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
        let _ = sex_pdx::sys_wait_self_ticks(64);
    }
}
