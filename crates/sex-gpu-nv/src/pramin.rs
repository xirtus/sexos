// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GA104 BAR0 instance-memory aperture for staging private VRAM pages.

use core::ops::Range;
use crate::{copy_vm::PAGE_BYTES, Error, Mmio};

// GA104 uses Nouveau's NV50 instance-memory aperture: a 1 MiB view, with
// the window base encoded in the selector in 64 KiB units.
const SELECTOR: u32 = 0x001700;
const APERTURE: u32 = 0x700000;
const WINDOW: u64 = 1 << 20;

/// Write and verify one unpublished VRAM page, then restore the selector.
///
/// # Safety
/// The caller owns the allocation in local VRAM, has verified that the enabled
/// aperture targets local VRAM, and has exclusive use of the selector for the
/// transaction. Engines must have no reference to the page during the write.
/// An error leaves the page unpublished with potentially incomplete contents.
pub unsafe fn stage_page(
    mmio: &mut impl Mmio, owned_vram: Range<u64>, address: u64, bytes: &[u8; PAGE_BYTES],
) -> Result<(), Error> {
    let page = PAGE_BYTES as u64;
    let fits = address.checked_add(page).is_some_and(|end| end <= owned_vram.end.min(1 << 37));
    if address % page != 0 || address < owned_vram.start || !fits {
        return Err(Error::Gsp("PRAMIN page outside owned VRAM"));
    }
    with_window(mmio, address, |mmio, offset| write_and_verify(mmio, offset, bytes))
}

pub(crate) fn with_window<M: Mmio, T>(
    mmio: &mut M, address: u64,
    access: impl FnOnce(&mut M, u32) -> Result<T, Error>,
) -> Result<T, Error> {
    let saved = mmio.read(SELECTOR);
    if saved == u32::MAX { return Err(Error::Gsp("PRAMIN selector unreadable")); }

    let base = address & !(WINDOW - 1);
    let offset = APERTURE + (address - base) as u32;
    let target = (base >> 16) as u32;
    mmio.write(SELECTOR, target);
    let result = if mmio.read(SELECTOR) == target {
        access(mmio, offset)
    } else {
        Err(Error::Gsp("PRAMIN selector did not latch"))
    };
    mmio.write(SELECTOR, saved);
    if mmio.read(SELECTOR) != saved { return Err(Error::Gsp("PRAMIN selector restore failed")); }
    result
}

fn write_and_verify(mmio: &mut impl Mmio, start: u32, bytes: &[u8; PAGE_BYTES]) -> Result<(), Error> {
    let words = || bytes.chunks_exact(4).enumerate().map(|(index, word)| {
        (start + index as u32 * 4, u32::from_le_bytes(word.try_into().unwrap()))
    });
    for (at, word) in words() { mmio.write(at, word); }
    if !words().all(|(at, word)| mmio.read(at) == word) {
        return Err(Error::Gsp("PRAMIN page readback mismatch"));
    }
    Ok(())
}
