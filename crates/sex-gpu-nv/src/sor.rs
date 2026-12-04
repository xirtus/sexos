// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Offline NV0073_CTRL_CMD_DFP_ASSIGN_SOR codec for the R535 display-common object.
//! A zero display ID reads RM's saved crossbar map. A nonzero ID requests a
//! routing change. Neither a saved map nor a decoded reply grants ownership.
use crate::Error;

pub const DFP_ASSIGN_SOR: u32 = 0x731152;
pub const PARAM_BYTES: usize = 80;

pub fn query_saved_map() -> [u8; PARAM_BYTES] {
    [0; PARAM_BYTES]
}

/// Single external display, no audio preference, no forced sublink or slave.
pub fn external_assignment(display: u32, excluded: u8) -> Result<[u8; PARAM_BYTES], Error> {
    if !display.is_power_of_two() || excluded & !0xf != 0 {
        return Err(Error::Gsp("invalid external SOR request"));
    }
    let mut params = query_saved_map();
    params[4..8].copy_from_slice(&display.to_le_bytes());
    params[8] = excluded;
    Ok(params)
}

#[derive(Debug, PartialEq, Eq)]
pub struct SorMap {
    pub entries: [(u32, u32); 4], // (display mask, RM SOR type)
    pub panel_reserved: u8,
}

/// Caller must check outer RM status and echoed command before decoding params.
pub fn decode_map(bytes: &[u8]) -> Result<SorMap, Error> {
    if bytes.len() != PARAM_BYTES || bytes[72] & !0xf != 0 {
        return Err(Error::Gsp("invalid SOR map layout"));
    }
    let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let mut entries = [(0, 0); 4];
    for (i, slot) in entries.iter_mut().enumerate() {
        *slot = (word(40 + 8 * i), word(44 + 8 * i));
    }
    Ok(SorMap {
        entries,
        panel_reserved: bytes[72],
    })
}

/// Only accept a unique single-SOR assignment for this external sink.
/// RM may already have changed routing when this check fails.
pub fn assigned_external(bytes: &[u8], display: u32, excluded: u8) -> Result<u8, Error> {
    let request = external_assignment(display, excluded)?;
    let map = decode_map(bytes)?;
    if bytes[..9] != request[..9] {
        return Err(Error::Gsp("mismatched SOR request echo"));
    }
    let mut matching = map
        .entries
        .iter()
        .enumerate()
        .filter(|(_, (mask, _))| mask & display != 0);
    let Some((index, &(mask, kind))) = matching.next() else {
        return Err(Error::Gsp("no SOR assigned to display"));
    };
    if matching.next().is_some()
        || mask != display
        || kind != 1
        || (map.panel_reserved | excluded) & (1 << index) != 0
    {
        return Err(Error::Gsp("shared, reserved or excluded SOR"));
    }
    Ok(index as u8)
}
