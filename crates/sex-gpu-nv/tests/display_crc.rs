use sex_gpu_nv::{display_crc::{self, Source}, scanout::Method};

#[test]
fn core_append_is_bounded_and_does_not_touch_prior_commit() {
    let mut page = [0xa5u8; 512];
    let original = page;
    assert!(display_crc::append_core_probe(&mut page[..495], 114, 0,
        0xf000_0002, Source::Sor0).is_err());
    assert_eq!(page, original);
    let next = display_crc::append_core_probe(&mut page, 114, 0,
        0xf000_0002, Source::Sor0).unwrap();
    assert_eq!(next, 124);
    assert_eq!(&page[..456], &original[..456]);
    let expected = [
        (1u32 << 18) | 0x2180, 0xf000_0002,
        (1u32 << 18) | 0x2184, 0x0005_0020,
        (1u32 << 18) | 0x0218, 0,
        (1u32 << 18) | 0x021c, 0,
        (1u32 << 18) | 0x0200, 1,
    ];
    for (index, word) in expected.iter().enumerate() {
        assert_eq!(&page[456 + index * 4..460 + index * 4], &word.to_le_bytes());
    }
    assert_eq!(&page[496..], &original[496..]);
}

#[test]
fn crc_ramht_context_is_writable_bounded_and_separate() {
    use sex_gpu_nv::{display_ramht, layout::Range};
    let image = Range { addr: 0x220_0000, size: 0x7f_0000 };
    let sync = Range { addr: 0x209_0000, size: 0x1000 };
    let crc = Range { addr: 0x2a0_0000, size: 0x1_0000 };
    let bindings = display_ramht::fresh_r535_bindings_with_crc(0,
        0xfb00_0000, 0xf000_0000, 0xf000_0002, 0x1000,
        image, sync, crc, 8 << 30).unwrap();
    let tail = bindings[19];
    assert!(bindings[..19].iter().all(|b| b.slot != tail.slot));
    assert_eq!(tail.entry[0], 0xf000_0002);
    assert_eq!((tail.entry[1] >> 25) & 0x1f, 0);
    assert_eq!((tail.entry[1] >> 9) & 0xfff0, 0x2260);
    assert_eq!(tail.descriptor,
        [0x45, (crc.addr >> 8) as u32, 0, ((crc.addr + crc.size - 1) >> 8) as u32, 0]);
    assert!(display_ramht::fresh_r535_bindings_with_crc(0,
        0xfb00_0000, 0xf000_0000, 0xf000_0001, 0x1000,
        image, sync, crc, 8 << 30).is_err());
    assert!(display_ramht::fresh_r535_bindings_with_crc(0,
        0xfb00_0000, 0xf000_0000, 0xf000_0002, 0x1000,
        image, sync, Range { addr: 0x220_0000, size: 0x1_0000 }, 8 << 30).is_err());
}

#[test]
fn c67d_crc_methods_match_r535_and_reject_bad_context() {
    assert_eq!(display_crc::enable_methods(0, 0xface_0001, Source::Sor0).unwrap(), [
        Method(0x2180, 0xface_0001), Method(0x2184, 0x0005_0020),
    ]);
    assert_eq!(display_crc::enable_methods(1, 0xface_0001, Source::Raster).unwrap(), [
        Method(0x2580, 0xface_0001), Method(0x2584, 0x20),
    ]);
    assert!(display_crc::enable_methods(4, 1, Source::Sor0).is_err());
    assert!(display_crc::enable_methods(0, 0, Source::Sor0).is_err());
}

#[test]
fn crc_notifier_layout_matches_nouveau_c37d() {
    let mut page = [0u8; display_crc::NOTIFIER_BYTES];
    page[..4].copy_from_slice(&1u32.to_le_bytes());
    let last = display_crc::ENTRIES_OFFSET + (display_crc::MAX_ENTRIES - 1) * display_crc::ENTRY_BYTES;
    for (word, value) in [(0, 9u32), (1, 10), (3, 11), (4, 12), (5, 13), (6, 14)] {
        page[last + word * 4..last + word * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    assert_eq!(display_crc::context_status(&page).unwrap(), (true, 0));
    let entry = display_crc::decode_entry(&page, display_crc::MAX_ENTRIES - 1).unwrap();
    assert_eq!((entry.status, entry.compositor_crc, entry.raster_crc, entry.output_crc),
               ([9, 10], 11, 12, [13, 14]));
    assert!(display_crc::decode_entry(&page, display_crc::MAX_ENTRIES).is_err());
    assert!(display_crc::decode_entry(&page[..4096], 0).is_err());
}

#[test]
fn published_sor_crc_uses_nouveau_zero_sentinel() {
    let mut words = [0u32; 8];
    words[0] = 0x8000_0000;
    words[3] = 0x0a27_c0e0;
    words[4] = 0xa6d2_678a;
    assert_eq!(display_crc::published_sor_triple(words), None);
    words[5] = 0x8ad7_5d51;
    assert_eq!(display_crc::published_sor_triple(words),
        Some([0x0a27_c0e0, 0xa6d2_678a, 0x8ad7_5d51]));
}
