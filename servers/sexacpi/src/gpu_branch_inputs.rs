// SPDX-License-Identifier: GPL-3.0-only
use acpi::aml::object::{FieldUnitKind, Object, WrappedObject};
use acpi::aml::op_region::RegionSpace;

pub(super) struct Inputs {
    pub(super) tdgc: u64,
    pub(super) dgcx: u64,
    pub(super) osys: Option<u16>,
    pub(super) p1gp: Option<u8>,
    pub(super) hgst: Option<u8>,
}

// Inspect data objects only. Bank and index fields can write selector registers
// even during reads. Locations are from Dell's archived x17 DSDT.
pub(super) fn sample(
    lookup: impl Fn(&str) -> Option<WrappedObject>,
    read: impl Fn(u64, u8) -> Option<u64>,
) -> Option<Inputs> {
    let integer = |path| match &*lookup(path)? {
        Object::Integer(value) => Some(*value),
        _ => None,
    };
    let tdgc = integer(r"\_SB_.PC00.PEG1.TDGC")?;
    let dgcx = integer(r"\_SB_.PC00.PEG1.DGCX")?;
    let normal_field = |path, region_path, byte_offset: usize, bytes: u8| {
        let object = lookup(path)?;
        let Object::FieldUnit(field) = &*object else { return None };
        if field.bit_index != byte_offset * 8 || field.bit_length != usize::from(bytes) * 8 { return None; }
        let FieldUnitKind::Normal { region } = &field.kind else { return None };
        let expected_region = lookup(region_path)?;
        if !core::ptr::eq(&**region, &*expected_region) { return None; }
        let Object::OpRegion(region) = &*expected_region else { return None };
        let byte_offset = byte_offset as u64;
        let end = byte_offset + u64::from(bytes);
        if region.space != RegionSpace::SystemMemory || region.length < end { return None; }
        region.base.checked_add(end - 1)?;
        read(region.base + byte_offset, bytes)
    };
    let osys = normal_field(r"\OSYS", r"\GNVS", 0, 2).and_then(|value| u16::try_from(value).ok());
    let p1gp = normal_field(r"\P1GP", r"\SANV", 0x97, 1).and_then(|value| u8::try_from(value).ok());
    let hgst = normal_field(r"\HGST", r"\SANV", 0x1b6, 1).and_then(|value| u8::try_from(value).ok());
    Some(Inputs { tdgc, dgcx, osys, p1gp, hgst })
}
