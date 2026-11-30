// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The region a program file is read into grows with the machine (program_store::image_bytes).
use sex_pdx::program_store::{image_bytes, IMAGE_BYTES, IMAGE_BYTES_MAX};

#[test]
fn region_follows_the_machine() {
    const GIB: u64 = 1 << 30;
    assert_eq!(image_bytes(0), IMAGE_BYTES);
    assert_eq!(image_bytes(GIB / 2), IMAGE_BYTES);
    assert_eq!(image_bytes(GIB), IMAGE_BYTES);
    assert_eq!(image_bytes(4 * GIB - (100 << 20)), 128 << 20);
    assert_eq!(image_bytes(16 * GIB - (300 << 20)), 512 << 20);
    assert_eq!(image_bytes(16 * GIB), 1 << 30);
    assert_eq!(image_bytes(31 * GIB), 1 << 30);
    assert_eq!(image_bytes(u64::MAX), IMAGE_BYTES_MAX);
    for free in [GIB, 3 * GIB, 7 * GIB, 13 * GIB, 64 * GIB] {
        let bytes = image_bytes(free);
        assert!(bytes.is_power_of_two() && (IMAGE_BYTES..=IMAGE_BYTES_MAX).contains(&bytes));
    }
}
