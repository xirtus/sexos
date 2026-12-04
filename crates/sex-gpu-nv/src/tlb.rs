// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! GA104 private page-directory invalidation for a newly populated VA space.

use crate::{wait_for, Clock, Error, Mmio};

// R535 TU102 dev_vm.h, at the physical-function base used by Nouveau.
const PDB_LOW: u32 = 0xb8_30a0;
const PDB_HIGH: u32 = 0xb8_30a4;
const INVALIDATE: u32 = 0xb8_30b0;
const TRIGGER: u32 = 1 << 31;
const ALL_PAGES: u32 = 1;
const HUB_ONLY: u32 = 1 << 1;
const ALL_PDB: u32 = 1 << 2;

#[derive(Clone, Copy)]
pub enum Aperture {
    LocalVram,
    CoherentSystem,
}

/// Invalidate one new private VAS. This is the initial-install path without
/// the extra synchronization required for removal or permission downgrades.
///
/// # Safety
/// The caller must serialize access to the physical-function invalidate
/// registers, own a live GA104 VAS using this root and aperture, and make all
/// preceding table writes device-visible before calling. A timeout does not
/// certify quiescence. The caller must retain the hierarchy until verified
/// teardown or reset, even if the function returns an error.
pub unsafe fn invalidate_new(
    mmio: &mut impl Mmio, clock: &mut impl Clock, root: u64, aperture: Aperture,
) -> Result<(), Error> {
    let (bits, system) = match aperture {
        Aperture::LocalVram => (37, 0),
        Aperture::CoherentSystem => (47, 1 << 1),
    };
    if root % 4096 != 0 || root >= (1 << bits) || (system != 0 && root == 0) {
        return Err(Error::Gsp("invalid private GPU page directory address"));
    }

    let page_number = root >> 12;
    invalidate(mmio, clock, (page_number as u32) << 4 | system,
               (page_number >> 28) as u32, ALL_PAGES)
}

/// Invalidate the installed BAR2 mapping using the GSP BAR2 PDB and the
/// TU102 BAR transition flags used by Nouveau v6.13.8.
///
/// # Safety
/// The BAR2 handoff must be live in this GSP epoch and the caller must
/// serialize access to the invalidate registers. Table writes must be
/// device-visible, and no BAR3 reader may run until invalidation completes.
/// Pin backing after a hardware error until verified teardown or reset.
pub unsafe fn invalidate_bar2(
    mmio: &mut impl Mmio, clock: &mut impl Clock, rm_bar2_pdb: u64,
) -> Result<(), Error> {
    if rm_bar2_pdb == 0 || rm_bar2_pdb % 4096 != 0 || rm_bar2_pdb >= 1 << 37 {
        return Err(Error::Gsp("invalid GSP BAR2 page directory address"));
    }

    invalidate(mmio, clock, (rm_bar2_pdb >> 8) as u32, 0, ALL_PAGES | HUB_ONLY | ALL_PDB)
}

fn invalidate(
    mmio: &mut impl Mmio, clock: &mut impl Clock, low: u32, high: u32, flags: u32,
) -> Result<(), Error> {
    const POLLS: u32 = 200_001;
    const STEP_US: u32 = 10;
    wait_for(mmio, clock, INVALIDATE, TRIGGER, 0, POLLS, STEP_US)?;
    mmio.write(PDB_LOW, low);
    mmio.write(PDB_HIGH, high);
    mmio.write(INVALIDATE, TRIGGER | flags);
    wait_for(mmio, clock, INVALIDATE, TRIGGER, 0, POLLS, STEP_US)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct Device {
        busy_before: bool,
        busy_after: bool,
        writes: Vec<(u32, u32)>,
    }

    impl Mmio for Device {
        fn read(&mut self, reg: u32) -> u32 {
            assert_eq!(reg, INVALIDATE);
            let busy = if self.writes.is_empty() { self.busy_before } else { self.busy_after };
            if busy { TRIGGER } else { 0 }
        }
        fn write(&mut self, reg: u32, val: u32) {
            self.writes.push((reg, val));
        }
    }

    #[derive(Default)]
    struct Time(u32);
    impl Clock for Time {
        fn delay_us(&mut self, us: u32) { self.0 += us; }
    }

    #[test]
    fn writes_only_the_owned_pdb_and_one_trigger() {
        let mut dev = Device::default();
        let root = 0x1234_5678_9000;
        unsafe { invalidate_new(&mut dev, &mut Time::default(), root, Aperture::CoherentSystem) }.unwrap();
        assert_eq!(dev.writes, [
            (PDB_LOW, 0x3456_7892), (PDB_HIGH, 0x12), (INVALIDATE, 0x8000_0001),
        ]);
    }

    #[test]
    fn bar2_uses_firmware_pdb_and_hub_all_pdb_flags() {
        let mut dev = Device::default();
        let mut time = Time::default();
        for invalid in [0, 0x1001, 1 << 37] {
            assert!(matches!(unsafe { invalidate_bar2(&mut dev, &mut time, invalid) },
                             Err(Error::Gsp(_))));
        }
        assert!(dev.writes.is_empty());
        unsafe { invalidate_bar2(&mut dev, &mut time, 0x1_f599_3000) }.unwrap();
        assert_eq!(dev.writes, [
            (PDB_LOW, 0x01f5_9930), (PDB_HIGH, 0), (INVALIDATE, 0x8000_0007),
        ]);
    }

    #[test]
    fn rejects_bad_root_and_bounds_busy_or_unacknowledged_invalidation() {
        let mut dev = Device { busy_before: true, ..Device::default() };
        let mut time = Time::default();
        let run = |dev: &mut Device, time: &mut Time, root| {
            unsafe { invalidate_new(dev, time, root, Aperture::LocalVram) }
        };
        assert!(matches!(run(&mut dev, &mut time, 0x123), Err(Error::Gsp(_))));
        assert_eq!(time.0, 0);
        assert_eq!(run(&mut dev, &mut time, 0x1000), Err(Error::Timeout { reg: INVALIDATE, last: TRIGGER }));
        assert_eq!(time.0, 2_000_000);
        assert!(dev.writes.is_empty());

        dev.busy_before = false;
        dev.busy_after = true;
        assert_eq!(run(&mut dev, &mut time, 0x1000), Err(Error::Timeout { reg: INVALIDATE, last: TRIGGER }));
        assert_eq!(time.0, 4_000_000);
        assert_eq!(dev.writes, [(PDB_LOW, 0x10), (PDB_HIGH, 0), (INVALIDATE, 0x8000_0001)]);
    }
}
