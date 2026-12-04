// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! C67D display CRC packet and notifier layout, without allocation or MMIO.
//!
//! NVIDIA R535 `clc67d.h` defines the methods. Nouveau v6.13's `crcc57d.c`
//! and `crcc37d.h` define the capture setup and 64 KiB notifier layout.
//! The owning service must install a writable VRAM DMA context, append the
//! methods only after a completed display commit, and retain the context and
//! notifier through confirmed channel teardown. This module alone cannot
//! enable a CRC capture or establish visible-pixel proof.
use crate::{layout::Range, scanout::Method, Error, Mmio};

pub const NOTIFIER_BYTES: usize = 65_536;
pub const MAX_ENTRIES: usize = 2_047;
pub const ENTRY_BYTES: usize = 32;
pub const ENTRIES_OFFSET: usize = 32;

/// Pinned writable local-VRAM notifier. `staged` is set only after every
/// 4 KiB page was zeroed and read back by PRAMIN.
#[derive(Debug)]
pub struct CrcPage { extent: Range, attempted: bool, staged: bool }

impl CrcPage {
    pub(crate) fn new(extent: Range) -> Self { Self { extent, attempted: false, staged: false } }
    pub fn extent(&self) -> Range { self.extent }
    pub(crate) fn attempted(&self) -> bool { self.attempted }
    pub(crate) fn mark_attempted(&mut self) { self.attempted = true; }
    pub(crate) fn mark_staged(&mut self) { self.staged = true; }
    pub fn staged(&self) -> bool { self.staged }

    /// Read one 32-byte record from retained VRAM without changing the GPU.
    /// This is an observation, not a completed-frame guarantee.
    /// # Safety
    /// Hold the GPU epoch, the PRAMIN selector, and this VRAM reservation.
    pub unsafe fn entry_words(&self, m: &mut impl Mmio, index: usize)
        -> Result<[u32; 8], Error> {
        if !self.staged || index >= MAX_ENTRIES {
            return Err(Error::Gsp("invalid live CRC entry index or state"));
        }
        let address = self.extent.addr + ENTRIES_OFFSET as u64 + (index * ENTRY_BYTES) as u64;
        crate::pramin::with_window(m, address, |m, base| {
            Ok(core::array::from_fn(|word| m.read(base + word as u32 * 4)))
        })
    }

    /// Read the header status, whose low bit denotes a completed notifier.
    /// # Safety
    /// Same exclusive ownership as `entry_words`.
    pub unsafe fn status_word(&self, m: &mut impl Mmio) -> Result<u32, Error> {
        if !self.staged { return Err(Error::Gsp("CRC page was not fully staged")); }
        crate::pramin::with_window(m, self.extent.addr, |m, base| Ok(m.read(base)))
    }
}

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

/// Append the CRC setup and Nouveau's un-interlocked core UPDATE to the
/// retained coherent C67D page. The prior paired update left window interlock
/// state; clear both masks before this core-only publication.
pub fn append_core_probe(out: &mut [u8], prior_put: u32, head: u8,
    context: u32, source: Source) -> Result<u32, Error> {
    append_crc_methods(out, prior_put, enable_methods(head, context, source)?)
}

/// Nouveau v6.13 crcc57d_set_src(NONE) clears CONTROL before CONTEXT_DMA_CRC.
/// Follow with an un-interlocked core UPDATE, retaining the old context until
/// its hardware header reports completion.
pub(crate) fn append_stop(out: &mut [u8], prior_put: u32, head: u8) -> Result<u32, Error> {
    if head >= 4 { return Err(Error::Gsp("invalid CRC stop head")); }
    let offset = u32::from(head) * 0x400;
    append_crc_methods(out, prior_put, [Method(0x2184 + offset, 0), Method(0x2180 + offset, 0)])
}

fn append_crc_methods(out: &mut [u8], prior_put: u32, methods: [Method; 2]) -> Result<u32, Error> {
    let start = (prior_put as usize).checked_mul(4)
        .ok_or(Error::Gsp("CRC core cursor overflow"))?;
    let end = start.checked_add(40).ok_or(Error::Gsp("CRC core cursor overflow"))?;
    if end > out.len() { return Err(Error::BufferTooSmall { need: end, have: out.len() }); }
    for (index, method) in [methods[0], methods[1],
        Method(0x218, 0), Method(0x21c, 0), Method(0x200, 1)].iter().enumerate() {
        for (word, value) in method.packet().iter().enumerate() {
            crate::wr32(out, start + index * 8 + word * 4, *value);
        }
    }
    Ok((end / 4) as u32)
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

/// Nouveau's `nv50_crc_get_entries` treats a zero selected output CRC as the
/// first unpublished slot. Return the three pipeline values only after the
/// selected SOR result is nonzero; this is an availability rule, not proof of
/// pixel identity or correctness.
pub fn published_sor_triple(words: [u32; 8]) -> Option<[u32; 3]> {
    (words[5] != 0).then_some([words[3], words[4], words[5]])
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
