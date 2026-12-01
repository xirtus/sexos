// Host tests use the real vendored AML namespace object types.
#[path = "../servers/sexacpi/src/gpu_branch_inputs.rs"]
mod gpu_branch_inputs;

use acpi::aml::namespace::AmlName;
use acpi::aml::object::{FieldFlags, FieldUnit, FieldUnitKind, Object, WrappedObject};
use acpi::aml::op_region::{OpRegion, RegionSpace};

fn region(space: RegionSpace) -> WrappedObject {
    Object::OpRegion(OpRegion { space, base: 64, length: 2, parent_device_path: AmlName::root() }).wrap()
}

fn sample(
    gnvs: WrappedObject,
    field: FieldUnitKind,
    read: impl FnOnce(u64) -> Option<u16>,
) -> gpu_branch_inputs::Inputs {
    gpu_branch_inputs::sample(|path| match path {
        r"\_SB_.PC00.PEG1.TDGC" => Some(Object::Integer(1).wrap()),
        r"\_SB_.PC00.PEG1.DGCX" => Some(Object::Integer(4).wrap()),
        r"\GNVS" => Some(gnvs.clone()),
        r"\OSYS" => Some(Object::FieldUnit(FieldUnit {
            kind: field.clone(), bit_index: 0, bit_length: 16, flags: FieldFlags(0x10)
        }).wrap()),
        _ => panic!("unexpected namespace path"),
    }, read).unwrap()
}

#[test]
fn exact_root_field_uses_one_read_and_retains_refusal_as_unknown() {
    let gnvs = region(RegionSpace::SystemMemory);
    for value in [Some(0), Some(0x7e2), None] {
        let result = sample(gnvs.clone(), FieldUnitKind::Normal { region: gnvs.clone() }, |address| {
            assert_eq!(address, 64);
            value
        });
        assert_eq!((result.tdgc, result.dgcx, result.osys), (1, 4, value));
    }
}

#[test]
fn wrong_region_and_selector_fields_never_reach_memory() {
    let gnvs = region(RegionSpace::SystemMemory);
    let other = region(RegionSpace::SystemMemory);
    let pci = region(RegionSpace::PciConfig);
    for (root, field) in [
        (gnvs.clone(), FieldUnitKind::Normal { region: other }),
        (pci.clone(), FieldUnitKind::Normal { region: pci }),
        (gnvs.clone(), FieldUnitKind::Bank { region: gnvs.clone(), bank: gnvs.clone(), bank_value: 0 }),
        (gnvs.clone(), FieldUnitKind::Index { index: gnvs.clone(), data: gnvs }),
    ] {
        assert!(sample(root, field, |_| panic!("disallowed read")).osys.is_none());
    }
}

#[test]
fn missing_or_noninteger_selector_does_no_io() {
    for value in [None, Some(Object::String("1".into()).wrap())] {
        assert!(gpu_branch_inputs::sample(|_| value.clone(), |_| panic!("unexpected read")).is_none());
    }
}
