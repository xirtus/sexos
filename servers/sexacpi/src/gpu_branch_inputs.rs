// SPDX-License-Identifier: GPL-3.0-only
use acpi::aml::object::{FieldUnitKind, Object, WrappedObject};
use acpi::aml::op_region::RegionSpace;

pub(super) struct Inputs {
    pub(super) tdgc: u64,
    pub(super) dgcx: u64,
    pub(super) osys: Option<u16>,
}

// Inspect data objects only. Bank and index fields can write selector registers
// even during reads. The x17 OSYS is the first word of the root GNVS region.
pub(super) fn sample(
    lookup: impl Fn(&str) -> Option<WrappedObject>,
    read_word: impl FnOnce(u64) -> Option<u16>,
) -> Option<Inputs> {
    let integer = |path| match &*lookup(path)? {
        Object::Integer(value) => Some(*value),
        _ => None,
    };
    let tdgc = integer(r"\_SB_.PC00.PEG1.TDGC")?;
    let dgcx = integer(r"\_SB_.PC00.PEG1.DGCX")?;
    let osys = (|| {
        let object = lookup(r"\OSYS")?;
        let Object::FieldUnit(field) = &*object else { return None };
        if field.bit_index != 0 || field.bit_length != 16 { return None; }
        let FieldUnitKind::Normal { region } = &field.kind else { return None };
        let gnvs = lookup(r"\GNVS")?;
        if !core::ptr::eq(&**region, &*gnvs) { return None; }
        let Object::OpRegion(region) = &*gnvs else { return None };
        if region.space != RegionSpace::SystemMemory || region.length < 2 { return None; }
        region.base.checked_add(1)?;
        read_word(region.base)
    })();
    Some(Inputs { tdgc, dgcx, osys })
}
