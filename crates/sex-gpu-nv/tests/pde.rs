// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::pde::{plan, Level, WINDOW_BYTES};

#[test]
fn plans_both_r535_page_hierarchies() {
    let base = 1u64 << 32;
    let window = base..base + WINDOW_BYTES;
    let p = plan(0..1 << 49, window.clone(), 8192, 4096, 0, None).unwrap();
    assert_eq!((p.va_first, p.va_last), (0x1_0000_0000, 0x1_1fff_ffff));
    assert_eq!(p.levels(), &[
        Level { backing_offset: 4096, descriptor_bytes: 32, page_shift: 47 },
        Level { backing_offset: 0, descriptor_bytes: 4096, page_shift: 38 },
    ]);
    let p = plan(0..1 << 49, window, 12288, 4096, 0, Some(8192)).unwrap();
    assert_eq!(p.levels()[2], Level { backing_offset: 8192, descriptor_bytes: 4096, page_shift: 29 });
}

#[test]
fn rejects_invalid_window_or_backing() {
    let window = 0..WINDOW_BYTES;
    for (size, root, second, third) in [
        (4096, 0, 4096, None), (8192, 1, 4096, None), (8192, 0, 0, None),
        (12287, 0, 4096, Some(8192)), (12288, 0, 4096, Some(4096)),
        (u64::MAX, u64::MAX - 4095, 0, None),
    ] {
        assert!(plan(0..1 << 49, window.clone(), size, root, second, third).is_none());
    }
    assert!(plan(1..WINDOW_BYTES, window.clone(), 8192, 0, 4096, None).is_none());
    assert!(plan(0..WINDOW_BYTES - 1, window, 8192, 0, 4096, None).is_none());
    for invalid in [1..WINDOW_BYTES + 1, 0..WINDOW_BYTES - 1, WINDOW_BYTES..0] {
        assert!(plan(0..1 << 49, invalid, 8192, 0, 4096, None).is_none());
    }
}

#[test]
fn fresh_small_table_pairs_and_bounds() {
    use sex_gpu_nv::pde::install_fresh_small_table;
    let mut image = [0u8; 4096];
    let base = 1u64 << 32;
    let va = base + (255 << 21);
    let page = (1u64 << 37) - 4096;
    let backing = page..page + 4096;
    let mut expected = image;
    expected[4088..].copy_from_slice(&0x1ffff_ff02u64.to_le_bytes());
    assert_eq!(install_fresh_small_table(&mut image, base, va, backing.clone(), page), Some(()));
    assert_eq!(image, expected);
    assert_eq!(install_fresh_small_table(&mut image, base, va, backing.clone(), page), None);
    image[0] = 8; // sparse big-page entry
    let before = image;
    for (dir, addr, range, pt) in [
        (base, base, backing.clone(), page),
        (base, base - (1 << 21), backing.clone(), page),
        (base, base + (1 << 29), backing.clone(), page),
        (base, va + 1, backing.clone(), page),
        (base + 1, va, backing.clone(), page),
        (1 << 49, 1 << 49, backing.clone(), page),
        (base, va - (1 << 21), page..page+4095, page),
        (base, va - (1 << 21), backing.clone(), page+1),
        (base, va - (1 << 21), 0..u64::MAX, 1 << 37),
    ] {
        assert_eq!(install_fresh_small_table(&mut image, dir, addr, range, pt), None);
        assert_eq!(image, before);
    }
}
