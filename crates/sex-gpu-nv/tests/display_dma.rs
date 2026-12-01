use sex_gpu_nv::display_dma::*;

#[test]
fn core_and_window_setup_match_r535_layout() {
    assert_eq!(PUSHBUFFER_CONTROL, 0x20800a58);
    for (channel, class, instance) in [
        (Channel::Core, 0xc67du32, 0u32),
        (Channel::Window(5), 0xc67e, 5),
    ] {
        let p = fresh_coherent_channel(channel, 0x20, 0xbb, 0xc6700000, 0x12_34567000).unwrap();
        let words = |b: &[u8]| {
            b.chunks_exact(4)
                .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(&p.pushbuffer),
            [1, 0, 0x34567000, 0x12, 4095, 0, 1, class, instance, 1]
        );
        assert_eq!(
            words(&p.alloc),
            [
                0xbb,
                0xc6700000,
                class << 16 | instance,
                class,
                0,
                32,
                0,
                0,
                instance,
                0,
                0,
                0,
                0,
                0,
                0,
                0
            ]
        );
        let mut reply = p.alloc[..32].to_vec();
        assert!(p.check_alloc_reply(&reply).is_ok());
        assert!(p.check_alloc_reply(&reply[..31]).is_err());
        reply[16] = 0x56;
        assert!(p.check_alloc_reply(&reply).is_err());
        reply[16] = 0;
        reply[8] ^= 1;
        assert!(p.check_alloc_reply(&reply).is_err());
    }
}

#[test]
fn rejects_unavailable_windows_and_invalid_dma_pages() {
    for (channel, page) in [
        (Channel::Window(1), 4096),
        (Channel::Window(8), 4096),
        (Channel::Core, 0),
        (Channel::Core, 4097),
        (Channel::Core, 1 << 40),
    ] {
        assert!(fresh_coherent_channel(channel, 1, 1, 2, page).is_err());
    }
}
