//! GA104 framebuffer sysmem flush target used by Nouveau's R535 FB preinit.

use core::sync::atomic::{fence, Ordering};

use crate::{Dma, Mmio};

pub const PAGE_BYTES: usize = 4096;
// NVIDIA R535 GA100 dev_fb.h and Linux v6.13 nvkm/subdev/fb/gf100.c.
const LOW: u32 = 0x0010_0c10;
const HIGH: u32 = 0x0010_0c40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registers {
    pub low: u32,
    pub high: u32,
}

impl Registers {
    pub fn read(mmio: &mut impl Mmio) -> Self {
        Self { low: mmio.read(LOW), high: mmio.read(HIGH) }
    }

    pub fn matches(self, word: u32) -> bool {
        self.low == word && self.high == 0
    }

    /// True only when both `0x100c10` and `0x100c40` are zero (reset-consistent).
    pub fn is_cleared(self) -> bool {
        self.low == 0 && self.high == 0
    }
}

/// Verify that `NV_PFB_FBHUB_PCIE_FLUSH_SYSMEM_ADDR_{LO,HI}` (`0x100c10`/`0x100c40`)
/// have returned to `(0, 0)` before any DMA pool reuse across driver epochs.
pub fn verify_reset(mmio: &mut impl Mmio) -> Result<(), Registers> {
    let regs = Registers::read(mmio);
    if regs.is_cleared() { Ok(()) } else { Err(regs) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    BadPage,
    InitialRegisters(Registers),
    Readback { before: Registers, after: Registers, expected: u32 },
}

fn encode(bus: u64) -> Option<u32> {
    let page = PAGE_BYTES as u64;
    (bus != 0 && bus % page == 0 && bus <= (1u64 << 40) - page)
        .then_some((bus >> 8) as u32)
}

/// The caller provides an exclusive DMA page mapped for the lifetime of the
/// GPU service and keeps it separate from runtime DMA allocations.
pub fn publish(mmio: &mut impl Mmio, page: &mut Dma<'_>) -> Result<(u32, Registers, Registers), Error> {
    let word = encode(page.bus).filter(|_| page.len() == PAGE_BYTES).ok_or(Error::BadPage)?;
    let before = Registers::read(mmio);
    if before.low == u32::MAX || before.high != 0 {
        return Err(Error::InitialRegisters(before));
    }
    page.cpu.fill(0);
    fence(Ordering::SeqCst);
    // A sub-40-bit address needs only the low write performed by Nouveau.
    mmio.write(LOW, word);
    let after = Registers::read(mmio);
    if !after.matches(word) {
        return Err(Error::Readback { before, after, expected: word });
    }
    Ok((word, before, after))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Access { Read(u32), Write(u32, u32) }

    #[derive(Default)]
    struct Fake {
        low: u32,
        high: u32,
        drop_write: bool,
        accesses: Vec<Access>,
    }

    impl Mmio for Fake {
        fn read(&mut self, offset: u32) -> u32 {
            self.accesses.push(Access::Read(offset));
            match offset {
                LOW => self.low,
                HIGH => self.high,
                _ => panic!("unexpected register"),
            }
        }

        fn write(&mut self, offset: u32, value: u32) {
            assert_eq!(offset, LOW);
            self.accesses.push(Access::Write(offset, value));
            if !self.drop_write {
                self.low = value;
            }
        }
    }

    #[test]
    fn accepts_only_nonzero_aligned_pages_below_one_tib() {
        assert_eq!(encode(0), None);
        assert_eq!(encode(4097), None);
        assert_eq!(encode(4096), Some(0x10));
        assert_eq!(encode((1u64 << 40) - 4096), Some(0xffff_fff0));
        assert_eq!(encode(1u64 << 40), None);
    }

    #[test]
    fn publishes_only_low_then_flushes_posted_write_with_readback() {
        use Access::{Read, Write};

        let mut bytes = [0xff; PAGE_BYTES];
        let mut page = Dma::new(&mut bytes, 0x12_3456_7000);
        let mut mmio = Fake { low: 0x123, ..Fake::default() };
        let (word, before, after) = publish(&mut mmio, &mut page).unwrap();
        assert_eq!(word, 0x1234_5670);
        assert_eq!(before, Registers { low: 0x123, high: 0 });
        assert!(after.matches(word));
        assert_eq!(mmio.accesses, [Read(LOW), Read(HIGH), Write(LOW, word), Read(LOW), Read(HIGH)]);
        assert_eq!(bytes, [0; PAGE_BYTES]);
    }

    #[test]
    fn rejects_inherited_high_or_absent_device_and_detects_dropped_write() {
        let mut bytes = [0xff; PAGE_BYTES];
        let mut page = Dma::new(&mut bytes, 4096);
        for (low, high) in [(0, 1), (u32::MAX, u32::MAX)] {
            let mut mmio = Fake { low, high, ..Fake::default() };
            assert_eq!(publish(&mut mmio, &mut page), Err(Error::InitialRegisters(Registers { low, high })));
            assert_eq!(mmio.accesses, [Access::Read(LOW), Access::Read(HIGH)]);
            assert_eq!(page.cpu, &[0xff; PAGE_BYTES]);
        }
        let mut mmio = Fake { drop_write: true, ..Fake::default() };
        assert!(matches!(publish(&mut mmio, &mut page), Err(Error::Readback { expected: 0x10, .. })));
    }

    #[test]
    fn verify_reset_requires_both_flush_registers_zero() {
        let mut clean = Fake::default();
        assert_eq!(verify_reset(&mut clean), Ok(()));
        assert_eq!(clean.accesses, [Access::Read(LOW), Access::Read(HIGH)]);

        for (low, high) in [(0x0050_0100, 0), (0, 1), (u32::MAX, u32::MAX)] {
            let mut stale = Fake { low, high, ..Fake::default() };
            assert_eq!(verify_reset(&mut stale), Err(Registers { low, high }));
        }
    }
}
