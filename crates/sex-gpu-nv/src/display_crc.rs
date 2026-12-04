// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! C67D display CRC packet and notifier layout, without allocation or MMIO.
//!
//! NVIDIA R535 `clc67d.h` defines the methods. Nouveau v6.13's `crcc57d.c`
//! and `crcc37d.h` define the capture setup and 64 KiB notifier layout.
//! The owning service must install a writable VRAM DMA context, append the
//! methods only after a completed display commit, and retain the context and
//! notifier through confirmed channel teardown. This module alone cannot
//! enable a CRC capture or establish visible-pixel proof.
use crate::{scanout::Method, Error};

pub const NOTIFIER_BYTES: usize = 65_536;
pub const MAX_ENTRIES: usize = 2_047;
pub const ENTRY_BYTES: usize = 32;
pub const ENTRIES_OFFSET: usize = 32;

/// The RG value is sampled before output routing; SOR0 samples the HDMI
/// output resource. Capture both in separate, retained notifier contexts if
/// the source selection must change during a live epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { Raster, Sor0 }

/// The two methods that select a notifier context and enable a CRC source.
/// The caller must append a core UPDATE and wait for its completion before
/// reading notifier entries. `CRC_DURING_SNOOZE` remains disabled.
pub fn enable_methods(head: u8, context: u32, source: Source) -> Result<[Method; 2], Error> {
    if head >= 4 || context == 0 {
        return Err(Error::Gsp("invalid display CRC head or context"));
    }
    let offset = u32::from(head) * 0x400;
    let primary = match source { Source::Raster => 0, Source::Sor0 => 0x50 << 12 };
    // C67D CONTROLLING_CHANNEL_CORE=0x20; PRIMARY_CRC_SOR0=0x50.
    Ok([Method(0x2180 + offset, context), Method(0x2184 + offset, 0x20 | primary)])
}

/// Read the 32-byte per-frame record in a full CPU-visible notifier snapshot.
/// A zero CRC can be a valid arithmetic result; `status` and the caller's
/// vblank/UPDATE receipts must establish that the selected entry was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub status: [u32; 2],
    pub compositor_crc: u32,
    pub raster_crc: u32,
    pub output_crc: [u32; 2],
}

pub fn decode_entry(page: &[u8], index: usize) -> Result<Entry, Error> {
    if page.len() != NOTIFIER_BYTES || index >= MAX_ENTRIES {
        return Err(Error::Gsp("invalid display CRC notifier extent or index"));
    }
    let at = ENTRIES_OFFSET + index * ENTRY_BYTES;
    let read = |word: usize| {
        let at = at + word * 4;
        u32::from_le_bytes(page[at..at + 4].try_into().unwrap())
    };
    Ok(Entry {
        status: [read(0), read(1)],
        compositor_crc: read(3),
        raster_crc: read(4),
        output_crc: [read(5), read(6)],
    })
}

/// Bit zero marks a completed CRC notifier context. Bits 1..6 are overflow
/// indications; see Nouveau `crcc37d_ctx_finished` for individual engines.
pub fn context_status(page: &[u8]) -> Result<(bool, u8), Error> {
    if page.len() != NOTIFIER_BYTES {
        return Err(Error::Gsp("invalid display CRC notifier extent"));
    }
    let status = u32::from_le_bytes(page[..4].try_into().unwrap());
    Ok((status & 1 != 0, (status & 0x7e) as u8))
}
