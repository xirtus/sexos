// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pure GA104 single-window linear scanout binding. All offsets in the
//! instance are relative to its registered base. Nothing maps or writes VRAM.
use crate::{layout::Range, Error};

pub const TABLE_BYTES: usize = 0x2000;
pub const SLOTS: usize = TABLE_BYTES / 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    if window >= 8 {
        return Err(Error::Gsp("invalid display window"));
    }
    binding(
        |slot| table[slot],
        u32::from(window) + 1,
        handle,
        client,
        descriptor_offset,
        surface,
        fb_bytes,
        5,
    )
}

fn binding(
    entry_at: impl Fn(usize) -> [u32; 2],
    user: u32,
    handle: u32,
    client: u32,
    descriptor_offset: u32,
    surface: Range,
    fb_bytes: u64,
    flags: u32,
) -> Result<Binding, Error> {
    if handle == 0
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
        let [old_handle, old_context] = entry_at(slot);
        if old_handle == handle && old_context >> 25 == user {
            return Err(Error::Gsp("duplicate display RAMHT binding"));
        }
        if free.is_none() && [old_handle, old_context] == [0, 0] {
            free = Some(slot);
        }
    }
    let start = surface.addr >> 8;
    let limit = (end - 1) >> 8;
    Ok(Binding {
        slot: free.ok_or(Error::Gsp("display RAMHT full"))?,
        entry: [handle, context],
        descriptor: [
            flags,
            start as u32,
            (start >> 32) as u32,
            limit as u32,
            (limit >> 32) as u32,
        ],
    })
}

/// Fresh private RAMHT. The first page after the table holds three 24-byte
/// descriptors at 32-byte spacing. R535's first C67D channel binds core sync
/// at 0x2000, before a window image or window sync context. Only the two
/// prior entries need a shadow.
/// Nouveau passes no gf119_dma_v0 extension for the sync context, selecting
/// PAGE_SP (0x40), RW (0x04), VRAM (0x01) in gv100_dmaobj_new.
pub fn fresh_bindings(
    window: u8,
    image_handle: u32,
    sync_handle: u32,
    client: u32,
    image: Range,
    sync: Range,
) -> Result<[Binding; 3], Error> {
    let image_end = image
        .addr
        .checked_add(image.size)
        .ok_or(Error::Gsp("invalid image extent"))?;
    let sync_end = sync
        .addr
        .checked_add(sync.size)
        .ok_or(Error::Gsp("invalid sync extent"))?;
    if window >= 8
        || sync.size != 4096
        || sync.addr % 4096 != 0
        || (sync.addr < image_end && image.addr < sync_end)
    {
        return Err(Error::Gsp("invalid display sync allocation"));
    }
    let user = u32::from(window) + 1;
    let core = binding(
        |_| [0, 0],
        0,
        sync_handle,
        client,
        0x2000,
        sync,
        sync_end,
        0x45,
    )?;
    let image = binding(
        |i| if i == core.slot { core.entry } else { [0, 0] },
        user,
        image_handle,
        client,
        0x2020,
        image,
        image_end,
        5,
    )?;
    let wndw = binding(
        |i| {
            if i == image.slot {
                image.entry
            } else if i == core.slot {
                core.entry
            } else {
                [0, 0]
            }
        },
        user,
        sync_handle,
        client,
        0x2040,
        sync,
        sync_end,
        0x45,
    )?;
    Ok([core, image, wndw])
}

/// R535's fresh display instance installs a core sync and whole-FB context,
/// the same pair for every window, then the first visible image context.
/// The global handle is not placed in a method stream by this constructor.
/// Keep the image binding limited to the owned scanout extent.
pub fn fresh_r535_bindings(
    window: u8, image_handle: u32, sync_handle: u32, client: u32,
    image: Range, sync: Range, fb_bytes: u64,
) -> Result<[Binding; 19], Error> {
    let global_handle = sync_handle.checked_add(1)
        .ok_or(Error::Gsp("invalid R535 display RAMHT handles"))?;
    if window >= 8 || image_handle == global_handle
        || fb_bytes == 0 || fb_bytes % 256 != 0 || fb_bytes > (1 << 40)
    {
        return Err(Error::Gsp("invalid R535 display RAMHT extent or handles"));
    }
    let sync_end = sync.addr.checked_add(sync.size)
        .ok_or(Error::Gsp("invalid display sync allocation"))?;
    let image_end = image.addr.checked_add(image.size)
        .ok_or(Error::Gsp("invalid image allocation"))?;
    if sync.size != 4096 || sync.addr % 4096 != 0
        || (sync.addr < image_end && image.addr < sync_end)
    {
        return Err(Error::Gsp("invalid display sync allocation"));
    }
    let global = Range { addr: 0, size: fb_bytes };
    let mut result: [Option<Binding>; 19] = [None; 19];
    let mut add = |index: usize, user: u32, handle: u32, offset: u32,
                   extent: Range, flags: u32| -> Result<(), Error> {
        let b = binding(
            |slot| result.iter().flatten().find(|b| b.slot == slot)
                .map_or([0, 0], |b| b.entry),
            user, handle, client, offset, extent, fb_bytes, flags,
        )?;
        result[index] = Some(b);
        Ok(())
    };
    add(0, 0, sync_handle, 0x2000, sync, 0x45)?;
    add(1, 0, global_handle, 0x2020, global, 0x45)?;
    for i in 0..8 {
        let user = i + 1;
        add(2 + (i as usize) * 2, user, sync_handle,
            0x2040 + i * 0x40, sync, 0x45)?;
        add(3 + (i as usize) * 2, user, global_handle,
            0x2060 + i * 0x40, global, 0x45)?;
    }
    // The Linux R535 oracle uses the full FB as this context's address range.
    // This diagnostic changes only its upper bound; the surface reservation,
    // staged pixels, and absolute C67E offset remain owned and unchanged.
    let image_context = if cfg!(feature = "diag-r535-full-fb-image") {
        global
    } else if cfg!(feature = "diag-r535-zero-base-image") {
        Range { addr: 0, size: image_end }
    } else {
        image
    };
    add(18, u32::from(window) + 1, image_handle, 0x2240, image_context, 5)?;
    Ok(result.map(|b| b.expect("all 19 R535 bindings filled")))
}

/// Add a core-user writable CRC notifier to the fresh R535 RAMHT. The CRC
/// handle and descriptor are distinct from sync, global-FB, and image.
pub fn fresh_r535_bindings_with_crc(
    window: u8, image_handle: u32, sync_handle: u32, crc_handle: u32,
    client: u32, image: Range, sync: Range, crc: Range, fb_bytes: u64,
) -> Result<[Binding; 20], Error> {
    let first = fresh_r535_bindings(window, image_handle, sync_handle, client,
        image, sync, fb_bytes)?;
    let crc_end = crc.addr.checked_add(crc.size)
        .ok_or(Error::Gsp("CRC VRAM extent overflow"))?;
    let image_end = image.addr.checked_add(image.size)
        .ok_or(Error::Gsp("image VRAM extent overflow"))?;
    let sync_end = sync.addr.checked_add(sync.size)
        .ok_or(Error::Gsp("sync VRAM extent overflow"))?;
    if crc_handle == image_handle || crc_handle == sync_handle
        || Some(crc_handle) == sync_handle.checked_add(1)
        || crc.size != crate::display_crc::NOTIFIER_BYTES as u64
        || crc.addr % 65_536 != 0
        || (crc.addr < image_end && image.addr < crc_end)
        || (crc.addr < sync_end && sync.addr < crc_end)
    {
        return Err(Error::Gsp("invalid or overlapping CRC RAMHT extent/handle"));
    }
    // Existing sync/global contexts may address the whole FB; physical
    // ownership is checked by DisplayVram before this descriptor is staged.
    let crc_binding = binding(
        |slot| first.iter().find(|b| b.slot == slot).map_or([0, 0], |b| b.entry),
        0, crc_handle, client, 0x2260, crc, fb_bytes, 0x45,
    )?;
    let mut result = [crc_binding; 20];
    result[..19].copy_from_slice(&first);
    result[19] = crc_binding;
    Ok(result)
}
