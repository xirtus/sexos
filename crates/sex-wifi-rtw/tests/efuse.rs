// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
mod sim;
use sex_wifi_rtw::efuse::{self, layout, decode_gain, decode_logical, Dump, DumpFailure, Error, GainBand, LogicalError,
    Maps, Path, Reader, Stage};
use sex_wifi_rtw::regs::{self as r, xtal};
use sex_wifi_rtw::seq::Progress;
use sim::SimChip;

const MAC: [u8; 6] = [0x00, 0xe0, 0x4c, 0x88, 0x52, 0xce];
const RFE: u8 = 0x01;
const XTAL: u8 = 0x3c;

/// Packs (logical offset, bytes) into a physical map the way the chip stores
/// it: the security-control bytes, then per 8-byte block a header (block
/// index, word enables with a set bit meaning "absent") and the present
/// words. rtw89 ignores the upper nibble of the first header byte; the 0x3
/// here is the test's own choice.
fn pack(size: usize, entries: &[(usize, &[u8])]) -> Vec<u8> {
    let mut log = vec![None::<u8>; 2048];
    for (at, bytes) in entries {
        for (i, b) in bytes.iter().enumerate() { log[at + i] = Some(*b); }
    }
    let mut phy = vec![0xffu8; size];
    phy[..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    let mut at = 4;
    for block in 0..256usize {
        let words: Vec<usize> = (0..4).filter(|w| log[block * 8 + w * 2].is_some() || log[block * 8 + w * 2 + 1].is_some()).collect();
        if words.is_empty() { continue; }
        let mut enables = 0x0fu8;
        for w in &words { enables &= !(1 << w); }
        phy[at] = 0x30 | (block >> 4) as u8;
        phy[at + 1] = ((block & 0xf) as u8) << 4 | enables;
        at += 2;
        for w in words {
            phy[at] = log[block * 8 + w * 2].unwrap_or(0xff);
            phy[at + 1] = log[block * 8 + w * 2 + 1].unwrap_or(0xff);
            at += 2;
        }
    }
    phy
}

fn tssi_block(base: u8) -> Vec<u8> { (0..32).map(|i| base.wrapping_add(i)).collect() }

/// A realistic card: MAC, RFE type, crystal, country, thermals, TSSI and gain.
fn chip_with_image() -> SimChip {
    let mut chip = SimChip::new();
    // The card as power-on leaves it (power cut closed).
    chip.regs.insert(r::SYS_ISO_CTRL, r::ISO_EB2CORE);
    let tssi_a = tssi_block(0x10);
    let tssi_b = tssi_block(0x90);
    let tssi_6g_a: Vec<u8> = (0..32).map(|i| 0x40 + i).collect();
    let tssi_6g_b: Vec<u8> = (0..32).map(|i| 0xc0 + i).collect();
    let gains_6g: Vec<u8> = [0x12, 0, 0x34, 0, 0x56, 0, 0x78, 0, 0x9a, 0, 0xbc, 0, 0xde, 0, 0xf0].to_vec();
    let phy = pack(2048, &[
        (layout::PATH_A_TSSI, &tssi_a),
        (layout::PATH_B_TSSI, &tssi_b),
        (layout::XTAL_K, &[XTAL]),
        (layout::RFE_TYPE, &[RFE]),
        (layout::COUNTRY_CODE, b"US"),
        (layout::PATH_A_THERM, &[0x1d, 0x1e]),
        (layout::RX_GAIN_2G_OFDM, &[0x1f]),
        (layout::RX_GAIN_2G_CCK, &[0xf1]),
        (layout::RX_GAIN_5G_LOW, &[0x7f]),
        (layout::RX_GAIN_5G_MID, &[0x88]),
        (layout::RX_GAIN_5G_HIGH, &[0x00]),
        (layout::TSSI_6G_A, &tssi_6g_a),
        (layout::TSSI_6G_B, &tssi_6g_b),
        (layout::RX_GAIN_6G, &gains_6g),
        (layout::MAC_ADDR_PCIE, &MAC),
        // The USB part's address must not be picked up on PCIe.
        (0x488, &[0xde, 0xad, 0xbe, 0xef, 0x00, 0x01]),
    ]);
    chip.efuse.ddv[..efuse::PHYSICAL_SIZE].copy_from_slice(&phy[..efuse::PHYSICAL_SIZE]);
    // Phycap trims (raw, beyond the packed area).
    for j in 0..8 { chip.efuse.ddv[0x5d6 - j] = 0x01 + j as u8; chip.efuse.ddv[0x5ab - j] = 0xf1 + j as u8; }
    for j in 0..16 { chip.efuse.ddv[0x5ce - j] = 0x20 + j as u8; chip.efuse.ddv[0x5a3 - j] = 0xe0 + j as u8; }
    chip.efuse.ddv[0x5df] = 0x13;
    chip.efuse.ddv[0x5dc] = 0x02;
    chip.efuse.ddv[0x5de] = 0x75;
    chip.efuse.ddv[0x5db] = 0x64;
    // DAV map: one word in block 0, one in block 1.
    let dav = pack(efuse::DAV_PHY_SIZE, &[(2, &[0xa1, 0xa2]), (12, &[0xb1, 0xb2])]);
    chip.efuse.dav[..efuse::DAV_PHY_SIZE].copy_from_slice(&dav);
    chip
}

struct Run { us: u64, calls: u32 }

fn read(chip: &mut SimChip, maps: &mut Maps, min_step: u64) -> (Result<efuse::Efuse, Error>, Run, Reader) {
    let mut rd = Reader::new();
    let mut now = 0u64;
    let mut calls = 0;
    let res = loop {
        calls += 1;
        assert!(calls < 5_000_000, "efuse read never finished at {:?}", rd.stage);
        match rd.advance(chip, maps, now) {
            Ok(Progress::Done) => break Ok(*rd.efuse().expect("result")),
            Ok(Progress::More { wait_us }) => now += (wait_us as u64).max(min_step),
            Err(e) => break Err(e),
        }
    };
    (res, Run { us: now, calls }, rd)
}

fn dump(chip: &mut SimChip, path: Path, start: u32, out: &mut [u8], min_step: u64) -> (Result<(), DumpFailure>, Dump, u64) {
    let mut d = Dump::new(path, start);
    let mut now = 0u64;
    for _ in 0..5_000_000 {
        match d.advance(chip, out, now) {
            Ok(Progress::Done) => return (Ok(()), d, now),
            Ok(Progress::More { wait_us }) => now += (wait_us as u64).max(min_step),
            Err(e) => return (Err(e), d, now),
        }
    }
    panic!("dump never finished");
}

#[test]
fn layout_matches_the_vendor_struct() {
    // Field sizes of struct rtw8852c_efuse, in order, up to the PCIe MAC.
    let fields: &[(&str, usize)] = &[
        ("rsvd", 0x210), ("path_a_tssi", 32), ("rsvd1", 10), ("path_b_tssi", 32), ("rsvd2", 94),
        ("channel_plan", 1), ("xtal_k", 1), ("rsvd3", 1), ("iqk_lck", 1), ("rsvd4", 5), ("bits1", 1),
        ("rsvd5", 1), ("bits2", 1), ("eeprom_version", 1), ("customer_id", 1), ("tx_bb_swing_2g", 1),
        ("tx_bb_swing_5g", 1), ("tx_cali_pwr_trk_mode", 1), ("trx_path_selection", 1), ("rfe_type", 1),
        ("country_code", 2), ("rsvd7", 3), ("path_a_therm", 1), ("path_b_therm", 1), ("rsvd8", 2),
        ("rx_gain_2g_ofdm", 1), ("rsvd9", 1), ("rx_gain_2g_cck", 1), ("rsvd10", 1), ("rx_gain_5g_low", 1),
        ("rsvd11", 1), ("rx_gain_5g_mid", 1), ("rsvd12", 1), ("rx_gain_5g_high", 1), ("rsvd13", 35),
        ("bw40_1s_tssi_6g_a", 32), ("rsvd14", 10), ("bw40_1s_tssi_6g_b", 32), ("rsvd15", 94),
        ("rx_gain_6g", 16), ("channel_plan_6g", 1), ("rsvd24", 71), ("mac_addr", 6),
    ];
    let mut off = 0;
    let mut at = std::collections::BTreeMap::new();
    for (name, size) in fields { at.insert(*name, off); off += size; }
    assert_eq!(at["path_a_tssi"], layout::PATH_A_TSSI);
    assert_eq!(at["path_b_tssi"], layout::PATH_B_TSSI);
    assert_eq!(at["xtal_k"], layout::XTAL_K);
    assert_eq!(at["rfe_type"], layout::RFE_TYPE);
    assert_eq!(at["country_code"], layout::COUNTRY_CODE);
    assert_eq!(at["path_a_therm"], layout::PATH_A_THERM);
    assert_eq!(at["path_b_therm"], layout::PATH_B_THERM);
    assert_eq!(at["rx_gain_2g_ofdm"], layout::RX_GAIN_2G_OFDM);
    assert_eq!(at["rx_gain_2g_cck"], layout::RX_GAIN_2G_CCK);
    assert_eq!(at["rx_gain_5g_low"], layout::RX_GAIN_5G_LOW);
    assert_eq!(at["rx_gain_5g_mid"], layout::RX_GAIN_5G_MID);
    assert_eq!(at["rx_gain_5g_high"], layout::RX_GAIN_5G_HIGH);
    assert_eq!(at["bw40_1s_tssi_6g_a"], layout::TSSI_6G_A);
    assert_eq!(at["bw40_1s_tssi_6g_b"], layout::TSSI_6G_B);
    assert_eq!(at["rx_gain_6g"], layout::RX_GAIN_6G);
    assert_eq!(at["mac_addr"], layout::MAC_ADDR_PCIE);
    // The USB view of the same union: 0x88 reserved bytes, then the address.
    assert_eq!(layout::MAC_ADDR_PCIE + 0x88, 0x488);
    // TSSI offset struct: cck 6, bw40 5, spare 7, 5 GHz 14.
    assert_eq!((layout::TSSI_BW40, layout::TSSI_5G), (6, 6 + 5 + 7));
}

#[test]
fn reads_mac_rfe_xtal_and_calibration() {
    let mut chip = chip_with_image();
    let mut maps = Maps::new();
    let (res, run, rd) = read(&mut chip, &mut maps, 1);
    let e = res.expect("efuse read");
    assert_eq!(rd.stage, Stage::Done);
    assert!(e.autoload_ok);
    let i = e.info;
    assert_eq!(i.mac_addr, MAC);
    assert_eq!(i.rfe_type, RFE);
    assert_eq!(i.xtal_cap, XTAL);
    assert_eq!(&i.country_code, b"US");
    assert_eq!(i.thermal, [0x1d, 0x1e]);
    assert_eq!(i.tssi_cck[0], [0x10, 0x11, 0x12, 0x13, 0x14, 0x15]);
    assert_eq!(i.tssi_cck[1][0], 0x90u8 as i8);
    // 2.4 GHz groups 6..10, then 5 GHz groups 18..31 (the 7 spare bytes skipped).
    let mcs_a: Vec<i8> = (6..11).chain(18..32).map(|k| (0x10 + k) as i8).collect();
    assert_eq!(i.tssi_mcs[0].to_vec(), mcs_a);
    assert_eq!(i.tssi_6g_mcs[0][31], 0x5f);
    assert_eq!(i.tssi_6g_mcs[1][0], 0xc0u8 as i8);
    // Gains: path A high nibble, path B low, signed.
    assert_eq!(i.gain_offset[0][GainBand::Ofdm2g as usize], 1);
    assert_eq!(i.gain_offset[1][GainBand::Ofdm2g as usize], -1);
    assert_eq!(i.gain_offset[0][GainBand::Cck2g as usize], -1);
    assert_eq!(i.gain_offset[1][GainBand::Cck2g as usize], 1);
    assert_eq!((i.gain_offset[0][GainBand::Low5g as usize], i.gain_offset[1][GainBand::Low5g as usize]), (7, -1));
    assert_eq!((i.gain_offset[0][GainBand::Mid5g as usize], i.gain_offset[1][GainBand::Mid5g as usize]), (-8, -8));
    assert_eq!(i.gain_offset[0][GainBand::Uh1_6g as usize], -1);
    assert_eq!(i.gain_offset[1][GainBand::Uh1_6g as usize], 0);
    assert_eq!(i.gain_offset[0][GainBand::L0_6g as usize], 1);
    assert!(i.gain_offset_valid);
    // DAV map unpacked separately.
    assert_eq!(maps.dav_log[2..4], [0xa1, 0xa2]);
    assert_eq!(maps.dav_log[12..14], [0xb1, 0xb2]);
    assert_eq!(maps.dav_log[0], 0xff);
    assert_eq!(chip.efuse.dav_requests, efuse::DAV_PHY_SIZE as u32);
    // Phycap.
    let p = e.phycap;
    assert!(p.tssi_trim_programmed && p.thermal_trim_programmed && p.pa_bias_trim_programmed);
    assert_eq!(p.tssi_trim[0], [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(p.tssi_trim[1][0], 0xf1u8 as i8);
    assert_eq!(p.tssi_trim_6g[0][15], 0x2f);
    assert_eq!(p.tssi_trim_6g[1][0], 0xe0u8 as i8);
    assert_eq!(p.thermal_trim, [0x13, 0x02]);
    assert_eq!(p.pa_bias_trim, [0x75, 0x64]);
    // Every main-efuse byte was asked for exactly once, all with the power cut open.
    assert_eq!(chip.efuse.ddv_requests, (efuse::PHYSICAL_SIZE + efuse::PHYCAP_SIZE) as u32);
    assert_eq!(chip.efuse.ddv_unpowered, 0);
    // Power cut closed again: as power-on left it.
    assert_eq!(chip.reg(r::SYS_ISO_CTRL), r::ISO_EB2CORE);
    assert_eq!(chip.reg(r::PMC_DBG_CTRL2) & r::SYSON_DIS_PMCR_WRMSK, 0);
    // Two 1 ms settles per DDV dump (main map and phycap).
    assert!(run.us >= 4 * 1000, "took {} us", run.us);
    assert!(run.calls > 0);
}

#[test]
fn power_cut_uses_byte_and_halfword_writes_in_order() {
    let mut chip = chip_with_image();
    let mut out = [0u8; 2];
    let (res, _, _) = dump(&mut chip, Path::Ddv, 0, &mut out, 1);
    res.unwrap();
    let w: Vec<(u32, u32, u8)> = chip.writes.iter().copied().filter(|w| w.0 == r::SYS_ISO_CTRL || w.0 == r::PMC_DBG_CTRL2).collect();
    let b14 = r::PWC_EV2EF_B14;
    let b15 = r::PWC_EV2EF_B15;
    let eb = r::ISO_EB2CORE;
    assert_eq!(w, [
        (r::PMC_DBG_CTRL2, 0x04, 1),
        (r::SYS_ISO_CTRL, eb | b14, 2),
        (r::SYS_ISO_CTRL, eb | b14 | b15, 2),
        (r::SYS_ISO_CTRL, b14 | b15, 2),
        (r::SYS_ISO_CTRL, eb | b14 | b15, 2),
        (r::SYS_ISO_CTRL, eb | b14, 2),
        (r::SYS_ISO_CTRL, eb, 2),
        (r::PMC_DBG_CTRL2, 0x00, 1),
    ]);
    // Requests carry only the address (no ready bit, no mode).
    let reqs: Vec<u32> = chip.writes.iter().filter(|w| w.0 == r::EFUSE_CTRL).map(|w| w.1).collect();
    assert_eq!(reqs, [0, 1 << 16]);
    assert_eq!(out, [0, 0]);
}

#[test]
fn ddv_reads_any_address_including_phycap_and_version() {
    let mut chip = chip_with_image();
    chip.efuse.ddv[0x5ea] = 0x2f;
    let mut b = [0u8; 1];
    let (res, _, _) = dump(&mut chip, Path::Ddv, efuse::EF_FV_OFFSET, &mut b, 1);
    res.unwrap();
    assert_eq!(efuse::efuse_version(b[0]), Some(2));
    assert_eq!(efuse::efuse_version(0xf0), None);
    assert_eq!(chip.writes.iter().find(|w| w.0 == r::EFUSE_CTRL).unwrap().1, 0x5ea << 16);
}

#[test]
fn ddv_without_the_power_cut_times_out_after_five_attempts() {
    let mut chip = chip_with_image();
    chip.efuse.ddv_drop = u32::MAX;
    let mut out = [0u8; 4];
    let (res, d, us) = dump(&mut chip, Path::Ddv, 0, &mut out, 1000);
    assert_eq!(res, Err(DumpFailure::NotReady { addr: 0 }));
    assert_eq!(d.attempt, efuse::ATTEMPTS);
    assert_eq!(chip.efuse.ddv_requests, 5);
    assert!(us >= 5 * efuse::EFUSE_WAIT_US as u64, "each attempt waits the full 1 s, took {us}");
    assert!(us < 6 * efuse::EFUSE_WAIT_US as u64);
    // A failed dump leaves the power cut open, as the vendor driver does.
    assert!(chip.efuse_powered());
}

#[test]
fn ddv_retries_from_the_first_byte() {
    let mut chip = chip_with_image();
    let mut maps = Maps::new();
    chip.efuse.ddv_drop = 2;
    let (res, _, rd) = read(&mut chip, &mut maps, 100);
    let e = res.expect("third attempt succeeds");
    assert_eq!(e.info.mac_addr, MAC);
    // Two dropped requests at address 0, then the full map plus phycap.
    assert_eq!(chip.efuse.ddv_requests, 2 + (efuse::PHYSICAL_SIZE + efuse::PHYCAP_SIZE) as u32);
    let first: Vec<u32> = chip.writes.iter().filter(|w| w.0 == r::EFUSE_CTRL).take(3).map(|w| w.1).collect();
    assert_eq!(first, [0, 0, 0]);
    assert_eq!(rd.dump.attempt, 0, "the phycap dump had no failures");
    assert!(!chip.efuse_powered());
}

#[test]
fn dump_failure_names_its_stage() {
    let mut chip = chip_with_image();
    let mut maps = Maps::new();
    chip.efuse.dav_drop = u32::MAX;
    let (res, run, _) = read(&mut chip, &mut maps, 1);
    assert_eq!(res, Err(Error::Dump(Stage::Dav, DumpFailure::DavNotReady { addr: 0 })));
    assert_eq!(chip.efuse.dav_requests, 5);
    assert!(run.us >= 5 * efuse::DAV_WAIT_US as u64);
}

#[test]
fn dav_uses_the_vendor_xtal_si_sequence() {
    let mut chip = chip_with_image();
    chip.efuse.dav[0x123] = 0x5a;
    let mut b = [0u8; 1];
    let (res, d, _) = dump(&mut chip, Path::Dav, 0x123, &mut b, 1);
    res.unwrap();
    assert_eq!(b[0], 0x5a);
    assert_eq!(d.attempt, 0);
    let cmds: Vec<u32> = chip.writes.iter().filter(|w| w.0 == r::WLAN_XTAL_SI_CTRL).map(|w| w.1).collect();
    let wr = |off: u8, val: u8, mask: u8| 1u32 << 31 | (mask as u32) << 16 | (val as u32) << 8 | off as u32;
    let rd = |off: u8| 1u32 << 31 | 1 << 24 | off as u32;
    assert_eq!(&cmds[..4], &[wr(0x63, 0x40, 0xff), wr(0x62, 0x23, 0xff), wr(0x63, 0x01, 0x07), wr(0x63, 0x00, 0xc0)]);
    // Ready polls (two not ready, one ready), then the value.
    assert_eq!(&cmds[4..], &[rd(0x63), rd(0x63), rd(0x63), rd(0x7a)]);
    assert_eq!(chip.xtal[xtal::EF_CTRL as usize] & xtal::EF_RDY, xtal::EF_RDY);
}

#[test]
fn dav_xtal_si_timeout_is_a_failure() {
    let mut chip = chip_with_image();
    chip.xtal_reads = None; // the analog block never answers
    let mut b = [0u8; 1];
    let (res, d, us) = dump(&mut chip, Path::Dav, 0, &mut b, 1000);
    assert_eq!(res, Err(DumpFailure::Xtal { addr: 0, offset: 0x63 }));
    assert_eq!(d.attempt, 5);
    assert!(us >= 5 * efuse::XTAL_WAIT_US as u64);
}

#[test]
fn dav_retry_succeeds() {
    let mut chip = chip_with_image();
    chip.efuse.dav_drop = 4;
    chip.efuse.dav[5] = 0x77;
    let mut out = [0u8; 8];
    let (res, d, _) = dump(&mut chip, Path::Dav, 0, &mut out, 1);
    res.unwrap();
    assert_eq!(d.attempt, 4);
    assert_eq!(out[5], 0x77);
}

#[test]
fn autoload_missing_is_reported_not_fatal() {
    let mut chip = chip_with_image();
    chip.efuse.autoload = false;
    let mut maps = Maps::new();
    let (res, _, _) = read(&mut chip, &mut maps, 1);
    let e = res.unwrap();
    assert!(!e.autoload_ok);
    assert_eq!(e.info.mac_addr, MAC);
}

#[test]
fn blank_efuse_parses_to_unprogrammed_values() {
    let mut chip = SimChip::new();
    chip.regs.insert(r::SYS_ISO_CTRL, r::ISO_EB2CORE);
    let mut maps = Maps::new();
    let (res, _, _) = read(&mut chip, &mut maps, 1);
    let e = res.unwrap();
    assert_eq!(e.info.mac_addr, [0xff; 6]);
    assert_eq!(e.info.rfe_type, 0xff);
    assert!(!e.info.gain_offset_valid);
    assert_eq!(e.info.gain_offset[0][0], -1);
    assert!(!e.phycap.tssi_trim_programmed);
    assert_eq!(e.phycap.tssi_trim, [[0; 8]; 2], "no PG: trims zeroed");
    assert_eq!(e.phycap.tssi_trim_6g, [[0; 16]; 2]);
    assert!(!e.phycap.thermal_trim_programmed && !e.phycap.pa_bias_trim_programmed);
    assert_eq!(e.phycap.thermal_trim, [0xff; 2]);
}

#[test]
fn one_programmed_trim_keeps_all_tssi_trims() {
    let mut map = [0xffu8; efuse::PHYCAP_SIZE];
    map[(0x5a3 - 15 - 0x590) as usize] = 0x05; // last 6 GHz trim of path B
    let p = efuse::parse_phycap(&map);
    assert!(p.tssi_trim_programmed);
    assert_eq!(p.tssi_trim[0][0], -1);
    assert_eq!(p.tssi_trim_6g[1][15], 5);
    assert!(!p.thermal_trim_programmed);
}

#[test]
fn gain_decode_edges() {
    assert_eq!(decode_gain(0xff), (-1, -1, false));
    assert_eq!(decode_gain(0x00), (0, 0, true));
    assert_eq!(decode_gain(0x7f), (7, -1, true));
    assert_eq!(decode_gain(0x80), (-8, 0, true));
    assert_eq!(decode_gain(0x08), (0, -8, true));
    assert_eq!(decode_gain(0xf7), (-1, 7, true));
    assert_eq!(decode_gain(0xfe), (-1, -2, true));
    // One programmed byte among blanks makes the whole set valid.
    let mut log = [0xffu8; efuse::LOGICAL_SIZE];
    assert!(!efuse::parse_logical(&log).gain_offset_valid);
    log[layout::RX_GAIN_6G + 14] = 0xff;
    log[layout::RX_GAIN_6G + 6] = 0x11;
    let i = efuse::parse_logical(&log);
    assert!(i.gain_offset_valid);
    assert_eq!(i.gain_offset[0][GainBand::M1_6g as usize], 1);
}

#[test]
fn logical_header_and_word_enables() {
    let mut phy = vec![0xffu8; efuse::PHYSICAL_SIZE];
    // The security-control bytes are skipped even when they look like a header.
    phy[..4].copy_from_slice(&[0x30, 0x0e, 0xaa, 0xbb]);
    // Block 0x12: words 1 and 3 present (enables 0b0101).
    phy[4..10].copy_from_slice(&[0x31, 0x25, 0x01, 0x02, 0x03, 0x04]);
    // Block 0xff (hdr1 low nibble f, hdr2 high nibble f): word 0 only.
    phy[10..14].copy_from_slice(&[0x3f, 0xfe, 0x05, 0x06]);
    let mut log = vec![0u8; efuse::LOGICAL_SIZE];
    assert_eq!(decode_logical(&phy, &mut log), Ok(3));
    assert_eq!(&log[0x12 * 8..0x12 * 8 + 8], &[0xff, 0xff, 0x01, 0x02, 0xff, 0xff, 0x03, 0x04]);
    assert_eq!(&log[0x7f8..0x7fa], &[0x05, 0x06]);
    assert_eq!(log[0], 0xff, "unwritten logical bytes are 0xff");
}

#[test]
fn logical_stops_at_an_invalid_header() {
    for (h1, h2) in [(0xff, 0x0e), (0x30, 0xff)] {
        let mut phy = vec![0x00u8; efuse::PHYSICAL_SIZE];
        phy[4..8].copy_from_slice(&[0x30, 0x0e, 0x11, 0x22]);
        phy[8] = h1;
        phy[9] = h2;
        // Anything after the terminator is ignored, even valid-looking entries.
        phy[10..14].copy_from_slice(&[0x30, 0x1e, 0x33, 0x44]);
        let mut log = vec![0u8; efuse::LOGICAL_SIZE];
        assert_eq!(decode_logical(&phy, &mut log), Ok(1));
        assert_eq!(&log[..2], &[0x11, 0x22]);
        assert_eq!(&log[8..10], &[0xff, 0xff]);
    }
}

#[test]
fn logical_bounds_errors() {
    let n = efuse::PHYSICAL_SIZE;
    let end = n - efuse::SEC_CTRL_SIZE; // 1212
    // The last legal word ends at end - 1: header at 1208, word at 1210..1211.
    let mut phy = vec![0x00u8; n];
    let fill = |phy: &mut Vec<u8>, at: usize| {
        // Chain of 4-word blocks from 4 up to `at`, so the walk reaches it.
        let mut i = 4;
        while i + 10 <= at { phy[i] = 0x30; phy[i + 1] = 0x00; i += 10; }
        i
    };
    let start = fill(&mut phy, 1208);
    assert_eq!(start, 1204);
    // Pad with one-word blocks until exactly 1208.
    let mut i = start;
    while i < 1208 { phy[i] = 0x30; phy[i + 1] = 0x0e; i += 4; }
    assert_eq!(i, 1208);
    phy[1208] = 0x30;
    phy[1209] = 0x0e;
    phy[1210] = 0xab;
    phy[1211] = 0xcd;
    let mut log = vec![0u8; efuse::LOGICAL_SIZE];
    assert!(decode_logical(&phy, &mut log).is_ok());
    assert_eq!(&log[..2], &[0xab, 0xcd]);
    // Same header with two words: the second would run past the end.
    phy[1209] = 0x0c;
    assert_eq!(decode_logical(&phy, &mut log), Err(LogicalError { phy_idx: end, log_idx: 2 }));
    // DAV sizes: a block index past the 16-byte logical map is refused.
    let mut dav = vec![0xffu8; efuse::DAV_PHY_SIZE];
    dav[4..8].copy_from_slice(&[0x30, 0x2e, 0x01, 0x02]);
    let mut dlog = [0u8; efuse::DAV_LOG_SIZE];
    assert_eq!(decode_logical(&dav, &mut dlog), Err(LogicalError { phy_idx: 6, log_idx: 16 }));
    dav[5] = 0x1e;
    assert_eq!(decode_logical(&dav, &mut dlog), Ok(1));
    assert_eq!(&dlog[8..10], &[0x01, 0x02]);
}

#[test]
fn corrupt_main_map_fails_the_read() {
    let mut chip = chip_with_image();
    // A header in the last slot announcing four words.
    let n = efuse::PHYSICAL_SIZE;
    for b in chip.efuse.ddv[4..n].iter_mut() { *b = 0x00; }
    // 4-word blocks of block 0 from 4: 10 bytes each; 1204 = 4 + 120*10.
    for k in 0..120 { chip.efuse.ddv[4 + k * 10] = 0x30; chip.efuse.ddv[5 + k * 10] = 0x00; }
    chip.efuse.ddv[1204] = 0x30;
    chip.efuse.ddv[1205] = 0x00;
    let mut maps = Maps::new();
    let (res, _, _) = read(&mut chip, &mut maps, 1);
    assert_eq!(res, Err(Error::Logical(Stage::Physical, LogicalError { phy_idx: 1212, log_idx: 6 })));
}

#[test]
fn secure_boot_bytes_decode_like_linux() {
    use sex_wifi_rtw::efuse::secure_boot;
    assert_eq!(secure_boot(0xFF, 0xFF), None, "blank: no secure boot");
    // v1: dev type 0xC -> 0, cust idx 0x1F - (0x3 | 1 << 4) = 12, key num 0xF - 0xD = 2.
    let s = secure_boot(0x3C, 0x4D).unwrap();
    assert_eq!((s.dev_type, s.cust_idx, s.key_num, s.dev_type_is_default), (0, 12, 2, false));
    // Default key sets.
    assert!(secure_boot(0xEF, 0xFF).unwrap().dev_type_is_default);
    // v0 only: 0xFF-b1 = 0 (PN), customer 0xF-0xE = 1, serial 7-6 = 1 -> slot 1; type nibble 0xF? b1 = 0xFF gives type 0xF too,
    // so use b1 = 0xFF, b2 = 0x6E: PN 0, customer 1, serial 1 -> mss_idx 1, and v1 default type.
    let s = secure_boot(0xFF, 0x6E).unwrap();
    assert_eq!(s.mss_idx, 1);
    // Neither scheme: unknown type nibble and no OTP slot.
    assert_eq!(secure_boot(0x01, 0x00), None);
}
