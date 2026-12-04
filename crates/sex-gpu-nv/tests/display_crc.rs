use sex_gpu_nv::{display_crc::{self, Source}, scanout::Method};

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
