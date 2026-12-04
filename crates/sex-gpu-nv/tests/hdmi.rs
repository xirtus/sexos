use sex_gpu_nv::{hdmi::*, sor};
#[test]
fn acquired_external_route_yields_ordered_hdmi_controls_and_core_methods() {
    let mut a = sor::external_assignment(0x2000, 1).unwrap();
    a[57] = 0x20;
    a[60] = 1;
    let caps = SinkCaps {
        scdc: true,
        scrambling: true,
        scramble_low_rates: false,
    };
    let plan = |a: &[u8], link, head, caps| vic16_fragments(a, 0x2000, 1, link, head, 0xf, caps);
    let f = plan(&a, 2, 1, caps).unwrap();
    assert_eq!(
        f.controls,
        [
            (0x730273, [0, 0, 0, 0, 0, 32, 0, 0, 1, 0, 0, 0]),
            (0x730293, [0, 0, 0, 0, 0, 32, 0, 0, 5, 0, 0, 0])
        ]
    );
    assert_eq!(
        f.core.map(|m| m.packet()),
        [[0x42420, 0x2000], [0x40340, 0x202]]
    );
    assert_eq!(plan(&a, 3, 1, caps).unwrap().core[1].1, 0x102);
    assert!(plan(&a, 0, 1, caps).is_err());
    assert!(plan(&a, 1, 4, caps).is_err());
    assert!(plan(
        &a,
        1,
        1,
        SinkCaps {
            scdc: false,
            ..caps
        }
    )
    .is_err());
    a[72] = 4;
    assert!(plan(&a, 1, 1, caps).is_err());
}

#[test]
fn avi_vic16_checksum_and_od_packet_abi() {
    // NVIDIA 535.113.01 ctrl0073specific.h and nvtypes.h. Guard against
    // confusing the tail padding with padding before aPacket.
    #[repr(C)]
    struct R535OdPacket {
        sub_device_instance: u32,
        display_id: u32,
        transmit_control: u32,
        packet_size: u32,
        target_head: u32,
        use_psr_head: u8,
        packet: [u8; 36],
    }
    assert_eq!(core::mem::offset_of!(R535OdPacket, packet), 21);
    assert_eq!(core::mem::size_of::<R535OdPacket>(), 60);
    assert_eq!(SET_OD_PACKET, 0x730288);
    let golden = [
        0x82, 2, 13, 0x25, 0x12, 0x28, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(vic16_avi(false, false), golden);
    for (qs, h2, checksum) in [
        (false, false, 0x25),
        (true, false, 0x1d),
        (false, true, 0xe5),
        (true, true, 0xdd),
    ] {
        let p = vic16_avi(qs, h2);
        assert_eq!(p[3], checksum);
        assert_eq!(p.iter().copied().fold(0u8, u8::wrapping_add), 0);
    }
    let mut expected = [0u8; 60];
    expected[5] = 0x20;
    expected[8] = 1;
    expected[12] = 17;
    expected[21..38].copy_from_slice(&golden);
    assert_eq!(vic16_avi_control(0x2000, false, false).unwrap(), expected);
    for invalid in [0, 3] {
        assert!(vic16_avi_control(invalid, true, true).is_err());
    }
}

#[test]
fn vic16_respects_the_edid_tmds_limit() {
    use sex_gpu_nv::scanout::{plan_1080p60, select_hdmi_mode, HdmiMode, LinearImage};
    use sex_gpu_nv::Error;
    use sex_kms::edid::{Edid, HEADER};

    let fixture = |vics: &[u8], blocks: &[u8]| {
        let mut bytes = [0u8; 256];
        bytes[..8].copy_from_slice(&HEADER);
        bytes[18..21].copy_from_slice(&[1, 4, 0x80]);
        bytes[126] = 1;
        let blocks_start = 133 + vics.len();
        bytes[128..133].copy_from_slice(&[2, 3, (5 + vics.len() + blocks.len()) as u8, 0, 0x40 | vics.len() as u8]);
        bytes[133..blocks_start].copy_from_slice(vics);
        bytes[blocks_start..blocks_start + blocks.len()].copy_from_slice(blocks);
        for block in bytes.chunks_exact_mut(128) {
            block[127] = 0u8.wrapping_sub(block[..127].iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)));
        }
        Edid::parse(&bytes).unwrap()
    };
    let image = LinearImage { context: 1, offset: 0, allocation_bytes: 7680 * 1080, pitch_bytes: 7680 };
    let plan = |edid: &Edid| plan_1080p60(edid, 0, 0, 1, 1, image);
    let legacy = |rate| [0x67, 0x03, 0x0c, 0, 0, 0, 0, rate];

    for (rate, max) in [(0, None), (29, Some(145_000)), (30, Some(150_000))] {
        let edid = fixture(&[16], &legacy(rate));
        assert_eq!(edid.max_tmds_clock_khz, max);
        if rate == 29 {
            assert_eq!(plan(&edid).err(), Some(Error::Gsp("1080p60 exceeds sink TMDS clock limit")));
        } else {
            assert!(plan(&edid).is_ok());
        }
    }

    let forum_vsdb = [0x67, 0xd8, 0x5d, 0xc4, 1, 120, 0x80, 0];
    let forum_scdb = [0xe7, 0x79, 0, 0, 1, 120, 0x80, 0];
    for forum in [forum_vsdb, forum_scdb] {
        let edid = fixture(&[16], &[forum, legacy(29)].concat());
        assert_eq!(edid.max_tmds_clock_khz, Some(600_000));
        assert!(plan(&edid).is_ok());
    }

    // An HDMI VSDB that overruns the collection cannot declare a limit.
    assert_eq!(fixture(&[16], &[0x68, 0x03, 0x0c, 0, 0, 0, 0, 29]).max_tmds_clock_khz, None);

    for (vics, rate, expected) in [
        (&[4, 16][..], 30, Some(HdmiMode::P1080p60)),
        (&[16, 4][..], 29, Some(HdmiMode::P720p60)),
        (&[4][..], 15, Some(HdmiMode::P720p60)),
        (&[16, 4][..], 14, None),
        (&[16][..], 29, None),
    ] {
        assert_eq!(select_hdmi_mode(&fixture(vics, &legacy(rate))).ok(), expected);
    }
}
