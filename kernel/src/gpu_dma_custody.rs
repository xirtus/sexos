// SPDX-License-Identifier: GPL-3.0-only
//! Read-only proof that a quarantined GPU pool still has its BOOT mapping.
//! This never grants DMA reuse or a replacement epoch.

const PAGE: u64 = 4096;

pub(super) fn pool_identity_mapped(
    base: u64,
    bytes: u64,
    required_rights: u8,
    mut translate: impl FnMut(u64) -> Option<(u64, u8)>,
) -> bool {
    if base == 0 || base % PAGE != 0 || bytes == 0 || bytes % PAGE != 0
        || base.checked_add(bytes).is_none()
    { return false; }
    let end = base + bytes;
    let mut at = base;
    while at < end {
        match translate(at) {
            Some((physical, rights)) if physical == at && rights & required_rights == required_rights => {}
            _ => return false,
        }
        at += PAGE;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_every_page_and_both_dma_permissions() {
        let base = 0x5000_0000;
        let bytes = 4 * PAGE;
        assert!(pool_identity_mapped(base, bytes, 3, |at| Some((at, 3))));
        assert!(!pool_identity_mapped(base, bytes, 3, |at| {
            (at != base + 2 * PAGE).then_some((at, 3))
        }));
        assert!(!pool_identity_mapped(base, bytes, 3, |at| {
            Some((if at == base + PAGE { at + PAGE } else { at }, 3))
        }));
        assert!(!pool_identity_mapped(base, bytes, 3, |at| Some((at, if at == base + PAGE { 1 } else { 3 }))));
    }

    #[test]
    fn refuses_invalid_or_wrapping_pool_ranges() {
        for (base, bytes) in [(0, PAGE), (1, PAGE), (PAGE, 0), (PAGE, 1), (u64::MAX - PAGE + 1, 2 * PAGE)] {
            assert!(!pool_identity_mapped(base, bytes, 3, |_| panic!("invalid range translated")));
        }
    }
}
