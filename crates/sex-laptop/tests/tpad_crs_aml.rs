// SPDX-License-Identifier: GPL-3.0-only
//! The Alienware x17 R1 touchpad's `_CRS`, byte for byte as its firmware has it (read off
//! the machine with `[sexacpi.aml.hex]`), run by the same interpreter as `servers/sexacpi`.
//! It names `TPDF` inside an `If` when the firmware did not define it, then compares
//! against it in a `While`; the interpreter failed with "LogicalOp on Uninitialized".
use acpi::aml::namespace::AmlName;
use acpi::aml::object::{Object, WrappedObject};
use acpi::aml::op_region::OpRegion;
use acpi::aml::{AmlError, Interpreter};
use acpi::registers::FixedRegisters;
use acpi::sdt::fadt::Fadt;
use acpi::{Handle, PciAddress, PhysicalMapping};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

thread_local! { static BYTE_WRITES: std::cell::RefCell<Vec<(usize, u8)>> = const { std::cell::RefCell::new(Vec::new()) }; }

struct GpioMemory {
    value: u64,
    accesses: Vec<(String, usize, Option<u64>)>,
}
thread_local! {
    static GPIO_MEMORY: std::cell::RefCell<Option<GpioMemory>> = const { std::cell::RefCell::new(None) };
}

static NOTIFIED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct Host;
impl acpi::Handler for Host {
    unsafe fn map_physical_region<T>(&self, _: usize, _: usize) -> PhysicalMapping<Self, T> { panic!("no physical memory in this test") }
    fn unmap_physical_region<T>(_: &PhysicalMapping<Self, T>) {}
    fn read_u8(&self, _: usize) -> u8 { 0 }
    fn read_u16(&self, _: usize) -> u16 { 0 }
    fn read_u32(&self, _: usize) -> u32 { 0 }
    fn read_u64(&self, _: usize) -> u64 { 0 }
    fn write_u8(&self, address: usize, value: u8) { BYTE_WRITES.with_borrow_mut(|writes| writes.push((address, value))); }
    fn write_u16(&self, _: usize, _: u16) {}
    fn write_u32(&self, _: usize, _: u32) {}
    fn write_u64(&self, _: usize, _: u64) {}
    fn access_aml_memory(&self, region: &OpRegion, offset: usize, width: usize, write: Option<u64>) -> Result<u64, AmlError> {
        let address = region.base as usize + offset;
        if let Some(result) = GPIO_MEMORY.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            assert_eq!(address, 0x2000 + 11 * 0x10);
            state.accesses.push((region.parent_device_path.as_string(), width, write));
            Some(match write {
                Some(value) => { state.value = value; 0 }
                None => state.value,
            })
        }) {
            return Ok(result);
        }
        if width == 1 {
            if let Some(value) = write { self.write_u8(address, value as u8); }
        }
        Ok(0)
    }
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
    fn acquire(&self, handle: Handle, timeout: u16) -> Result<(), AmlError> {
        match handle {
            Handle(20..=22) => {
                assert_eq!(timeout, 1000);
                match handle {
                    Handle(21) => Err(AmlError::MutexAcquireTimeout),
                    Handle(22) => Err(AmlError::InvalidFieldFlags),
                    _ => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }
    fn release(&self, _: Handle) {}
    fn handle_notify(&self, _: &WrappedObject, value: u64) { NOTIFIED.lock().unwrap().push(value) }
}

type Aml = Interpreter<Host>;

fn interpreter() -> Aml { interpreter_with(include_bytes!("fixtures/tpad_crs.aml")) }

fn interpreter_with(ssdt: &[u8]) -> Aml {
    let mut raw = vec![0u8; std::mem::size_of::<Fadt>()];
    raw[8] = 1;
    let mut fadt: Fadt = unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const Fadt) };
    fadt.pm1a_event_block = 0x600;
    fadt.pm1_event_length = 4;
    fadt.pm1a_control_block = 0x604;
    fadt.pm1_control_length = 2;
    let aml = Interpreter::new(Host, 2, Arc::new(FixedRegisters::new(&fadt, Host).unwrap()), None);
    aml.load_table(&ssdt[36..]).unwrap();
    aml
}

#[test]
fn x17_touchpad_crs_evaluates() {
    let aml = interpreter();
    let crs = aml.evaluate(AmlName::from_str("\\_SB.I2C0.TPAD._CRS").unwrap(), Vec::new());
    let crs = crs.unwrap_or_else(|e| panic!("_CRS failed: {e:?}"));
    let Object::Buffer(bytes) = &*crs else { panic!("_CRS is not a buffer") };
    // I2cSerialBus then GpioInt, as a parser walking to the (single) end tag sees them.
    let mut seen = (false, false);
    sex_laptop::resources::parse(bytes, |r| match r {
        sex_laptop::resources::Resource::I2c { address, .. } => { assert_eq!(address, 0x2c); seen.0 = true; }
        sex_laptop::resources::Resource::GpioInt { .. } => seen.1 = true,
        _ => {}
    });
    assert_eq!(seen, (true, true), "{bytes:02x?}");
    assert_eq!(&bytes[bytes.len() - 2..], &[0x79, 0x00]);
    assert_eq!(bytes.iter().filter(|b| **b == 0x79).count(), 1, "one end tag: {bytes:02x?}");
    let adr = aml.evaluate(AmlName::from_str("\\_SB.I2C0.TPAD.ADR0").unwrap(), Vec::new()).unwrap();
    assert!(matches!(*adr, Object::Integer(0)), "the table walk stops at the 0xFE row");
    drop(NOTIFIED.lock());
}

/// Variants: `TPDF` defined by firmware as a name or a field (TPAD_AML=path).
#[test]
fn x17_touchpad_crs_variant() {
    let Ok(path) = std::env::var("TPAD_AML") else { return };
    let aml = interpreter_with(&std::fs::read(path).unwrap());
    let r = aml.evaluate(AmlName::from_str("\\_SB.I2C0.TPAD._CRS").unwrap(), Vec::new());
    assert!(r.is_ok(), "{:?}", r.err());
}

#[test]
fn independent_evaluation_after_nested_error_returns_its_own_value() {
    let aml = interpreter_with(include_bytes!("fixtures/nested_failure.aml"));
    assert!(aml.evaluate(AmlName::from_str("\\OUTR").unwrap(), vec![]).is_err());
    let result = aml.evaluate(AmlName::from_str("\\GOOD").unwrap(), vec![]).unwrap();
    assert_eq!(result.as_integer(), Ok(0x77));
}

#[test]
fn logical_error_identifies_nested_method_and_both_operand_byte_ranges() {
    use acpi::aml::object::ObjectType::{Integer, Uninitialized};
    let aml = interpreter_with(include_bytes!("fixtures/nested_failure.aml"));
    let indexed_element: &[u8] = &[0x83, 0x88, b'P', b'K', b'G', b'0', 1, 0];
    for (entry, failing, lhs, lhs_type, rhs, rhs_type) in [
        ("\\OUTR", "\\FAIL", indexed_element, Uninitialized, &[0][..], Integer),
        ("\\RIGH", "\\RIGH", &b"PICK"[..], Integer, indexed_element, Uninitialized),
    ] {
        let error = aml.evaluate(AmlName::from_str(entry).unwrap(), vec![]).unwrap_err();
        let AmlError::UninitializedLogicalOperand { method, opcode, left, right, end } = error else {
            panic!("unexpected error {error:?}");
        };
        assert_eq!(method, AmlName::from_str(failing).unwrap());
        let object = aml.namespace.lock().get(method).unwrap();
        let Object::Method { code, .. } = &*object else { panic!("expected method") };
        assert_eq!(&code[opcode..left.0], &[0x93]); // LEqual
        assert_eq!((left.1, &code[left.0..right.0]), (lhs_type, lhs));
        assert_eq!((right.1, &code[right.0..end]), (rhs_type, rhs));
    }
}

#[test]
fn selected_ini_reports_original_calls_and_traversal_skips() {
    use acpi::aml::{DeviceInitOutcome as Outcome, namespace::NamespaceLevelKind};
    use std::{cell::Cell, rc::Rc};
    let path = |s| AmlName::from_str(s).unwrap();
    let target = path(r"\_SB.PC00");
    for (status, method, expected, calls) in [
        (None, None, Outcome::Absent, 0),
        (None, Some(true), Outcome::Completed, 1),
        (Some(Ok(15)), Some(false), Outcome::MethodError(AmlError::DivideByZero), 1),
        (Some(Ok(0)), Some(true), Outcome::Skipped(0), 0),
        (Some(Err(AmlError::InvalidFieldFlags)), Some(true), Outcome::StatusError(AmlError::InvalidFieldFlags), 0),
    ] {
        let aml = interpreter_with(&[0; 36]);
        let ini_calls = Rc::new(Cell::new(0));
        let sta_calls = Rc::new(Cell::new(0));
        let mut ns = aml.namespace.lock();
        ns.add_level(target.clone(), NamespaceLevelKind::Device).unwrap();
        let has_status = status.is_some();
        if let Some(result) = status {
            let count = sta_calls.clone();
            ns.insert(path(r"\_SB.PC00._STA"), Object::native_method(0, move |_| {
                count.set(count.get() + 1);
                result.clone().map(|v| Object::Integer(v).wrap())
            }).wrap()).unwrap();
        }
        if let Some(succeeds) = method {
            let count = ini_calls.clone();
            ns.insert(path(r"\_SB.PC00._INI"), Object::native_method(0, move |_| {
                count.set(count.get() + 1);
                if succeeds { Ok(Object::Integer(0).wrap()) } else { Err(AmlError::DivideByZero) }
            }).wrap()).unwrap();
        }
        drop(ns);
        assert_eq!(aml.initialize_namespace_observing(Some(&target)), expected);
        assert_eq!(ini_calls.get(), calls);
        assert_eq!(sta_calls.get(), u32::from(has_status));
    }
    let aml = interpreter_with(&[0; 36]);
    assert_eq!(aml.initialize_namespace_observing(Some(&target)), Outcome::NotVisited);
    let earlier = path(r"\_SB.AAAA");
    let mut ns = aml.namespace.lock();
    ns.add_level(earlier.clone(), NamespaceLevelKind::Device).unwrap();
    ns.insert(path(r"\_SB.AAAA._STA"), Object::String("bad".into()).wrap()).unwrap();
    ns.add_level(target.clone(), NamespaceLevelKind::Device).unwrap();
    drop(ns);
    assert_eq!(aml.initialize_namespace_observing(Some(&target)), Outcome::TraversalError(AmlError::LibUnimplemented));
    assert_eq!(aml.initialize_namespace_observing(Some(&earlier)), Outcome::InvalidStatus);
}

#[test]
fn acquire_produces_a_termarg_or_discards_the_statement_result() {
    use acpi::aml::object::MethodFlags;
    let path = |s| AmlName::from_str(s).unwrap();
    let aml = interpreter_with(&[0; 36]);
    // Store(Acquire(MMUT, 1000), Local0), precisely the x17 MDBG instruction.
    const STORE: &[u8] = &[0x70, 0x5b, 0x23, b'M', b'M', b'U', b'T', 0xe8, 0x03, 0x60];
    let method = |body: Vec<u8>| Object::Method { flags: MethodFlags(0), code: body }.wrap();
    let mut ns = aml.namespace.lock();
    ns.insert(path(r"\MDBG"), method([STORE, &[0xa4, 0x93, 0x60, 0x00]].concat())).unwrap(); // Return(LEqual(Local0, Zero))
    ns.insert(path(r"\VALU"), method([STORE, &[0xa4, 0x60]].concat())).unwrap(); // Return(Local0)
    ns.insert(path(r"\BARE"), method([&STORE[1..9], &[0xa4, 0x01]].concat())).unwrap(); // Acquire(...); Return(One)
    drop(ns);
    for (handle, expected) in [(20, 0), (21, u64::MAX)] {
        aml.namespace.lock().insert(path(r"\MMUT"), Object::Mutex { mutex: Handle(handle), sync_level: 0 }.wrap()).unwrap();
        for (entry, value) in [(r"\MDBG", if expected == 0 { u64::MAX } else { 0 }), (r"\VALU", expected), (r"\BARE", 1)] {
            let got = aml.evaluate(path(entry), Vec::new()).unwrap();
            assert_eq!(got.as_integer(), Ok(value));
        }
    }
    aml.namespace.lock().insert(path(r"\MMUT"), Object::Mutex { mutex: Handle(22), sync_level: 0 }.wrap()).unwrap();
    assert!(matches!(aml.evaluate(path(r"\VALU"), Vec::new()), Err(AmlError::InvalidFieldFlags)));
}

#[test]
fn mid_on_method_arguments_stores_and_returns_a_bounded_slice() {
    use acpi::aml::object::MethodFlags;
    let aml = interpreter_with(&[0; 36]);
    let path = |s| AmlName::from_str(s).unwrap();
    for (entry, local) in [(r"\DEST", 0x60), (r"\EXPR", 0x61)] {
        // Store(Mid(Arg0, Arg1, Arg2, Local0), Local1); Return(Local0 or Local1).
        let code = vec![0x70, 0x9e, 0x68, 0x69, 0x6a, 0x60, 0x61, 0xa4, local];
        aml.namespace.lock().insert(path(entry), Object::Method { flags: MethodFlags(3), code }.wrap()).unwrap();
        for (index, length, expected) in [
            (1, 2, "BC"), (1, 0, ""), (1, u64::MAX, "BCD"),
            (4, 1, ""), (u64::MAX, u64::MAX, ""),
        ] {
            for source in [Object::String("ABCD".into()), Object::Buffer(b"ABCD".to_vec())] {
                let string = matches!(source, Object::String(_));
                let got = aml.evaluate(path(entry), vec![source.wrap(), Object::Integer(index).wrap(),
                                                       Object::Integer(length).wrap()]).unwrap();
                match &*got {
                    Object::String(s) if string => assert_eq!(s, expected),
                    Object::Buffer(b) if !string => assert_eq!(b, expected.as_bytes()),
                    _ => panic!("Mid changed the operand type"),
                }
            }
        }
    }
}

#[test]
fn mid_to_wide_systemmemory_field_writes_string_bytes() {
    use acpi::aml::object::{FieldFlags, FieldUnit, FieldUnitKind, MethodFlags};
    use acpi::aml::op_region::{OpRegion, RegionSpace};
    let path = |s| AmlName::from_str(s).unwrap();
    let aml = interpreter_with(&[0; 36]);
    let region = Object::OpRegion(OpRegion { space: RegionSpace::SystemMemory, base: 0x1000,
        length: 32, parent_device_path: AmlName::root() }).wrap();
    let field = Object::FieldUnit(FieldUnit { kind: FieldUnitKind::Normal { region },
        flags: FieldFlags(1), bit_index: 0, bit_length: 256 }).wrap();
    let mut ns = aml.namespace.lock();
    ns.insert(path(r"\AAAA"), field).unwrap();
    // Return(Mid(Arg0, Zero, 31, AAAA)), where AAAA is Dell's 256-bit ByteAcc field.
    ns.insert(path(r"\TEST"), Object::Method { flags: MethodFlags(1),
        code: vec![0xa4, 0x9e, 0x68, 0, 0x0a, 31, b'A', b'A', b'A', b'A'] }.wrap()).unwrap();
    drop(ns);
    for input in ["", "NVIDIA", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"] {
        BYTE_WRITES.with_borrow_mut(Vec::clear);
        let result = aml.evaluate(path(r"\TEST"), vec![Object::String(input.into()).wrap()]).unwrap();
        let expected = &input[..input.len().min(31)];
        assert_eq!(result.as_string().unwrap(), expected);
        BYTE_WRITES.with_borrow(|writes| {
            let bytes: Vec<_> = (0..32).map(|i| (0x1000+i, expected.as_bytes().get(i).copied().unwrap_or(0))).collect();
            assert_eq!(*writes, bytes);
        });
    }
}

#[test]
fn x17_debug_table_when_supplied() {
    let Ok(file) = std::env::var("X17_ADEBUG_AML") else { return };
    let aml = interpreter_with(&std::fs::read(file).unwrap());
    for input in ["PEG1 off", "PEG1 on"] {
        let result = aml.evaluate(AmlName::from_str(r"\MDBG").unwrap(), vec![Object::String(input.into()).wrap()]).unwrap();
        assert_eq!(result.as_integer(), Ok(0));
    }
}

#[test]
fn standalone_lnot_consumes_exactly_one_termarg() {
    use acpi::aml::object::MethodFlags;
    let aml = interpreter_with(&[0; 36]);
    let path = AmlName::from_str(r"\NEGT").unwrap();
    // Store(LNot(Arg0), Local0); Return(Local0). The Store target follows the sole operand.
    let code = vec![0x70, 0x92, 0x68, 0x60, 0xa4, 0x60];
    aml.namespace.lock().insert(path.clone(), Object::Method { flags: MethodFlags(1), code }.wrap()).unwrap();
    for (input, expected) in [(0, u64::MAX), (1, 0), (0x1234, 0)] {
        let result = aml.evaluate(path.clone(), vec![Object::Integer(input).wrap()]).unwrap();
        assert_eq!(result.as_integer(), Ok(expected));
    }
}

/// Replay the unmodified x17 BIOS 1.32 tables when an archive is available.
/// HGST enables the power methods at table load. Region accesses use Host's
/// zero-memory / absent-PCI stubs. Inject the PEG1 vendor and logical GPIO
/// selectors; only the GGOV/SGOV pad access and MCUI IPC leaves are replaced.
/// Pin 11 models power-enable; pin 22 models reset; both are active high.
#[test]
fn x17_pg00_cycle_when_tables_supplied() {
    let Ok(directory) = std::env::var("X17_POWER_TABLES") else { return };
    let directory = std::path::Path::new(&directory);
    let path = |s| AmlName::from_str(s).unwrap();
    for (p1gp, vendor) in [(0, 0x8086), (1, 0xffff), (1, 0x8086)] {
        let aml = interpreter_with(&[0; 36]);
        for file in ["DSDT-ALIENWRE-315-0.aml", "SSDT-ADebTabl-340-2.aml",
                     "SSDT-SaSsdt-329-0.aml", "SSDT-Opt2Tabl-314-5.aml"] {
            if file == "SSDT-SaSsdt-329-0.aml" {
                aml.namespace.lock().insert(path(r"\HGST"), Object::Integer(1).wrap()).unwrap();
            }
            let table = std::fs::read(directory.join(file)).unwrap();
            aml.load_table(&table[36..]).unwrap();
        }
        for (name, value) in [(r"\OSYS", 2018), (r"\P1GP", p1gp),
                              (r"\_SB.PC00.P1VI", vendor), (r"\PWA1", 1), (r"\HRA1", 1),
                              (r"\PWG1", 11), (r"\HRG1", 22)] {
            aml.namespace.lock().insert(path(name), Object::Integer(value).wrap()).unwrap();
        }
        let rail = std::rc::Rc::new(std::cell::Cell::new(1u64));
        let trace = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut ns = aml.namespace.lock();
        for (name, argc) in [(r"\_SB.GGOV", 1), (r"\_SB.SGOV", 2), (r"\MCUI", 2)] {
            let (rail, trace) = (rail.clone(), trace.clone());
            ns.insert(path(name), Object::native_method(argc, move |args| {
                let a = args[0].as_integer()?;
                let b = args.get(1).map(|v| v.as_integer()).transpose()?.unwrap_or(0);
                trace.borrow_mut().push((name, a, b));
                let result = match name {
                    r"\_SB.GGOV" => { assert_eq!(a, 11); rail.get() },
                    r"\_SB.SGOV" if a == 11 => { rail.set(b); 0 },
                    _ => 0,
                };
                Ok(Object::Integer(result).wrap())
            }).wrap()).unwrap();
        }
        drop(ns);
        let state = || aml.evaluate(path(r"\_SB.PC00.PEG1.PG00._STA"), vec![]).unwrap().as_integer().unwrap();
        assert_eq!(state(), 1);
        for (method, expected) in [(r"\_SB.PC00.PEG1.PG00._OFF", 0), (r"\_SB.PC00.PEG1.PG00._ON", 1)] {
            aml.evaluate(path(method), vec![]).unwrap();
            assert_eq!(state(), expected, "{method}, P1GP={p1gp}");
            let events = trace.take();
            let gpio_read = (r"\_SB.GGOV", 11, 0);
            let expected_events: &[_] = match (p1gp, vendor, expected) {
                (0, _, _) | (_, 0xffff, 0) => &[],
                (_, 0xffff, 1) => &[(r"\MCUI", 9, 1)],
                (_, _, 0) => &[gpio_read, (r"\MCUI", 9, 0), (r"\_SB.SGOV", 22, 1), (r"\_SB.SGOV", 11, 0)],
                _ => &[(r"\MCUI", 9, 1), gpio_read, (r"\_SB.SGOV", 11, 1), (r"\_SB.SGOV", 22, 0)],
            };
            assert_eq!(events, expected_events, "{method}, P1GP={p1gp}, P1VI={vendor:#x}");
            assert_eq!(rail.get(), if p1gp == 1 && vendor != 0xffff { expected } else { 1 });
        }
    }
}

/// Keep Dell's real GGOV/SGOV bodies, substituting only the GPIO group base
/// calculation and SystemMemory backend. The pad output is bit 0.
#[test]
fn x17_gpio_leaves_preserve_region_scope_when_tables_supplied() {
    let Ok(directory) = std::env::var("X17_POWER_TABLES") else { return };
    let dsdt = std::fs::read(std::path::Path::new(&directory).join("DSDT-ALIENWRE-315-0.aml")).unwrap();
    let aml = interpreter_with(&dsdt);
    let path = |value| AmlName::from_str(value).unwrap();
    aml.namespace.lock().insert(path(r"\_SB.GADR"), Object::native_method(2, |args| {
        assert_eq!(args[0].as_integer(), Ok(0));
        assert_eq!(args[1].as_integer(), Ok(2));
        Ok(Object::Integer(0x2000).wrap())
    }).wrap()).unwrap();
    GPIO_MEMORY.with_borrow_mut(|state| *state = Some(GpioMemory {
        value: 0xa0,
        accesses: Vec::new(),
    }));
    let selector = || Object::Integer(11).wrap();
    let read = || aml.evaluate(path(r"\_SB.GGOV"), vec![selector()]).unwrap().as_integer();
    assert_eq!(read(), Ok(0));
    aml.evaluate(path(r"\_SB.SGOV"), vec![selector(), Object::Integer(1).wrap()]).unwrap();
    assert_eq!(read(), Ok(1));
    let state = GPIO_MEMORY.with_borrow_mut(|state| state.take().unwrap());
    assert_eq!(state.value, 0xa1);
    assert_eq!(state.accesses, [
        (r"\_SB_.GGOV".into(), 1, None),
        (r"\_SB_.SGOV".into(), 1, None),
        (r"\_SB_.SGOV".into(), 1, Some(0xa1)),
        (r"\_SB_.GGOV".into(), 1, None),
    ]);
}
