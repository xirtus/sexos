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

#[derive(Clone, Copy)]
pub(crate) struct Dma {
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

/// Every outcome retains quarantine. `observed_clear` is not a reset receipt.
pub(crate) fn classify(quarantine_held: bool, bar0: Bar0, dma: Dma) -> &'static str {
    if !quarantine_held { return "quarantine_not_held"; }
    if dma.requester_count != 1 || dma.pool_base != 0x5000_0000
        || dma.pool_bytes != 64 << 20 || !dma.pool_intact || dma.loans != 0
        || dma.stuck_pages != 0 || dma.faults != 0 || dma.page_zero_reads != 0
        || dma.overflows != 0 || dma.pending_fault
    { return "old_dma_custody_unqualified"; }
    if bar0.boot0 == 0 || bar0.boot0 == u32::MAX { return "bar0_identity_unqualified"; }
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
        Dma { requester_count: 1, pool_base: 0x5000_0000, pool_bytes: 64 << 20,
            pool_intact: true, loans: 0, stuck_pages: 0, faults: 0,
            page_zero_reads: 0, overflows: 0, pending_fault: false }
    }

    #[test]
    fn v151_wpr2_stays_a_stop_even_when_old_pool_is_intact() {
        let mut observed = bar0();
        observed.wpr2_hi = 0xe00;
        assert_eq!(classify(true, observed, dma()), "wpr2_still_armed");
    }

    #[test]
    fn zero_wpr2_is_only_an_observation_and_never_releases_dma() {
        assert_eq!(classify(true, bar0(), dma()), "observed_clear_reset_unproven");
        assert_eq!(classify(false, bar0(), dma()), "quarantine_not_held");
        let mut bad = dma();
        bad.faults = 1;
        assert_eq!(classify(true, bar0(), bad), "old_dma_custody_unqualified");
        bad = dma();
        bad.pool_base += 4096;
        assert_eq!(classify(true, bar0(), bad), "old_dma_custody_unqualified");
        bad = dma();
        bad.page_zero_reads = 1;
        assert_eq!(classify(true, bar0(), bad), "old_dma_custody_unqualified");
        bad = dma();
        bad.pending_fault = true;
        assert_eq!(classify(true, bar0(), bad), "old_dma_custody_unqualified");
        bad = dma();
        bad.requester_count = 2;
        assert_eq!(classify(true, bar0(), bad), "old_dma_custody_unqualified");
    }

    #[test]
    fn active_gsp_or_dirty_flush_blocks_clear_observation() {
        let mut observed = bar0();
        observed.riscv_cpuctl = 1 << 7;
        assert_eq!(classify(true, observed, dma()), "gsp_riscv_active");
        observed.riscv_cpuctl = 0;
        observed.flush_low = 0x5000100;
        assert_eq!(classify(true, observed, dma()), "flush_state_not_clear");
    }
}
