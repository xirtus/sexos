use sex_gpu_nv::sor::*;

#[test]
fn saved_map_and_external_assignment_are_distinct() {
    assert_eq!(DFP_ASSIGN_SOR, 0x731152);
    assert_eq!(query_saved_map(), [0; 80]);
    let mut p = external_assignment(0x2000, 1).unwrap();
    let mut expected = [0; 80];
    expected[5] = 0x20;
    expected[8] = 1;
    assert_eq!(p, expected);
    p[57] = 0x20; // tagged SOR2 displayMask
    p[60] = 1; // SINGLE
    assert_eq!(assigned_external(&p, 0x2000, 1).unwrap(), 2);
    assert!(assigned_external(&p, 0x1000, 1).is_err());
    p[72] = 4;
    assert!(assigned_external(&p, 0x2000, 1).is_err());
    p[72] = 0;
    p[8] = 4;
    assert!(assigned_external(&p, 0x2000, 4).is_err());
    p[8] = 1;
    p[41] = 0x20;
    assert!(assigned_external(&p, 0x2000, 1).is_err());
    p[41] = 0;
    p[60] = 2;
    assert!(assigned_external(&p, 0x2000, 1).is_err());
    assert!(decode_map(&p[..79]).is_err());
    assert!(external_assignment(3, 0).is_err());
    assert!(external_assignment(0, 0).is_err());
}
