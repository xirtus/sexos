// SPDX-License-Identifier: GPL-3.0-only
//! The x17 R1 RTX 3070 power-on methods (`\_SB.PC00.PGON`, `PEG1._PS0`) need the AML
//! interpreter to unwind cleanly. On the x17 (v330) one failed method left its callers on the
//! interpreter's method stack, and the next method to finish resumed one of those stale
//! callers: `PG00._ON` and the two-line `PEG1._PS0` both failed with "LogicalOp on
//! Uninitialized". The fixture (tests/fixtures/dgpu_ssdt.asl) is the same shape cut down.
use acpi::aml::namespace::AmlName;
use acpi::aml::object::{Object, WrappedObject};
use acpi::aml::{AmlError, Interpreter};
use acpi::registers::FixedRegisters;
use acpi::sdt::fadt::Fadt;
use acpi::{Handle, PciAddress, PhysicalMapping};
use std::str::FromStr;
use std::sync::Arc;

#[derive(Clone)]
struct Host;
impl acpi::Handler for Host {
    unsafe fn map_physical_region<T>(&self, _: usize, _: usize) -> PhysicalMapping<Self, T> { panic!("no physical memory in this test") }
    fn unmap_physical_region<T>(_: &PhysicalMapping<Self, T>) {}
    fn read_u8(&self, _: usize) -> u8 { 0 }
    fn read_u16(&self, _: usize) -> u16 { 0 }
    fn read_u32(&self, _: usize) -> u32 { 0 }
    fn read_u64(&self, _: usize) -> u64 { 0 }
    fn write_u8(&self, _: usize, _: u8) {}
    fn write_u16(&self, _: usize, _: u16) {}
    fn write_u32(&self, _: usize, _: u32) {}
    fn write_u64(&self, _: usize, _: u64) {}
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

fn interpreter() -> Aml {
    let mut raw = vec![0u8; std::mem::size_of::<Fadt>()];
    raw[8] = 1;
    let mut fadt: Fadt = unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const Fadt) };
    fadt.pm1a_event_block = 0x600;
    fadt.pm1_event_length = 4;
    fadt.pm1a_control_block = 0x604;
    fadt.pm1_control_length = 2;
    let aml = Interpreter::new(Host, 2, Arc::new(FixedRegisters::new(&fadt, Host).unwrap()), None);
    let ssdt: &'static [u8] = include_bytes!("fixtures/dgpu_ssdt.aml");
    aml.load_table(&ssdt[36..]).unwrap();
    aml
}

fn eval(aml: &Aml, path: &str, args: Vec<WrappedObject>) -> Result<WrappedObject, AmlError> {
    aml.evaluate(AmlName::from_str(path).unwrap(), args)
}
fn int(v: u64) -> WrappedObject { WrappedObject::new(Object::Integer(v)) }
fn value(aml: &Aml, path: &str) -> u64 {
    match eval(aml, path, vec![]).as_deref() { Ok(Object::Integer(v)) => *v, Ok(_) => panic!("{path}: not an integer"), Err(e) => panic!("{path}: {e:?}") }
}

#[test]
fn pgon_runs_through_a_statement_call_that_has_no_return() {
    let aml = interpreter();
    assert!(matches!(*eval(&aml, "\\_SB.PGON", vec![int(1)]).unwrap(), Object::Integer(0x0a)));
    assert_eq!(value(&aml, "\\_SB.STEP"), 0x17);
}

#[test]
fn a_method_that_fails_inside_a_nested_call_leaves_nothing_behind() {
    let aml = interpreter();
    assert!(eval(&aml, "\\_SB.POFF", vec![]).is_err(), "BAD2 compares a package");
    let (method, _) = aml.take_last_error_site().expect("a failure site");
    assert_eq!(method.map(|m| m.as_string()).as_deref(), Some("\\_SB_.BAD2"), "the failure names the method it happened in");
    assert!(aml.take_last_error_site().is_none());
    // The x17 failure: the next method to finish resumed the stale BAD1 frame.
    eval(&aml, "\\_SB._PS0", vec![]).expect("_PS0 after a failed method");
    assert_eq!(value(&aml, "\\_SB.HPEX"), 0);
    assert_eq!(value(&aml, "\\_SB.HPSX"), 1);
    assert!(eval(&aml, "\\_SB.POFF", vec![]).is_err());
    assert!(matches!(*eval(&aml, "\\_SB.PGON", vec![int(1)]).unwrap(), Object::Integer(0x0a)));
}

#[test]
fn a_method_called_twice_from_another_keeps_its_own_names() {
    let aml = interpreter();
    assert!(matches!(*eval(&aml, "\\_SB.TWCE", vec![]).unwrap(), Object::Integer(7)));
    assert!(matches!(*eval(&aml, "\\_SB.TWCE", vec![]).unwrap(), Object::Integer(7)));
}

#[test]
fn acquire_answers_whether_it_timed_out() {
    let aml = interpreter();
    assert!(matches!(*eval(&aml, "\\_SB.MDBG", vec![int(7)]).unwrap(), Object::Integer(0)), "Acquire got the mutex: False");
    assert_eq!(value(&aml, "\\_SB.PRNT"), 7);
    assert!(matches!(*eval(&aml, "\\_SB.PGOF", vec![]).unwrap(), Object::Integer(0x0b)));
    assert_eq!(value(&aml, "\\_SB.PRNT"), 0x55);
}
