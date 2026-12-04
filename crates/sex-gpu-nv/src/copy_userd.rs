// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! CPU access to a private C56F USERD slot and the GA104 PF user doorbell.

use core::{mem::ManuallyDrop, sync::atomic::{fence, Ordering}};
use crate::{channel::CopyChannel, chip::Chip, pramin, pte::Aperture, regs, Dma, Error, Mmio};

// NVIDIA 535.113.01 clc56f.h, Nvc56fControl.
const GP_GET: u64 = 0x88;
const GP_PUT: u64 = 0x8c;
const USERD_BYTES: u64 = 512;
const RING_ENTRIES: u32 = 512;
// Nouveau ga100_vfn uses PF BAR0 base 0xb80000 + user window 0x30000.
// NOTIFY_CHANNEL_PENDING is the inherited usermode method at 0x90.
const NOTIFY_CHANNEL_PENDING: u32 = 0xbb0090;

pub(crate) fn coherent_slot(chid: u16) -> usize {
    usize::from(chid % 8) * USERD_BYTES as usize
}

/// Read GET/PUT from a retained coherent USERD page without a submit token.
pub(crate) fn coherent_indices(page: &Dma<'_>, slot: usize) -> Result<(u32, u32), Error> {
    if page.len() != 4096 || page.cpu.as_ptr().align_offset(4) != 0
        || slot % USERD_BYTES as usize != 0 || slot > page.len() - USERD_BYTES as usize {
        return Err(Error::Gsp("invalid coherent USERD slot"));
    }
    let read = |at: u64| {
        let ptr = unsafe { page.cpu.as_ptr().add(slot + at as usize).cast::<u32>() };
        u32::from_le(unsafe { ptr.read_volatile() })
    };
    Ok((read(GP_GET), read(GP_PUT)))
}

enum Backing<'a> {
    Local(u64),
    Coherent { page: ManuallyDrop<Dma<'a>>, slot: usize },
}

pub struct CopyUserd<'a> {
    backing: Backing<'a>,
    token: u32,
    uncertain: bool,
}

impl<'a> CopyUserd<'a> {
    /// # Safety
    /// This plan and token identify the live channel allocated on this GA104
    /// physical function. The owner pins the USERD page, has exclusive use of
    /// the aperture and submit path, and has verified the BAR0 mappings.
    pub unsafe fn new(plan: &CopyChannel, token: u32) -> Result<Self, Error> {
        plan.encode()?;
        if plan.aperture != Aperture::LocalVideo {
            return Err(Error::Gsp("copy USERD page is not local VRAM"));
        }
        let slot = plan.userd_page.start + u64::from(plan.channel_id % 8) * USERD_BYTES;
        Ok(Self { backing: Backing::Local(slot), token, uncertain: false })
    }

    /// # Safety
    /// The exact coherent page must back this already allocated channel on
    /// the original GPU. Retain the mapping through independently verified teardown.
    pub(crate) unsafe fn new_coherent(
        plan: &CopyChannel, token: u32, page: ManuallyDrop<Dma<'a>>,
    ) -> Result<Self, Error> {
        plan.encode()?;
        if plan.aperture != Aperture::CoherentSystem || page.bus != plan.userd_page.start
            || page.len() != 4096 || page.cpu.as_ptr().align_offset(4) != 0
        {
            return Err(Error::Gsp("copy USERD backing does not match coherent descriptor"));
        }
        let slot = coherent_slot(plan.channel_id);
        Ok(Self { backing: Backing::Coherent { page, slot }, token, uncertain: false })
    }

    /// Borrow the coherent USERD page of an already admitted channel.
    ///
    /// # Safety
    /// The caller correlates the slot and token to that exact live channel
    /// and retains the page and its mapping independently of this borrow.
    pub(crate) unsafe fn borrow_coherent(
        page: &'a mut Dma<'_>, chid: u16, token: u32,
    ) -> Result<Self, Error> {
        if page.len() != 4096 || page.cpu.as_ptr().align_offset(4) != 0 {
            return Err(Error::Gsp("invalid coherent USERD page"));
        }
        let slot = coherent_slot(chid);
        let page = ManuallyDrop::new(Dma::new(page.cpu, page.bus));
        Ok(Self { backing: Backing::Coherent { page, slot }, token, uncertain: false })
    }

    fn indices(&self, mmio: &mut impl Mmio) -> Result<(u32, u32), Error> {
        if self.uncertain { return Err(Error::Gsp("copy notification is uncertain")); }
        match &self.backing {
            Backing::Local(slot) => pramin::with_window(mmio, slot + GP_GET, |mmio, offset| {
                Ok((mmio.read(offset), mmio.read(offset + (GP_PUT - GP_GET) as u32)))
            }),
            Backing::Coherent { page, slot } => coherent_indices(page, *slot),
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_coherent_get(&mut self, get: u32) {
        let Backing::Coherent { page, slot } = &mut self.backing else {
            panic!("expected coherent USERD");
        };
        let ptr = unsafe { page.cpu.as_mut_ptr().add(*slot + GP_GET as usize).cast::<u32>() };
        unsafe { ptr.write_volatile(get.to_le()) };
    }

    pub(crate) fn snapshot_indices(&self, mmio: &mut impl Mmio) -> Result<(u32, u32), Error> {
        self.indices(mmio)
    }

    pub(crate) fn token(&self) -> u32 { self.token }

    /// One-shot R535 diagnostic. Call only before publishing a ring entry.
    pub(crate) fn diagnostic_r535_doorbell(&mut self, runlist: u32, chid: u16) -> Result<u32, Error> {
        if self.uncertain || self.token != 0 || runlist != 1 || !matches!(chid, 0 | 8) {
            return Err(Error::Gsp("unexpected R535 doorbell diagnostic channel"));
        }
        // Nouveau R535 r535_chan_doorbell_handle: runlist ID in bits 22:16.
        self.token = (runlist << 16) | u32::from(chid);
        Ok(self.token)
    }

    pub fn get(&self, mmio: &mut impl Mmio) -> Result<u32, Error> {
        let (get, _) = self.indices(mmio)?;
        if get >= RING_ENTRIES { return Err(Error::Gsp("invalid copy GP_GET")); }
        Ok(get)
    }

    pub(crate) fn require_fresh(&self, mmio: &mut impl Mmio) -> Result<(), Error> {
        if self.indices(mmio)? != (0, 0) {
            return Err(Error::Gsp("copy channel is not initially empty"));
        }
        Ok(())
    }

    /// GP_GET reaching the published index records FIFO consumption
    /// separately from the CE's data fence. This diagnostic publishes at
    /// most two entries, so an index ahead of PUT cannot be a wrapped GET.
    pub(crate) fn consumed_at(&self, mmio: &mut impl Mmio, expected_put: u32) -> Result<bool, Error> {
        let (get, put) = self.indices_at(mmio, expected_put)?;
        Ok(get == put)
    }

    /// One outstanding entry in a previously drained ring. At the boundary,
    /// GET may still be 511 while PUT has wrapped to zero.
    pub(crate) fn upload_consumed(&self, mmio: &mut impl Mmio, expected: u32) -> Result<bool, Error> {
        upload_indices(self.indices(mmio)?, expected)
    }

    pub(crate) fn indices_at(&self, mmio: &mut impl Mmio, expected_put: u32)
        -> Result<(u32, u32), Error> {
        let (get, put) = self.indices(mmio)?;
        if expected_put >= RING_ENTRIES || put != expected_put || get >= RING_ENTRIES
            || get > expected_put
        {
            return Err(Error::Gsp("unexpected copy FIFO indices"));
        }
        Ok((get, put))
    }

    /// Publish the ring index, verify the coherent readback, then ring the
    /// owned doorbell. A successful return does not attest GPU completion.
    ///
    /// # Safety
    /// The caller has checked ring space, written the complete entry and
    /// pushbuffer, and made those writes visible to the device. On any error
    /// following publication, retain every mapping until independently stopped.
    pub unsafe fn publish_and_notify(&mut self, mmio: &mut impl Mmio, put: u32) -> Result<(), Error> {
        if self.uncertain { return Err(Error::Gsp("copy notification is uncertain")); }
        if put >= RING_ENTRIES { return Err(Error::Gsp("invalid copy GP_PUT")); }
        require_ga104(mmio)?;
        self.uncertain = true;
        match &mut self.backing {
            Backing::Local(slot) => pramin::with_window(mmio, *slot + GP_PUT, |mmio, offset| {
                mmio.write(offset, put);
                if mmio.read(offset) != put { return Err(Error::Gsp("copy GP_PUT readback mismatch")); }
                Ok(())
            })?,
            Backing::Coherent { page, slot } => {
                let ptr = unsafe { page.cpu.as_mut_ptr().add(*slot + GP_PUT as usize).cast::<u32>() };
                unsafe { ptr.write_volatile(put.to_le()) };
                fence(Ordering::SeqCst);
                if u32::from_le(unsafe { ptr.read_volatile() }) != put {
                    return Err(Error::Gsp("copy GP_PUT readback mismatch"));
                }
            }
        }
        mmio.write(NOTIFY_CHANNEL_PENDING, self.token);
        // Read a non-destructive register of the same PCI function to order
        // posted writes. This proves reachability, not that a channel executed.
        require_ga104(mmio)?;
        self.uncertain = false;
        Ok(())
    }
}

fn upload_indices((get, put): (u32, u32), expected: u32) -> Result<bool, Error> {
    if expected >= RING_ENTRIES || put != expected
        || (get != expected && get != (expected + RING_ENTRIES - 1) % RING_ENTRIES) {
        return Err(Error::Gsp("unexpected desktop CE2 FIFO indices"));
    }
    Ok(get == expected)
}

fn require_ga104(mmio: &mut impl Mmio) -> Result<(), Error> {
    if !Chip::decode(mmio.read(regs::PMC_BOOT_0)).is_some_and(|chip| chip.chipset == 0x174) {
        return Err(Error::Gsp("GA104 became unreachable during copy publication"));
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_accepts_exactly_one_pending_entry_across_wrap() {
        assert_eq!(upload_indices((511, 0), 0), Ok(false));
        assert_eq!(upload_indices((0, 0), 0), Ok(true));
        assert!(upload_indices((510, 0), 0).is_err());
        assert!(upload_indices((0, 511), 0).is_err());
        assert!(upload_indices((512, 0), 0).is_err());
        assert_eq!(upload_indices((2, 3), 3), Ok(false));
    }

    #[test]
    fn coherent_userd_snapshot_reads_only_the_selected_slot() {
        #[repr(align(4))]
        struct Page([u8; 4096]);
        let mut bytes = Page([0; 4096]);
        let slot = coherent_slot(33);
        assert_eq!(slot, 512);
        bytes.0[GP_GET as usize..GP_PUT as usize].copy_from_slice(&99u32.to_le_bytes());
        bytes.0[slot + GP_GET as usize..slot + GP_PUT as usize]
            .copy_from_slice(&7u32.to_le_bytes());
        bytes.0[slot + GP_PUT as usize..slot + GP_PUT as usize + 4]
            .copy_from_slice(&11u32.to_le_bytes());
        let before = bytes.0;
        let page = Dma::new(&mut bytes.0, 0x1000);
        assert_eq!(coherent_indices(&page, slot), Ok((7, 11)));
        assert!(coherent_indices(&page, 4096).is_err());
        assert_eq!(page.cpu, &before);
    }
}
