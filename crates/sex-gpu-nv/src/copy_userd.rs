// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! CPU access to a private C56F USERD slot and the GA104 PF user doorbell.

use crate::{channel::CopyChannel, chip::Chip, pramin, regs, Error, Mmio};

// NVIDIA 535.113.01 clc56f.h, Nvc56fControl.
const GP_GET: u64 = 0x88;
const GP_PUT: u64 = 0x8c;
const USERD_BYTES: u64 = 512;
const RING_ENTRIES: u32 = 512;
// Nouveau ga100_vfn uses PF BAR0 base 0xb80000 + user window 0x30000.
// NOTIFY_CHANNEL_PENDING is the inherited usermode method at 0x90.
const NOTIFY_CHANNEL_PENDING: u32 = 0xbb0090;

pub struct CopyUserd {
    slot: u64,
    token: u32,
    uncertain: bool,
}

impl CopyUserd {
    /// # Safety
    /// This plan and token identify the live channel allocated on this GA104
    /// physical function. The owner pins the USERD page, has exclusive use of
    /// the aperture and submit path, and has verified the BAR0 mappings.
    pub unsafe fn new(plan: &CopyChannel, token: u32) -> Result<Self, Error> {
        plan.encode()?;
        let slot = plan.userd_vram_page.start + u64::from(plan.channel_id % 8) * USERD_BYTES;
        Ok(Self { slot, token, uncertain: false })
    }

    pub fn get(&self, mmio: &mut impl Mmio) -> Result<u32, Error> {
        if self.uncertain { return Err(Error::Gsp("copy notification is uncertain")); }
        pramin::with_window(mmio, self.slot + GP_GET, |mmio, offset| {
            let index = mmio.read(offset);
            if index >= RING_ENTRIES { return Err(Error::Gsp("invalid copy GP_GET")); }
            Ok(index)
        })
    }

    pub(crate) fn require_fresh(&self, mmio: &mut impl Mmio) -> Result<(), Error> {
        if self.uncertain { return Err(Error::Gsp("copy notification is uncertain")); }
        pramin::with_window(mmio, self.slot + GP_GET, |mmio, offset| {
            if mmio.read(offset) != 0 || mmio.read(offset + (GP_PUT - GP_GET) as u32) != 0 {
                return Err(Error::Gsp("copy channel is not initially empty"));
            }
            Ok(())
        })
    }

    /// A fresh one-shot ring publishes only index 1. GP_GET reaching that
    /// index records FIFO consumption, separately from the CE's data fence.
    pub(crate) fn consumed_one(&self, mmio: &mut impl Mmio) -> Result<bool, Error> {
        if self.uncertain { return Err(Error::Gsp("copy notification is uncertain")); }
        pramin::with_window(mmio, self.slot + GP_GET, |mmio, offset| {
            let get = mmio.read(offset);
            let put = mmio.read(offset + (GP_PUT - GP_GET) as u32);
            if put != 1 || get > 1 {
                return Err(Error::Gsp("unexpected one-shot copy FIFO indices"));
            }
            Ok(get == put)
        })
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
        pramin::with_window(mmio, self.slot + GP_PUT, |mmio, offset| {
            mmio.write(offset, put);
            if mmio.read(offset) != put { return Err(Error::Gsp("copy GP_PUT readback mismatch")); }
            Ok(())
        })?;
        mmio.write(NOTIFY_CHANNEL_PENDING, self.token);
        // Read a non-destructive register of the same PCI function to order
        // posted writes. This proves reachability, not that a channel executed.
        require_ga104(mmio)?;
        self.uncertain = false;
        Ok(())
    }
}

fn require_ga104(mmio: &mut impl Mmio) -> Result<(), Error> {
    if !Chip::decode(mmio.read(regs::PMC_BOOT_0)).is_some_and(|chip| chip.chipset == 0x174) {
        return Err(Error::Gsp("GA104 became unreachable during copy publication"));
    }
    Ok(())
}
