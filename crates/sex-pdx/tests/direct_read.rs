// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Direct reads hand programs sexfs's block checksums: `block_sum` must stay sexfs's
//! `checksum` (crates/sexfs/tests/read_runs.rs pins the same value).
use sex_pdx::fs::block_sum;

#[test]
fn block_sum_is_sexfs_checksum() {
    let block: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(31).wrapping_add(7) & 0xFF) as u8).collect();
    assert_eq!(block_sum(&block), 0x9f7b_91ad_31f9_c688);
}
