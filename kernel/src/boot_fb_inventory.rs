// SPDX-License-Identifier: GPL-3.0-only
//! Immutable physical descriptions of Limine framebuffers, captured before admission.
use sex_pdx::nvidia_gpu::MAX_BOOT_FRAMEBUFFERS as MAX_FRAMES;

#[derive(Clone, Copy, Default)]
struct Frame { base: u64, pitch: u64, height: u64 }

pub(crate) struct Inventory { rows: [Frame; MAX_FRAMES], count: usize }

impl Inventory {
    pub(crate) fn capture(
        hhdm: u64, frames: impl ExactSizeIterator<Item = (u64, u64, u64)>,
        mut framebuffer_memory: impl FnMut(u64, u64) -> bool,
    ) -> Option<Self> {
        if hhdm < 0xffff_8000_0000_0000 || hhdm & 0xfff != 0 || frames.len() > MAX_FRAMES { return None; }
        let mut result = Self { rows: [Frame::default(); MAX_FRAMES], count: 0 };
        for (virtual_base, pitch, height) in frames {
            let base = virtual_base.checked_sub(hhdm)?;
            let bytes = pitch.checked_mul(height)?;
            let end = base.checked_add(bytes)?;
            if base == 0 || bytes == 0 || virtual_base.checked_add(bytes - 1).is_none()
                || !framebuffer_memory(base, end) { return None; }
            result.rows[result.count] = Frame { base, pitch, height };
            result.count += 1;
        }
        Some(result)
    }

    /// Export only the held GPU's matching console geometry and the number
    /// of boot descriptors checked. No unrelated framebuffer addresses escape.
    pub(crate) fn console(&self, bar1: u64, inst: u64) -> Option<[u64; 4]> {
        if bar1 == 0 || inst == 0 { return None; }
        let legacy = inst.checked_add(16 << 20)?;
        let mut found = Frame::default();
        for f in &self.rows[..self.count] {
            if f.base != bar1 && f.base != legacy { continue; }
            if found.base != 0 && found.base != f.base { return None; }
            // Every product was checked during capture.
            if f.pitch * f.height > found.pitch * found.height { found = *f; }
        }
        Some([self.count as u64, found.base, found.pitch, found.height])
    }

    /// Prove disjointness without probing live BAR sizes. A PCI memory BAR's
    /// power-of-two size divides its assigned base. The lowest set bit of the
    /// base thus bounds the aperture length from above.
    pub(crate) fn disjoint_from_bars(&self, bars: [u64; 3]) -> Option<bool> {
        for base in bars {
            if base == 0 || base & 0xf != 0 { return None; }
            let max_size = 1u64 << base.trailing_zeros();
            let end = base.checked_add(max_size)?;
            for frame in &self.rows[..self.count] {
                let frame_end = frame.base + frame.pitch * frame.height;
                if frame.base < end && base < frame_end { return Some(false); }
            }
        }
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const H: u64 = 0xffff_8000_0000_0000;

    #[test]
    fn checks_whole_frame_against_conservative_bar_extents() {
        let bars = [0x8300_0000, 0x60_0000_0000, 0x62_0000_0000];
        let disjoint = |base, bytes, bars| {
            Inventory::capture(H, [(H + base, bytes, 1)].into_iter(), |_, _| true)
                .unwrap().disjoint_from_bars(bars)
        };
        assert_eq!(disjoint(0x40_0000_0000, 0x7e_9000, bars), Some(true));
        assert_eq!(disjoint(bars[1] + 4096, 4096, bars), Some(false));
        assert_eq!(disjoint(bars[0] - 4096, 8192, bars), Some(false));
        assert_eq!(disjoint(bars[0] - 4096, 4096, bars), Some(true));
        assert_eq!(disjoint(0x1000, 4096, [0, bars[1], bars[2]]), None);
        assert_eq!(disjoint(0x1000, 4096, [1 << 63, bars[1], bars[2]]), None);
    }

    #[test]
    fn checks_entire_inventory_before_exporting_owned_geometry() {
        let rows = [(H + 0x1000, 64, 4), (H + 0x4000, 128, 4), (H + 0x4000, 256, 4)];
        let inv = Inventory::capture(H, rows.into_iter(), |base, end| base < end && end <= 0x5000).unwrap();
        assert_eq!(inv.console(0x4000, 0x2000), Some([3, 0x4000, 256, 4]));
        assert_eq!(inv.console(0x8000, 0x2000), Some([3, 0, 0, 0]));
        assert!(Inventory::capture(H, rows.into_iter(), |base, _| base == 0x4000).is_none());
        let both = [(H + 0x1000, 4, 1), (H + 0x2000 + (16 << 20), 4, 1)];
        let inv = Inventory::capture(H, both.into_iter(), |_, _| true).unwrap();
        assert!(inv.console(0x1000, 0x2000).is_none());
    }

    #[test]
    fn rejects_incomplete_or_invalid_geometry() {
        for row in [(H - 1, 4, 1), (u64::MAX, 4, 1), (H + 1, 0, 1), (H + 1, u64::MAX, 2)] {
            assert!(Inventory::capture(H, [row].into_iter(), |_, _| true).is_none());
        }
        assert!(Inventory::capture(H, [(H + 1, 4, 1); MAX_FRAMES + 1].into_iter(), |_, _| true).is_none());
        assert!(Inventory::capture(0, [].into_iter(), |_, _| true).is_none());
        let empty = Inventory::capture(H, [].into_iter(), |_, _| true).unwrap();
        assert_eq!(empty.console(1, 2), Some([0; 4]));
    }
}
