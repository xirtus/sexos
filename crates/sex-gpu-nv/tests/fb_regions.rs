// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_gpu_nv::rm::{StaticInfo, STATIC_INFO_SIZE};

fn reply(regions: &[(u64, u64, u64, bool, bool)]) -> [u8; STATIC_INFO_SIZE] {
    let mut info = [0; STATIC_INFO_SIZE];
    info[840..844].copy_from_slice(&(regions.len() as u32).to_le_bytes());
    for (row, &(base, limit, reserved, iso, protected)) in info[848..].chunks_exact_mut(48).zip(regions) {
        row[..8].copy_from_slice(&base.to_le_bytes());
        row[8..16].copy_from_slice(&limit.to_le_bytes());
        row[16..24].copy_from_slice(&reserved.to_le_bytes());
        row[29] = iso as u8;
        row[30] = protected as u8;
    }
    info
}

#[test]
fn inventory_keeps_addresses_and_rm_restrictions() {
    let bytes = reply(&[(10, 19, 3, false, false), (0, 9, 0, true, false),
                        (20, 39, 0, true, true), (u64::MAX, u64::MAX, 0, false, false)]);
    let info = StaticInfo::parse(&bytes).unwrap();
    assert_eq!((info.fb_regions, info.fb_usable), (4, 11));
    assert_eq!(info.regions()[0].reserved, 3);
    assert!(info.regions()[2].protected);
    let usable: Vec<_> = info.usable_regions().map(|r| (r.base, r.limit, r.supports_iso)).collect();
    assert_eq!(usable, [(0, 9, true), (u64::MAX, u64::MAX, false)]);
    assert!(StaticInfo::parse(&reply(&[])).unwrap().regions().is_empty());
}

#[test]
fn malformed_inventory_is_rejected() {
    for bytes in [
        reply(&[(0, 0, 0, false, false); 17]),
        reply(&[(5, 4, 0, false, false)]),
        reply(&[(0, u64::MAX, 0, false, false)]),
        reply(&[(0, 0, 0, false, false), (1, u64::MAX, 0, false, false)]),
        reply(&[(1, 4, 5, false, false)]),
        reply(&[(8, 12, 0, false, false), (6, 8, 1, false, true)]),
    ] {
        assert!(StaticInfo::parse(&bytes).is_err());
    }
}

#[test]
fn display_heap_requires_both_capabilities_and_no_rm_restrictions() {
    for compressed in [false, true] {
        for iso in [false, true] {
            for protected in [false, true] {
                for reserved in [0, 1] {
                    let mut bytes = reply(&[(0, 65535, reserved, iso, protected)]);
                    bytes[848 + 28] = u8::from(compressed);
                    let info = StaticInfo::parse(&bytes).unwrap();
                    let region = &info.regions()[0];
                    let unrestricted = !protected && reserved == 0;
                    assert_eq!(region.supports_compressed, compressed);
                    assert_eq!(region.display_heap_eligible(), unrestricted && iso && compressed);
                    assert_eq!(info.fb_usable, if unrestricted { 65536 } else { 0 });
                }
            }
        }
    }
}
