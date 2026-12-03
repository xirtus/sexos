// SPDX-License-Identifier: GPL-3.0-only
//! Read-only classification of a crashed GA104's cold-wake observations.
//!
//! R535 Nouveau's `r535_gsp_booter_unload` checks WPR2_HI after the signed
//! SEC2 unload. A zero observed here is only a firmware-state clue: this
//! classifier never grants FLR, a new GPU epoch, or old-DMA retirement.

#[derive(Clone, Copy)]
pub(crate) struct Bar0 {
    pub boot0: u32,
    pub wpr2_hi: u32,
    pub riscv_cpuctl: u32,
    pub flush_low: u32,
    pub flush_high: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dma {
    pub did: u16,
    pub requester_count: usize,
    pub pool_base: u64,
    pub pool_bytes: u64,
    pub pool_intact: bool,
    pub loans: usize,
    pub stuck_pages: u64,
    pub faults: u64,
    pub page_zero_reads: u64,
    pub overflows: u64,
    pub pending_fault: bool,
}

impl Dma {
    fn qualified(self) -> bool {
        self.requester_count == 1 && self.pool_base == 0x5000_0000
            && self.pool_bytes == 64 << 20 && self.pool_intact && self.loans == 0
            && self.stuck_pages == 0 && self.faults == 0 && self.page_zero_reads == 0
            && self.overflows == 0 && !self.pending_fault
    }
}

/// Bracket the volatile snapshot with the same qualified PCI/DMA custody.
/// A failed preflight never invokes the BAR0 reader.
pub(crate) fn measure<S: Eq, B>(
    mut custody: impl FnMut() -> Result<(S, Dma), &'static str>,
    bar0: impl FnOnce() -> Result<B, &'static str>,
) -> Result<(B, Dma), &'static str> {
    let before = custody()?;
    if !before.1.qualified() {
        return Err("old_dma_custody_unqualified");
    }
    let observation = bar0()?;
    let after = custody()?;
    if before != after {
        return Err("survivor_custody_changed_during_reads");
    }
    Ok((observation, after.1))
}

/// Every outcome retains quarantine. `observed_clear` is only a firmware observation.
pub(crate) fn classify(bar0: Bar0) -> &'static str {
    if (bar0.boot0 >> 20) & 0x1ff != 0x174 { return "bar0_identity_unqualified"; }
    if bar0.wpr2_hi != 0 { return "wpr2_still_armed"; }
    if bar0.riscv_cpuctl & (1 << 7) != 0 { return "gsp_riscv_active"; }
    if bar0.flush_low != 0 || bar0.flush_high != 0 { return "flush_state_not_clear"; }
    "observed_clear_reset_unproven"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar0() -> Bar0 {
        Bar0 { boot0: 0xb740_00a1, wpr2_hi: 0, riscv_cpuctl: 0,
            flush_low: 0, flush_high: 0 }
    }
    fn dma() -> Dma {
        Dma { did: 3, requester_count: 1, pool_base: 0x5000_0000, pool_bytes: 64 << 20,
            pool_intact: true, loans: 0, stuck_pages: 0, faults: 0,
            page_zero_reads: 0, overflows: 0, pending_fault: false }
    }

    #[test]
    fn v151_wpr2_stays_a_stop_even_when_old_pool_is_intact() {
        let mut observed = bar0();
        observed.wpr2_hi = 0xe00;
        assert_eq!(classify(observed), "wpr2_still_armed");
    }

    #[test]
    fn zero_wpr2_is_only_an_observation_and_never_releases_dma() {
        assert_eq!(classify(bar0()), "observed_clear_reset_unproven");
        let other_chip = Bar0 { boot0: 0xb720_00a1, ..bar0() };
        assert_eq!(classify(other_chip), "bar0_identity_unqualified");
    }

    #[test]
    fn unsafe_custody_prevents_bar0_reads() {
        let mut bad = dma();
        bad.pending_fault = true;
        assert!(matches!(measure(|| Ok(((), bad)), || -> Result<(), _> {
            panic!("BAR0 read without qualified old DMA")
        }), Err("old_dma_custody_unqualified")));
        assert!(matches!(measure::<(), ()>(|| Err("sibling_not_quiet"), || {
            panic!("BAR0 read without sibling containment")
        }), Err("sibling_not_quiet")));
    }

    #[test]
    fn rejects_sibling_or_dma_domain_change_during_reads() {
        let mut next = [(false, dma()), (true, dma())].into_iter();
        assert!(matches!(measure(|| Ok(next.next().unwrap()), || Ok(())),
                         Err("survivor_custody_changed_during_reads")));
        let changed = Dma { did: 4, ..dma() };
        let mut next = [((), dma()), ((), changed)].into_iter();
        assert!(matches!(measure(|| Ok(next.next().unwrap()), || Ok(())),
                         Err("survivor_custody_changed_during_reads")));
        let mut next = [Ok(((), dma())), Err("quarantine_not_held")].into_iter();
        assert!(matches!(measure(|| next.next().unwrap(), || Ok(())),
                         Err("quarantine_not_held")));
        assert!(matches!(measure(|| Ok(((), dma())), || Ok(0xe00)), Ok((0xe00, _))));
    }

    #[test]
    fn active_gsp_or_dirty_flush_blocks_clear_observation() {
        let mut observed = bar0();
        observed.riscv_cpuctl = 1 << 7;
        assert_eq!(classify(observed), "gsp_riscv_active");
        observed.riscv_cpuctl = 0;
        observed.flush_low = 0x5000100;
        assert_eq!(classify(observed), "flush_state_not_clear");
    }
}
