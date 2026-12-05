// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The start sequence (`start`) on the simulated chip, from a finished
//! firmware boot: it runs every stage in Linux `rtw89_core_start`'s order,
//! runs the whole PHY dm init in Linux's order (with the RF calibrations
//! and the TX/RX path setup) and reaches `Running` without any skip, leaves
//! the registers at Linux's values, sends the host commands byte for byte as
//! the Linux structs lay them out, refuses out-of-order use, and names the
//! step a stuck chip stopped at. With a firmware that answers, the acks of
//! its host commands are consumed on the way (a rejected command is counted,
//! not fatal), the firmware's capability report sets the RX path, and the
//! station interface is added on the started chip.
mod sim;
use sex_wifi_rtw::c2h::{self, Acked, Event};
use sex_wifi_rtw::link::Rx;
use sex_wifi_rtw::phycap::{self, Hal, Phycap};
use sex_wifi_rtw::vif::{self, AddInterface, Vif};
use sex_wifi_rtw::boot::Boot;
use sex_wifi_rtw::dm::{self, Part};
use sex_wifi_rtw::dm_regs as d;
use sex_wifi_rtw::efuse;
use sex_wifi_rtw::fw::Image;
use sex_wifi_rtw::h2c::{self, Header};
use sex_wifi_rtw::init;
use sex_wifi_rtw::init_regs as i;
use sex_wifi_rtw::pcie::{self, Layout};
use sex_wifi_rtw::phy::{Outcome, Store, Tables};
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::rfk::Cal;
use sex_wifi_rtw::rfk_regs as k;
use sex_wifi_rtw::seq::{self, Failure, Progress};
use sex_wifi_rtw::start::{self, Config, Error, Stage, Start, Step};
use sex_wifi_rtw::start_regs as sr;
use sim::{Memory, SimChip, BUS_BASE};

const REGION: u64 = 8 << 20;
const CFG: Config = Config { ltr_enabled: true, fw_log: false };
/// What the dm init takes from the efuse: crystal capacitance 0x3a, thermal
/// trims (path A "8 off, negative", path B plain), PA bias trims.
const DM_INPUTS: dm::Inputs = dm::Inputs { xtal_cap: 0x3a, thermal_trim: Some([0x1b, 0x06]), pa_bias_trim: Some([0xa5, 0x3c]),
    rx: dm::RxConfig::CHIP_DEFAULT };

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
    /// Firmware-command packets the boot itself sent.
    boot_cmds: usize,
    /// (stage entered, index into chip.writes at that moment).
    marks: Vec<(Stage, usize)>,
}

/// A B-cut card with its firmware up, and a `Start` over the boot's channel.
fn booted_with(layout: Layout, cfg: Config) -> Rig {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let mut chip = SimChip::new();
    chip.rom_strict = true;
    chip.regs.insert(r::SYS_CFG1, 1 << 12);
    chip.rfk_ready();
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &layout, BUS_BASE);
    let mut b = Boot::new(&img, 2020, layout, BUS_BASE, 1);
    assert!(b.channel().is_none(), "no channel before the firmware is up");
    let mut now = 0u64;
    loop {
        match b.advance(&mut chip, &mut mem, now).unwrap() {
            Progress::Done => break,
            Progress::More { wait_us } => now += wait_us.max(1) as u64,
        }
    }
    let ch = b.channel().expect("boot finished");
    let start = Start::with_channel(ch, 1, DM_INPUTS, Tables::builtin_8852c(), 1, cfg);
    let boot_cmds = chip.fwcmds.len();
    Rig { chip, mem, start, store: Box::new(Store::new()), now, boot_cmds, marks: vec![(Stage::MacInit, 0)] }
}

/// A write into the BB window (BB and RF registers; the indirect window of
/// the firmware download sits above it).
fn is_bb(w: &(u32, u32, u8)) -> bool { (0x1_0000..0x2_0000).contains(&w.0) }

fn booted() -> Rig { booted_with(Layout::standard(REGION).unwrap(), CFG) }

impl Rig {
    /// Advances until `stop` says so, the sequence finishes, or fails.
    fn run_until(&mut self, stop: impl Fn(&Start<'_>) -> bool) -> Result<Step, Error> {
        let mut calls = 0u32;
        loop {
            if stop(&self.start) { return Ok(Step::More { wait_us: 0 }); }
            calls += 1;
            assert!(calls < 2_000_000, "start never finished at {:?} / {:?}", self.start.stage(), self.start.current());
            self.mark();
            let step = self.start.advance(&mut self.chip, &mut self.mem, &mut self.store, self.now);
            self.mark();
            match step? {
                Step::More { wait_us } => self.now += wait_us.max(1) as u64,
                other => return Ok(other),
            }
        }
    }

    fn mark(&mut self) {
        if self.marks.last().unwrap().0 != self.start.stage() {
            self.marks.push((self.start.stage(), self.chip.writes.len()));
        }
    }

    fn run(&mut self) -> Result<Step, Error> { self.run_until(|_| false) }

    /// To the end. Nothing has to be acknowledged on the way.
    fn run_all(&mut self) {
        assert_eq!(self.run().unwrap(), Step::Done);
    }

    /// The host commands sent since the boot: (header, payload after it).
    fn cmds(&self) -> Vec<(Header, Vec<u8>)> {
        self.chip.fwcmds[self.boot_cmds..].iter().map(|(w0, p)| {
            assert_eq!(w0 >> 24, 13, "host commands use the H2C descriptor type");
            let (h, total) = Header::decode(&p[..8].try_into().unwrap());
            assert_eq!(total, p.len(), "header length covers the packet");
            (h, p[8..].to_vec())
        }).collect()
    }

    fn write_index(&self, off: u32) -> usize {
        self.chip.writes.iter().position(|w| w.0 == off).unwrap_or_else(|| panic!("no write to {off:#x}"))
    }
}

#[test]
fn start_runs_every_stage_in_linux_order() {
    let mut rig = booted();
    // Presets, to see what the sequence clears and what it leaves alone.
    let stop1 = rig.chip.reg(pcie::HAXI_DMA_STOP1);
    assert_ne!(stop1 & sr::STOP_WPDMA, 0, "the boot leaves WPDMA stopped");
    assert_eq!(stop1 & sr::TX_STOP1_MASK, sr::TX_STOP1_MASK & !pcie::STOP_CH12, "and every TX ring but CH12");
    rig.chip.regs.insert(pcie::HAXI_DMA_STOP1, stop1 | sr::STOP_PCIEIO);
    rig.chip.regs.insert(sr::LTR_DEC_CTRL, 0xa0 | 0x3);
    rig.chip.regs.insert(sr::LTR_CTRL_0, 0x4000_0000);
    rig.chip.regs.insert(sr::HW_RPT_FWD, 0xffff_fff2);
    rig.chip.regs.insert(sr::AGG_LEN_HT_0, 0xabcd_1234);
    rig.chip.regs.insert(sr::PPDU_STAT, 0xffff_ffff);

    // The dm init runs to its end by itself (no gate, no skip).
    rig.run_until(|s| s.stage() == Stage::MacBands).unwrap();
    assert_eq!(rig.start.dm().part(), Part::Done);
    assert_eq!(rig.start.dm().rfk().cal(), Cal::Done);
    // Nothing after the dm init has run yet: no interrupt is enabled.
    for reg in [sr::PCIE_HIMR00_V1, sr::HIMR0, sr::HAXI_HIMR00, sr::HIMR1] { assert_eq!(rig.chip.reg(reg), 0); }
    assert_eq!(rig.chip.reg(sr::PPDU_STAT), 0xffff_ffff);
    assert_eq!(rig.run().unwrap(), Step::Done);
    assert!(rig.start.running());
    assert_eq!(rig.run().unwrap(), Step::Done);

    let stages: Vec<Stage> = rig.marks.iter().map(|m| m.0).collect();
    assert_eq!(stages, vec![Stage::MacInit, Stage::PostInit, Stage::OfldCfg, Stage::BbRfReset, Stage::BbTables,
        Stage::RfTables, Stage::DmInit, Stage::MacBands, Stage::HciStart, Stage::FwLog, Stage::BaCam, Stage::Running]);
    let mut sorted = stages.clone();
    sorted.sort();
    assert_eq!(sorted, stages, "the enum's order is the run order");

    let c = &rig.chip;
    // rtw89_pci_ltr_set_v1(true).
    assert!(rig.start.report.ltr_set);
    assert_eq!(c.reg(sr::LTR_CTRL_0), 0x4000_0000 | 0x3 | 7 << 8, "hw LTR, WD non-empty check, idle timer 3.2 ms");
    assert_eq!(c.reg(sr::LTR_CTRL_1), 0x28 | 0x28 << 16, "RX0/RX1 thresholds");
    assert_eq!(c.reg(sr::LTR_DEC_CTRL), 0xa0 | 0x4 | 0x2, "hw decision on, space index 500 us, the rest kept");
    assert_eq!(c.reg(sr::LTR_LATENCY_IDX3), 0x9003_9003);
    assert_eq!(c.reg(sr::LTR_LATENCY_IDX0), 0x880b_880b);
    // rtw89_pci_ctrl_txdma_ch_ax(true) and the PCIe I/O release.
    assert_eq!(c.reg(pcie::HAXI_DMA_STOP1) & (0x7ff << 8 | 1 << 19 | 1 << 20), 0);
    assert_eq!(c.reg(pcie::HAXI_DMA_STOP2) & 0x3, 0);
    // BB/RF reset: the block is enabled again at the end.
    assert_eq!((c.reg(0) >> 16) & 0x3, 0x3, "SYS_FUNC_EN BBRSTB | BB_GLB_RSTN");
    assert_ne!(c.reg(i::WLRF_CTRL) & i::AFC_AFEDIG, 0);
    assert_eq!([c.xtal[0x00], c.xtal[0x90], c.xtal[0x80], c.xtal[0x81], c.xtal[0x03]], [0x07, 0x6c, 0xc7, 0xc7, 0x0d]);
    // Tables.
    let rep = rig.start.phy_report();
    assert_eq!((rep.bb, rep.bb_gain, rep.radio), (Outcome::Complete, Outcome::Complete, [Outcome::Complete; 2]));
    assert!(!rig.start.report.nctl_poll_timeout);
    // rtw89_mac_cfg_ppdu_status_ax(MAC_0, true).
    assert_eq!(c.reg(sr::PPDU_STAT), 0x2b, "RPT_EN | APP_MAC_INFO | APP_PLCP_HDR | RPT_CRC32, whole word written");
    assert_eq!(c.reg(sr::HW_RPT_FWD), 0xffff_fff1, "PPDU status forwarded to the host (1)");
    // __rtw89_mac_update_rts_threshold with rts_threshold = (u32)-1: time 88 >> 5, length 4080 >> 4.
    assert_eq!(c.reg(sr::AGG_LEN_HT_0), 0xabcd_02ff);
    // rtw89_pci_enable_intr_v1 with rtw89_pci_default_intr_mask_v1.
    assert_eq!(c.reg(0x30b0), 1 << 29 | 1 << 25 | 1 << 24, "AXIDMA | HS1ISR | HS0ISR");
    assert_eq!(c.reg(0x01a0), 1 << 21 | 1 << 22, "HALT_C2H | WDT_TIMEOUT");
    assert_eq!(c.reg(0x10b0), 1 << 17 | 1 << 0 | 1 << 1 | 1 << 2 | 1 << 18 | 1 << 19 | 1 << 20);
    assert_eq!(c.reg(0x01a8), 1 << 2, "GPIO18");

    // Order of the register work (first write of each block).
    let stage_at = |s: Stage| rig.marks.iter().find(|m| m.0 == s).unwrap().1;
    let post = stage_at(Stage::PostInit);
    let after_post = |f: &dyn Fn(&(u32, u32, u8)) -> bool| post + c.writes[post..].iter().position(f).unwrap();
    let ltr = rig.write_index(sr::LTR_CTRL_0);
    let dma_on = after_post(&|w| w.0 == pcie::HAXI_DMA_STOP1 && w.1 & sr::TX_STOP1_MASK == 0);
    let stop2 = after_post(&|w| w.0 == pcie::HAXI_DMA_STOP2);
    let pcieio = after_post(&|w| w.0 == pcie::HAXI_DMA_STOP1 && w.1 & (sr::STOP_WPDMA | sr::STOP_PCIEIO) == 0);
    assert!(post <= ltr && ltr < dma_on && dma_on < stop2 && stop2 < pcieio && pcieio < stage_at(Stage::OfldCfg));
    assert_eq!(c.writes[stop2].1 & 0x3, 0);
    assert!(c.writes[..ltr].iter().any(|w| w.0 == i::WDRLS_CFG), "the MAC init (to its release reports) runs before the post-init");
    // BB/RF reset: AFE digital off, then the byte clear of SYS_FUNC_EN, then the enable sequence.
    let reset = &c.writes[stage_at(Stage::BbRfReset)..stage_at(Stage::BbTables)];
    assert_eq!(reset[0], (i::WLRF_CTRL, c.reg(i::WLRF_CTRL) & !i::AFC_AFEDIG, 4));
    assert_eq!((reset[1].0, reset[1].1 & 0x3, reset[1].2), (i::SYS_FUNC_EN, 0, 1));
    assert_eq!((reset[2].0, reset[2].1 & 0x3, reset[2].2), (i::SYS_FUNC_EN, 0x3, 1));
    assert_eq!(reset.iter().filter(|w| w.0 == r::WLAN_XTAL_SI_CTRL).count(), 5);
    // Tables: BB window writes only between the reset and the dm init; RF after BB.
    let bb = &c.writes[stage_at(Stage::BbTables)..stage_at(Stage::RfTables)];
    // (rtw8852c_init_txpwr_unit, between the BB table and the gain table, writes the MAC's TX power block.)
    let is_txpwr = |w: &(u32, u32, u8)| (0xd200..0xe000).contains(&w.0);
    assert!(bb.len() > 1000 && bb.iter().all(|w| is_bb(w) || is_txpwr(w)));
    assert_eq!(bb.iter().filter(|w| is_txpwr(w)).count(), dm::INIT_TXPWR_UNIT.len());
    let unit = bb.iter().position(is_txpwr).unwrap();
    assert!(bb[unit..unit + dm::INIT_TXPWR_UNIT.len()].iter().all(is_txpwr), "in one block");
    assert_eq!(bb[unit + dm::INIT_TXPWR_UNIT.len()].0, 0x1_1200, "the BB reset follows (the gain table writes nothing)");
    assert!(!c.writes[..stage_at(Stage::BbTables)].iter().any(is_bb), "no BB write before the BB/RF reset is done");
    // The dm init, in rtw89_phy_dm_init's order: the plain parts up to
    // EDCCA, then NCTL (pre-init, readiness poll, table), the RF
    // calibrations (RCK, DACK, RX DCK), the TX power reference, the trims,
    // and the TX/RX path setup last.
    let (dm0, dm1) = (stage_at(Stage::DmInit), stage_at(Stage::MacBands));
    let in_dm = |f: &dyn Fn(&(u32, u32, u8)) -> bool| dm0 + c.writes[dm0..dm1].iter().position(f).expect("in the dm init");
    let last_in_dm = |f: &dyn Fn(&(u32, u32, u8)) -> bool| dm0 + c.writes[dm0..dm1].iter().rposition(f).expect("in the dm init");
    let rf_write = |addr: u32| move |w: &(u32, u32, u8)| w.0 == 0x1_0370 && (w.1 >> 20) & 0xff == addr;
    let thermal = in_dm(&rf_write(d::RR_TM));
    let sethw = in_dm(&|w| w.0 == 0x1_0a10);
    let env = in_dm(&|w| w.0 == 0x1_0c00);
    let physts = in_dm(&|w| w.0 == 0x1_0738);
    let dig = in_dm(&|w| w.0 == 0x1_481c);
    let xtal = in_dm(&|w| w.0 == r::WLAN_XTAL_SI_CTRL);
    let edcca = in_dm(&|w| w.0 == 0x1_0c70);
    let nctl_pre = in_dm(&|w| w.0 == 0x1_0c60);
    let nctl = in_dm(&|w| w.0 == 0x1_8080);
    let nctl_end = last_in_dm(&|w| (0x1_8000..0x1_c000).contains(&w.0));
    let rck = in_dm(&rf_write(k::RR_RCKC));
    let dack = in_dm(&|w| w.0 == 0x1_0000 + k::R_DRCK);
    let dack_end = last_in_dm(&|w| w.0 == 0x1_0000 + k::R_P1_DBGMOD);
    let rx_dck = in_dm(&rf_write(k::RR_DCK));
    let rx_dck_end = last_in_dm(&rf_write(k::RR_RSV1));
    let txpwr_ref = in_dm(&|w| w.0 == d::R_AX_PWR_RATE_CTRL);
    let trim = in_dm(&rf_write(d::RR_TM2));
    let bias = last_in_dm(&rf_write(d::RR_BIASA));
    let txrx = in_dm(&|w| w.0 == 0x1_0000 + k::R_CHBW_MOD);
    let order = [dm0, thermal, sethw, env, physts, dig, xtal, edcca, nctl_pre, nctl, nctl_end, rck, dack, dack_end, rx_dck,
        rx_dck_end, txpwr_ref, trim, bias, txrx];
    assert!(order.windows(2).all(|p| p[0] < p[1] || p[0] == dm0), "dm init order {order:?}");
    assert_eq!(c.writes[dm1 - 1].0, 0x1_0000 + k::R_RXHE, "the TX/RX path setup is the last write of the dm init");
    assert_eq!(dm1 - txrx, 27, "its 27 writes are the dm init's last");
    assert!(!c.writes[..dm0].iter().any(|w| w.0 == r::WLAN_XTAL_SI_CTRL && w.1 & 0xff == 0x05), "no crystal write before the dm init");
    // The calibrations ran and kept their results.
    let rfk = &rig.start.dm().rfk().state;
    assert!(rfk.dack.done);
    assert_eq!((rfk.dack.cnt, rfk.rck, rfk.dack.addck_d), (1, [0x15, 0x0a], [[0x155, 0x0ab], [0x2aa, 0x155]]));
    assert_eq!((rfk.rck_timeout, rfk.dack.addck_timeout, rfk.dack.msbk_timeout, rfk.dack.drck_timeout, rfk.rx_dck_timeout),
        ([false; 2], [false; 2], [false; 2], false, [false; 2]));
    // The thermal averages stat_init left (this chip's meters read 0: path
    // A's trim takes 8 off, path B's 0 does not start an average).
    assert_eq!((rfk.lck_thermal, rfk.rx_dck_thermal), ([0xf8, 0], [0xf8, 0]));
    assert_eq!(rfk.lck_thermal[0], rig.start.dm().state.avg_thermal[0].read());
    // rtw8852c_bb_cfg_txrx_path for two paths, two streams, 2.4 GHz.
    assert_eq!(c.reg(0x1_4978) & 0x400f, 0x4003, "both RX antennas, BT share");
    assert_eq!(c.reg(0x1_0d80) & (0x7 << 14 | 0x7 << 23 | 0xff << 6), 1 << 14 | 1 << 23 | 8 << 6);
    assert_eq!([c.reg(0x1_58dc) >> 30, c.reg(0x1_78dc) >> 30], [3, 3]);
    // What it left: the efuse's crystal capacitance in both registers, the
    // trims in the RF registers, the TX power reference.
    assert_eq!([c.xtal[0x05], c.xtal[0x04]], [0x3a, 0x3a]);
    assert_eq!(rig.start.dm().state.cfo.crystal_cap, 0x3a);
    assert_eq!([c.rf[0][0x43] >> 16, c.rf[1][0x43] >> 16], [0xd, 0x3]);
    assert_eq!([c.rf[0][0x60] >> 12, c.rf[1][0x60] >> 12], [0xa5, 0x3c]);
    assert_eq!(c.reg(0x1_5804) & 0x7ff_ffff, 0x02b2_7000);
    assert_eq!(rig.start.dm().report, dm::Report { sc_xo: 0x3a, sc_xi: 0x3a, trim_writes: 6, ..Default::default() });
    // MAC bands, then the interrupt masks in rtw89_pci_enable_intr_v1's order, then nothing but host commands.
    let bands: Vec<(u32, u8)> = c.writes[stage_at(Stage::MacBands)..stage_at(Stage::HciStart)].iter().map(|w| (w.0, w.2)).collect();
    assert_eq!(bands, vec![(sr::PPDU_STAT, 4), (sr::HW_RPT_FWD, 4), (sr::AGG_LEN_HT_0, 2), (sr::AGG_LEN_HT_0, 2)]);
    let intr: Vec<u32> = c.writes[stage_at(Stage::HciStart)..stage_at(Stage::FwLog)].iter().map(|w| w.0).collect();
    assert_eq!(intr, vec![0x30b0, 0x01a0, 0x10b0, 0x01a8]);
    assert!(c.writes[stage_at(Stage::FwLog)..].iter().all(|w| w.0 == pcie::TX_REGS[pcie::CH12].idx && w.2 == 2));
    println!("[gate.wifi.rtw.start] full start ok writes={} h2c={} rf_pages={} us={}", c.writes.len(),
        rig.start.report.h2c_sent, rig.start.report.rf_pages_sent, rig.now);
}

#[test]
fn host_commands_go_out_in_order_with_one_sequence() {
    let mut rig = booted();
    rig.run_until(|s| s.stage() > Stage::OfldCfg).unwrap();
    // rtw89_fw_h2c_set_ofld_cfg is the first command after the download (h2c_seq restarts at 0).
    assert_eq!(rig.chip.fwcmds.len(), rig.boot_cmds + 1);
    assert_eq!(rig.chip.fwcmds[rig.boot_cmds].1,
        [0x25, 0x14, 0x00, 0x00, 0x10, 0xc0, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x5e, 0x00, 0x00, 0x00]);
    // It is sent before the BB/RF reset touches anything.
    assert!(!rig.chip.writes.iter().any(|w| w.0 == sr::PPDU_STAT));
    rig.run_all();
    let cmds = rig.cmds();
    let rf = rig.start.report.rf_pages_sent as usize;
    assert!(rf >= 2, "at least one page per RF path");
    assert_eq!(cmds.len(), 1 + rf + 1 + 8);
    assert_eq!(rig.start.report.h2c_sent as usize, cmds.len());
    assert_eq!(rig.start.h2c_seq() as usize, cmds.len());
    for (n, (h, _)) in cmds.iter().enumerate() {
        assert_eq!(h.seq as usize, n, "sequence numbers run on from 0");
        if n % 4 == 0 { assert!(h.rec_ack, "receive ack asked on every fourth command"); }
    }
    // Offload config.
    assert_eq!(cmds[0].0, Header { cat: 1, class: 0x9, func: 0x14, seq: 0, rec_ack: true, done_ack: true });
    // RF pages: OUTSRC, path B (class 9) pages first, then path A (class 8), pages counted from 0.
    let pages: Vec<(u8, u8)> = cmds[1..1 + rf].iter().map(|(h, _)| (h.class, h.func)).collect();
    let b_pages = pages.iter().filter(|p| p.0 == 9).count();
    assert!(b_pages >= 1 && b_pages < rf);
    for (n, p) in pages.iter().enumerate() {
        let (class, page) = if n < b_pages { (9, n) } else { (8, n - b_pages) };
        assert_eq!(*p, (class, page as u8));
    }
    for (h, p) in &cmds[1..1 + rf] {
        assert_eq!((h.cat, h.done_ack), (2, false));
        assert!(!p.is_empty() && p.len() % 4 == 0 && p.len() <= 2000);
    }
    // Firmware log off: level LOUD (4), path C2H (bit 1), no components.
    let (h, p) = &cmds[1 + rf];
    assert_eq!((h.cat, h.class, h.func, h.done_ack), (1, 0, 0, false));
    assert_eq!(p, &[0x04, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // Dynamic BA CAM entries 8..15 with uid 0..7.
    for n in 0..8u8 {
        let (h, p) = &cmds[2 + rf + n as usize];
        assert_eq!((h.cat, h.class, h.func, h.done_ack), (1, 0xc, 0, true));
        assert_eq!(p, &[0x01, 0, 0, 0, n, 0, 0, (8 + n) << 4]);
    }
}

/// The packets against bytes worked out by hand from the Linux structs:
/// header word 0 = cat | class << 2 | func << 8 | seq << 24, word 1 =
/// (8 + payload) | rec ack << 14 | done ack << 15, both little-endian.
#[test]
fn h2c_payload_bytes_match_linux() {
    // ofld cfg: cat 1, class 9, func 0x14 -> 0x1425; len 16, done ack (+ rec ack when seq % 4 == 0).
    assert_eq!(h2c::ofld_cfg_packet(0), [0x25, 0x14, 0, 0x00, 0x10, 0xc0, 0, 0, 0x09, 0, 0, 0, 0x5e, 0, 0, 0]);
    assert_eq!(h2c::ofld_cfg_packet(1), [0x25, 0x14, 0, 0x01, 0x10, 0x80, 0, 0, 0x09, 0, 0, 0, 0x5e, 0, 0, 0]);
    // fw log: cat 1, class 0, func 0 -> 0x0001; len 20, no ack unless seq % 4 == 0.
    assert_eq!(h2c::fw_log_packet(false, 5), [0x01, 0, 0, 0x05, 0x14, 0, 0, 0, 0x04, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // enabled: INIT(1) TASK(2) PS(11) ERROR(12) MLO(26) SCAN(28) = 0x14001806.
    assert_eq!(h2c::fw_log_packet(true, 8), [0x01, 0, 0, 0x08, 0x14, 0x40, 0, 0, 0x04, 0x02, 0, 0, 0x06, 0x18, 0x00, 0x14, 0, 0, 0, 0]);
    // BA CAM: cat 1, class 0xc, func 0 -> 0x31; len 16, done ack; w0 valid; w1 = (8 + n) << 28 | n.
    assert_eq!(h2c::ba_cam_dynamic_packet(3, 6), [0x31, 0, 0, 0x06, 0x10, 0x80, 0, 0, 0x01, 0, 0, 0, 0x03, 0, 0, 0xb0]);
    assert_eq!(h2c::ba_cam_dynamic_packet(7, 0xff), [0x31, 0, 0, 0xff, 0x10, 0x80, 0, 0, 0x01, 0, 0, 0, 0x07, 0, 0, 0xf0]);
    assert_eq!(h2c::ba_cam_dynamic_packet(0, 12)[4..8], [0x10, 0xc0, 0, 0]);
}

#[test]
fn refuses_out_of_order_use() {
    let raw = image_bytes();
    let img = Image::parse(&raw, None).unwrap();
    let l = Layout::standard(REGION).unwrap();
    let info = efuse::Efuse {
        autoload_ok: true,
        info: efuse::Info { rfe_type: 1, ..efuse::parse_logical(&[0xff; efuse::LOGICAL_SIZE]) },
        phycap: efuse::parse_phycap(&[0xff; efuse::PHYCAP_SIZE]),
    };
    // No firmware yet: no start.
    let cold = Boot::new(&img, 2020, l, BUS_BASE, 1);
    assert_eq!(Start::new(&cold, Some(&info), None, Tables::builtin_8852c(), 1, CFG).err(), Some(Error::NotReady(Stage::Boot)));
    // Firmware up but no efuse: no start either.
    let mut chip = SimChip::new();
    chip.regs.insert(r::SYS_CFG1, 1 << 12);
    let mut mem = Memory::new(REGION as usize);
    chip.attach(mem.clone());
    pcie::post_rx_buffers(&mut mem, &l, BUS_BASE);
    let mut b = Boot::new(&img, 2020, l, BUS_BASE, 1);
    let mut now = 0u64;
    while let Progress::More { wait_us } = b.advance(&mut chip, &mut mem, now).unwrap() { now += wait_us.max(1) as u64; }
    assert_eq!(Start::new(&b, None, None, Tables::builtin_8852c(), 1, CFG).err(), Some(Error::NotReady(Stage::Efuse)));
    let fresh = Start::new(&b, Some(&info), None, Tables::builtin_8852c(), 1, CFG).unwrap();
    assert_eq!(fresh.stage(), Stage::MacInit);
    // Without a capability report the RX setting is the chip default, and the report says so.
    assert_eq!((fresh.dm().inputs().rx, fresh.report.rx_from_phycap), (dm::RxConfig::CHIP_DEFAULT, false));

    // With the firmware's capability report (asked for over the H2C/C2H registers once the
    // firmware is up): a card it reports with one RX antenna and one stream receives on path B.
    chip.phycap = Some([3 | 4 << 8 | 1 << 16, 1 | 3 << 8, 0, 1 << 8 | 1 << 16]);
    let mut cap = Phycap::new(false);
    while let Progress::More { wait_us } = cap.advance(&mut chip, now).unwrap() { now += wait_us.max(1) as u64; }
    let hal = cap.hal().unwrap();
    assert_eq!(hal, Hal { tx_nss: 1, rx_nss: 1, antenna_tx: phycap::RF_B, antenna_rx: phycap::RF_B, tx_path_diversity: false,
        no_eht: true });
    let with = Start::new(&b, Some(&info), Some(&hal), Tables::builtin_8852c(), 1, CFG).unwrap();
    assert_eq!(with.dm().inputs().rx, dm::RxConfig { antenna: dm::RxAntenna::B, nss: 1 });
    assert!(with.report.rx_from_phycap);
}

/// The whole start against a firmware that acknowledges its host commands:
/// RXQ is read after every step, every ack finds its command, a command the
/// firmware rejects is counted and named and stops nothing; then the
/// station interface is added over the same channel.
#[test]
fn start_consumes_acks_and_adds_the_interface() {
    let mut rig = booted();
    rig.chip.fw_acks = true;
    // The firmware refuses the offload configuration with code 2.
    rig.chip.h2c_reject.insert((h2c::CLASS_MAC_FW_OFLD, h2c::FUNC_OFLD_CFG), 2);
    assert!(rig.chip.deliver_log(b"fw up"));
    let mut buf = vec![0u8; pcie::RX_BUF_BYTES as usize];
    let (mut logs, mut acks, mut other) = (Vec::new(), 0u32, 0u32);
    let mut most_outstanding = 0;
    loop {
        let step = rig.start.advance(&mut rig.chip, &mut rig.mem, &mut rig.store, rig.now).unwrap();
        most_outstanding = most_outstanding.max(rig.start.acks().outstanding());
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |rx| match rx {
            Rx::C2h(Event::Log(t)) => logs.push(t.to_vec()),
            Rx::C2h(Event::RecAck(_) | Event::DoneAck { .. }) => acks += 1,
            _ => other += 1,
        }) > 0 {}
        match step {
            Step::More { wait_us } => rig.now += wait_us.max(1) as u64,
            Step::Done => break,
        }
    }
    // The rejection did not stop the start.
    assert!(rig.start.running());
    assert_eq!(logs, [b"fw up".to_vec()]);
    assert_eq!(other, 0);
    let cmds = rig.cmds();
    let a = *rig.start.acks();
    // Every command that asked for an ack got it: the receive acks of every fourth sequence
    // number, the done acks of the offload config and the eight BA CAM entries.
    let rec = cmds.iter().filter(|(h, _)| h.rec_ack).count() as u32;
    let done = cmds.iter().filter(|(h, _)| h.done_ack).count() as u32;
    assert_eq!(rec, (cmds.len() as u32).div_ceil(4));
    assert_eq!(done, 9);
    assert_eq!((a.rec_wanted, a.rec_acks, a.done_wanted, a.done_acks), (rec, rec, done, done));
    assert_eq!(acks, rec + done);
    assert_eq!((a.outstanding(), a.unmatched, a.lost), (0, 0, 0));
    assert_eq!((rig.chip.c2h_sent, rig.chip.c2h_dropped), (1 + rec + done, 0));
    assert!(most_outstanding > 0 && most_outstanding <= c2h::PENDING, "{most_outstanding} commands waited for acks at once");
    // The rejected command, by name.
    assert_eq!(a.rejected, 1);
    assert_eq!(a.last_rejected, Some(c2h::Rejected { cmd: Acked { cat: 1, class: 0x9, func: 0x14, seq: 0 }, ret: 2 }));

    // rtw89_ops_add_interface on the started chip: CMAC is on, the port is off.
    let n = cmds.len();
    let mut add = AddInterface::new(Vif::station([0x00, 0xe0, 0x4c, 0x88, 0x52, 0xc1]), false).unwrap();
    loop {
        let step = add.advance(&mut rig.chip, &mut rig.mem, rig.start.link(), rig.now).unwrap();
        while rig.start.poll_rx(&mut rig.chip, &mut rig.mem, &mut buf, 64, |_| {}) > 0 {}
        match step {
            Progress::More { wait_us } => rig.now += wait_us.max(1) as u64,
            Progress::Done => break,
        }
    }
    assert!(!add.port_was_on);
    let cmds = rig.cmds();
    let ids: Vec<(u8, u8, u8, u8)> = cmds[n..].iter().map(|(h, _)| (h.cat, h.class, h.func, h.seq)).collect();
    let seq = |k: usize| (n + k) as u8;
    // MAC id unpause, role maintain, join info, address CAM, CMAC table defaults: the sequence
    // numbers run on from the start's.
    assert_eq!(ids, [(1, 0x9, 0x8, seq(0)), (1, 0x8, 0x4, seq(1)), (1, 0x8, 0x0, seq(2)), (1, 0x6, 0x0, seq(3)), (1, 0x5, 0xa, seq(4))]);
    assert_eq!(cmds[n + 3].1, vif::addr_cam_payload(&add.vif));
    assert_eq!(rig.start.h2c_seq(), seq(5));
    // The port is on, with the beacon interval default.
    assert_eq!(rig.chip.reg(0xc400) & 0x4, 0x4);
    assert_eq!(rig.chip.reg(0xc414) & 0xffff, 100);
    let a = rig.start.acks();
    assert_eq!((a.outstanding(), a.unmatched, a.lost, a.rejected), (0, 0, 0, 1));
    assert_eq!(a.done_acks, done + 4);
}

#[test]
fn ltr_is_left_alone_when_the_device_has_it_off() {
    let mut rig = booted_with(Layout::standard(REGION).unwrap(), Config { ltr_enabled: false, fw_log: true });
    rig.run_all();
    assert!(!rig.start.report.ltr_set);
    for reg in [sr::LTR_CTRL_0, sr::LTR_CTRL_1, sr::LTR_DEC_CTRL, sr::LTR_LATENCY_IDX3, sr::LTR_LATENCY_IDX0] {
        assert!(!rig.chip.writes.iter().any(|w| w.0 == reg), "{reg:#x} written");
    }
    // The DMA channels still open.
    assert_eq!(rig.chip.reg(pcie::HAXI_DMA_STOP1) & (0x7ff << 8 | 1 << 19 | 1 << 20), 0);
    // And with the log asked for, the command carries Linux's component set.
    let cmds = rig.cmds();
    let (_, p) = cmds.iter().find(|(h, _)| (h.cat, h.class, h.func) == (1, 0, 0)).unwrap();
    assert_eq!(p, &[0x04, 0x02, 0, 0, 0x06, 0x18, 0x00, 0x14, 0, 0, 0, 0]);
}

#[test]
fn dead_ltr_register_fails_the_post_init() {
    let mut rig = booted();
    rig.chip.busy.insert(sr::LTR_LATENCY_IDX3, 0xeaea_eaea);
    assert_eq!(rig.run(), Err(Error::Check(Stage::PostInit, "ltr register", 0xeaea_eaea)));
    // Nothing of the LTR setup was written, and the DMA channels stay shut.
    assert!(!rig.chip.writes.iter().any(|w| w.0 == sr::LTR_CTRL_0 || w.0 == sr::LTR_DEC_CTRL));
    assert_ne!(rig.chip.reg(pcie::HAXI_DMA_STOP1) & sr::STOP_WPDMA, 0);
}

#[test]
fn stuck_waits_name_the_stage_and_step() {
    // The analog block stops answering during the MAC init.
    let mut rig = booted();
    rig.chip.xtal_reads = None;
    match rig.run() {
        Err(Error::MacInit(init::Error::Step("enable bb rf", seq::Error { name: "xtal0", failure: Failure::Timeout, .. }))) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.start.stage(), Stage::MacInit);
    assert_eq!(rig.start.current(), Some("enable bb rf"));

    // ... or only later, when the BB/RF reset enables the block again.
    let mut rig = booted();
    rig.run_until(|s| s.stage() == Stage::BbRfReset).unwrap();
    rig.chip.xtal_reads = None;
    match rig.run() {
        Err(Error::Step(Stage::BbRfReset, seq::Error { name: "xtal0", failure: Failure::Timeout, .. })) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.start.current(), Some("xtal0"));
    assert!(!rig.chip.writes.iter().any(is_bb), "no table is written after a failed reset");

    // The CMAC is gone by the time the PPDU status setup checks it.
    let mut rig = booted();
    rig.run_until(|s| s.stage() == Stage::MacBands).unwrap();
    rig.chip.regs.insert(r::CMAC_FUNC_EN, 0);
    assert_eq!(rig.run(), Err(Error::Step(Stage::MacBands,
        seq::Error { step: 0, name: "ppdu status: cmac on", failure: Failure::State(0) })));
    assert_eq!(rig.chip.reg(sr::HIMR0), 0, "no interrupt enabled after the failure");
}

#[test]
fn a_firmware_that_stops_taking_commands_is_reported() {
    // A two-entry command ring holds one command in flight.
    let l = Layout::plan(2, pcie::RXBD_NUM, pcie::RXBD_NUM, pcie::RX_BUF_BYTES, REGION).unwrap();
    let mut rig = booted_with(l, CFG);
    rig.chip.ch12_budget = Some(0);
    let before = rig.now;
    assert_eq!(rig.run(), Err(Error::RingStalled(Stage::RfTables)));
    assert!(rig.now - before >= start::H2C_RING_WAIT_US as u64, "the wait is bounded, not skipped");
    // The offload config went out; the first RF page never fit.
    assert_eq!((rig.start.report.h2c_sent, rig.start.report.rf_pages_sent), (1, 0));

    // The same ring with a firmware that keeps up finishes the start.
    let mut rig = booted_with(l, CFG);
    rig.run_all();
    assert_eq!(rig.cmds().len(), rig.start.report.h2c_sent as usize);
}
