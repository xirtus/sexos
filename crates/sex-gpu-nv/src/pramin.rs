// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GA104 BAR0 instance-memory aperture for staging private VRAM pages.

use core::ops::Range;
use crate::{copy_vm::PAGE_BYTES, Error, Mmio};

// GA104 uses Nouveau's NV50 instance-memory aperture: a 1 MiB view, with
// the window base encoded in the selector in 64 KiB units.
const SELECTOR: u32 = 0x001700;
const APERTURE: u32 = 0x700000;
const WINDOW: u64 = 1 << 20;

/// Inspect the existing window selector. No aperture access or remap occurs.
pub(crate) fn observe_ga104_local_window(
    mmio: &mut impl Mmio, expected_boot0: u32, fb_bytes: u64,
) -> Result<u64, Error> {
    let chip = crate::chip::Chip::decode(mmio.read(crate::regs::PMC_BOOT_0));
    if !chip.is_some_and(|chip| chip.chipset == 0x174 && chip.boot0 == expected_boot0) {
        return Err(Error::Gsp("unverified GA104 PRAMIN device"));
    }
    let selector = mmio.read(SELECTOR);
    if selector == u32::MAX {
        return Err(Error::Gsp("PRAMIN selector unreadable"));
    }
    // NVIDIA R535 dev_bus.h documents PBUS_BAR0_WINDOW target[25:24],
    // where zero selects video memory. Nouveau GA104 uses the same selector.
    if (selector >> 24) & 3 != 0 {
        return Err(Error::Gsp("PRAMIN window is not targeting local VRAM"));
    }
    let base = u64::from(selector & 0x00ff_ffff) << 16;
    if !base.checked_add(WINDOW).is_some_and(|end| end <= fb_bytes) {
        return Err(Error::Gsp("PRAMIN window outside local VRAM"));
    }
    Ok(base)
}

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
    check_owned_page(owned_vram, address)?;
    with_window(mmio, address, |mmio, offset| write_and_verify(mmio, offset, bytes))
}

/// Read one owned local VRAM page through PRAMIN, then restore the selector.
///
/// # Safety
/// The caller retains the local allocation, has verified the aperture, has
/// exclusive use of the selector, and has synchronized with any GPU writer.
pub unsafe fn read_page(
    mmio: &mut impl Mmio, owned_vram: Range<u64>, address: u64, bytes: &mut [u8; PAGE_BYTES],
) -> Result<(), Error> {
    check_owned_page(owned_vram, address)?;
    with_window(mmio, address, |mmio, offset| {
        for (index, word) in bytes.chunks_exact_mut(4).enumerate() {
            word.copy_from_slice(&mmio.read(offset + index as u32 * 4).to_le_bytes());
        }
        Ok(())
    })
}

fn check_owned_page(owned_vram: Range<u64>, address: u64) -> Result<(), Error> {
    let page = PAGE_BYTES as u64;
    let fits = address.checked_add(page).is_some_and(|end| end <= owned_vram.end.min(1 << 37));
    if address % page != 0 || address < owned_vram.start || !fits {
        return Err(Error::Gsp("PRAMIN page outside owned VRAM"));
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Aperture {
        selector: u32,
        reads: usize,
        writes: usize,
    }

    impl Mmio for Aperture {
        fn read(&mut self, offset: u32) -> u32 {
            if offset == SELECTOR { return self.selector; }
            assert!((APERTURE + 0xf_f000..APERTURE + WINDOW as u32).contains(&offset));
            assert_eq!(self.selector, 0x20);
            self.reads += 1;
            offset
        }

        fn write(&mut self, offset: u32, value: u32) {
            assert_eq!(offset, SELECTOR);
            self.selector = value;
            self.writes += 1;
        }
    }

    #[test]
    fn reads_only_owned_vram_and_restores_selector() {
        let mut mmio = Aperture { selector: 7, reads: 0, writes: 0 };
        let mut page = [0; PAGE_BYTES];
        let owned = 0x2f_f000..0x30_0000;
        assert!(unsafe { read_page(&mut mmio, owned.clone(), owned.end, &mut page) }.is_err());
        assert_eq!((mmio.reads, mmio.writes), (0, 0));
        unsafe { read_page(&mut mmio, owned.clone(), owned.start, &mut page) }.unwrap();
        assert_eq!(&page[..4], &(APERTURE + 0xf_f000).to_le_bytes());
        assert_eq!(&page[PAGE_BYTES - 4..], &(APERTURE + WINDOW as u32 - 4).to_le_bytes());
        assert_eq!((mmio.selector, mmio.reads, mmio.writes), (7, PAGE_BYTES / 4, 2));
    }
}
