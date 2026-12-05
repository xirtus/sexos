// SPDX-License-Identifier: GPL-3.0-only
//! Unit tests of `kernel/src/fpu.rs`, included there under `cfg(test)`.
use super::*;
#[test]
fn init_masks_every_exception() {
    let s = FpuState::INIT;
    assert_eq!(u16::from_le_bytes([s.0[0], s.0[1]]), 0x037F);
    assert_eq!(u32::from_le_bytes([s.0[24], s.0[25], s.0[26], s.0[27]]), 0x1F80);
    assert_eq!(core::mem::align_of::<FpuState>(), 64);
    // Standard form, x87+SSE present, reserved header bytes zero (XRSTOR #GPs otherwise).
    assert_eq!(s.0[512], 0b11);
    assert!(s.0[513..576].iter().all(|&b| b == 0));
}
#[test]
fn area_fits_avx512_standard_layout() {
    // Hi16_ZMM is component 7 at standard offset 1664, 1024 bytes; PKRU (2688) is excluded.
    assert_eq!(AREA, 1664 + 1024);
    assert_eq!(AREA % 64, 0);
}
