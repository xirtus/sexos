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
