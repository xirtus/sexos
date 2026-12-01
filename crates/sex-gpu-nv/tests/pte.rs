// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::pte::{copy_leaf, Access::*, Aperture::*};

#[test]
fn copy_buffer_words_match_ver2() {
    let host = 0x5000_1000..0x5000_2000;
    assert_eq!(
        copy_leaf(CoherentSystem, host.clone(), host.start, ReadOnly),
        Some(0x0500_01cd)
    );
    assert_eq!(
        copy_leaf(CoherentSystem, host.clone(), host.start, ReadWrite),
        Some(0x0500_018d)
    );
    let video = 0x1_1234_5000..0x1_1234_6000;
    assert_eq!(
        copy_leaf(LocalVideo, video.clone(), video.start, ReadWrite),
        Some(0x1123_4581)
    );
    assert_eq!(
        copy_leaf(LocalVideo, video.clone(), video.start, ReadOnly),
        Some(0x1123_45c1)
    );
}

#[test]
fn rejects_spilling_pages_or_unrepresentable_addresses() {
    for (aperture, limit) in [(CoherentSystem, 1u64 << 47), (LocalVideo, 1 << 37)] {
        assert!(copy_leaf(aperture, limit - 4096..limit, limit - 4096, ReadWrite).is_some());
        assert!(copy_leaf(aperture, limit..limit + 4096, limit, ReadWrite).is_none());
        for (range, page) in [
            (0x1001..0x2000, 0x1000),
            (0x1000..0x1fff, 0x1000),
            (0x1000..0x3000, 0x1001),
            (0..u64::MAX, u64::MAX - 4095),
        ] {
            assert!(copy_leaf(aperture, range, page, ReadOnly).is_none());
        }
    }
    assert!(copy_leaf(CoherentSystem, 0..4096, 0, ReadWrite).is_none());
}
