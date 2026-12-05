// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Direct reads hand programs sexfs's block checksums: `block_sum` must stay sexfs's
//! `checksum` (crates/sexfs/tests/read_runs.rs pins the same value).
use sex_pdx::fs::block_sum;

#[test]
fn block_sum_is_sexfs_checksum() {
    let block: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(31).wrapping_add(7) & 0xFF) as u8).collect();
    assert_eq!(block_sum(&block), 0x9f7b_91ad_31f9_c688);
}

#[test]
fn direct_verification_matches_scalar_for_full_groups_and_tails() {
    use sex_pdx::fs::verify_direct_blocks;
    let data: Vec<_> = (0..9 * 4096).map(|i| (i / 4096 + i % 251) as u8).collect();
    let sums: Vec<_> = data.chunks_exact(4096).flat_map(|b| block_sum(b).to_le_bytes()).collect();
    for n in 0..=9 {
        assert!(verify_direct_blocks(&data[..n * 4096], &sums[..n * 8]));
    }
    for i in 0..9 {
        let mut damaged = data.clone();
        damaged[(i + 1) * 4096 - 1] ^= 1;
        assert!(!verify_direct_blocks(&damaged, &sums));
    }
    assert!(!verify_direct_blocks(&data[1..], &sums));
    assert!(!verify_direct_blocks(&data, &sums[1..]));
}

#[test]
#[ignore = "run optimized for direct-read verification timings"]
fn benchmark_direct_verification() {
    use std::{hint::black_box, time::Instant};
    let data: Vec<_> = (0..32 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let sums: Vec<_> = data.chunks_exact(4096).flat_map(|b| block_sum(b).to_le_bytes()).collect();
    for grouped in [false, true, true, false] {
        let start = Instant::now();
        for _ in 0..12 {
            let bytes = black_box(&data[..]);
            let expected = black_box(&sums[..]);
            let good = if grouped {
                sex_pdx::fs::verify_direct_blocks(bytes, expected)
            } else {
                bytes.chunks_exact(4096).zip(expected.chunks_exact(8))
                    .all(|(b, s)| block_sum(b).to_le_bytes() == s)
            };
            assert!(good);
        }
        eprintln!("grouped={grouped} {:.2} GiB/s", 0.375 / start.elapsed().as_secs_f64());
    }
}
