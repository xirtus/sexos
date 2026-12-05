// SPDX-License-Identifier: GPL-3.0-only
//! The Alienware x17 R1's own RTX 3070 power methods, run on the host by the interpreter
//! `servers/sexacpi` uses (vendor/acpi-6.1.1). `fixtures/x17_dgpu_methods.aml` holds the
//! laptop's method bytes as `gpu nvidia aml` dumped them (v330, v333; `iasl -d` reads them):
//! `PG00._ON/_OFF`, `PGON`, `PGOF`, the GPIO and clock helpers and the `\MDBG` debug print
//! they all call. `fixtures/x17_dgpu_support.asl` supplies the names they expect from the rest
//! of the firmware, with the values the x17 reported. Each x17 round trip found one more
//! interpreter gap in these methods (stale method stack, `Acquire` without a result, `Mid` on a
//! string in a Local); this runs the whole path at once.
use acpi::aml::namespace::AmlName;
use acpi::aml::object::{Object, WrappedObject};
use acpi::aml::{AmlError, Interpreter};
use acpi::registers::FixedRegisters;
use acpi::sdt::fadt::Fadt;
use acpi::{Handle, PciAddress, PhysicalMapping};
use std::cell::RefCell;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

thread_local! { static RAM: RefCell<HashMap<usize, u8>> = RefCell::new(HashMap::new()); }
fn peek(at: usize, n: usize) -> u64 { RAM.with(|r| (0..n).fold(0, |v, i| v | (*r.borrow().get(&(at + i)).unwrap_or(&0) as u64) << (8 * i))) }
fn poke(at: usize, n: usize, v: u64) { RAM.with(|r| for i in 0..n { r.borrow_mut().insert(at + i, (v >> (8 * i)) as u8); }) }

#[derive(Clone)]
struct Host;
impl acpi::Handler for Host {
    unsafe fn map_physical_region<T>(&self, _: usize, _: usize) -> PhysicalMapping<Self, T> { panic!("no physical memory in this test") }
    fn unmap_physical_region<T>(_: &PhysicalMapping<Self, T>) {}
    fn read_u8(&self, at: usize) -> u8 { peek(at, 1) as u8 }
    fn read_u16(&self, at: usize) -> u16 { peek(at, 2) as u16 }
    fn read_u32(&self, at: usize) -> u32 { peek(at, 4) as u32 }
    fn read_u64(&self, at: usize) -> u64 { peek(at, 8) as u64 }
    fn write_u8(&self, at: usize, v: u8) { poke(at, 1, v as u64) }
    fn write_u16(&self, at: usize, v: u16) { poke(at, 2, v as u64) }
    fn write_u32(&self, at: usize, v: u32) { poke(at, 4, v as u64) }
    fn write_u64(&self, at: usize, v: u64) { poke(at, 8, v as u64) }
    fn read_io_u8(&self, _: u16) -> u8 { 0 }
    fn read_io_u16(&self, _: u16) -> u16 { 0 }
    fn read_io_u32(&self, _: u16) -> u32 { 0 }
    fn write_io_u8(&self, _: u16, _: u8) {}
    fn write_io_u16(&self, _: u16, _: u16) {}
    fn write_io_u32(&self, _: u16, _: u32) {}
    fn read_pci_u8(&self, _: PciAddress, _: u16) -> u8 { 0xFF }
    fn read_pci_u16(&self, _: PciAddress, _: u16) -> u16 { 0xFFFF }
    fn read_pci_u32(&self, _: PciAddress, _: u16) -> u32 { !0 }
    fn write_pci_u8(&self, _: PciAddress, _: u16, _: u8) {}
    fn write_pci_u16(&self, _: PciAddress, _: u16, _: u16) {}
    fn write_pci_u32(&self, _: PciAddress, _: u16, _: u32) {}
    fn nanos_since_boot(&self) -> u64 { 0 }
    fn stall(&self, _: u64) {}
    fn sleep(&self, _: u64) {}
    fn create_mutex(&self) -> Handle { Handle(1) }
    fn acquire(&self, _: Handle, _: u16) -> Result<(), AmlError> { Ok(()) }
    fn release(&self, _: Handle) {}
    fn handle_notify(&self, _: &WrappedObject, _: u64) {}
}

type Aml = Interpreter<Host>;

/// Pad configuration of the GPU power-enable (GPP 0x08020011) and reset (0x08020010) pads:
/// community + pad offset + 16 * pad number, as `\_SB.GADR` computes it from the support table.
const POWER_PAD: usize = 0x006E_0000 + 0x0030_0000 + 0x0700 + 0x11 * 16;
const RESET_PAD: usize = 0x006E_0000 + 0x0030_0000 + 0x0700 + 0x10 * 16;
const DEBUG_LOG: usize = 0x0020_0020;

fn interpreter() -> Aml {
    RAM.with(|r| r.borrow_mut().clear());
    // As the x17 boots: GPU powered, reset released.
    poke(POWER_PAD, 4, 1);
    poke(RESET_PAD, 4, 1);
    let mut raw = vec![0u8; std::mem::size_of::<Fadt>()];
    raw[8] = 1;
    let mut fadt: Fadt = unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const Fadt) };
    fadt.pm1a_event_block = 0x600;
    fadt.pm1_event_length = 4;
    fadt.pm1a_control_block = 0x604;
    fadt.pm1_control_length = 2;
    let aml = Interpreter::new(Host, 2, Arc::new(FixedRegisters::new(&fadt, Host).unwrap()), None);
    let support: &'static [u8] = include_bytes!("fixtures/x17_dgpu_support.aml");
    let methods: &'static [u8] = include_bytes!("fixtures/x17_dgpu_methods.aml");
    aml.load_table(&support[36..]).unwrap();
    aml.load_table(&methods[36..]).unwrap();
    aml
}

fn run(aml: &Aml, path: &str) {
    if let Err(e) = aml.evaluate(AmlName::from_str(path).unwrap(), vec![]) {
        let site = aml.take_last_error_site().map(|(m, pc)| format!("{}+{}", m.map_or("table".into(), |m| m.as_string()), pc));
        panic!("{path} failed at {site:?}: {e:?}");
    }
}
fn value(aml: &Aml, path: &str) -> u64 {
    match aml.evaluate(AmlName::from_str(path).unwrap(), vec![]).as_deref() { Ok(Object::Integer(v)) => *v, Ok(_) => panic!("{path}: not an integer"), Err(e) => panic!("{path}: {e:?}") }
}
fn debug_line(at: usize) -> String { (0..32).map(|i| peek(at + i, 1) as u8).take_while(|b| *b != 0).map(|b| b as char).collect() }

#[test]
fn the_power_resource_turns_the_gpu_off_and_on() {
    let aml = interpreter();
    // Boot park, as sexacpi does it: GPU _PS3, port _PS3, then the resource off.
    run(&aml, "\\_SB.PC00.PEG1.PEGP._PS3");
    run(&aml, "\\_SB.PC00.PEG1._PS3");
    run(&aml, "\\_SB.PC00.PEG1.PG00._OFF");
    assert_eq!(value(&aml, "\\_SB.PC00.PEG1.PG00._STA"), 0, "_OFF ran to its end");
    assert_eq!(peek(POWER_PAD, 1) & 1, 0, "power enable low");
    assert_eq!(peek(RESET_PAD, 1) & 1, 0, "reset asserted (active low)");
    assert_eq!(value(&aml, "\\_SB.PC00.LPCB.EC0.VGAI"), 1);
    assert_eq!(value(&aml, "\\_SB.PC00.PEG1.EWCT"), 1, "DIWK armed the port's wake");
    // \MDBG wrote its (truncated) line into the firmware debug buffer and moved the cursor.
    assert_eq!(debug_line(DEBUG_LOG), "Calling SPCO method to configur");
    assert!(value(&aml, "\\CPTR") > DEBUG_LOG as u64);

    // Power-on: resource on, then port and GPU _PS0.
    run(&aml, "\\_SB.PC00.PEG1.PG00._ON");
    assert_eq!(value(&aml, "\\_SB.PC00.PEG1.PG00._STA"), 1, "_ON ran to its end");
    assert_eq!(peek(POWER_PAD, 1) & 1, 1, "power enable high");
    assert_eq!(peek(RESET_PAD, 1) & 1, 1, "reset released");
    assert_eq!(value(&aml, "\\_SB.PC00.LPCB.EC0.VGAI"), 0);
    assert_eq!(value(&aml, "\\_SB.PC00.PEG1.PEGP.NVID"), 0x1234_1028, "subsystem ID written back");
    run(&aml, "\\_SB.PC00.PEG1._PS0");
    run(&aml, "\\_SB.PC00.PEG1.PEGP._PS0");

    // And again: every cycle has to work, not only the first.
    for _ in 0..3 {
        run(&aml, "\\_SB.PC00.PEG1.PG00._OFF");
        assert_eq!((peek(POWER_PAD, 1) & 1, value(&aml, "\\_SB.PC00.PEG1.PG00._STA")), (0, 0));
        run(&aml, "\\_SB.PC00.PEG1.PG00._ON");
        assert_eq!((peek(POWER_PAD, 1) & 1, value(&aml, "\\_SB.PC00.PEG1.PG00._STA")), (1, 1));
    }
}

#[test]
fn the_gpu_devices_own_on_and_off_run() {
    let aml = interpreter();
    run(&aml, "\\_SB.PC00.PEG1.PEGP._OFF");
    assert_eq!(peek(POWER_PAD, 1) & 1, 0);
    run(&aml, "\\_SB.PC00.PEG1.PEGP._ON");
    assert_eq!(peek(POWER_PAD, 1) & 1, 1);
}
