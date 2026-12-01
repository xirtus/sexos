// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pure GA104 single-window linear scanout binding. All offsets in the
//! instance are relative to its registered base. Nothing maps or writes VRAM.
use crate::{layout::Range, Error};

pub const TABLE_BYTES: usize = 0x2000;
pub const SLOTS: usize = TABLE_BYTES / 8;

#[derive(Debug, PartialEq, Eq)]
pub struct Binding {
    /// Slot relative to RAMHT base, with two little-endian dwords per slot.
    pub slot: usize,
    pub entry: [u32; 2],
    /// Allocate 24 bytes. Nouveau defines and writes only these first 20 bytes.
    pub descriptor: [u32; 5],
}

/// `table` is the owner's complete serialized RAMHT shadow (handle, context).
/// The narrow layout places this table at instance offset zero. The caller
/// reserves the descriptor separately and owns the entire scanout extent.
pub fn linear_window_binding(
    table: &[[u32; 2]; SLOTS],
    window: u8,
    handle: u32,
    client: u32,
    descriptor_offset: u32,
    surface: Range,
    fb_bytes: u64,
) -> Result<Binding, Error> {
    if window >= 8
        || handle == 0
        || client == 0
        || descriptor_offset < TABLE_BYTES as u32
        || descriptor_offset % 16 != 0
        || descriptor_offset > 65536 - 24
    {
        return Err(Error::Gsp("invalid display RAMHT binding"));
    }
    let end = surface
        .addr
        .checked_add(surface.size)
        .ok_or(Error::Gsp("scanout extent overflow"))?;
    if surface.size == 0 || surface.addr % 256 != 0 || end % 256 != 0 || end > fb_bytes {
        return Err(Error::Gsp("inexact or out-of-range display DMA extent"));
    }
    let user = u32::from(window) + 1;
    let context = (user << 25) | (descriptor_offset << 9) | (client & 0x3fff);
    // For this limited profile, serialize only offsets and client IDs that do
    // not change each other's low bits in Nouveau's OR encoding.
    if ((context >> 9) & 0xfff0) != descriptor_offset || (context & 0x3fff) != client & 0x3fff {
        return Err(Error::Gsp(
            "overlapping display descriptor and client fields",
        ));
    }
    let mut hash = user << 6;
    let mut key = handle;
    while key != 0 {
        hash ^= key & 0x3ff;
        key >>= 10;
    }
    let mut free = None;
    for probe in 0..SLOTS {
        let slot = (hash as usize + probe) % SLOTS;
        let [old_handle, old_context] = table[slot];
        if old_handle == handle && old_context >> 25 == user {
            return Err(Error::Gsp("duplicate display RAMHT binding"));
        }
        if free.is_none() && table[slot] == [0, 0] {
            free = Some(slot);
        }
    }
    let start = surface.addr >> 8;
    let limit = (end - 1) >> 8;
    Ok(Binding {
        slot: free.ok_or(Error::Gsp("display RAMHT full"))?,
        entry: [handle, context],
        descriptor: [
            5,
            start as u32,
            (start >> 32) as u32,
            limit as u32,
            (limit >> 32) as u32,
        ],
    })
}
