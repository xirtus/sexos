// SPDX-License-Identifier: GPL-3.0-only
//! Operators firmware helpers lean on, checked against the interpreter `servers/sexacpi` runs
//! (vendor/acpi-6.1.1): each fixture method (tests/fixtures/ops_ssdt.asl) returns 0 or the
//! number of its first wrong check. Written after the x17 R1's RTX power methods found
//! `LNot`, `Acquire`, `Mid` and string-to-field stores broken one x17 boot at a time.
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

fn check(method: &str) {
    RAM.with(|r| r.borrow_mut().clear());
    let mut raw = vec![0u8; std::mem::size_of::<Fadt>()];
    raw[8] = 1;
    let mut fadt: Fadt = unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const Fadt) };
    fadt.pm1a_event_block = 0x600;
    fadt.pm1_event_length = 4;
    fadt.pm1a_control_block = 0x604;
    fadt.pm1_control_length = 2;
    let aml: Aml = Interpreter::new(Host, 2, Arc::new(FixedRegisters::new(&fadt, Host).unwrap()), None);
    let ssdt: &'static [u8] = include_bytes!("fixtures/ops_ssdt.aml");
    aml.load_table(&ssdt[36..]).unwrap();
    match aml.evaluate(AmlName::from_str(method).unwrap(), vec![]).as_deref() {
        Ok(Object::Integer(0)) => {}
        Ok(Object::Integer(n)) => panic!("{method}: check {n} is wrong"),
        Ok(_) => panic!("{method}: did not return an integer"),
        Err(e) => {
            let site = aml.take_last_error_site().map(|(m, pc)| format!("{}+{}", m.map_or("table".into(), |m| m.as_string()), pc));
            panic!("{method} failed at {site:?}: {e:?}");
        }
    }
}

#[test]
fn logical_not() { check("\\_SB.TNOT"); }
#[test]
fn mid_on_strings_buffers_and_fields() { check("\\_SB.TMID"); }
#[test]
fn string_conversions_and_concatenate() { check("\\_SB.TSTR"); }
#[test]
fn acquire_release_wait_signal() { check("\\_SB.TSYN"); }
#[test]
fn fields_and_methods_without_return() { check("\\_SB.TFLD"); }
