// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
use sex_wifi_rtw::fw::{Container, Error, FwType, Image, SecureBoot};

/// Builds a header-version-0 image: `sections` = (type, dl_addr, body len, checksum, mssc).
fn image(sections: &[(u8, u32, u32, bool, u32)], trailers: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[4..8].copy_from_slice(&[0, 27, 56, 14]); // version 0.27.56.14
    v[8..12].copy_from_slice(&0xdead_beefu32.to_le_bytes());
    v[16..20].copy_from_slice(&[12, 3, 9, 30]);
    v[20..24].copy_from_slice(&2025u32.to_le_bytes());
    v[24..28].copy_from_slice(&((sections.len() as u32) << 8).to_le_bytes());
    v[28..32].copy_from_slice(&(7u32 << 24).to_le_bytes());
    for &(t, a, len, ck, mssc) in sections {
        v.extend_from_slice(&a.to_le_bytes());
        let w1 = len | ((t as u32) << 24) | if ck { 1 << 28 } else { 0 };
        v.extend_from_slice(&w1.to_le_bytes());
        v.extend_from_slice(&mssc.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
    }
    for (i, &(_, _, len, ck, _)) in sections.iter().enumerate() {
        let n = len + if ck { 8 } else { 0 };
        v.extend((0..n).map(|b| (b as u8) ^ (i as u8 * 0x11)));
        v.extend_from_slice(&trailers[i]);
    }
    v
}

fn container(images: &[(u8, u8, bool, &[u8])]) -> Vec<u8> {
    let mut v = vec![0xff, images.len() as u8, 0, 0, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut off = 16 + 16 * images.len();
    let mut tail = Vec::new();
    for &(cut, kind, mp, data) in images {
        v.extend_from_slice(&[cut, kind, mp as u8, 0]);
        v.extend_from_slice(&(off as u32).to_le_bytes());
        v.extend_from_slice(&(data.len() as u32).to_le_bytes());
        v.extend_from_slice(&[0; 4]);
        off += data.len();
        tail.extend_from_slice(data);
    }
    v.extend(tail);
    v
}

#[test]
fn parses_sections_and_header() {
    let img = image(&[(5, 0xb8000000, 100, false, 0), (6, 0x2000_0000, 40, true, 0)], &[vec![], vec![]]);
    let p = Image::parse(&img, None).unwrap();
    assert_eq!(p.version, [0, 27, 56, 14]);
    assert_eq!(p.commit, 0xdead_beef);
    assert_eq!(p.cmd_version, 7);
    assert_eq!(p.built, (2025, 12, 3, 9, 30));
    assert_eq!(p.header_len, 32 + 2 * 16);
    let s = p.sections();
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].dl_addr, 0x1800_0000, "top 3 address bits dropped");
    assert_eq!(s[0].body.len(), 100);
    assert_eq!(s[1].body.len(), 48, "checksum bytes travel with the section");
    assert!(s[1].checksum);
    let mut hdr = [0u8; 128];
    let n = p.download_header(2020, &mut hdr).unwrap();
    assert_eq!(n, 64);
    assert_eq!(u32::from_le_bytes(hdr[28..32].try_into().unwrap()), (7 << 24) | 2020);
}

#[test]
fn rejects_bad_images() {
    let good = image(&[(5, 0, 10, false, 0)], &[vec![]]);
    assert_eq!(Image::parse(&good[..good.len() - 1], None).unwrap_err(), Error::Size);
    let mut long = good.clone(); long.push(0);
    assert_eq!(Image::parse(&long, None).unwrap_err(), Error::Size);
    let mut v1 = good.clone(); v1[15] = 1;
    assert_eq!(Image::parse(&v1, None).unwrap_err(), Error::HeaderVersion(1));
    let mut none = good.clone(); none[25] = 0;
    assert_eq!(Image::parse(&none, None).unwrap_err(), Error::SectionCount(0));
    let mut many = good.clone(); many[25] = 11;
    assert_eq!(Image::parse(&many, None).unwrap_err(), Error::SectionCount(11));
    assert_eq!(Image::parse(&good[..20], None).unwrap_err(), Error::Truncated);
}

#[test]
fn plain_security_sections() {
    let sigs: Vec<u8> = (0..2 * 512).map(|i| (i / 512) as u8 + 1).collect();
    let img = image(&[(5, 0, 64, false, 0), (9, 0, 600, false, 2), (9, 0, 600, false, 2)], &[vec![], sigs.clone(), sigs]);
    let p = Image::parse(&img, None).unwrap();
    assert!(!p.sections()[1].ignore && p.sections()[1].key.is_none());
    assert!(!p.sections()[2].ignore, "plain sections are all sent");
    let p = Image::parse(&img, Some(SecureBoot { mss_idx: 1, ..Default::default() })).unwrap();
    assert_eq!(p.sections()[1].key.unwrap(), &[2u8; 512][..]);
    assert_eq!(Image::parse(&img, Some(SecureBoot { mss_idx: 2, ..Default::default() })).unwrap_err(), Error::MssSlot(2, 2));
}

#[test]
fn formatted_key_pool() {
    // Pool: 1 device type x 1 customer x 8 keys, no default sets -> 1-byte table.
    // Table 0b0000_0101: keys 0 and 2 present -> key 2 is the 2nd signature.
    let sig = 64u32; // signature length field = sig*4 at body offset 60
    let mut pool = b"MSSKPOOL".to_vec();
    pool.extend_from_slice(&32u32.to_le_bytes()); // rmp_tbl_offset
    pool.extend_from_slice(&33u32.to_le_bytes()); // key_raw_offset = hdr + table
    pool.extend_from_slice(&[0, 0, 0, 0, 0, 1]); // defen, rsvd x3, rmpfmt=bitmask, mssdev_max=1
    pool.extend_from_slice(&2u16.to_le_bytes()); // keypair_num
    pool.extend_from_slice(&1u16.to_le_bytes()); // msscust_max
    pool.extend_from_slice(&8u16.to_le_bytes()); // msskey_num_max
    pool.extend_from_slice(&[0; 4]);
    pool.push(0b0000_0101);
    pool.extend(std::iter::repeat(0xa1).take(sig as usize));
    pool.extend(std::iter::repeat(0xb2).take(sig as usize));
    let mut img = image(&[(9, 0, 128, false, 0xff), (9, 0, 128, false, 0xff)], &[pool.clone(), pool]);
    for s in 0..2 { // key_sign_len at body offset 60 of both security sections
        let body = 64 + s * (128 + 33 + 2 * sig as usize);
        img[body + 58..body + 60].copy_from_slice(&[0, 0]);
        img[body + 60..body + 62].copy_from_slice(&((sig * 4) as u16).to_le_bytes());
    }
    // sb_sel_ver (body offset 58, 4 bytes) overlaps the length field, as on real files.
    let mgn = (sig * 4) << 16;
    let p = Image::parse(&img, None).unwrap();
    assert!(!p.sections()[0].ignore && p.sections()[1].ignore, "only the first pool section is sent");
    let p = Image::parse(&img, Some(SecureBoot { key_num: 2, sb_sel_mgn: mgn, ..Default::default() })).unwrap();
    assert_eq!(p.sections()[0].key.unwrap(), &[0xb2u8; 64][..]);
    let p = Image::parse(&img, Some(SecureBoot { key_num: 1, sb_sel_mgn: mgn, ..Default::default() })).unwrap();
    assert!(p.sections()[0].ignore, "no key for this part");
    let p = Image::parse(&img, Some(SecureBoot { key_num: 2, sb_sel_mgn: 7, ..Default::default() })).unwrap();
    assert!(p.sections()[0].ignore, "signed for another selection");
    // A file cut off right after the pool header is an error, never a panic.
    let pool_at = 64 + 128;
    let cut = &img[..pool_at + 32];
    assert_eq!(Image::parse(cut, Some(SecureBoot { key_num: 2, sb_sel_mgn: mgn, ..Default::default() })).unwrap_err(), Error::Truncated);
}

#[test]
fn container_picks_newest_cut_not_above_chip() {
    let a = image(&[(5, 0, 8, false, 0)], &[vec![]]);
    let b = image(&[(5, 0, 16, false, 0)], &[vec![]]);
    let mp = image(&[(5, 0, 24, false, 0)], &[vec![]]);
    let w = image(&[(5, 0, 32, false, 0)], &[vec![]]);
    let file = container(&[(0, 1, false, &a), (1, 1, false, &b), (2, 1, true, &mp), (1, 3, false, &w)]);
    let c = Container::parse(&file).unwrap();
    assert_eq!(c.version, [1, 2, 3, 4]);
    assert_eq!(c.entries().count(), 4);
    assert_eq!(c.select(FwType::Normal, 0).unwrap(), &a[..]);
    assert_eq!(c.select(FwType::Normal, 1).unwrap(), &b[..]);
    assert_eq!(c.select(FwType::Normal, 5).unwrap(), &b[..], "MP firmware skipped");
    assert_eq!(c.select(FwType::Wowlan, 1).unwrap(), &w[..]);
    assert_eq!(c.select(FwType::Wowlan, 0).unwrap_err(), Error::NoImage);
    assert_eq!(c.select(FwType::NormalCe, 1).unwrap_err(), Error::NoImage);

    let legacy = Container::parse(&a).unwrap();
    assert!(legacy.is_legacy());
    assert_eq!(legacy.select(FwType::Normal, 9).unwrap(), &a[..]);
    assert_eq!(legacy.select(FwType::Wowlan, 0).unwrap_err(), Error::NoImage);

    let mut bad = file.clone(); bad[1] = 0;
    assert_eq!(Container::parse(&bad).unwrap_err(), Error::Empty);
    let mut out = file.clone(); out[20] = 0xff; out[21] = 0xff;
    assert_eq!(Container::parse(&out).unwrap().select(FwType::Normal, 0).unwrap_err(), Error::OutOfFile);
}

/// The real linux-firmware files, when scripts/fetch_rtw_firmware.sh fetched them.
#[test]
fn real_rtl8852c_firmware() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else {
        eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped");
        return;
    };
    for name in sex_wifi_rtw::devices::RTL8852CE.firmware {
        let path = format!("{dir}/{}", name.trim_start_matches("rtw89/"));
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let c = Container::parse(&data).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(!c.is_legacy(), "{name}: linux-firmware ships containers");
        for cut in 0..3u8 {
            let raw = c.select(FwType::Normal, cut).unwrap_or_else(|e| panic!("{name} cut {cut}: {e:?}"));
            let img = Image::parse(raw, None).unwrap_or_else(|e| panic!("{name} cut {cut}: {e:?}"));
            let v = img.version;
            println!("[gate.wifi.rtw.fw] {name} cut={cut} v{}.{}.{}.{} cmd={} sections={} bytes={}",
                v[0], v[1], v[2], v[3], img.cmd_version, img.section_count, raw.len());
            assert!(img.sections().iter().any(|s| s.kind == 9 && !s.ignore), "{name}: one security section is sent");
            for s in img.sections() {
                println!("  type={} addr={:#010x} len={} ck={} mssc={:#x} ignore={}", s.kind, s.dl_addr, s.body.len(), s.checksum, s.mssc, s.ignore);
            }
        }
    }
}
