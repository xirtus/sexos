// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Read-only WPR2 baseline before GSP boot on an exclusively owned BAR0.
//!
//! R535 OpenRM treats a nonzero PFB_WPR2_ADDR_HI.VAL as WPR2 present;
//! Nouveau R535 requires HI=0 after booter_unload. A cold cut alone does
//! not prove that transition. This observes both bounds without changing
//! firmware, DMA custody, or reset state.

use crate::{regs, Error, Mmio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wpr2Pair {
    pub lo: u32,
    pub hi: u32,
}

fn read_pair(mmio: &mut impl Mmio) -> Wpr2Pair {
    Wpr2Pair {
        lo: mmio.read(regs::PFB_WPR2_ADDR_LO),
        hi: mmio.read(regs::PFB_WPR2_ADDR_HI),
    }
}

/// Require a stable two-pass LO/HI pair on the same reachable PCI function.
/// The caller must already own a readable, uncached GA104 BAR0 lease.
pub fn observe_stable(mmio: &mut impl Mmio, expected_boot0: u32) -> Result<Wpr2Pair, Error> {
    if expected_boot0 == 0 || expected_boot0 == u32::MAX
        || mmio.read(regs::PMC_BOOT_0) != expected_boot0
    {
        return Err(Error::Gsp("WPR2 baseline chip identity changed"));
    }
    let first = read_pair(mmio);
    let second = read_pair(mmio);
    if first != second || [first.lo, first.hi].contains(&u32::MAX) {
        return Err(Error::Gsp("WPR2 baseline pair unavailable or unstable"));
    }
    if mmio.read(regs::PMC_BOOT_0) != expected_boot0 {
        return Err(Error::Gsp("WPR2 baseline chip identity changed"));
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    struct Fake {
        boot0: u32,
        values: [u32; 4],
        next: usize,
        reads: Vec<u32>,
    }
    impl Mmio for Fake {
        fn read(&mut self, offset: u32) -> u32 {
            self.reads.push(offset);
            match offset {
                regs::PMC_BOOT_0 => self.boot0,
                regs::PFB_WPR2_ADDR_LO | regs::PFB_WPR2_ADDR_HI => {
                    let v = self.values[self.next];
                    self.next += 1;
                    v
                }
                _ => panic!("unexpected register"),
            }
        }
        fn write(&mut self, _: u32, _: u32) { panic!("read-only WPR2 probe wrote BAR0") }
    }
    fn fake(values: [u32; 4]) -> Fake {
        Fake { boot0: 0xb740_00a1, values, next: 0, reads: Vec::new() }
    }

    #[test]
    fn reads_only_guarded_stable_bounds() {
        let mut mmio = fake([0x01ff_e000, 0, 0x01ff_e000, 0]);
        assert_eq!(observe_stable(&mut mmio, 0xb740_00a1),
                   Ok(Wpr2Pair { lo: 0x01ff_e000, hi: 0 }));
        assert_eq!(mmio.reads, [
            regs::PMC_BOOT_0, regs::PFB_WPR2_ADDR_LO, regs::PFB_WPR2_ADDR_HI,
            regs::PFB_WPR2_ADDR_LO, regs::PFB_WPR2_ADDR_HI, regs::PMC_BOOT_0,
        ]);
    }

    #[test]
    fn rejects_unstable_and_unavailable_bounds_without_writes() {
        assert!(observe_stable(&mut fake([1, 0xe00, 2, 0xe00]), 0xb740_00a1).is_err());
        assert!(observe_stable(&mut fake([1, u32::MAX, 1, u32::MAX]), 0xb740_00a1).is_err());
        let mut wrong = fake([0; 4]);
        assert!(observe_stable(&mut wrong, 0x1234).is_err());
        assert_eq!(wrong.next, 0);
    }
}
