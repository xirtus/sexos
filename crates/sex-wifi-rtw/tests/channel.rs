// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Channel switching (`chan`, `channel`, `iqk`) on the simulated chip:
//! channels are described as Linux `rtw89_chan_create` describes them; a
//! switch after the start and the station interface leaves the MAC, BB and
//! RF registers at the values Linux's `rtw8852c_set_channel` writes for
//! 2.4 GHz channel 1 / 20 MHz, 5 GHz channel 36 / 80 MHz and 6 GHz
//! channel 37 / 160 MHz; the channel calibrations (`rtw8852c_rfk_channel`:
//! RX DCK, IQK, then the firmware notice) complete in Linux's order with
//! Linux's NCTL commands; and an IQK engine that never reports done is
//! polled as long as Linux polls it, counted, named, and stepped past.
//!
//! The expected values are worked out by hand from Linux rtw89 (pinned at
//! 007722b8211f): the numbers here are not computed with the crate's own
//! helpers.
mod sim;
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::chan::{self, Band, Bw, Chan, ChanError, Subband, TxCompBand};
use sex_wifi_rtw::channel::{self, ChannelState, Inputs, SetChannel, Stage, Step};
use sex_wifi_rtw::channel_regs as cr;
use sex_wifi_rtw::dm;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::fw::Image;
use sex_wifi_rtw::h2c::Header;
use sex_wifi_rtw::hostif_regs as h;
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::phy::{RfPath, Store, Tables};
use sex_wifi_rtw::rf;
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::seq::Progress;
use sex_wifi_rtw::start::{self, Config, Start};
use sex_wifi_rtw::txpwr;
use sex_wifi_rtw::vif::{AddInterface, Vif};
use sim::{Memory, SimChip, BUS_BASE};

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

fn blank_efuse() -> efuse::Efuse {
    efuse::Efuse { autoload_ok: true, info: efuse::parse_logical(&[0xff; efuse::LOGICAL_SIZE]),
        phycap: efuse::parse_phycap(&[0xff; efuse::PHYCAP_SIZE]) }
}

fn inputs(rig: &Rig) -> Inputs {
    let d = &rig.start.dm().state;
    Inputs::new(&blank_efuse(), d.rpl_offset_base[0], 0, 1, [d.avg_thermal[0].read(), d.avg_thermal[1].read()], &txpwr::Rfe::builtin())
}

/// What one switch did: the stages in order with the index into
/// `chip.writes`, `chip.rf_log` and `chip.nctl_cmds` where each started,
/// and the time it took.
struct Ran {
    stages: Vec<(Stage, usize, usize, usize)>,
    spent: u64,
    names: Vec<&'static str>,
}

fn switch(rig: &mut Rig, s: &mut SetChannel) -> Ran {
    let mut ran = Ran { stages: Vec::new(), spent: 0, names: Vec::new() };
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    for _ in 0..2_000_000 {
        if ran.stages.last().map(|x| x.0) != Some(s.stage()) {
            ran.stages.push((s.stage(), rig.chip.writes.len(), rig.chip.rf_log.len(), rig.chip.nctl_cmds.len()));
        }
        let step = s.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        if let Some(n) = s.current() { if ran.names.last() != Some(&n) { ran.names.push(n); } }
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Step::More { wait_us } => { rig.now += wait_us as u64; ran.spent += wait_us as u64; }
            Step::Done => {
                ran.stages.push((Stage::Done, rig.chip.writes.len(), rig.chip.rf_log.len(), rig.chip.nctl_cmds.len()));
                return ran;
            }
        }
    }
    panic!("the switch never ended, at {:?} / {:?}", s.stage(), s.current());
}

fn set(rig: &mut Rig, ch: Chan, calibrate: bool) -> (SetChannel, Ran) {
    let state = ChannelState::new(rig.start.dm().rfk().state);
    let mut s = SetChannel::new(ch, inputs(rig), &rig.store.gain, state, calibrate, &txpwr::Rfe::builtin());
    let ran = switch(rig, &mut s);
    (s, ran)
}

fn field(v: u32, mask: u32) -> u32 { (v & mask) >> mask.trailing_zeros() }
fn bb(c: &SimChip, reg: u32, mask: u32) -> u32 { field(c.reg(BB + reg), mask) }
fn mac(c: &SimChip, reg: u32, mask: u32) -> u32 { field(c.reg(reg), mask) }
/// RF 0x18 of a path (SWSI-written copy) and its 0x10018 shadow (direct window).
fn rf18(c: &SimChip, path: usize) -> (u32, u32) {
    (c.rf[path][cr::RR_CFGCH as usize], c.reg(rf::direct_reg([RfPath::A, RfPath::B][path], cr::RR_CFGCH_V1)))
}

// ---- chan ----

#[test]
fn chan_create_follows_linux_for_each_band_and_width() {
    // (band, primary, bw, center) -> (freq, subband, tx comp band, pri_ch_idx, pri_sb_idx)
    let cases: [((Band, u8, Bw, u8), (u32, Subband, TxCompBand, u8, u8)); 16] = [
        ((Band::G2, 1, Bw::B20, 1), (2412, Subband::Ch2g, TxCompBand::G2, 0, 0)),
        ((Band::G2, 14, Bw::B20, 14), (2484, Subband::Ch2g, TxCompBand::G2, 0, 0)),
        ((Band::G2, 1, Bw::B40, 3), (2422, Subband::Ch2g, TxCompBand::G2, chan::SC_20_LOWER, 0)),
        ((Band::G2, 11, Bw::B40, 9), (2452, Subband::Ch2g, TxCompBand::G2, chan::SC_20_UPPER, 1)),
        ((Band::G5, 36, Bw::B20, 36), (5180, Subband::Ch5gBand1, TxCompBand::G5L, 0, 0)),
        ((Band::G5, 40, Bw::B40, 38), (5190, Subband::Ch5gBand1, TxCompBand::G5L, chan::SC_20_UPPER, 1)),
        ((Band::G5, 36, Bw::B80, 42), (5210, Subband::Ch5gBand1, TxCompBand::G5L, chan::SC_20_LOWEST, 0)),
        ((Band::G5, 44, Bw::B80, 42), (5210, Subband::Ch5gBand1, TxCompBand::G5L, chan::SC_20_UPPER, 2)),
        ((Band::G5, 112, Bw::B160, 114), (5570, Subband::Ch5gBand3, TxCompBand::G5L, chan::SC_20_LOWER, 3)),
        ((Band::G5, 149, Bw::B80, 155), (5775, Subband::Ch5gBand4, TxCompBand::G5H, chan::SC_20_LOWEST, 0)),
        ((Band::G5, 128, Bw::B160, 114), (5570, Subband::Ch5gBand3, TxCompBand::G5L, chan::SC_20_UP3X, 7)),
        ((Band::G6, 1, Bw::B20, 1), (5955, Subband::Ch6gIdx0, TxCompBand::G5H, 0, 0)),
        ((Band::G6, 37, Bw::B160, 47), (6185, Subband::Ch6gIdx1, TxCompBand::G5H, chan::SC_20_LOW2X, 1)),
        ((Band::G6, 101, Bw::B80, 103), (6465, Subband::Ch6gIdx3, TxCompBand::G6M, chan::SC_20_LOWER, 1)),
        ((Band::G6, 197, Bw::B40, 199), (6945, Subband::Ch6gIdx6, TxCompBand::G6Uh, chan::SC_20_LOWER, 0)),
        ((Band::G6, 233, Bw::B20, 233), (7115, Subband::Ch6gIdx7, TxCompBand::G6Uh, 0, 0)),
    ];
    for ((band, pri, bw, cen), (freq, sb, tcb, pci, psi)) in cases {
        let c = Chan::new(band, pri, bw, cen).unwrap_or_else(|e| panic!("{band:?} {pri} {bw:?} {cen}: {e:?}"));
        assert_eq!((c.channel, c.primary_channel, c.band, c.bw), (cen, pri, band, bw));
        assert_eq!((c.freq, c.subband, c.tx_comp_band, c.pri_ch_idx, c.pri_sb_idx), (freq, sb, tcb, pci, psi),
            "{band:?} primary {pri} {bw:?} center {cen}");
        assert_eq!(c.rfsi_band, if band == Band::G2 { chan::RFSI_CTRL_BAND_2GHZ } else { chan::RFSI_CTRL_BAND_5_6GHZ });
    }
    // Every subband boundary of rtw89_get_subband_type.
    for (band, cen, sb) in [
        (Band::G5, 64, Subband::Ch5gBand1), (Band::G5, 100, Subband::Ch5gBand3), (Band::G5, 144, Subband::Ch5gBand3),
        (Band::G5, 149, Subband::Ch5gBand4), (Band::G5, 177, Subband::Ch5gBand4), (Band::G6, 29, Subband::Ch6gIdx0),
        (Band::G6, 33, Subband::Ch6gIdx1), (Band::G6, 61, Subband::Ch6gIdx1), (Band::G6, 65, Subband::Ch6gIdx2),
        (Band::G6, 125, Subband::Ch6gIdx3), (Band::G6, 129, Subband::Ch6gIdx4), (Band::G6, 161, Subband::Ch6gIdx5),
        (Band::G6, 189, Subband::Ch6gIdx5), (Band::G6, 193, Subband::Ch6gIdx6), (Band::G6, 225, Subband::Ch6gIdx7),
        (Band::G6, 253, Subband::Ch6gIdx7),
    ] {
        assert_eq!(Chan::new(band, cen, Bw::B20, cen).unwrap().subband, sb, "{band:?} {cen}");
    }
    // cfg80211's frequencies: 5 GHz 182..196 is the 4.9 GHz band, 6 GHz channel 2 is 5935.
    assert_eq!(chan::channel_to_freq(184, Band::G5), 4920);
    assert_eq!(chan::channel_to_freq(2, Band::G6), 5935);
    // Our own checks (Linux trusts mac80211's chandef).
    assert_eq!(Chan::new(Band::G2, 15, Bw::B20, 15), Err(ChanError::NoFrequency(15)));
    assert_eq!(Chan::new(Band::G5, 36, Bw::B80, 46), Err(ChanError::PrimaryOutside));
    assert_eq!(Chan::new(Band::G5, 36, Bw::B20, 40), Err(ChanError::PrimaryOutside));
    // rtw89_config_default_chandef.
    assert_eq!(Chan::DEFAULT, Chan::new(Band::G2, 1, Bw::B20, 1).unwrap());
}

#[test]
fn txsc_and_channel_index_follow_linux() {
    let c80 = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    assert_eq!((chan::txsc(&c80, Bw::B20), chan::txsc(&c80, Bw::B40), chan::txsc(&c80, Bw::B80)), (4, 10, 0));
    let c160 = Chan::new(Band::G6, 37, Bw::B160, 47).unwrap();
    assert_eq!((chan::txsc(&c160, Bw::B20), chan::txsc(&c160, Bw::B40), chan::txsc(&c160, Bw::B80)), (6, 12, 14));
    let up = Chan::new(Band::G5, 128, Bw::B160, 114).unwrap();
    assert_eq!((chan::txsc(&up, Bw::B20), chan::txsc(&up, Bw::B40), chan::txsc(&up, Bw::B80)), (7, 11, 13));
    // rtw89_encode_chan_idx: base index in 7:4, (ch - base) / 2 in 3:0.
    assert_eq!(chan::encode_chan_idx(1, Band::G2), 0x01);
    assert_eq!(chan::encode_chan_idx(36, Band::G5), 0x20);
    assert_eq!(chan::encode_chan_idx(116, Band::G5), 0x38);
    assert_eq!(chan::encode_chan_idx(165, Band::G5), 0x58);
    assert_eq!(chan::encode_chan_idx(37, Band::G6), 0x82);
    assert_eq!(chan::encode_chan_idx(233, Band::G6), 0xe4);
}

// ---- set_channel: register end values ----

/// The MAC and BB values every switch leaves the same way (help exit).
fn common_after(c: &SimChip, tx_en_before: u32) {
    // rtw89_mac_cfg_ppdu_status_ax(true), rtw89_mac_resume_sch_tx_v1.
    assert_eq!(c.reg(cr::R_AX_PPDU_STAT), start::PPDU_STAT_ON);
    assert_eq!(mac(c, cr::R_AX_HW_RPT_FWD, cr::B_AX_FWD_PPDU_STAT_MASK), 1, "PPDU status forwarded to the host");
    assert_eq!(c.reg(cr::R_AX_CTN_DRV_TXEN), tx_en_before);
    // rtw8852c_bb_reset_en(true): SI triggers 0, reset released, PD hit on.
    assert_eq!(bb(c, cr::R_S0_HW_SI_DIS, cr::B_S0_HW_SI_DIS_W_R_TRIG), 0);
    assert_eq!(bb(c, cr::R_S1_HW_SI_DIS, cr::B_S1_HW_SI_DIS_W_R_TRIG), 0);
    assert_eq!(bb(c, cr::R_RSTB_ASYNC, cr::B_RSTB_ASYNC_ALL), 1);
    assert_eq!(bb(c, cr::R_PD_CTRL, cr::B_PD_HIT_DIS), 0);
    // ADC FIFO out of reset, DFS on, TSSI tracking on (both paths).
    assert_eq!(bb(c, cr::R_ADC_FIFO, cr::B_ADC_FIFO_RST), 0);
    assert_eq!(bb(c, cr::R_UPD_P0, cr::B_UPD_P0_EN), 1);
    assert_eq!((bb(c, 0x5818, 1 << 30), bb(c, 0x7818, 1 << 30)), (0, 0));
    assert_eq!((bb(c, 0x5820, 1 << 31), bb(c, 0x7820, 1 << 31)), (0, 0));
}

/// RF 0x18 fields: (channel, band1, band0, bandwidth).
fn cfgch(v: u32) -> (u32, u32, u32, u32) {
    (field(v, cr::RR_CFGCH_CH), field(v, cr::RR_CFGCH_BAND1), field(v, cr::RR_CFGCH_BAND0), field(v, cr::RR_CFGCH_BW))
}

/// RF 0x18 (and its 0x10018 shadow), the RX BB and TIA bandwidths and the
/// BB copy of the RF bandwidth on both paths.
fn rf_after(c: &SimChip, want: (u32, u32, u32, u32), rxbb: u32, tia: u32, cfch: (u32, u32)) {
    for p in 0..2 {
        let (a, b) = rf18(c, p);
        assert_eq!(cfgch(a), want, "path {p} RF 0x18 {a:#x}");
        assert_eq!(cfgch(b), want, "path {p} RF 0x10018 {b:#x}");
        assert_eq!(field(c.rf[p][cr::RR_LUTWD0 as usize], cr::RR_LUTWD0_LB), rxbb);
        assert_eq!(field(c.rf[p][cr::RR_RXBB2 as usize], cr::RR_RXBB2_EBW), tia);
        let o = (p as u32) << 8;
        assert_eq!((bb(c, cr::R_P0_CFCH_BW0 | o, cr::B_P0_CFCH_BW0), bb(c, cr::R_P0_CFCH_BW1 | o, cr::B_P0_CFCH_BW1)), cfch);
    }
}

#[test]
fn channel_1_20mhz_registers_match_linux() {
    let mut rig = rig();
    // Some queues enabled, and a bit above the 18 enables.
    rig.chip.regs.insert(cr::R_AX_CTN_DRV_TXEN, 0x0012_3456);
    let tx_en = rig.chip.reg(cr::R_AX_CTN_DRV_TXEN);
    let ch = Chan::new(Band::G2, 1, Bw::B20, 1).unwrap();
    let (s, ran) = set(&mut rig, ch, false);
    let c = &rig.chip;
    assert_eq!(s.report.tx_en, tx_en);
    assert_eq!((s.report.timeouts, s.report.rf_busy_timeouts, s.report.cmac_off), (0, 0, 0));
    assert_eq!(ran.stages.iter().map(|x| x.0).collect::<Vec<_>>(),
        [Stage::Enter, Stage::Mac, Stage::Bb, Stage::Rf, Stage::Txpwr, Stage::Exit, Stage::Done]);
    // set_channel_mac: RF mode 20 MHz, no subcarrier, CCK band mode.
    assert_eq!(mac(c, cr::R_AX_WMAC_RFMOD, cr::B_AX_WMAC_RFMOD_MASK), 0);
    assert_eq!(c.reg(cr::R_AX_TX_SUB_CARRIER_VALUE), 0);
    assert_eq!(mac(c, cr::R_AX_TXRATE_CHK, 0x13), 0x10);
    // sco_cck: element 0 of the barker and CCK thresholds.
    assert_eq!(bb(c, cr::R_BK_FC0_INV_V1, cr::B_BK_FC0_INV_MSK_V1), 0x1fe4f);
    assert_eq!(bb(c, cr::R_CCK_FC0_INV_V1, cr::B_CCK_FC0_INV_MSK_V1), 0x2bdac);
    // ctrl_ch: 2.4 GHz on both paths, the 2.4 GHz band selection cleared,
    // fc0 2412, sco DIV_ROUND_CLOSEST(1 << 18, 2412) = 109, the CCK
    // coefficients of channels 1..13, channel index 0x01.
    assert_eq!(bb(c, cr::R_PATH0_BAND_SEL_V1, cr::B_PATH0_BAND_SEL_MSK_V1), 1);
    assert_eq!(bb(c, cr::R_PATH1_BAND_SEL_V1, cr::B_PATH1_BAND_SEL_MSK_V1), 1);
    assert_eq!(bb(c, cr::R_2P4G_BAND, cr::B_2P4G_BAND_SEL), 0);
    assert_eq!(bb(c, cr::R_FC0_V1, cr::B_FC0_MSK_V1), 2412);
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_INV), 109);
    assert_eq!(bb(c, cr::R_PCOEFF0_V1, cr::B_PCOEFF01_MSK_V1), 0x3d23ff);
    assert_eq!(bb(c, cr::R_PCOEFFE_V1, cr::B_PCOEFFEF_MSK_V1), 0xffdff5);
    assert_eq!(bb(c, cr::R_MAC_PIN_SEL, cr::B_CH_IDX_SEG0), 0x01);
    // ctrl_bw: 20 MHz, primary index 0.
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_SET), 0);
    assert_eq!(bb(c, cr::R_CHBW_MOD, cr::B_CHBW_MOD_PRICH), 0);
    // CCK on: CCK enabled, RX CCA on, PD arbiter on.
    assert_eq!(bb(c, cr::R_UPD_CLK_ADC, cr::B_ENABLE_CCK), 1);
    assert_eq!(bb(c, cr::R_RXCCA_V1, cr::B_RXCCA_DIS_V1), 0);
    assert_eq!(bb(c, cr::R_PD_ARBITER_OFF, cr::B_PD_ARBITER_OFF), 0);
    // No spur near channel 1: CSI tone off, NBI notch 1 off; BT RX shared on 2.4 GHz.
    assert_eq!(bb(c, cr::R_SEG0CSI_EN, cr::B_SEG0CSI_EN), 0);
    assert_eq!(bb(c, 0x4c14, 1 << 12), 0);
    assert_eq!(bb(c, cr::R_PATH0_BT_SHARE_V1, cr::B_PATH0_BT_SHARE_V1), 1);
    assert_eq!(bb(c, cr::R_PATH1_BTG_PATH_V1, cr::B_PATH1_BTG_PATH_V1), 1);
    // No 5 MHz mask at 20 MHz; not 6 GHz 160 MHz; MU IC off; both TX paths.
    assert_eq!(bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_EN), 0);
    assert_eq!(bb(c, cr::R_CDD_EVM_CHK_EN, cr::B_CDD_EVM_CHK_EN), 1);
    assert_eq!(bb(c, cr::R_MUIC, cr::B_MUIC_EN), 0);
    assert_eq!(s.report.tx_path, channel::RF_AB);
    assert_eq!(c.reg(cr::R_AX_PATH_COM0), 0x19999980);
    assert_eq!(c.reg(cr::R_AX_PATH_COM7), 0x39393939);
    // RF 0x18: channel 1, 2.4 GHz (0, 0), 20 MHz (3); RX BB 0x1b, TIA 2; BB 3 / 0xf.
    rf_after(c, (1, 0, 0, 3), 0x1b, 0x2, (0x3, 0xf));
    common_after(c, tx_en);
    // The channel state: band noted; no calibration, no command.
    assert_eq!(s.state().band, Some(Band::G2));
    assert!(!s.report.rx_dck_done && !s.report.iqk_done);
    assert_eq!(rig.chip.fwcmds.len(), rig.cmds_before);
}

#[test]
fn channel_36_80mhz_registers_match_linux() {
    let mut rig = rig();
    let tx_en = rig.chip.reg(cr::R_AX_CTN_DRV_TXEN);
    let ch = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let (s, _) = set(&mut rig, ch, false);
    let c = &rig.chip;
    assert_eq!((s.report.timeouts, s.report.rf_busy_timeouts), (0, 0));
    // set_channel_mac: 80 MHz; txsc20 4, txsc40 10; no CCK band mode,
    // CCK check and RTS limit in OFDM6 on.
    assert_eq!(mac(c, cr::R_AX_WMAC_RFMOD, cr::B_AX_WMAC_RFMOD_MASK), 2);
    assert_eq!(c.reg(cr::R_AX_TX_SUB_CARRIER_VALUE), 0xa4);
    assert_eq!(mac(c, cr::R_AX_TXRATE_CHK, 0x13), 0x03);
    // ctrl_ch: 5 GHz on both paths, fc0 5210, sco 50, channel index 0x20.
    assert_eq!(bb(c, cr::R_PATH0_BAND_SEL_V1, cr::B_PATH0_BAND_SEL_MSK_V1), 0);
    assert_eq!(bb(c, cr::R_PATH1_BAND_SEL_V1, cr::B_PATH1_BAND_SEL_MSK_V1), 0);
    assert_eq!(bb(c, cr::R_FC0_V1, cr::B_FC0_MSK_V1), 5210);
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_INV), 50);
    assert_eq!(bb(c, cr::R_MAC_PIN_SEL, cr::B_CH_IDX_SEG0), 0x20);
    // ctrl_bw: 80 MHz, primary SC_20_LOWEST (4).
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_SET), 2);
    assert_eq!(bb(c, cr::R_CHBW_MOD, cr::B_CHBW_MOD_PRICH), 4);
    // CCK off.
    assert_eq!(bb(c, cr::R_UPD_CLK_ADC, cr::B_ENABLE_CCK), 0);
    assert_eq!(bb(c, cr::R_RXCCA_V1, cr::B_RXCCA_DIS_V1), 1);
    assert_eq!(bb(c, cr::R_PD_ARBITER_OFF, cr::B_PD_ARBITER_OFF), 1);
    // 5 MHz mask: 80 MHz with the lowest primary: threshold 4, on, SB2 0, SB0 1.
    assert_eq!((bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_TH), bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_EN),
        bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_SB2), bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_SB0)), (4, 1, 0, 1));
    assert_eq!((bb(c, cr::R_PATH1_5MDET, cr::B_PATH1_5MDET_TH), bb(c, cr::R_PATH1_5MDET, cr::B_PATH1_5MDET_EN),
        bb(c, cr::R_PATH1_5MDET, cr::B_PATH1_5MDET_SB2), bb(c, cr::R_PATH1_5MDET, cr::B_PATH1_5MDET_SB0)), (4, 1, 0, 1));
    assert_eq!(bb(c, cr::R_ASSIGN_SBD_OPT, cr::B_ASSIGN_SBD_OPT_EN), 1);
    // BT RX not shared away from 2.4 GHz; MU IC off; both TX paths.
    assert_eq!(bb(c, cr::R_PATH0_BT_SHARE_V1, cr::B_PATH0_BT_SHARE_V1), 0);
    assert_eq!(bb(c, cr::R_MUIC, cr::B_MUIC_EN), 0);
    assert_eq!(c.reg(cr::R_AX_PATH_COM0), 0x19999980);
    // RF 0x18: channel 42, 5 GHz (1, 1), 80 MHz (1); RX BB 0xb, TIA 2; BB 2 / 0xd.
    rf_after(c, (42, 1, 1, 1), 0xb, 0x2, (0x2, 0xd));
    common_after(c, tx_en);
}

#[test]
fn channel_6g_37_160mhz_registers_match_linux() {
    let mut rig = rig();
    let tx_en = rig.chip.reg(cr::R_AX_CTN_DRV_TXEN);
    let ch = Chan::new(Band::G6, 37, Bw::B160, 47).unwrap();
    let (s, _) = set(&mut rig, ch, false);
    let c = &rig.chip;
    assert_eq!((s.report.timeouts, s.report.rf_busy_timeouts), (0, 0));
    // set_channel_mac: 160 MHz; txsc20 6, txsc40 12, txsc80 14.
    assert_eq!(mac(c, cr::R_AX_WMAC_RFMOD, cr::B_AX_WMAC_RFMOD_MASK), 3);
    assert_eq!(c.reg(cr::R_AX_TX_SUB_CARRIER_VALUE), 0xec6);
    assert_eq!(mac(c, cr::R_AX_TXRATE_CHK, 0x13), 0x03);
    // ctrl_ch: 6185 MHz, sco DIV_ROUND_CLOSEST(262144, 6185) = 42, channel index 0x82.
    assert_eq!(bb(c, cr::R_FC0_V1, cr::B_FC0_MSK_V1), 6185);
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_INV), 42);
    assert_eq!(bb(c, cr::R_MAC_PIN_SEL, cr::B_CH_IDX_SEG0), 0x82);
    // ctrl_bw: 160 MHz, primary SC_20_LOW2X (6).
    assert_eq!(bb(c, cr::R_FC0_BW, cr::B_FC0_BW_SET), 3);
    assert_eq!(bb(c, cr::R_CHBW_MOD, cr::B_CHBW_MOD_PRICH), 6);
    // B-cut, 160 MHz, primary below the center: the P80 bits cleared.
    assert_eq!(bb(c, cr::R_P80_AT_HIGH_FREQ, cr::B_P80_AT_HIGH_FREQ), 0);
    assert_eq!(bb(c, cr::R_P80_AT_HIGH_FREQ_RU_ALLOC, cr::B_P80_AT_HIGH_FREQ_RU_ALLOC_PHY0), 0);
    assert_eq!(mac(c, cr::R_P80_AT_HIGH_FREQ_BB_WRP, cr::B_P80_AT_HIGH_FREQ_BB_WRP), 0);
    // 6 GHz 160 MHz: CDD EVM check off, MU IC on; TX on path B only.
    assert_eq!(bb(c, cr::R_CDD_EVM_CHK_EN, cr::B_CDD_EVM_CHK_EN), 0);
    assert_eq!(bb(c, cr::R_MUIC, cr::B_MUIC_EN), 1);
    assert_eq!(s.report.tx_path, channel::RF_B);
    assert_eq!(c.reg(cr::R_AX_PATH_COM0), 0x11111900);
    // No spur, PD boost on (primary not 3X), no 5 MHz mask at 160 MHz.
    assert_eq!(bb(c, cr::R_SEG0CSI_EN, cr::B_SEG0CSI_EN), 0);
    assert_eq!(bb(c, 0x4c14, 1 << 12), 0);
    assert_eq!(bb(c, cr::R_PD_BOOST_EN, cr::B_PD_BOOST_EN), 1);
    assert_eq!(bb(c, cr::R_PATH0_5MDET, cr::B_PATH0_5MDET_EN), 0);
    assert_eq!(bb(c, cr::R_ASSIGN_SBD_OPT, cr::B_ASSIGN_SBD_OPT_EN), 0);
    // RF 0x18: channel 47, 6 GHz (3, 0), 160 MHz (0); RX BB 0x3, TIA 0; BB 1 / 0xb.
    rf_after(c, (47, 3, 0, 0), 0x3, 0x0, (0x1, 0xb));
    common_after(c, tx_en);
}

#[test]
fn help_enter_stops_tx_and_exit_writes_tssi_de() {
    let mut rig = rig();
    let ch = Chan::new(Band::G2, 1, Bw::B20, 1).unwrap();
    let mut inp = inputs(&rig);
    // Path A: CCK group 0 = 5, MCS group 0 = -3, trim group 0 = 2; path B zero.
    inp.tssi.cck[0][0] = 5;
    inp.tssi.mcs[0][0] = -3;
    inp.tssi.trim[0][0] = 2;
    inp.tssi.cck[1] = [0; efuse::TSSI_CCK_GROUPS];
    inp.tssi.mcs[1] = [0; efuse::TSSI_MCS_GROUPS];
    inp.tssi.trim[1] = [0; efuse::TSSI_TRIM_GROUPS];
    let state = ChannelState::new(rig.start.dm().rfk().state);
    let mut s = SetChannel::new(ch, inp, &rig.store.gain, state, false, &txpwr::Rfe::builtin());
    let ran = switch(&mut rig, &mut s);
    let c = &rig.chip;
    let enter = &c.writes[ran.stages[0].1..ran.stages[1].1];
    // rtw89_mac_stop_sch_tx_v1 first: the 18 enables cleared.
    assert_eq!(enter[0].0, cr::R_AX_CTN_DRV_TXEN);
    assert_eq!(enter[0].1 & cr::B_AX_CTN_TXEN_ALL_MASK_V1, 0);
    // cfg_ppdu_status off, DFS off, TSSI tracking off on path A first.
    assert_eq!((enter[1].0, enter[1].1 & cr::B_AX_PPDU_STAT_RPT_EN), (cr::R_AX_PPDU_STAT, 0));
    assert_eq!(enter[2].0, BB + cr::R_UPD_P0);
    assert_eq!(enter[3].0, BB + 0x5818);
    // The DE values (10 bits at 21:12): A = 5 + 2 for CCK, -3 + 2 = -1 for MCS.
    assert_eq!(bb(c, 0x5858, 0x3ff000), 7);
    assert_eq!(bb(c, 0x5860, 0x3ff000), 7);
    assert_eq!(bb(c, 0x5838, 0x3ff000), 0x3ff);
    assert_eq!(bb(c, 0x5830, 0x3ff000), 0x3ff);
    assert_eq!(bb(c, 0x7858, 0x3ff000), 0);
    assert_eq!(bb(c, 0x7838, 0x3ff000), 0);
    // The switch waited the help settle time and the RF channel settles (4 x 100 us).
    assert!(ran.spent >= (channel::HELP_SETTLE_US + 4 * channel::RF_CH_SETTLE_US) as u64, "{}", ran.spent);
}

#[test]
fn cmac_off_skips_the_scheduler_and_ppdu_writes() {
    let mut rig = rig();
    let before = rig.chip.reg(h::R_AX_CMAC_FUNC_EN);
    rig.chip.regs.insert(h::R_AX_CMAC_FUNC_EN, before & !h::B_AX_CMAC_EN);
    let n = rig.chip.writes.len();
    let (s, _) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B20, 36).unwrap(), false);
    // stop_sch_tx, cfg_ppdu_status off and on, resume: four guarded parts,
    // none of their registers written.
    assert_eq!(s.report.cmac_off, 4);
    assert!(!rig.chip.writes[n..].iter().any(|w| [cr::R_AX_CTN_DRV_TXEN, cr::R_AX_PPDU_STAT, cr::R_AX_HW_RPT_FWD].contains(&w.0)));
}

// ---- rfk_channel ----

#[test]
fn calibrations_complete_in_linux_order() {
    let mut rig = rig();
    let ch = Chan::new(Band::G5, 36, Bw::B80, 42).unwrap();
    let (s, ran) = set(&mut rig, ch, true);
    let stages: Vec<Stage> = ran.stages.iter().map(|x| x.0).collect();
    // rtw8852c_rfk_channel: RX DCK, IQK, TSSI, DPK, the notice. (No
    // tssi_scan: TSSI mode is off on the first switch.)
    assert_eq!(stages, [Stage::Enter, Stage::Mac, Stage::Bb, Stage::Rf, Stage::Txpwr, Stage::Exit, Stage::RxDck, Stage::Iqk, Stage::Tssi,
        Stage::Dpk, Stage::Notify, Stage::Done]);
    assert!(s.report.rx_dck_done && s.report.iqk_done && s.report.tssi_done && s.report.dpk_done && !s.report.tssi_scan);
    assert_eq!((s.report.timeouts, s.report.last_timeout, s.report.rf_busy_timeouts), (0, None, 0));
    let c = &rig.chip;
    let at = |st: Stage| ran.stages.iter().find(|x| x.0 == st).unwrap();
    // rtw89_core_rfk_record, then RX DCK: the record reads RF 0x18,
    // RR_VCO and RR_SYNFB of each path first.
    let rx = at(Stage::RxDck).2;
    let recs: Vec<(bool, u8, u32)> = c.rf_log[rx..rx + 6].iter().map(|x| (x.0, x.1, x.2 as u32)).collect();
    assert_eq!(recs, [(true, 0, cr::RR_CFGCH), (true, 0, cr::RR_VCO), (true, 0, cr::RR_SYNFB), (true, 1, cr::RR_CFGCH),
        (true, 1, cr::RR_VCO), (true, 1, cr::RR_SYNFB)]);
    // RX DCK triggers RF 0x92 bit 0 on both paths, before any IQK command.
    let iq = at(Stage::Iqk);
    let dck: Vec<u8> = c.rf_log[rx..iq.2].iter().filter(|x| !x.0 && x.2 == 0x92 && x.3 & 1 != 0 && x.4 & 1 != 0).map(|x| x.1).collect();
    assert!(dck.contains(&0) && dck.contains(&1), "{dck:?}");
    assert_eq!(at(Stage::RxDck).3, iq.3, "no NCTL command during RX DCK");
    // IQK at 80 MHz (iqk_bw 2), path A then B: LOK coarse, VBUF, fine,
    // VBUF; 3 TX groups; 4 RX groups; the restore command.
    let path = |p: u32| {
        let b = 1 << (4 + p);
        let mut v = vec![0x008 | b, 0x308 | b, 0x508 | b, 0x308 | b];
        v.extend([0x008 | b | 0xa << 8; 3]);
        v.extend([0x008 | b | 0xe << 8; 4]);
        let mut v: Vec<u32> = v.into_iter().map(|x| x + 1).collect();
        v.push(0x1219 + (p << 4));
        v
    };
    let mut want = path(0);
    want.extend(path(1));
    assert_eq!(c.nctl_cmds[iq.3..at(Stage::Tssi).3], want[..]);
    // TSSI writes no NCTL command; it starts with _tssi_disable (path A's
    // table: 0x5820 bit 31 first) and leaves TSSI mode on.
    assert_eq!(at(Stage::Tssi).3, at(Stage::Dpk).3);
    let first = c.writes[at(Stage::Tssi).1];
    assert_eq!(first.0, BB + 0x5820);
    assert_eq!(s.state().rfk.is_tssi_mode, [true, true]);
    // DPK follows TSSI (its commands: see tests/tssi_dpk.rs); then the notice.
    assert!(c.nctl_cmds[at(Stage::Dpk).3..at(Stage::Notify).3].starts_with(&[0x2819, 0x2919, 0x2a19]));
    // IQK's registers: version and the channel noted, scheduler restored.
    assert_eq!(bb(c, cr::R_IQKINF, cr::B_IQKINF_VER), 0x2a);
    assert_eq!((bb(c, cr::R_IQKCH, cr::B_IQKCH_BAND), bb(c, cr::R_IQKCH, cr::B_IQKCH_BW), bb(c, cr::R_IQKCH, cr::B_IQKCH_CH)), (1, 2, 42));
    assert_eq!((bb(c, cr::R_IQKCH, cr::B_IQKCH_BAND << 16), bb(c, cr::R_IQKCH, cr::B_IQKCH_BW << 16),
        bb(c, cr::R_IQKCH, cr::B_IQKCH_CH << 16)), (1, 2, 42));
    assert_eq!(s.state().iqk.times, 2);
    assert_eq!(s.state().iqk.nb_txcfir, [0x40000000; 2]);
    assert_eq!(s.state().iqk.nb_rxcfir, [0x40000000; 2]);
    // The saved BB registers are back: RF bandwidth of the channel.
    rf_after(c, (42, 1, 1, 1), 0xb, 0x2, (0x2, 0xd));
    // Then rtw89_fw_h2c_rf_ntfy_mcc: the only command of the switch.
    let cmds = &c.fwcmds[rig.cmds_before..];
    assert_eq!(cmds.len(), 1);
    let p = &cmds[0].1;
    let (h, total) = Header::decode(&p[..8].try_into().unwrap());
    assert_eq!(total, p.len());
    assert_eq!((h.cat, h.class, h.func, h.done_ack), (2, 0xa, 0x2, false));
    let mut payload = Vec::new();
    for w in [42u32, 0, 1, 0, 42, 1] { payload.extend_from_slice(&w.to_le_bytes()); }
    assert_eq!(&p[8..], &payload[..]);
    assert_eq!(s.state().mcc.table_idx, 0);
}

/// rtw89_rfk_chan_lookup with one channel context: an entry that holds
/// the channel is reused; otherwise the first entry no active channel uses
/// is taken, which with one context is entry 0 (the old channel is idle).
#[test]
fn the_rfk_channel_table_follows_linux_lookup() {
    let mut rig = rig();
    let (s1, _) = set(&mut rig, Chan::new(Band::G5, 36, Bw::B80, 42).unwrap(), true);
    assert_eq!((s1.state().mcc.ch, s1.state().mcc.band, s1.state().mcc.table_idx), ([42, 0], [1, 0], 0));
    // A new channel replaces the idle entry 0.
    let mut s2 = SetChannel::new(Chan::new(Band::G2, 6, Bw::B20, 6).unwrap(), inputs(&rig), &rig.store.gain, *s1.state(), true, &txpwr::Rfe::builtin());
    switch(&mut rig, &mut s2);
    assert_eq!((s2.state().mcc.ch, s2.state().mcc.band, s2.state().mcc.table_idx), ([6, 0], [0, 0], 0));
    assert_eq!(s2.state().iqk.times, 4);
    // A channel already in entry 1 is found there: IQK's preset picks table 1.
    let mut st = *s2.state();
    st.mcc.ch = [6, 42];
    st.mcc.band = [0, 1];
    let n = rig.chip.fwcmds.len();
    let mut s3 = SetChannel::new(Chan::new(Band::G5, 36, Bw::B80, 42).unwrap(), inputs(&rig), &rig.store.gain, st, true, &txpwr::Rfe::builtin());
    switch(&mut rig, &mut s3);
    assert_eq!(s3.state().mcc.table_idx, 1);
    let p = &rig.chip.fwcmds[n].1;
    let mut payload = Vec::new();
    for w in [6u32, 42, 0, 1, 42, 1] { payload.extend_from_slice(&w.to_le_bytes()); }
    assert_eq!(&p[8..], &payload[..]);
    for p in 0..2u32 {
        assert_eq!(bb(&rig.chip, cr::R_COEF_SEL + (p << 8), cr::B_COEF_SEL_IQC), 1);
        assert_eq!(bb(&rig.chip, cr::R_CFIR_LUT + (p << 8), cr::B_CFIR_LUT_G3), 1);
    }
}

#[test]
fn an_iqk_engine_that_never_answers_times_out_softly() {
    let mut rig = rig();
    rig.chip.nctl_ok = false;
    let (s, ran) = set(&mut rig, Chan::new(Band::G2, 1, Bw::B20, 1).unwrap(), true);
    // Every one of the 2 x 12 NCTL polls ran its 8.2 ms out and was counted;
    // the calibration went on, as Linux's does. DPK's one-shots time out
    // too (20 ms each): per path the KIP preset, TX AGC and RX AGC (the
    // sync check then fails on the silent report), and the KIP restore.
    // Then the notice went out.
    assert!(s.done() && s.report.iqk_done && s.report.dpk_done);
    assert_eq!(s.report.timeouts, 24 + 8);
    assert_eq!(s.report.last_timeout, Some("dpk: one-shot D_KIP_RESTORE"));
    let at = |st: Stage| ran.stages.iter().find(|x| x.0 == st).unwrap().3;
    assert_eq!(at(Stage::Tssi) - at(Stage::Iqk), 24);
    assert_eq!(rig.chip.nctl_cmds[at(Stage::Dpk)..], [0x2819, 0x2919, 0x2a19, 0x282b, 0x292b, 0x2a2b, 0x3119, 0x312b]);
    assert_eq!(s.state().dpk.fail, [true, true]);
    // RX DCK, IQK's phases in order, then the notice.
    assert!(ran.names.iter().position(|n| *n == "iqk: lok") > ran.names.iter().position(|n| *n == "rx dck: restore rf"));
    assert_eq!(ran.names.last(), Some(&"rf ntfy mcc"));
    assert!(ran.spent >= 24 * 8200 + 8 * 20_000, "{}", ran.spent);
    assert_eq!(rig.chip.fwcmds.len(), rig.cmds_before + 1);
}
