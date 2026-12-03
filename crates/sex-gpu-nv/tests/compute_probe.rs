// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::compute_probe::{draft, Error, Grid, Windows};
use sex_satin::{push, qmd};

fn windows() -> Windows {
    Windows {
        program: 0x10_0000..0x10_1000,
        root: 0x11_0000..0x11_1000,
        qmd: 0x12_0000..0x12_1000,
        scratch: 0x13_0000..0x14_0000,
        output: 0x17_0000..0x17_1000,
        push: 0x15_0000..0x15_1000,
        fence: 0x16_0000..0x16_1000,
    }
}

fn grid() -> Grid {
    Grid {
        registers: 16,
        local_size: [32, 1, 1],
        groups: [2, 1, 1],
        shared_bytes: 0,
        barriers: 0,
        root_bytes: 256,
        scratch_per_sm: 256,
        sm_count: 4,
        fence_token: 7,
    }
}

#[test]
fn r535_class_gate_builds_a_bounded_draft_with_distinct_release() {
    let w = windows();
    let p = draft(&[0xc56f, 0xc7c0, 0xc7b5], &w, grid()).unwrap();
    assert_eq!(p.qmd().get(qmd::QMD_MAJOR_VERSION), 3);
    assert_eq!(p.qmd().get(qmd::PROGRAM_ADDRESS_LOWER), w.program.start);
    assert_eq!(p.qmd().get(qmd::RELEASE0_ADDRESS_LOWER), w.fence.start);
    assert_eq!(p.qmd().get(qmd::RELEASE0_PAYLOAD_LOWER), 7);
    assert_eq!(p.qmd().get(qmd::RELEASE0_ENABLE), 1);
    assert_eq!(p.fence_token(), 7);
    assert_eq!(p.packet()[0], 0x2001_2000); // INC, one word, compute subchannel 1, SET_OBJECT.
    assert_eq!(p.packet()[1], push::AMPERE_COMPUTE_B);
    assert_eq!(p.gp_fifo_entry() as u32, w.push.start as u32);
    assert_eq!((p.gp_fifo_entry() >> 42) as usize, p.packet().len());
}

#[test]
fn missing_class_never_yields_a_packet() {
    assert!(matches!(draft(&[0xc7c0], &windows(), grid()), Err(Error::MissingChannelClass)));
    assert!(matches!(draft(&[0xc56f], &windows(), grid()), Err(Error::MissingComputeClass)));
}

#[test]
fn rejects_overlapping_or_unrepresentable_dma_windows() {
    let mut w = windows();
    w.fence = w.qmd.start + 4..w.qmd.start + 8;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::Overlap)));
    let mut w = windows();
    w.qmd = 0x12_0001..0x12_1001;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::InvalidRange("qmd"))));
    let mut w = windows();
    w.push = (1 << 40)..(1 << 40) + 4096;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &w, grid()), Err(Error::InvalidRange("push"))));
}

#[test]
fn rejects_fence_reuse_and_scratch_or_grid_overcommit() {
    let mut g = grid();
    g.fence_token = 0;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.scratch_per_sm = 0x1_0000;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.groups[2] = 0;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
    let mut g = grid();
    g.root_bytes = 131_072;
    assert!(matches!(draft(&[0xc56f, 0xc7c0], &windows(), g), Err(Error::InvalidLaunch)));
}

#[test]
fn gpfifo_length_matches_the_x17_r535_byte_encoding() {
    // The v7r3 Linux oracle recorded 36- and 116-byte entries at this VA:
    // byte length in high dword bits 30:8 equals dword count in bits 30:10.
    let va = 0x3f_fffa_0000;
    assert_eq!(push::try_gp_entry(va, 9), Some((0x243f_u64 << 32) | 0xfffa_0000));
    assert_eq!(push::try_gp_entry(va, 29), Some((0x743f_u64 << 32) | 0xfffa_0000));
}
