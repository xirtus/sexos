use sex_gpu_nv::display_notifier::*;

#[test]
fn owner_completion_is_independent_of_interlocked_window_update() {
    assert_eq!(core_context(0xfe).unwrap().packet(), [0x40208, 0xfe]);
    let golden = [
        [0x4020c, 0x1000],
        [0x40218, 0],
        [0x4021c, 0],
        [0x40200, 1],
        [0x4020c, 0],
    ];
    assert_eq!(core_update(0).map(|m| m.packet()), golden);
    assert_eq!(core_update(4)[2].packet(), [0x4021c, 4]);
    assert!(core_context(0).is_err());
    assert_eq!(
        window_arm(0xfd, 2, false).unwrap().map(|m| m.packet()),
        [[0x4021c, 0xfd], [0x40220, 0xe0]]
    );
    assert_eq!(window_arm(0xfd, 2, true).unwrap()[1].1, 0xf0);
    assert!(window_arm(1, 8, false).is_err());
    let mut page = [0; 4096];
    page[..16].copy_from_slice(&NOT_BEGUN_RECORD);
    assert_eq!(Record::Core.status(&page).unwrap(), Status::NotBegun);
    page[..4].copy_from_slice(&0x80000137u32.to_le_bytes());
    page[0xe3] = 0x40;
    assert_eq!(Record::Core.status(&page).unwrap(), Status::Finished);
    let window = Record::Window {
        id: 2,
        alternate: false,
    };
    assert_eq!(window.status(&page).unwrap(), Status::Begun);
    assert_eq!(
        Record::Window {
            id: 2,
            alternate: true
        }
        .status(&page)
        .unwrap(),
        Status::NotBegun
    );
    page[3] = 0xc0;
    assert!(Record::Core.status(&page).is_err());
    assert!(window.status(&page[..16]).is_err());
}
