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

#[test]
fn copy_leaf_vs_pinned_uvm_c_encoders() {
    // The two UVM encoders use GENERIC_MEMORY (kind 6); the GA104 copy staging
    // profile uses Nouveau's uncompressed pitch (kind 0). Compare every other bit.
    let vectors: &[(u8, u8, u64, u64)] = include!("common/uvm_leaf.inc");
    assert_eq!(vectors.len(), 32);
    for &(ap, prot, page, uvm) in vectors {
        let aperture = match ap {
            0 => LocalVideo,
            1 => CoherentSystem,
            _ => panic!("aperture"),
        };
        let access = match prot {
            1 => ReadOnly,
            2 => ReadWrite,
            _ => panic!("access"),
        };
        let word = copy_leaf(aperture, page..page + 4096, page, access);
        let accepted = page % 4096 == 0
            && match aperture {
                LocalVideo => page < 1 << 37,
                CoherentSystem => page != 0 && page < 1 << 47,
            };
        assert_eq!(uvm >> 56, 6);
        if accepted {
            assert_eq!(
                word,
                Some(uvm ^ (6 << 56)),
                "ap={ap} prot={prot} page={page:#x}"
            );
        } else {
            // UVM's low-level C helper can emit a word for these inputs; the
            // SexOS encoder validates alignment, DMA width and its staging scope.
            assert_eq!(word, None, "ap={ap} prot={prot} page={page:#x}");
        }
    }
}
