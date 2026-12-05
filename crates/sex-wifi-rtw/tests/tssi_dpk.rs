// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! TSSI and DPK (`tssi`, `dpk`) in the channel calibrations, on the
//! simulated chip: `rtw8852c_tssi` leaves the registers at the values Linux
//! writes for 2.4 GHz channel 1 / 20 MHz, 5 GHz channel 36 / 80 MHz and
//! 6 GHz channel 37 / 160 MHz, with the efuse TSSI offsets of a sample map
//! and the thermal tables Linux picks; the firmware's TXPWR_TRK element is
//! read as Linux reads it; `rtw8852c_tssi_scan` runs on a band change once
//! TSSI mode is on; DPK completes in Linux's order, with an AGC retry and
//! an IDL re-run, a one-shot that never answers is a named soft timeout,
//! a CAV cut is bypassed off 2.4 GHz, and a bad sync fails the path.
//!
//! The expected values are worked out by hand from Linux rtw89 (pinned at
//! 007722b8211f): the table rows are typed from rtw8852c_table.c and
//! rtw8852c_rfk_table.c, not taken from the crate.
mod sim;
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::chan::{Band, Bw, Chan, Subband};
use sex_wifi_rtw::channel::{ChannelState, Inputs, SetChannel, Stage, Step};
use sex_wifi_rtw::dm;
use sex_wifi_rtw::dpk;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::fw::{Container, Element, Image};
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::phy::{Store, Tables};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::seq::Progress;
use sex_wifi_rtw::start::{self, Config, Start};
use sex_wifi_rtw::tssi::{TrkCfg, TrkError};
use sex_wifi_rtw::tssi_dpk_regs as x;
use sex_wifi_rtw::txpwr;
use sex_wifi_rtw::vif::{AddInterface, Vif};
use sim::{DpkSim, Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;
const CFG: Config = Config { ltr_enabled: true, fw_log: false };
const DM_INPUTS: dm::Inputs = dm::Inputs { xtal_cap: 0x3a, thermal_trim: Some([0x1b, 0x06]), pa_bias_trim: Some([0xa5, 0x3c]),
    rx: dm::RxConfig::CHIP_DEFAULT };
const BB: u32 = 0x1_0000;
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
    /// Firmware-command packets sent before the channel switch.
    cmds_before: usize,
}

/// A B-cut card booted, started, with the station interface added
/// (Linux: `rtw89_ops_start`, `rtw89_ops_add_interface`); the channel is
/// set next (`rtw89_ops_add_chanctx` / `rtw89_set_channel`).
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
    let mut rig = Rig { chip, mem, start, store: Box::new(Store::new()), now, cmds_before: 0 };
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    loop {
        let step = rig.start.advance(&mut rig.chip, &mut rig.mem, &mut rig.store, rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            start::Step::More { wait_us } => rig.now += wait_us.max(1) as u64,
            start::Step::Done => break,
        }
    }
    assert!(rig.start.running());
    let mut add = AddInterface::new(Vif::station([0x00, 0xe0, 0x4c, 0x88, 0x52, 0xc1]), false).unwrap();
    loop {
        let step = add.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Progress::More { wait_us } => rig.now += wait_us.max(1) as u64,
            Progress::Done => break,
        }
    }
    rig.cmds_before = rig.chip.fwcmds.len();
    rig
}

// ---- the sample efuse ----

/// A logical map with TSSI offsets (path A positive, path B negative) and
/// thermal values (path A 0x1c, path B blank), and a phycap map with TSSI
/// trims.
fn sample_efuse() -> efuse::Efuse {
    use efuse::layout as l;
    let mut log = [0xffu8; efuse::LOGICAL_SIZE];
    for (base, sign) in [(l::PATH_A_TSSI, 1i32), (l::PATH_B_TSSI, -1)] {
        for i in 0..6 { log[base + l::TSSI_CCK + i] = (sign * (5 + i as i32)) as u8; }
        for i in 0..5 { log[base + l::TSSI_BW40 + i] = (sign * (11 + i as i32)) as u8; }
        for i in 0..14 { log[base + l::TSSI_5G + i] = (sign * (20 + i as i32)) as u8; }
    }
    for i in 0..32 {
        log[l::TSSI_6G_A + i] = (40 + i) as u8;
        log[l::TSSI_6G_B + i] = (-(40 + i as i32)) as u8;
    }
    log[l::PATH_A_THERM] = 0x1c;
    log[l::PATH_B_THERM] = 0xff;
    let mut cap = [0xffu8; efuse::PHYCAP_SIZE];
    let at = |a: u32| (a - efuse::PHYCAP_ADDR) as usize;
    for j in 0..8u32 {
        cap[at(0x5d6 - j)] = (1 + j) as u8;
        cap[at(0x5ab - j)] = (-(1 + j as i32)) as u8;
    }
    for j in 0..16u32 {
        cap[at(0x5ce - j)] = (10 + j) as u8;
        cap[at(0x5a3 - j)] = (-(10 + j as i32)) as u8;
    }
    efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&log), phycap: efuse::parse_phycap(&cap) }
}

fn inputs(rig: &Rig, e: &efuse::Efuse, cut: u8) -> Inputs {
    let d = &rig.start.dm().state;
    Inputs::new(e, d.rpl_offset_base[0], 0, cut, [d.avg_thermal[0].read(), d.avg_thermal[1].read()], &txpwr::Rfe::builtin())
}

/// Stages in order with the index into `chip.writes` and
/// `chip.nctl_cmds` where each started; the time spent.
struct Ran {
    stages: Vec<(Stage, usize, usize)>,
    spent: u64,
}

impl Ran {
    fn at(&self, st: Stage) -> (usize, usize) {
        let x = self.stages.iter().find(|x| x.0 == st).unwrap_or_else(|| panic!("{st:?} not run"));
        (x.1, x.2)
    }
    fn list(&self) -> Vec<Stage> { self.stages.iter().map(|x| x.0).collect() }
}

fn switch(rig: &mut Rig, s: &mut SetChannel) -> Ran {
    let mut ran = Ran { stages: Vec::new(), spent: 0 };
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for _ in 0..4_000_000 {
        if ran.stages.last().map(|x| x.0) != Some(s.stage()) {
            ran.stages.push((s.stage(), rig.chip.writes.len(), rig.chip.nctl_cmds.len()));
        }
        let step = s.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Step::More { wait_us } => { rig.now += wait_us as u64; ran.spent += wait_us as u64; }
            Step::Done => {
                ran.stages.push((Stage::Done, rig.chip.writes.len(), rig.chip.nctl_cmds.len()));
                return ran;
            }
        }
    }
    panic!("switch did not finish");
}

fn set_with(rig: &mut Rig, ch: Chan, inp: Inputs, state: ChannelState, calibrate: bool) -> (SetChannel, Ran) {
    let mut s = SetChannel::new(ch, inp, &rig.store.gain, state, calibrate, &txpwr::Rfe::builtin());
    let ran = switch(rig, &mut s);
    (s, ran)
}

fn set(rig: &mut Rig, ch: Chan) -> (SetChannel, Ran) {
    let state = ChannelState::new(rig.start.dm().rfk().state);
    let inp = inputs(rig, &sample_efuse(), 1);
    set_with(rig, ch, inp, state, true)
}

fn field(v: u32, mask: u32) -> u32 { (v & mask) >> mask.trailing_zeros() }
fn bb(c: &SimChip, reg: u32, mask: u32) -> u32 { field(c.reg(BB + reg), mask) }
fn de(v: i32) -> u32 { v as u32 & 0x3ff }

/// RTW8852C_TSSI_GET_VAL over the 64 offsets Linux builds from one up
/// and one down row (typed here, not the crate's packing).
fn words(up: [i8; 30], down: [i8; 30]) -> [u32; 16] {
    let mut o = [0i8; 64];
    for j in 0..32 { o[j] = -down[j.min(29)]; }
    for j in 32..64 { o[j] = up[(64 - j).min(29)]; }
    let mut w = [0u32; 16];
    for i in 0..16 { w[i] = u32::from_le_bytes([o[4 * i] as u8, o[4 * i + 1] as u8, o[4 * i + 2] as u8, o[4 * i + 3] as u8]); }
    w
}

// rtw8852c_table.c rows.
const TRK_2GA_P: [i8; 30] = [0, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 5, 5, 5];
const TRK_2GA_N: [i8; 30] = [0, 0, 0, 0, 0, 0, 0, 0, -1, -1, -1, -1, -1, -1, -1, -2, -2, -2, -2, -2, -2, -2, -2, -3, -3, -3, -3, -3, -3, -3];
const TRK_5GA_P0: [i8; 30] = [0, 1, 1, 2, 2, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14];
const TRK_5GA_N0: [i8; 30] = [0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6];
const TRK_5GA_N1: [i8; 30] = [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3];
const TRK_5GA_N2: [i8; 30] = [0, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8];
const TRK_5GB_N1: [i8; 30] = [0, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8];
const TRK_6GA_P: [i8; 30] = [0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15];
const TRK_6GA_N: [i8; 30] = [0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6];

/// What `rtw8852c_tssi` leaves, for one band (2.4, 5 or 6 GHz), ADC clock
/// field and path A offset words; DE values (CCK, MCS) per path.
fn tssi_after(c: &SimChip, band: Band, clk: u32, words_a: [u32; 16], de_a: (i32, i32), de_b: (i32, i32)) {
    // _tssi_set_sys: the ADC clock, the band table.
    assert_eq!((bb(c, 0x566c, 0x30000), bb(c, 0x766c, 0x30000)), (clk, clk));
    let two = band == Band::G2;
    let tag = if two { 0x33 } else { 0x44 };
    assert_eq!((bb(c, 0x120c, 0xff), bb(c, 0x12c0, 0x0ff00000), bb(c, 0x58f8, 1 << 30)), (tag, tag, two as u32));
    assert_eq!((bb(c, 0x320c, 0xff), bb(c, 0x32c0, 0x0ff00000), bb(c, 0x78f8, 1 << 30)), (tag, tag, two as u32));
    // The common table: 0x12bc bits 19:4 = 0xb5b5.
    assert_eq!(bb(c, 0x12bc, 0xffff0), 0xb5b5);
    // _tssi_set_dck: 2.4 GHz 0x5814 bits 21:12 = 0x1af; 5/6 GHz bits
    // 17:14 = 0xb, 21:18 = 0x6, bits 12, 13 = 1.
    if two {
        assert_eq!(bb(c, 0x5814, 0x003ff000), 0x1af);
    } else {
        assert_eq!((bb(c, 0x5814, 0x0003c000), bb(c, 0x5814, 0x003c0000), bb(c, 0x5814, 0x3000)), (0xb, 0x6, 0x3));
    }
    // _tssi_slope_cal_org: 0x581c bit 20 on 2.4 GHz only; 0x5610.
    assert_eq!(bb(c, 0x581c, 1 << 20), two as u32);
    assert_eq!(bb(c, 0x5610, 0x07ffffff), if two { 0x0201020 } else { 0x0201008 });
    // _tssi_set_aligk_default: 2.4, 5 or 6 GHz.
    let (al, al_b) = match band { Band::G2 => (0x2d2721, 0x06b), Band::G5 => (0x312600, 0x07d), Band::G6 => (0x312600, 0x080) };
    assert_eq!((bb(c, 0x5604, 0x003fffff), bb(c, 0x5638, 0x000ffc00)), (al, al_b));
    // _tssi_set_tmeter_tbl: path A thermal 0x1c with its offsets; path B
    // blank: 32 and zeros; the ready pulse back at 0.
    assert_eq!((bb(c, 0x5810, 0xfc00), bb(c, 0x5810, 1 << 16), bb(c, 0x5810, 1 << 24)), (0x1c, 0, 1));
    assert_eq!((bb(c, 0x5864, 0x03f00000), bb(c, 0x5864, 1 << 26)), (0x1c, 0));
    assert_eq!((bb(c, 0x7810, 0xfc00), bb(c, 0x7864, 0x03f00000)), (32, 32));
    for i in 0..16u32 {
        assert_eq!(c.reg(BB + 0x5c00 + 4 * i), words_a[i as usize], "0x5c{:02x}", 4 * i);
        assert_eq!(c.reg(BB + 0x7c00 + 4 * i), 0);
    }
    // _tssi_enable: track and moving-average tables, then enable (0x5820
    // bit 31 = 1, 0x5818 bit 28 = 1, RF 0x10055 bit 7 = 1).
    assert_eq!((bb(c, 0x5820, 1 << 31), bb(c, 0x5818, 1 << 28)), (1, 1));
    assert_eq!((bb(c, 0x7820, 1 << 31), bb(c, 0x7818, 1 << 28)), (1, 1));
    // _tssi_set_efuse_to_de.
    for (p, (cck, mcs)) in [(0u32, de_a), (1, de_b)] {
        let o = p * 0x2000;
        assert_eq!((bb(c, 0x5858 + o, 0x3ff000), bb(c, 0x5860 + o, 0x3ff000)), (de(cck), de(cck)), "cck path {p}");
        for reg in [0x5838, 0x5840, 0x5848, 0x5850, 0x5828, 0x5830] {
            assert_eq!(bb(c, reg + o, 0x3ff000), de(mcs), "mcs {reg:#x} path {p}");
        }
    }
}

#[test]
fn tssi_channel_1_20mhz_matches_linux() {
    let mut rig = rig();
    let (s, ran) = set(&mut rig, Chan::new(Band::G2, 1, Bw::B20, 1).unwrap());
    assert!(s.report.tssi_done);
    assert!(ran.list().contains(&Stage::Tssi));
    // ch 1: CCK group 0, trim group 0, OFDM group 0: A 5+1, 11+1;
    // B -5-1, -11-1.
    tssi_after(&rig.chip, Band::G2, 0, words(TRK_2GA_P, TRK_2GA_N), (6, 12), (-6, -12));
    assert_eq!(s.state().rfk.is_tssi_mode, [true, true]);
    let d = &rig.start.dm().state;
    assert_eq!(s.state().tssi.base_thermal, [d.avg_thermal[0].read(), d.avg_thermal[1].read()]);
}

#[test]
fn tssi_channel_36_80mhz_matches_linux() {
    let mut rig = rig();
    let (s, _) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    assert!(s.report.tssi_done);
    // Center 42: CCK group 0, trim group 2 (3 / -3), OFDM group 5 "extra":
    // (20 + 21) / 2 = 20 and (-20 + -21) / 2 = -20 (C truncation).
    tssi_after(&rig.chip, Band::G5, 1, words(TRK_5GA_P0, TRK_5GA_N0), (5 + 3, 20 + 3), (-5 - 3, -20 - 3));
}

#[test]
fn tssi_channel_6g_37_160mhz_matches_linux() {
    let mut rig = rig();
    let (s, _) = set(&mut rig, Chan::new(Band::G6, 37, Bw::B160, 47).unwrap());
    assert!(s.report.tssi_done);
    // Center 47: 6 GHz trim group 2 "extra": (12 + 13) / 2 = 12 and
    // (-12 + -13) / 2 = -12; 6 GHz OFDM group 5 "extra": (45 + 46) / 2 =
    // 45 and -45; CCK group 0: 5 / -5. The 6 GHz IDX1 tables, row 0.
    tssi_after(&rig.chip, Band::G6, 2, words(TRK_6GA_P, TRK_6GA_N), (5 + 12, 45 + 12), (-5 - 12, -45 - 12));
}

#[test]
fn thermal_tables_are_picked_as_linux_picks_them() {
    let trk = TrkCfg::builtin();
    assert!(!trk.from_firmware);
    // (subband) -> path A (up, down), path B down.
    let ((up, down), (_, bdown)) = trk.select(Subband::Ch5gBand3);
    assert_eq!((up, down, bdown), (TRK_5GA_P0, TRK_5GA_N1, TRK_5GB_N1));
    let ((_, down), _) = trk.select(Subband::Ch5gBand4);
    assert_eq!(down, TRK_5GA_N2);
    let ((up, down), _) = trk.select(Subband::Ch2g);
    assert_eq!((up, down), (TRK_2GA_P, TRK_2GA_N));
    let ((up, down), _) = trk.select(Subband::Ch6gIdx6);
    assert_eq!((up, down), (TRK_6GA_P, TRK_6GA_N));
    // A blank efuse thermal value writes 32 and zero offsets on that path.
    let ch = Chan::new(Band::G5, 100, Bw::B20, 100).unwrap();
    let t = sex_wifi_rtw::tssi::Tmeter::new(&trk, &ch, [0x20, 0xff]);
    assert_eq!(t.words[0], words(TRK_5GA_P0, TRK_5GA_N1));
    assert_eq!(t.words[1], [0; 16]);
}

/// A TXPWR_TRK element body: bitmap, reserved word, rows.
fn trk_body(bitmap: u32, rows: usize) -> Vec<u8> {
    let mut v = bitmap.to_le_bytes().to_vec();
    v.extend([0u8; 4]);
    for r in 0..rows { v.extend((0..30).map(|i| (r * 3 + i) as u8)); }
    v
}

#[test]
fn the_firmware_tracking_element_is_read_as_linux_reads_it() {
    // All 16 types: 4 x 4 rows (6 GHz), 4 x 3 (5 GHz), 8 x 1 (2.4 GHz).
    let body = trk_body(0xffff, 16 + 12 + 8);
    let e = Element { id: x::RTW89_FW_ELEMENT_ID_TXPWR_TRK, version: [0; 4], aid: 0, body: &body };
    let t = TrkCfg::from_element(&e, 0x8852).unwrap().unwrap();
    assert!(t.from_firmware);
    // Type 0 (6GB_N) holds rows 0..4; type 6 (5GA_N) starts at row 16 + 6.
    let row = |r: usize| -> [i8; 30] { core::array::from_fn(|i| (r * 3 + i) as u8 as i8) };
    assert_eq!(t.row(x::RTW89_FW_TXPWR_TRK_TYPE_6GB_N, 3), row(3));
    assert_eq!(t.row(x::RTW89_FW_TXPWR_TRK_TYPE_5GA_N, 1), row(16 + 6 + 1));
    assert_eq!(t.row(x::RTW89_FW_TXPWR_TRK_TYPE_2G_CCK_A_P, 0), row(35));
    // Another chip variant's element is ignored.
    let other = Element { aid: 0x1234, ..e };
    assert_eq!(TrkCfg::from_element(&other, 0x8852), Ok(None));
    // A missing type is -ENOENT; rows past the element -EFAULT.
    let short_map = trk_body(0x7fff, 36);
    assert_eq!(TrkCfg::from_element(&Element { body: &short_map, ..e }, 0), Err(TrkError::Bitmap(0xffff, 0x7fff)));
    let short = trk_body(0xffff, 35);
    assert_eq!(TrkCfg::from_element(&Element { body: &short, ..e }, 0), Err(TrkError::Size(36, 35 * 30)));
}

#[test]
fn real_firmware_tracking_tables() {
    let Ok(dir) = std::env::var("SEXOS_RTW_FIRMWARE_DIR") else {
        eprintln!("[gate.wifi.rtw] real firmware not fetched; skipped");
        return;
    };
    for name in ["rtw8852c_fw-1.bin", "rtw8852c_fw-2.bin"] {
        let data = std::fs::read(format!("{dir}/{name}")).unwrap();
        let c = Container::parse(&data).unwrap();
        let n = c.elements().filter(|e| e.id == x::RTW89_FW_ELEMENT_ID_TXPWR_TRK).count();
        let t = TrkCfg::from_firmware(&c, 0).unwrap().expect("TXPWR_TRK element");
        let b = TrkCfg::builtin();
        let mut same = 0;
        for ty in 0..16 { for row in 0..4 { if t.row(ty, row) == b.row(ty, row) { same += 1; } } }
        eprintln!("[tssi] {name}: {n} TXPWR_TRK element(s); {same}/64 rows equal the compiled-in tables");
        let rfe = txpwr::Rfe::with_firmware(&c, 0, 0);
        assert_eq!(rfe.trk, t);
        assert_eq!(rfe.trk_error, None);
    }
}

#[test]
fn tssi_scan_runs_on_a_band_change_once_tssi_is_on() {
    let mut rig = rig();
    let (s1, _) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    assert_eq!(s1.state().rfk.is_tssi_mode, [true, true]);
    // Same band, no calibration: no tssi_scan.
    let inp = inputs(&rig, &sample_efuse(), 1);
    let (s2, ran2) = set_with(&mut rig, Chan::new(Band::G5, 149, Bw::B20, 149).unwrap(), inp, *s1.state(), false);
    assert!(!ran2.list().contains(&Stage::TssiScan) && !s2.report.tssi_scan);
    // A change to 2.4 GHz: tssi_scan after help exit, then done.
    let inp = inputs(&rig, &sample_efuse(), 1);
    let (s3, ran3) = set_with(&mut rig, Chan::new(Band::G2, 1, Bw::B20, 1).unwrap(), inp, *s2.state(), false);
    assert_eq!(ran3.list(), [Stage::Enter, Stage::Mac, Stage::Bb, Stage::Rf, Stage::Txpwr, Stage::Exit, Stage::TssiScan, Stage::Done]);
    assert!(s3.report.tssi_scan);
    let c = &rig.chip;
    // _tssi_set_sys / _tssi_set_dck / tmeter / slope_cal_org / aligk for
    // 2.4 GHz; the scan does not rewrite txpwr_ctrl_bb, bbgain split or
    // the slope tables.
    let (w0, _) = ran3.at(Stage::TssiScan);
    let scan: Vec<u32> = c.writes[w0..].iter().map(|w| w.0 - BB).collect();
    assert_eq!(scan[0], 0x5820);
    assert_eq!((bb(c, 0x120c, 0xff), bb(c, 0x5814, 0x003ff000), bb(c, 0x5604, 0x003fffff)), (0x33, 0x1af, 0x2d2721));
    assert_eq!(c.reg(BB + 0x5c00), words(TRK_2GA_P, TRK_2GA_N)[0]);
    assert!(scan.contains(&0x5c3c) && scan.contains(&0x7c3c));
    // 0x58d4 is written only by txpwr_ctrl_bb and the bbgain split, 0x58b8
    // only by txpwr_ctrl_bb and the slope table: none of them run here.
    for r in [0x58d4, 0x78d4, 0x58b8, 0x78b8] { assert!(!scan.contains(&r), "{r:#x}"); }
    assert_eq!(s3.state().rfk.is_tssi_mode, [true, true]);
    assert_eq!(bb(c, 0x5858, 0x3ff000), de(6));
}

// ---- DPK ----

/// The DPK one-shot command for a path and id (`_dpk_one_shot`).
fn cmd(p: u32, id: u32) -> u32 { id << 8 | (0x19 + p * 0x12) }

#[test]
fn dpk_completes_in_linux_order_with_one_retry() {
    let mut rig = rig();
    // Gain loss 0 first on path A (AGC: "LT criterion", TX AGC 15 -> 17 dBm,
    // a second round), then 3 (RX BB gain + 3). The first IDL reports a
    // sync error: one re-run.
    rig.chip.dpk = Some(DpkSim::good(vec![0, 3], vec![true, false]));
    // dpk_par_regs[kidx 0][k_set 1]: TX AGC 0x2a, thermal 0x1d.
    for p in 0..2u32 { rig.chip.regs.insert(BB + 0x8194 + (p << 8), 0x1d << 26 | 0x2a << 10); }
    // The KIP registers and their backup.
    for (i, reg) in dpk::KIP_REG.into_iter().enumerate() {
        rig.chip.regs.insert(BB + reg, 0xabc0_0000 | i as u32);
        rig.chip.regs.insert(BB + reg + 0x100, 0xdef0_0000 | i as u32);
    }
    let seeded_at = rig.chip.writes.len();
    let (s, ran) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    assert_eq!(ran.list(), [Stage::Enter, Stage::Mac, Stage::Bb, Stage::Rf, Stage::Txpwr, Stage::Exit, Stage::RxDck, Stage::Iqk, Stage::Tssi,
        Stage::Dpk, Stage::Notify, Stage::Done]);
    assert!(s.report.dpk_done);
    assert_eq!((s.report.timeouts, s.report.last_timeout), (0, None));
    let c = &rig.chip;
    let (_, n0) = ran.at(Stage::Dpk);
    let (_, n1) = ran.at(Stage::Notify);
    // _dpk_main per path: D_KIP_PRESET, D_TXAGC; AGC round 1: D_RXAGC,
    // LBK_RXIQK (5 GHz, first round), D_GAIN_LOSS + D_TXAGC; TX AGC up:
    // D_TXAGC; round 2: D_RXAGC, D_GAIN_LOSS + D_TXAGC; IDL (+ re-run on
    // path A); then the KIP restores of A and B.
    let a = [0x28, 0x29, 0x2a, 0x06, 0x2c, 0x29, 0x29, 0x2a, 0x2c, 0x29, 0x2d, 0x2d].map(|i| cmd(0, i));
    let b = [0x28, 0x29, 0x2a, 0x06, 0x2c, 0x29, 0x2d].map(|i| cmd(1, i));
    let mut want = a.to_vec();
    want.extend(b);
    want.extend([cmd(0, 0x31), cmd(1, 0x31)]);
    assert_eq!(c.nctl_cmds[n0..n1], want[..]);
    let st = s.state().dpk;
    assert_eq!((st.agc_rounds, st.idl_rek, st.fail, st.bypassed), ([1, 0], [1, 0], [false, false], false));
    assert_eq!((st.cur_idx, st.cur_k_set), ([0, 0], 1));
    for p in 0..2 {
        let bp = st.bp[p][0];
        assert_eq!((bp.band, bp.bw, bp.ch, bp.path_ok, bp.mdpd_en), (1, 2, 42, true, 2));
        assert_eq!((bp.txagc_dpk, bp.ther_dpk, bp.gs), (0x2a, 0x1d, 0x5b));
        assert_eq!((st.corr_idx[p][0], st.corr_val[p][0], st.dc_i[p][0], st.dc_q[p][0]), (0x10, 0xc8, 10, 12));
        // R_DPD_CH0A: SEL 0x0c (not CAV), order 80 MHz -> table 1 ->
        // _dpk_order_convert(1) = 2, MEN = BIT(k_set 1).
        let o = (p as u32) << 8;
        assert_eq!((bb(c, 0x81bc + o, 0x3f00), bb(c, 0x81bc + o, 0x07000000), bb(c, 0x81bc + o, 0xf0000000)), (0x0c, 2, 2));
        assert_eq!(bb(c, 0x8194 + o, 0x7f), 0x5b);
        // The KIP registers are back to what they held when DPK began
        // (IQK, earlier, rewrites R_RXIQC).
        let (w0, _) = ran.at(Stage::Dpk);
        for (i, reg) in dpk::KIP_REG.into_iter().enumerate() {
            let seeded = if p == 0 { 0xabc0_0000 } else { 0xdef0_0000 } | i as u32;
            let want = c.writes[seeded_at..w0].iter().rev().find(|w| w.0 == BB + reg + o).map_or(seeded, |w| w.1);
            assert_eq!(c.reg(BB + reg + o), want, "{:#x}", reg + o);
        }
        // _dpk_bb_afe_restore, _dpk_kip_restore.
        assert_eq!((c.reg(BB + 0x5670 + ((p as u32) << 13)), bb(c, 0x12a0 + ((p as u32) << 13), 0xff000)), (0, 0));
        assert_eq!(bb(c, 0x56cc + ((p as u32) << 13), 1 << 28), 0);
    }
    // TX AGC: 17 dBm on A after the retry, 15 on B.
    assert_eq!((bb(c, 0x56cc, 0x0ff80000), bb(c, 0x76cc, 0x0ff80000)), (17 << 2, 15 << 2));
    // The KIP clock is off again (rtw8852c_dpk_kip_pwr_clk_off_defs).
    assert_eq!((c.reg(BB + 0x8008), c.reg(BB + 0x8088), bb(c, 0x80f4, 0x40000)), (0, 0x80000000, 1));
    // TSSI was on: its tracking was paused and resumed on both paths. RF
    // 0x95 bit 3 of path A is still set from the radio table, so _dpk ends
    // with rtw8852c_rx_dck, which pauses tracking path by path again.
    assert_eq!(rig.chip.rf[0][0x95] & 8, 8);
    assert!(s.report.dpk_rx_dck);
    let (w0, _) = ran.at(Stage::Dpk);
    let (w1, _) = ran.at(Stage::Notify);
    let trk: Vec<(u32, u32)> = c.writes[w0..w1].iter().filter(|w| w.0 == BB + 0x5818 || w.0 == BB + 0x7818)
        .map(|w| (w.0 - BB, (w.1 >> 30) & 1)).collect();
    assert_eq!(trk, [(0x5818, 1), (0x7818, 1), (0x5818, 0), (0x7818, 0), (0x5818, 1), (0x5818, 0), (0x7818, 1), (0x7818, 0)]);
}

#[test]
fn dpk_on_2g_bypasses_the_rx_iqc_instead_of_lbk() {
    let mut rig = rig();
    rig.chip.dpk = Some(DpkSim::good(vec![3], vec![false]));
    let (s, ran) = set(&mut rig, Chan::new(Band::G2, 6, Bw::B40, 4).unwrap());
    let (w0, n0) = ran.at(Stage::Dpk);
    let (_, n1) = ran.at(Stage::Notify);
    let a = [0x28, 0x29, 0x2a, 0x2c, 0x29, 0x2d].map(|i| cmd(0, i));
    let b = [0x28, 0x29, 0x2a, 0x2c, 0x29, 0x2d].map(|i| cmd(1, i));
    let mut want = a.to_vec();
    want.extend(b);
    want.extend([cmd(0, 0x31), cmd(1, 0x31)]);
    assert_eq!(rig.chip.nctl_cmds[n0..n1], want[..]);
    // _dpk_bypass_rxiqc: R_RXIQC = 0x40000002 (then restored with the KIP).
    assert!(rig.chip.writes[w0..].iter().any(|w| w.0 == BB + 0x813c && w.1 == 0x40000002));
    // 40 MHz -> MDPD order table 1 (0x80a0 bits 1:0 = 1).
    assert!(s.state().dpk.bp[0][0].path_ok && s.state().dpk.bp[1][0].path_ok);
    assert_eq!(s.state().dpk.bp[0][0].bw, 1);
}

#[test]
fn a_dpk_one_shot_that_never_answers_is_a_soft_timeout() {
    let mut rig = rig();
    rig.chip.dpk = Some(DpkSim::good(vec![3], vec![false]));
    // D_GAIN_LOSS of path A never reports done.
    rig.chip.nctl_never = vec![cmd(0, 0x2c)];
    let t0 = rig.now;
    let (s, ran) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    assert!(s.done() && s.report.dpk_done);
    assert_eq!((s.report.timeouts, s.report.last_timeout), (1, Some("dpk: one-shot D_GAIN_LOSS")));
    // Polled every 10 us for 20 ms, then on: the path still finishes.
    assert!(rig.now - t0 >= 20_000 && ran.spent >= 20_000);
    assert_eq!(s.state().dpk.fail, [false, false]);
    assert!(s.state().dpk.bp[0][0].path_ok);
}

#[test]
fn dpk_is_bypassed_on_a_cav_cut_off_2g() {
    let mut rig = rig();
    rig.chip.dpk = Some(DpkSim::good(vec![3], vec![false]));
    let state = ChannelState::new(rig.start.dm().rfk().state);
    let inp = inputs(&rig, &sample_efuse(), 0);
    let (s, ran) = set_with(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap(), inp, state, true);
    let (_, n0) = ran.at(Stage::Dpk);
    let (_, n1) = ran.at(Stage::Notify);
    assert_eq!(n0, n1, "no DPK one-shot");
    assert!(s.state().dpk.bypassed && s.report.dpk_done);
    for p in 0..2u32 { assert_eq!(bb(&rig.chip, 0x81bc + (p << 8), 0xf0000000), 0); }
}

#[test]
fn a_bad_dpk_sync_fails_the_path() {
    let mut rig = rig();
    let mut d = DpkSim::good(vec![3], vec![false]);
    d.corr_val = 169;
    rig.chip.dpk = Some(d);
    let (s, ran) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    let (_, n0) = ran.at(Stage::Dpk);
    let (_, n1) = ran.at(Stage::Notify);
    // Per path: preset, TX AGC, RX AGC; the sync check fails (correlation
    // 169 < 170); then the restores.
    let want = [cmd(0, 0x28), cmd(0, 0x29), cmd(0, 0x2a), cmd(1, 0x28), cmd(1, 0x29), cmd(1, 0x2a), cmd(0, 0x31), cmd(1, 0x31)];
    assert_eq!(rig.chip.nctl_cmds[n0..n1], want);
    assert_eq!(s.state().dpk.fail, [true, true]);
    for p in 0..2u32 { assert_eq!(bb(&rig.chip, 0x81bc + (p << 8), 0xf0000000), 0); }
}

#[test]
fn rx_dck_runs_again_after_dpk_when_rf_0x95_bit_3_is_set() {
    let mut rig = rig();
    rig.chip.dpk = Some(DpkSim::good(vec![3], vec![false]));
    rig.chip.rf[0][0x95] |= 1 << 3;
    let (s, _) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap());
    assert!(s.report.dpk_rx_dck);
    let (s2, _) = { rig.chip.rf[0][0x95] &= !(1 << 3); set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap()) };
    assert!(!s2.report.dpk_rx_dck);
}
