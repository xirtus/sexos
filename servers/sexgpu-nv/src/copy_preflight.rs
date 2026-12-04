// SPDX-License-Identifier: GPL-3.0-only
//! The VRAM-write probe requires zero accumulated VT-d faults and overflows.

pub(super) fn fault_free(drained: u64, page_zero_reads: u64, unit_overflows: Option<u64>) -> bool {
    // Drained is the total and includes any faults outside the page-zero class.
    drained == 0 && page_zero_reads == 0 && unit_overflows == Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_fault_and_overflow_counters_to_be_known_zero() {
        assert!(fault_free(0, 0, Some(0)));
        for (drained, zero, overflows) in [
            (128, 128, Some(15)), // v105's briefly stable, faulted baseline
            (1, 1, Some(0)),
            (1, 0, Some(0)),
            (0, 1, Some(0)),
            (0, 0, Some(1)),
            (0, 0, None),
        ] {
            assert!(!fault_free(drained, zero, overflows));
        }
    }
}
