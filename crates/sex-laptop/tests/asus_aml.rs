// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The ASUS WMI protocol against AML, run by the same interpreter as `servers/sexacpi`
//! (vendor/acpi-6.1.1). The fixture (tests/fixtures/asus_ssdt.asl) is a pretend TUF A14
//! management device written from the protocol, not copied from firmware.
use acpi::aml::namespace::AmlName;
use acpi::aml::object::{Object, WrappedObject};
use acpi::aml::{AmlError, Interpreter};
use acpi::registers::FixedRegisters;
use acpi::sdt::fadt::Fadt;
use acpi::{Handle, PciAddress, PhysicalMapping};
use sex_laptop::profile::Profile;
use sex_laptop::{asus, wmi};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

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
    fn handle_notify(&self, _: &WrappedObject, value: u64) { NOTIFIED.lock().unwrap().push(value) }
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
    let ssdt: &'static [u8] = include_bytes!("fixtures/asus_ssdt.aml");
    aml.load_table(&ssdt[36..]).unwrap();
    aml
}

fn eval(aml: &Aml, path: &str, args: Vec<WrappedObject>) -> Option<WrappedObject> {
    aml.evaluate_if_present(AmlName::from_str(path).unwrap(), args).unwrap()
}
fn int(v: u64) -> WrappedObject { WrappedObject::new(Object::Integer(v)) }
fn as_int(o: Option<WrappedObject>) -> u64 { match o.as_deref() { Some(Object::Integer(v)) => *v, _ => panic!("not an integer") } }

struct Wmnb<'a>(&'a Aml);
impl asus::Firmware for Wmnb<'_> {
    fn call(&mut self, method: u32, a: [u32; 6]) -> Option<u32> {
        let args = vec![int(0), int(method as u64), WrappedObject::new(Object::Buffer(asus::args_bytes(a).to_vec()))];
        match eval(self.0, "\\_SB.ATKD.WMNB", args).as_deref() { Some(Object::Integer(v)) => Some(*v as u32), _ => None }
    }
}

#[test]
fn asus_wmnb_end_to_end() {
    let aml = interpreter();
    let wdg = match eval(&aml, "\\_SB.ATKD._WDG", vec![]).as_deref() { Some(Object::Buffer(b)) => b.clone(), _ => panic!("_WDG") };
    assert_eq!(wmi::find(&wdg, &wmi::guids::ASUS_MGMT).unwrap().method_name(), Some(*b"WMNB"));
    assert_eq!(wmi::find(&wdg, &wmi::guids::ASUS_EVENT).unwrap().notify_id(), Some(asus::EVENT_NOTIFY));
    assert_eq!(wmi::known(&wmi::guids::ASUS_MGMT), Some("asus_mgmt"));

    let mut fw = Wmnb(&aml);
    let inv = asus::probe(&mut fw).expect("WMNB answers");
    assert_eq!(as_int(eval(&aml, "\\_SB.ATKD.INIT", vec![])), 1);
    assert_eq!(inv.read_method, asus::DSTS);
    assert_eq!(inv.spec, Some(0x0008_0000));
    assert_eq!(inv.policy, Some(asus::Policy::Tuf));
    assert!(inv.charge_limit && inv.kbd_light);
    assert_eq!(inv.fans, [true, true, false]);
    assert_eq!(asus::fan_rpm(&mut fw, &inv), [Some(3100), Some(2800), None]);

    assert!(asus::set_mode(&mut fw, &inv, asus::Mode::for_profile(Profile::Saver)));
    assert_eq!(as_int(eval(&aml, "\\_SB.ATKD.THRM", vec![])), 2);
    assert!(!asus::set(&mut fw, asus::dev::THERMAL_POLICY, 7));

    assert!(asus::set_charge_limit(&mut fw, &inv, asus::charge_stop(2).unwrap()));
    assert_eq!(as_int(eval(&aml, "\\_SB.ATKD.RSOC", vec![])), 80);

    assert_eq!(asus::kbd_level(&mut fw, &inv), Some(0));
    assert!(asus::set_kbd_level(&mut fw, &inv, 2));
    assert_eq!(asus::kbd_level(&mut fw, &inv), Some(2));

    // The light change raised the hotkey event; _WED(0xFF) carries the code once.
    assert!(NOTIFIED.lock().unwrap().contains(&0xFF));
    let code = as_int(eval(&aml, "\\_SB.ATKD._WED", vec![int(0xFF)]));
    assert_eq!(asus::Key::decode(code as u32), Some(asus::Key::KbdLightUp));
    assert_eq!(asus::Key::decode(as_int(eval(&aml, "\\_SB.ATKD._WED", vec![int(0xFF)])) as u32), None);

    // An unknown method answers "unsupported".
    assert_eq!(asus::Firmware::call(&mut fw, asus::method(b"ZZZZ"), [0; 6]), Some(asus::UNSUPPORTED));
}
