// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! TX power (`txpwr`, Linux `rtw8852c_set_txpwr`): the generated tables
//! are whole, the country map gives Linux's regulation, the limit reads
//! give the values in Linux's tables, and a channel switch writes the
//! by-rate, offset, TX shape, limit, RU-limit, reference and SAR registers
//! between the RF part and help exit, as `__rtw89_set_channel` does.
//!
//! The expected values for the compiled-in tables are read by hand from Linux rtw89 (pinned at
//! 007722b8211f): rtw8852c_table.c (`rtw89_8852c_txpwr_byrate`,
//! `rtw89_8852c_txpwr_lmt_2g/5g/6g`, `rtw89_8852c_txpwr_lmt_ru_2g`,
//! `rtw89_8852c_tx_shape_lmt`), regd.c (`rtw89_regd_map`), and the
//! `RTW89_*` enums of core.h. They are not computed with the crate's own
//! helpers. MAC values are the table's s8 (0.25 dBm) halved
//! (`rtw89_phy_txpwr_rf_to_mac`, factors rf 2 / mac 1).
mod sim;
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::chan::{Band, Bw, Chan};
use sex_wifi_rtw::channel::{ChannelState, Inputs, SetChannel, Stage, Step};
use sex_wifi_rtw::dm;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::fw::{Container, Image};
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::phy::{Store, Tables};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::seq::Progress;
use sex_wifi_rtw::start::{self, Config, Start};
use sex_wifi_rtw::txpwr::{self, Conf, Regd, Regulatory, Rfe, SetTxpwr};
use sex_wifi_rtw::txpwr_regs as x;
use sex_wifi_rtw::txpwr_tables_8852c as t;
use sex_wifi_rtw::vif::{AddInterface, Vif};
use sim::{Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;
const CFG: Config = Config { ltr_enabled: true, fw_log: false };
const DM_INPUTS: dm::Inputs = dm::Inputs { xtal_cap: 0x3a, thermal_trim: Some([0x1b, 0x06]), pa_bias_trim: Some([0xa5, 0x3c]),
    rx: dm::RxConfig::CHIP_DEFAULT };
const BB: u32 = 0x1_0000;

// ---- tables ----

fn bi() -> Rfe<'static> { Rfe::builtin() }
fn find(a: &[u8; 2]) -> Regd { bi().find_regd(*a).unwrap() }

fn fnv(rows: &[u16], vals: &[&[i8]]) -> u32 {
    let mut h = 0x811C9DC5u32;
    for (k, row) in rows.iter().zip(vals) {
        for b in k.to_le_bytes().iter().copied().chain(row.iter().map(|v| *v as u8)) {
            h ^= b as u32;
            h = h.wrapping_mul(0x01000193);
        }
    }
    h
}

fn check<const N: usize>(rows: &[u16], vals: &[[i8; N]], fnv_want: u32, nonzero: usize) {
    assert_eq!(rows.len(), vals.len());
    assert!(rows.windows(2).all(|w| w[0] < w[1]), "rows sorted, unique");
    let v: Vec<&[i8]> = vals.iter().map(|r| &r[..]).collect();
    assert_eq!(fnv(rows, &v), fnv_want);
    assert_eq!(vals.iter().flatten().filter(|x| **x != 0).count(), nonzero);
}

#[test]
fn generated_tables_are_whole() {
    assert_eq!(t::LINUX_COMMIT, "007722b8211f7b34fdf21b1e6a9c32497633ea29");
    // Initialiser lines of each C array (counted in the source by hand: one
    // `[..] = v,` per line), and the rows they fill.
    assert_eq!((t::TXPWR_LMT_2G_ENTRIES, t::TXPWR_LMT_2G_ROWS.len()), (2352, 168));
    assert_eq!((t::TXPWR_LMT_5G_ENTRIES, t::TXPWR_LMT_5G_ROWS.len()), (2968, 196));
    assert_eq!((t::TXPWR_LMT_6G_ENTRIES, t::TXPWR_LMT_6G_ROWS.len()), (9272, 266));
    assert_eq!((t::TXPWR_LMT_RU_2G_ENTRIES, t::TXPWR_LMT_RU_2G_ROWS.len()), (1176, 84));
    assert_eq!((t::TXPWR_LMT_RU_5G_ENTRIES, t::TXPWR_LMT_RU_5G_ROWS.len()), (2352, 84));
    assert_eq!((t::TXPWR_LMT_RU_6G_ENTRIES, t::TXPWR_LMT_RU_6G_ROWS.len()), (7296, 114));
    check(&t::TXPWR_LMT_2G_ROWS, &t::TXPWR_LMT_2G, t::TXPWR_LMT_2G_FNV, t::TXPWR_LMT_2G_NONZERO);
    check(&t::TXPWR_LMT_5G_ROWS, &t::TXPWR_LMT_5G, t::TXPWR_LMT_5G_FNV, t::TXPWR_LMT_5G_NONZERO);
    check(&t::TXPWR_LMT_6G_ROWS, &t::TXPWR_LMT_6G, t::TXPWR_LMT_6G_FNV, t::TXPWR_LMT_6G_NONZERO);
    check(&t::TXPWR_LMT_RU_2G_ROWS, &t::TXPWR_LMT_RU_2G, t::TXPWR_LMT_RU_2G_FNV, t::TXPWR_LMT_RU_2G_NONZERO);
    check(&t::TXPWR_LMT_RU_5G_ROWS, &t::TXPWR_LMT_RU_5G, t::TXPWR_LMT_RU_5G_FNV, t::TXPWR_LMT_RU_5G_NONZERO);
    check(&t::TXPWR_LMT_RU_6G_ROWS, &t::TXPWR_LMT_RU_6G, t::TXPWR_LMT_RU_6G_FNV, t::TXPWR_LMT_RU_6G_NONZERO);
    // 35 by-rate rows; 49 TX shape initialisers, 9 non-zero (FCC, IC, MEXICO
    // for 2.4 GHz CCK, 2.4 GHz OFDM, 5 GHz OFDM); 242 countries.
    assert_eq!(t::TXPWR_BYRATE.len(), 35);
    assert_eq!(t::TXPWR_BYRATE[2], (0, 0, 1, 4, 4, 0x484c5050));
    assert_eq!(t::TX_SHAPE_LMT.iter().flatten().flatten().filter(|v| **v != 0).count(), 9);
    assert_eq!(t::RTW89_REGD_MAP.len(), 242);
    // The C dimensions (core.h).
    assert_eq!((t::RTW89_REGD_NUM, t::RTW89_2G_CH_NUM, t::RTW89_5G_CH_NUM, t::RTW89_6G_CH_NUM), (19, 14, 53, 120));
    // The page sizes match the register runs of reg.h.
    assert_eq!(x::R_AX_PWR_BY_RATE + 4 * (txpwr::BYRATE_WORDS as u32 - 1), x::R_AX_PWR_BY_RATE_MAX);
    assert_eq!(x::R_AX_PWR_LMT + 4 * (2 * txpwr::LMT_WORDS as u32 - 1), x::R_AX_PWR_LMT_MAX);
    assert_eq!(x::R_AX_PWR_RU_LMT + 4 * (2 * txpwr::LMT_RU_WORDS as u32 - 1), x::R_AX_PWR_RU_LMT_MAX);
}

/// Linux takes TX power data from the firmware file's elements when it has
/// them (`rtw89_fw_recognize_txpwr_from_elm`, ids 9..=17 and 21..=26) and
/// its country map from a REGD element (20). The pinned `rtw8852c_fw-2.bin`
/// carries all of them, for RFE type 0 and (limits, RU limits, TX shapes)
/// RFE type 5. Expected values come from the element bytes, decoded here
/// on their own (`struct rtw89_fw_txpwr_lmt_6ghz_entry`: bw, nt, rs, bf,
/// regd, reg_6ghz_power, ch_idx, v), not from the crate.
#[test]
fn real_firmware_txpwr_elements_replace_the_builtin_tables() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else {
        eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped");
        return;
    };
    let data = std::fs::read(format!("{dir}/rtw8852c_fw-2.bin")).unwrap();
    let c = Container::parse(&data).unwrap();
    // (id, rfe type) of the TX power elements, in file order.
    let ids: Vec<(u32, u8)> = c.elements().filter(|e| (9..=17).contains(&e.id) || (20..=26).contains(&e.id))
        .map(|e| (e.id, e.body[2])).collect();
    for id in (9..=17).chain(20..=26) { assert!(ids.iter().any(|x| x.0 == id && x.1 == 0), "id {id}"); }
    for id in 10..=17 { assert!(ids.iter().any(|x| *x == (id, 5)), "id {id} rfe 5"); }
    assert!(!ids.iter().any(|x| x.0 == 9 && x.1 == 5), "no RFE-5 by-rate");

    let r0 = Rfe::with_firmware(&c, 0, 0);
    let r1 = Rfe::with_firmware(&c, 1, 0);
    let r5 = Rfe::with_firmware(&c, 5, 0);
    // RFE 0 takes the type-0 elements; an RFE type with no elements of its
    // own (1) falls back to them; RFE 5 takes its own where they exist.
    for (r, want) in [(&r0, 0), (&r1, 0), (&r5, 5)] {
        for b in 0..3 {
            assert_eq!(r.lmt[b].unwrap().rfe_type, want);
            assert_eq!(r.lmt_ru[b].unwrap().rfe_type, want);
            assert_eq!(r.da_lmt[b].unwrap().rfe_type, 0);
        }
        assert_eq!(r.tx_shape_lmt.unwrap().rfe_type, want);
        assert_eq!(r.byrate.unwrap().rfe_type, 0);
        assert!(r.has_da(), "the DA tables are all there");
    }
    // The file's by-rate table equals Linux's compiled-in one.
    assert_eq!(r0.byr, txpwr::BUILTIN_BYRATE);
    // The REGD element: 242 countries, the same rules for these.
    assert_eq!(r0.regd_count(), 242);
    for a in [*b"US", *b"DE", *b"JP", *b"CN", *b"TW", *b"GB"] { assert_eq!(r0.find_regd(a), bi().find_regd(a), "{a:?}"); }
    assert_eq!(r0.find_regd(*b"ZZ"), None);

    // 6 GHz ch 37 / 160 MHz worldwide (VLP): the RFE-0 limits are not the
    // compiled-in ones. Decode the entries straight from the element.
    let e12 = c.elements().find(|e| e.id == 12 && e.body[2] == 0).unwrap();
    let conf = Conf::parse(e12.body).unwrap();
    assert_eq!((conf.ent_sz, conf.num_ents), (8, 11712));
    let raw = |bw: u8, nt: u8, rs: u8, bf: u8, ch_idx: u8| -> i8 {
        let mut v = 0;
        for e in conf.content.chunks_exact(8) {
            if e[..7] == [bw, nt, rs, bf, 0, 0, ch_idx] { v = e[7] as i8; }
        }
        v
    };
    let ww = Regulatory::world();
    // OFDM 20 MHz at 37 (index 17) and MCS 20 MHz at 33 (index 15).
    let ofdm = raw(0, 0, 1, 0, 17) >> 1;
    let mcs33 = raw(0, 0, 2, 0, 15) >> 1;
    assert_eq!(txpwr::read_limit(&r0, &ww, Band::G6, 0, 0, 1, 0, 37), ofdm);
    assert_eq!(txpwr::read_limit(&r0, &ww, Band::G6, 0, 0, 2, 0, 33), mcs33);
    let mcs160 = raw(3, 0, 2, 0, 22) >> 1;
    assert_eq!(txpwr::read_limit(&r0, &ww, Band::G6, 3, 0, 2, 0, 47), mcs160);
    assert_ne!(mcs33, txpwr::read_limit(&bi(), &ww, Band::G6, 0, 0, 2, 0, 33), "not the compiled-in value");
    // 2TX BF at 61 (index 29), a negative value.
    let bf = raw(0, 1, 2, 1, 29) >> 1;
    assert!(bf < 0);
    assert_eq!(txpwr::read_limit(&r0, &ww, Band::G6, 0, 1, 2, 1, 61), bf);

    // A switch with the firmware data writes those values.
    let mut rig = rig();
    let ch = Chan::new(Band::G6, 37, Bw::B160, 47).unwrap();
    let inp = inputs(&rig, None);
    let (s, _) = switch_with(&mut rig, ch, inp, &r0);
    let w1 = rig.chip.reg(x::R_AX_PWR_LMT + 4);
    assert_eq!((w1 & 0xff) as u8 as i8, ofdm);
    assert_eq!(((w1 >> 16) & 0xff) as u8 as i8, mcs33);
    let w8 = rig.chip.reg(x::R_AX_PWR_LMT + 32);
    assert_eq!(((w8 >> 16) & 0xff) as u8 as i8, mcs160);
    assert_eq!(s.txpwr().unwrap().limit, txpwr::Plan::new(&ch, &ww, &r0).limit);
    // RFE 5's 2.4 GHz FCC TX shapes come from its element: flat CCK.
    let us = reg(b"US");
    assert_eq!(txpwr::tx_shape_idx(&r5, &us, Band::G2, 0), 0);
    assert_eq!(txpwr::tx_shape_idx(&r0, &us, Band::G2, 0), 1);
}

// ---- regulatory ----

#[test]
fn country_maps_to_linux_regulation() {
    // regd.c: COUNTRY_REGD("US", RTW89_FCC, RTW89_FCC, RTW89_FCC, 0x1).
    let us = find(b"US");
    assert_eq!((us.txpwr_regd, us.func_bitmap), ([2, 2, 2], 0x1));
    // "DE": ETSI on every band, DAG allowed (0x2).
    assert_eq!(find(b"DE").txpwr_regd, [1, 1, 1]);
    assert_eq!(find(b"FR").txpwr_regd, [1, 1, 1]);
    // "JP": MKK (3); "CN": CN (12); "TW": FCC, FCC, ETSI; "GB": UK (14).
    assert_eq!(find(b"JP").txpwr_regd, [3, 3, 3]);
    assert_eq!(find(b"CN").txpwr_regd, [12, 12, 12]);
    assert_eq!(find(b"TW").txpwr_regd, [2, 2, 1]);
    assert_eq!(find(b"GB").txpwr_regd, [14, 14, 14]);
    // Unknown, the world code, an unprogrammed efuse: rtw89_ww_regd.
    for a in [*b"ZZ", *b"00", [0xff, 0xff], *b"us"] {
        assert_eq!(bi().find_regd(a), None, "{a:?}");
        let mut r = Regulatory::world();
        assert!(r.set_country(a, &bi()));
        assert!(r.ww);
        assert_eq!((r.regd.alpha2, r.regd.txpwr_regd), (*b"00", [0, 0, 0]));
        assert_eq!(r.regd, Regd::ww());
    }
    // rtw89_regd_get: the UK follows ETSI on PCIe without an ACPI override.
    let mut reg = Regulatory::world();
    assert_eq!((reg.regd_get(Band::G2), reg.reg_6ghz_power), (0, 0));
    assert!(reg.set_country(*b"GB", &bi()));
    assert_eq!(reg.regd_get(Band::G5), 1);
    reg.txpwr_uk_follow_etsi = false;
    assert_eq!(reg.regd_get(Band::G5), 14);
    // An efuse country is programmed: the system's country is ignored.
    let mut prog = Regulatory::new(*b"JP", &bi());
    assert!(prog.programmed);
    assert!(!prog.set_country(*b"US", &bi()));
    assert_eq!(prog.regd_get(Band::G6), 3);
    let blank = Regulatory::new([0xff, 0xff], &bi());
    assert_eq!(blank, Regulatory::world());
}

// ---- limit reads ----

fn reg(alpha2: &[u8; 2]) -> Regulatory {
    let mut r = Regulatory::world();
    r.set_country(*alpha2, &bi());
    r
}

#[test]
fn limit_reads_match_the_linux_tables() {
    let ww = Regulatory::world();
    let us = reg(b"US");
    let de = reg(b"DE");
    // 2.4 GHz channel 1 (index 0). lmt_2g[0][0][0][0][WW][0] = 56,
    // [FCC] = 76, [ETSI] = 60; halved.
    assert_eq!(txpwr::read_limit(&bi(), &ww, Band::G2, 0, 0, 0, 0, 1), 28);
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G2, 0, 0, 0, 0, 1), 38);
    assert_eq!(txpwr::read_limit(&bi(), &de, Band::G2, 0, 0, 0, 0, 1), 30);
    // [1][0][0][0][FCC][0] = 127 -> 63, the SAR answer without SAR is 63.
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G2, 1, 0, 0, 0, 1), 63);
    // 2TX MCS BF: [0][1][2][1][WW][0] = 34, [ETSI] = 36.
    assert_eq!(txpwr::read_limit(&bi(), &ww, Band::G2, 0, 1, 2, 1, 1), 17);
    assert_eq!(txpwr::read_limit(&bi(), &de, Band::G2, 0, 1, 2, 1, 1), 18);
    // A 2.4 GHz width past 40 MHz is refused (0).
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G2, 2, 0, 2, 0, 1), 0);
    // 5 GHz, channel 36 at 80 MHz (center 42, index 3): lmt_5g
    // [2][0][2][0][FCC][3] = 58, [WW] = 54; 20 MHz at 36: [FCC][0] = 70.
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G5, 2, 0, 2, 0, 42), 29);
    assert_eq!(txpwr::read_limit(&bi(), &ww, Band::G5, 2, 0, 2, 0, 42), 27);
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G5, 0, 0, 2, 0, 36), 35);
    // 6 GHz channel 37 at 160 MHz (center 47, index 22): lmt_6g
    // [3][0][2][0][WW][VLP][22] = 20. FCC has no VLP row there: 0, so the
    // worldwide value is read.
    assert_eq!(txpwr::read_limit(&bi(), &ww, Band::G6, 3, 0, 2, 0, 47), 10);
    assert_eq!(txpwr::read_limit(&bi(), &us, Band::G6, 3, 0, 2, 0, 47), 10);
    // A 6 GHz TPE constraint of 4 dBm is 8 in MAC units, under the table's
    // [0][0][2][0][WW][VLP][17] = 22 -> 11; at -1 dBm the 2 dB tolerance
    // comes off first: -3 dBm -> -6.
    let mut tpe = ww;
    tpe.reg_6ghz_tpe = Some(4);
    assert_eq!(txpwr::read_limit(&bi(), &tpe, Band::G6, 0, 0, 2, 0, 37), 8);
    tpe.reg_6ghz_tpe = Some(-1);
    assert_eq!(txpwr::read_limit(&bi(), &tpe, Band::G6, 0, 0, 2, 0, 37), -6);
    // Not on 5 GHz.
    assert_eq!(txpwr::read_limit(&bi(), &tpe, Band::G5, 2, 0, 2, 0, 42), 27);
    // RU: lmt_ru_2g[RU26][1TX][WW][0] = 32, [RU106][2TX][FCC][0] = 64.
    assert_eq!(txpwr::read_limit_ru(&bi(), &ww, Band::G2, 0, 0, 1), 16);
    assert_eq!(txpwr::read_limit_ru(&bi(), &us, Band::G2, 2, 1, 1), 32);
    // rtw89_channel_to_idx.
    assert_eq!(txpwr::channel_to_idx(Band::G5, 149), 38);
    assert_eq!(txpwr::channel_to_idx(Band::G5, 100), 15);
    assert_eq!(txpwr::channel_to_idx(Band::G6, 233), 109);
    assert_eq!(txpwr::channel_to_idx(Band::G5, 165), 46);
    // TX shape: FCC 2.4 GHz CCK 1 (sharp), OFDM 3 (high); worldwide 0.
    assert_eq!((txpwr::tx_shape_idx(&bi(), &us, Band::G2, 0), txpwr::tx_shape_idx(&bi(), &us, Band::G2, 1)), (1, 3));
    assert_eq!(txpwr::tx_shape_idx(&bi(), &ww, Band::G5, 1), 0);
}

#[test]
fn pages_follow_the_linux_layout() {
    let us = reg(b"US");
    let ww = Regulatory::world();
    // 5 GHz ch 36 / 80 MHz, FCC, 1TX: ofdm 72 @36, mcs20 70/72/72/72 @36..48,
    // mcs40 64 @38, 68 @46, mcs80 58 @42; 0p5 = min(64, 68); BF all 0.
    let ch = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let p = txpwr::limit_pages(&bi(), &us, &ch)[0];
    let want: [i8; 40] = [
        0, 0, 0, 0, 36, 0, 35, 0, 36, 0, 36, 0, 36, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 34, 0, 0, 0, 0, 0, 29, 0, 0, 0, 0, 0,
        32, 0, 0, 0,
    ];
    assert_eq!(p, want);
    // 6 GHz ch 37 / 160 MHz, worldwide VLP, 1TX: ofdm 22, mcs20 22 x 8,
    // mcs40 24 24 26 26, mcs80 24 24, mcs160 20, 0p5 min(24, 26),
    // 2p5 min(lmt @39, @55) = 0 (no 40 MHz value there).
    let ch = Chan::new(Band::G6, 37, Bw::B160, 47).unwrap();
    let p = txpwr::limit_pages(&bi(), &ww, &ch)[0];
    let want: [i8; 40] = [
        0, 0, 0, 0, 11, 0, 11, 0, 11, 0, 11, 0, 11, 0, 11, 0, 11, 0, 11, 0, 11, 0, 12, 0, 12, 0, 13, 0, 13, 0, 12, 0, 12,
        0, 10, 0, 12, 0, 0, 0,
    ];
    assert_eq!(p, want);
}

// ---- the switch ----

fn image_bytes() -> Vec<u8> {
    let mut v = vec![0u8; 32];
    v[4..8].copy_from_slice(&[0, 27, 138, 1]);
    v[24..28].copy_from_slice(&(1u32 << 8).to_le_bytes());
    v.extend_from_slice(&0x0010_0000u32.to_le_bytes());
    v.extend_from_slice(&(4000u32 | 1 << 24).to_le_bytes());
    v.extend_from_slice(&[0; 8]);
    v.extend((0..4000).map(|b| (b * 7) as u8));
    v
}

struct Rig {
    chip: SimChip,
    mem: Memory,
    start: Start<'static>,
    store: Box<Store>,
    now: u64,
}

fn rig() -> Rig {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let mut chip = SimChip::new();
    chip.regs.insert(r::SYS_CFG1, 1 << 12);
    chip.rfk_ready();
    chip.fw_acks = true;
    let layout = Layout::standard(REGION).unwrap();
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &layout, BUS_BASE);
    let mut b = Boot::new(&img, 2020, layout, BUS_BASE, 1);
    let mut now = 0u64;
    loop {
        match b.advance(&mut chip, &mut mem, now).unwrap() {
            Progress::Done => break,
            Progress::More { wait_us } => now += wait_us.max(1) as u64,
        }
    }
    let ch = b.channel().expect("boot finished");
    let start = Start::with_channel(ch, 1, DM_INPUTS, Tables::builtin_8852c(), 1, CFG);
    let mut rig = Rig { chip, mem, start, store: Box::new(Store::new()), now };
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    loop {
        let step = rig.start.advance(&mut rig.chip, &mut rig.mem, &mut rig.store, rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            start::Step::More { wait_us } => rig.now += wait_us.max(1) as u64,
            start::Step::Done => break,
        }
    }
    let mut add = AddInterface::new(Vif::station([0x00, 0xe0, 0x4c, 0x88, 0x52, 0xc1]), false).unwrap();
    loop {
        let step = add.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Progress::More { wait_us } => rig.now += wait_us.max(1) as u64,
            Progress::Done => break,
        }
    }
    rig
}

fn inputs(rig: &Rig, country: Option<&[u8; 2]>) -> Inputs {
    let e = efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&[0xff; efuse::LOGICAL_SIZE]),
        phycap: efuse::parse_phycap(&[0xff; efuse::PHYCAP_SIZE]) };
    let d = &rig.start.dm().state;
    let mut i = Inputs::new(&e, d.rpl_offset_base[0], 0, 1, [d.avg_thermal[0].read(), d.avg_thermal[1].read()], &bi());
    if let Some(c) = country { assert!(i.regulatory.set_country(*c, &bi())); }
    i
}

/// Runs a switch; returns the index into `chip.writes` where each stage
/// started.
fn switch(rig: &mut Rig, ch: Chan, inp: Inputs) -> (SetChannel, Vec<(Stage, usize)>) { switch_with(rig, ch, inp, &bi()) }

fn switch_with(rig: &mut Rig, ch: Chan, inp: Inputs, rfe: &Rfe) -> (SetChannel, Vec<(Stage, usize)>) {
    let state = ChannelState::new(rig.start.dm().rfk().state);
    let mut s = SetChannel::new(ch, inp, &rig.store.gain, state, false, rfe);
    let mut stages = Vec::new();
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for _ in 0..200_000 {
        if stages.last().map(|x: &(Stage, usize)| x.0) != Some(s.stage()) { stages.push((s.stage(), rig.chip.writes.len())); }
        let step = s.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Step::More { wait_us } => rig.now += wait_us as u64,
            Step::Done => {
                stages.push((Stage::Done, rig.chip.writes.len()));
                return (s, stages);
            }
        }
    }
    panic!("switch did not end");
}

fn field(v: u32, mask: u32) -> u32 { (v & mask) >> mask.trailing_zeros() }
fn words(c: &SimChip, base: u32, n: usize) -> Vec<u32> { (0..n as u32).map(|i| c.reg(base + 4 * i)).collect() }

/// rtw8852c_bb_cal_txpwr_ref(ref 0, decrease 0): TSSI 0x12c - 128 = 172 at
/// bit 18, power code (39 << 3) at bit 9.
const TXPWR_REF_0: u32 = (172 << 18) | (312 << 9);

#[test]
fn channel_1_20mhz_worldwide_writes_linux_words() {
    let mut rig = rig();
    let ch = Chan::new(Band::G2, 1, Bw::B20, 1).unwrap();
    let inp = inputs(&rig, None);
    assert_eq!(inp.regulatory, Regulatory::world(), "a blank efuse has no country");
    let (s, stages) = switch(&mut rig, ch, inp);
    let c = &rig.chip;
    assert_eq!(s.report.txpwr_refused, 0);
    // Linux's order: set_channel (MAC, BB, RF), set_txpwr, help exit.
    let names: Vec<Stage> = stages.iter().map(|x| x.0).collect();
    assert_eq!(names, [Stage::Enter, Stage::Mac, Stage::Bb, Stage::Rf, Stage::Txpwr, Stage::Exit, Stage::Done]);
    // By-rate (rtw89_8852c_txpwr_byrate, band 0, halved): CCK 0x50 x4;
    // OFDM 0x50 x4, then 0x50 0x50 0x4c 0x48; MCS 0x50 x4, 0x50 0x4c 0x48
    // 0x44, 0x40 0x3c 0x38 0x34; HE DCM 0x50 x4; then 2SS MCS and DCM.
    let byr = [0x28282828, 0x28282828, 0x24262828, 0x28282828, 0x22242628, 0x1a1c1e20, 0x28282828, 0x28282828, 0x22242628,
        0x1a1c1e20, 0x28282828];
    assert_eq!(words(c, x::R_AX_PWR_BY_RATE, 11), byr);
    // Offsets all 0 on 2.4 GHz.
    assert_eq!(field(c.reg(x::R_AX_PWR_RATE_OFST_CTRL), 0xfffff), 0);
    // Limits, 1TX: cck20 56 -> 28, cck40 0, ofdm 58 -> 29, mcs20[0] 58 -> 29;
    // 2TX: 42 -> 21, 0, 46 -> 23, mcs20[0] 46 / BF 34 -> 23 / 17.
    let mut lmt = [0u32; 20];
    lmt[0] = 0x0000001c;
    lmt[1] = 0x001d001d;
    lmt[10] = 0x00000015;
    lmt[11] = 0x11170017;
    assert_eq!(words(c, x::R_AX_PWR_LMT, 20), lmt);
    // RU limits: 1TX ru26 32, ru52 42, ru106 56 at section 0; 2TX 20, 32, 44.
    let mut ru = [0u32; 12];
    ru[0] = 16;
    ru[2] = 21;
    ru[4] = 28;
    ru[6] = 10;
    ru[8] = 16;
    ru[10] = 22;
    assert_eq!(words(c, x::R_AX_PWR_RU_LMT, 12), ru);
    // TX shape (WW: flat): the flat DFIR in the filter registers, band edge
    // flat (index 0), the DAC compensation on.
    assert_eq!(field(c.reg(BB + 0x45BC), 0xffffff), 0x3D23FF);
    assert_eq!(field(c.reg(BB + 0x45C8), 0xffffff), 0xFFDFF5);
    assert_eq!(field(c.reg(x::R_AX_BANDEDGE_CFG), x::B_AX_BANDEDGE_CFG_IDX_MASK), 0);
    assert_eq!(field(c.reg(BB + x::R_P0_DAC_COMP_POST_DPD_EN), 1 << 31), 1);
    assert_eq!(field(c.reg(BB + x::R_P1_DAC_COMP_POST_DPD_EN), 1 << 31), 1);
    // Reference (no antenna gain): both paths, OFDM and CCK.
    for reg in [0x5804, 0x7804, 0x5808, 0x7808] { assert_eq!(field(c.reg(BB + reg), 0x7FFFFFF), TXPWR_REF_0, "{reg:#x}"); }
    assert_eq!(field(c.reg(x::R_AX_PWR_RATE_CTRL), x::B_AX_PWR_REF), 0);
    // SAR cap: no SAR source answers 63, times 2 in RF units.
    assert_eq!(field(c.reg(BB + x::R_TXPWRB), x::B_TXPWRB_MAX), 126);
    assert_eq!(field(c.reg(BB + x::R_P1_TXPWRB), x::B_TXPWRB_MAX), 126);
    // The write order inside the stage: by-rate words first, the SAR caps last.
    let tx = &c.writes[stages[4].1..stages[5].1];
    assert_eq!(tx[..11].iter().map(|w| w.0).collect::<Vec<_>>(), (0..11).map(|i| x::R_AX_PWR_BY_RATE + 4 * i).collect::<Vec<_>>());
    assert_eq!(tx[11].0, x::R_AX_PWR_RATE_OFST_CTRL);
    assert_eq!(tx[12].0, BB + 0x45BC);
    assert_eq!(tx[tx.len() - 2].0, BB + x::R_TXPWRB);
    assert_eq!(tx[tx.len() - 1].0, BB + x::R_P1_TXPWRB);
}

#[test]
fn us_2g_uses_the_sharp_shapes() {
    let mut rig = rig();
    let ch = Chan::new(Band::G2, 1, Bw::B20, 1).unwrap();
    let inp = inputs(&rig, Some(b"US"));
    let _ = switch(&mut rig, ch, inp);
    let c = &rig.chip;
    // FCC 1TX: cck20 76 -> 38, cck40 127 -> 63, ofdm 66 -> 33, mcs 66 -> 33.
    assert_eq!(words(c, x::R_AX_PWR_LMT, 2), [0x003f0026, 0x00210021]);
    // 2TX: mcs 64 / BF 64 -> 32 / 32.
    assert_eq!(words(c, x::R_AX_PWR_LMT + 40, 2), [0x003f0026, 0x20200021]);
    // Sharp DFIR; band edge HIGH (3) with its level values.
    assert_eq!(field(c.reg(BB + 0x45BC), 0xffffff), 0x3D83FF);
    assert_eq!(field(c.reg(BB + 0x45C8), 0xffffff), 0x003FF5);
    assert_eq!(field(c.reg(x::R_AX_BANDEDGE_CFG), x::B_AX_BANDEDGE_CFG_IDX_MASK), 3);
    assert_eq!(c.reg(0xD910), 0x462a2a2a);
    assert_eq!(c.reg(0xD908), 0x0c243b53);
    assert_eq!(field(c.reg(0xD930), 0xffffff00), 0x2a2a2a);
    assert_eq!(field(c.reg(0xD934), 0xff), 0x2a);
}

#[test]
fn channel_14_uses_its_own_dfir() {
    let mut rig = rig();
    let ch = Chan::new(Band::G2, 14, Bw::B20, 14).unwrap();
    let inp = inputs(&rig, None);
    let _ = switch(&mut rig, ch, inp);
    assert_eq!(field(rig.chip.reg(BB + 0x45BC), 0xffffff), 0x3B13FF);
    assert_eq!(field(rig.chip.reg(BB + 0x45C8), 0xffffff), 0xFFF00A);
}

#[test]
fn channel_36_80mhz_us_then_country_change() {
    let mut rig = rig();
    let ch = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let inp = inputs(&rig, Some(b"US"));
    let (s, _) = switch(&mut rig, ch, inp);
    let c = &rig.chip;
    // By-rate band 1: OFDM 0x48 x4, 0x48 0x48 0x44 0x40; MCS 0x48 x4,
    // 0x48 0x44 0x40 0x3c, 0x38 0x34 0x30 0x2c; no CCK row for 5 GHz, but
    // CCK reads the 2.4 GHz entry (0x50).
    let byr = [0x28282828, 0x24242424, 0x20222424, 0x24242424, 0x1e202224, 0x16181a1c, 0x24242424, 0x24242424, 0x1e202224,
        0x16181a1c, 0x24242424];
    assert_eq!(words(c, x::R_AX_PWR_BY_RATE, 11), byr);
    // Limits (FCC 1TX, see pages_follow_the_linux_layout).
    assert_eq!(words(c, x::R_AX_PWR_LMT, 10),
        [0, 0x00230024, 0x00240024, 0x00000024, 0, 0x00200000, 0x00000022, 0x001d0000, 0, 0x00000020]);
    // 5 GHz FCC OFDM shape 3: band edge HIGH; no DFIR writes on 5 GHz.
    assert_eq!(field(c.reg(x::R_AX_BANDEDGE_CFG), x::B_AX_BANDEDGE_CFG_IDX_MASK), 3);
    assert_eq!(s.txpwr().unwrap().tx_shape_ofdm, 3);
    // The system's country becomes DE: rtw89_core_set_chip_txpwr again.
    // ETSI 5 GHz has no TX shape value: flat band edge, and ETSI limits.
    let mut de = Regulatory::world();
    de.set_country(*b"DE", &bi());
    let mut st = SetTxpwr::new(&ch, &de, &bi());
    assert_eq!(st.refused, 0);
    let mut n = 0;
    while !st.advance(&mut rig.chip, 0) { n += 1; assert!(n < 10); }
    let c = &rig.chip;
    assert_eq!(field(c.reg(x::R_AX_BANDEDGE_CFG), x::B_AX_BANDEDGE_CFG_IDX_MASK), 0);
    // lmt_5g[2][0][2][0][ETSI][3] (80 MHz MCS at 42) halved, at byte 30.
    let etsi = txpwr::read_limit(&bi(), &de, Band::G5, 2, 0, 2, 0, 42);
    assert_eq!(field(c.reg(x::R_AX_PWR_LMT + 28), 0xff0000) as u8 as i8, etsi);
    assert_ne!(etsi, 29, "the FCC value was replaced");
}

#[test]
fn channel_6g_37_160mhz_worldwide_words() {
    let mut rig = rig();
    let ch = Chan::new(Band::G6, 37, Bw::B160, 47).unwrap();
    let inp = inputs(&rig, None);
    let _ = switch(&mut rig, ch, inp);
    let c = &rig.chip;
    assert_eq!(words(c, x::R_AX_PWR_LMT, 10), [0, 0x000b000b, 0x000b000b, 0x000b000b, 0x000b000b, 0x000c000b, 0x000d000c,
        0x000c000d, 0x000a000c, 0x0000000c]);
    // By-rate band 2: OFDM 0x40 x4, 0x40 0x40 0x3c 0x38.
    assert_eq!(c.reg(x::R_AX_PWR_BY_RATE + 4), 0x20202020);
    assert_eq!(c.reg(x::R_AX_PWR_BY_RATE + 8), 0x1c1e2020);
}
