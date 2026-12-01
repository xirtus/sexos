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
