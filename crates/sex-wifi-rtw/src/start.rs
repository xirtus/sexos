// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The whole start sequence in one place: what Linux rtw89 `rtw89_core_start`
//! does for the RTL8852CE over PCIe (single MAC, no DBCC), in its order.
//! `Stage` is that order. `boot` and the efuse read come first and are
//! inputs here: `Start::new` takes the firmware-command channel a finished
//! `Boot` hands over and the parsed efuse, and runs the rest one bounded
//! step per call:
//!
//! 1. `MacInit`: the MAC init after firmware ready (`init`).
//! 2. `PostInit`: the PCIe post-init at the end of `rtw89_mac_init`: LTR,
//!    every TX DMA channel on, PCIe I/O released.
//! 3. `OfldCfg`: the offload-configuration host command.
//! 4. `BbRfReset`: BB/RF disabled, then enabled again.
//! 5. `BbTables`, `RfTables`: the BB table, the TX power unit setup, BB gain
//!    table and BB reset, then each RF path's table followed by its pages
//!    to the firmware (`phy`).
//! 6. `DmInit`: **PARTLY.** Linux runs `rtw89_phy_dm_init` here. Its plain
//!    parts run in Linux's order (`dm`: thermal meter, bb_sethw, CCX and
//!    IFS-CLM, PHY status bitmaps, DIG and CFO init, EDCCA, then the NCTL
//!    table, then the TX power reference and the efuse trims). Two calls
//!    are missing: `rtw89_chip_rfk_init` (the RF calibrations, between NCTL
//!    and the TX power reference; stepped over and recorded in
//!    `Report::rfk_init_missing`) and `rtw89_chip_cfg_txrx_path` (the last
//!    call). At that last call the sequence stops and reports
//!    `Step::DmInitPending`; the caller has to acknowledge the gap
//!    (`skip_dm_init`) before anything after it runs.
//! 7. `MacBands`: PPDU status reports to the host and the RTS threshold
//!    (the EDCCA mode and PHY report setup do nothing on an 802.11ax chip).
//! 8. `HciStart`: the PCIe interrupt masks.
//! 9. `FwLog`, `BaCam`: the late host commands (firmware log off, the eight
//!    dynamic BA CAM entries).
//!
//! Host commands go out on CH12 with one running sequence number, which
//! Linux restarts at 0 after the firmware download. Nothing waits for their
//! acks (Linux does not either).

use crate::boot::{Boot, FwChannel};
use crate::dm::{self, Dm, DmStep, Part};
use crate::efuse;
use crate::h2c;
use crate::init::{self, Init};
use crate::init_regs as i;
use crate::pcie::{self, Dma, FwCmdRing, Layout, TxError};
use crate::phy::{self, Nctl, PhyInit, PhyStep, Store, Tables};
use crate::regs as r;
use crate::seq::{self, s, Op, Progress, Sequence};
use crate::start_regs as sr;
use crate::Mmio;

/// The start order. `Boot` and `Efuse` are run by the caller before a
/// `Start` exists; the rest are `Start`'s own, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Power-on, PCIe rings, firmware download (`boot::Boot`).
    Boot,
    /// Efuse read and parse (`efuse`).
    Efuse,
    MacInit,
    PostInit,
    OfldCfg,
    BbRfReset,
    BbTables,
    RfTables,
    /// PARTLY: `rtw89_phy_dm_init` without its RF calibrations
    /// (`rtw89_chip_rfk_init`) and its TX/RX path setup
    /// (`rtw89_chip_cfg_txrx_path`).
    DmInit,
    MacBands,
    HciStart,
    FwLog,
    BaCam,
    Running,
}

/// How long a full firmware-command ring is given to drain before the start
/// fails. Our own bound: Linux fails a command at once when CH12 is full.
pub const H2C_RING_WAIT_US: u32 = 100_000;

/// rtw8852c_mac_disable_bb_rf, the first half of `rtw89_chip_reset_bb_rf`
/// (the second half is `init::ENABLE_BB_RF`).
pub const DISABLE_BB_RF: &[seq::Step] = &[
    s("afe digital off", Op::Clear(i::WLRF_CTRL, i::AFC_AFEDIG)),
    s("bb reset assert", Op::Clear8(i::SYS_FUNC_EN, i::FEN_BBRSTB | i::FEN_BB_GLB_RSTN)),
];

/// rtw89_pci_ctrl_txdma_ch_ax(true), then the release of PCIe I/O
/// (rtw89_pci_ops_mac_post_init_ax). Runs after `ltr_set`.
pub const POST_INIT_DMA: &[seq::Step] = &[
    s("tx dma channels on", Op::Clear(pcie::HAXI_DMA_STOP1, sr::TX_STOP1_MASK)),
    s("ch10/11 on", Op::Clear(pcie::HAXI_DMA_STOP2, sr::TX_STOP2_ALL)),
    s("release pci io", Op::Clear(pcie::HAXI_DMA_STOP1, sr::STOP_WPDMA | sr::STOP_PCIEIO)),
];

/// The PPDU status word rtw89_mac_cfg_ppdu_status_ax writes.
pub const PPDU_STAT_ON: u32 = sr::PPDU_STAT_RPT_EN | sr::APP_MAC_INFO_RPT | sr::APP_PLCP_HDR_RPT | sr::PPDU_STAT_RPT_CRC32;

/// The RTS thresholds (TX time, length) as the chip takes them, for a
/// cfg80211 RTS threshold (`None` = the "off" default, (u32)-1).
pub const fn rts_thresholds(rts_threshold: Option<u32>) -> (u16, u16) {
    let (time, len) = match rts_threshold {
        None => (sr::MAC_AX_TIME_TH_DEF, sr::MAC_AX_LEN_TH_DEF),
        Some(len) => (sr::MAC_AX_TIME_TH_MAX << sr::MAC_AX_TIME_TH_SH, len),
    };
    let time = time >> sr::MAC_AX_TIME_TH_SH;
    let len = len >> sr::MAC_AX_LEN_TH_SH;
    ((if time < sr::MAC_AX_TIME_TH_MAX { time } else { sr::MAC_AX_TIME_TH_MAX }) as u16,
     (if len < sr::MAC_AX_LEN_TH_MAX { len } else { sr::MAC_AX_LEN_TH_MAX }) as u16)
}
const RTS_DEFAULT: (u16, u16) = rts_thresholds(None);

/// rtw89_mac_cfg_ppdu_status_bands(true) and rtw89_mac_update_rts_threshold
/// for MAC 0 with the default RTS threshold. (rtw89_mac_set_edcca_mode_bands
/// and rtw89_mac_cfg_phy_rpt_bands have no 802.11ax implementation.)
pub const MAC_BANDS: &[seq::Step] = &[
    s("ppdu status: cmac on", Op::RequireSet(r::CMAC_FUNC_EN, i::CMAC_EN)),
    s("ppdu status reports", Op::Write(sr::PPDU_STAT, PPDU_STAT_ON)),
    s("ppdu status to host", Op::Field(sr::HW_RPT_FWD, sr::FWD_PPDU_STAT_MASK, sr::PRPT_DEST_HOST)),
    s("rts tx time threshold", Op::Field16(sr::AGG_LEN_HT_0, sr::RTS_TXTIME_TH_MASK, RTS_DEFAULT.0 << 8)),
    s("rts length threshold", Op::Field16(sr::AGG_LEN_HT_0, sr::RTS_LEN_TH_MASK, RTS_DEFAULT.1)),
];

/// rtw89_pci_default_intr_mask_v1: the masks of a running chip (not in
/// recovery, not in low power).
pub const IND_INTRS: u32 = sr::HCI_AXIDMA_INT_EN | sr::HS1ISR_IND_INT_EN | sr::HS0ISR_IND_INT_EN;
pub const HALT_C2H_INTRS: u32 = sr::HALT_C2H_INT_EN | sr::WDT_TIMEOUT_INT_EN;
pub const DMA_INTRS: u32 = sr::TXDMA_STUCK_INT_EN | sr::RXDMA_INT_EN | sr::RXP1DMA_INT_EN | sr::RPQDMA_INT_EN
    | sr::RXDMA_STUCK_INT_EN | sr::RDU_INT_EN | sr::RPQBD_FULL_INT_EN;
pub const HIMR1_INTRS: u32 = sr::GPIO18_INT_EN;

/// rtw89_pci_ops_start: rtw89_pci_enable_intr_v1 with the default masks.
pub const HCI_START: &[seq::Step] = &[
    s("indirect interrupts", Op::Write(sr::PCIE_HIMR00_V1, IND_INTRS)),
    s("halt c2h interrupts", Op::Write(sr::HIMR0, HALT_C2H_INTRS)),
    s("dma interrupts", Op::Write(sr::HAXI_HIMR00, DMA_INTRS)),
    s("himr1 interrupts", Op::Write(sr::HIMR1, HIMR1_INTRS)),
];

/// rtw89_pci_ltr_set_v1(true) on a device whose LTR is enabled: refuses a
/// dead register (returns the value read), turns hardware LTR on.
pub fn ltr_set(m: &mut impl Mmio) -> Result<(), u32> {
    let dead = |v: u32| v == 0xffff_ffff || v == 0xeaea_eaea;
    let mut dec_ctrl = 0;
    for reg in [sr::LTR_CTRL_0, sr::LTR_CTRL_1, sr::LTR_DEC_CTRL, sr::LTR_LATENCY_IDX3, sr::LTR_LATENCY_IDX0] {
        let v = m.read32(reg);
        if dead(v) { return Err(v); }
        if reg == sr::LTR_DEC_CTRL { dec_ctrl = v; }
    }
    dec_ctrl = (dec_ctrl | sr::LTR_HW_DEC_EN) & !sr::LTR_SPACE_IDX_V1_MASK | sr::PCI_LTR_SPC_500US;
    let v = m.read32(sr::LTR_CTRL_0);
    m.write32(sr::LTR_CTRL_0, v | sr::LTR_WD_NOEMP_CHK_V1 | sr::LTR_HW_EN);
    let v = m.read32(sr::LTR_CTRL_0);
    m.write32(sr::LTR_CTRL_0, (v & !sr::LTR_IDLE_TIMER_IDX_MASK) | sr::PCI_LTR_IDLE_TIMER_3_2MS << 8);
    let v = m.read32(sr::LTR_CTRL_1);
    m.write32(sr::LTR_CTRL_1, (v & !sr::LTR_RX0_TH_MASK) | sr::LTR_RX_TH);
    let v = m.read32(sr::LTR_CTRL_1);
    m.write32(sr::LTR_CTRL_1, (v & !sr::LTR_RX1_TH_MASK) | sr::LTR_RX_TH << 16);
    m.write32(sr::LTR_DEC_CTRL, dec_ctrl);
    m.write32(sr::LTR_LATENCY_IDX3, sr::LTR_LATENCY_IDX3_VAL);
    m.write32(sr::LTR_LATENCY_IDX0, sr::LTR_LATENCY_IDX0_VAL);
    Ok(())
}

/// What the service knows that the chip registers do not say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// LTR is enabled for the device in PCI config space (PCIe capability,
    /// Device Control 2, bit 10). When clear the LTR registers are left alone.
    pub ltr_enabled: bool,
    /// Ask the firmware for its log over C2H (Linux default: off).
    pub fw_log: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `Start::new` before this prerequisite stage finished.
    NotReady(Stage),
    /// The MAC init failed (names its part and step).
    MacInit(init::Error),
    /// A register step failed (names the step).
    Step(Stage, seq::Error),
    /// A check refused what it read: what was checked, and the value.
    Check(Stage, &'static str, u32),
    /// A host command could not be queued.
    Ring(Stage, TxError),
    /// The chip stopped taking host commands (CH12 stayed full).
    RingStalled(Stage),
    /// A call that belongs to another stage: where the sequence is, and the
    /// stage the call is for.
    OutOfOrder { at: Stage, wanted: Stage },
}

/// What `Start::advance` wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Call again (after `wait_us` microseconds, or now when 0).
    More { wait_us: u32 },
    /// The PHY "dm init" has run as far as it exists: everything but the RF
    /// calibrations (`rtw89_chip_rfk_init`, stepped over) and the TX/RX path
    /// setup (`rtw89_chip_cfg_txrx_path`, where it stands now). Call
    /// `skip_dm_init` to go on without them (good enough to bring registers,
    /// interrupts and host commands up, not to use the radio).
    DmInitPending,
    /// Everything that exists has run; the stage is `Running`.
    Done,
}

/// Counters for the boot log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Host commands sent, and of those the RF-register pages.
    pub h2c_sent: u32,
    pub rf_pages_sent: u32,
    /// The LTR setup ran (false: LTR not enabled for the device).
    pub ltr_set: bool,
    /// The NCTL readiness poll timed out (Linux only logs it).
    pub nctl_poll_timeout: bool,
    /// The dm init stepped over `rtw89_chip_rfk_init` (not implemented).
    pub rfk_init_missing: bool,
    /// The dm init gap was acknowledged with `skip_dm_init`.
    pub dm_init_skipped: bool,
}

/// Runs the start sequence from "firmware ready, efuse parsed".
pub struct Start<'a> {
    stage: Stage,
    cfg: Config,
    init: Init,
    seq: Sequence,
    /// The current stage's second half has been entered (post-init: LTR
    /// done; BB/RF reset: the enable table).
    second: bool,
    phy: PhyInit<'a>,
    nctl: Nctl<'a>,
    dm: Dm,
    ring: FwCmdRing,
    layout: Layout,
    base: u64,
    /// The next host command's sequence number (`rtwdev->fw.h2c_seq`).
    h2c_seq: u8,
    /// RF pages of the current path already sent; BA CAM entries sent.
    sent_in_stage: u8,
    deadline: Option<u64>,
    pub report: Report,
}

impl<'a> Start<'a> {
    /// `boot` must have finished (its firmware-command channel is taken
    /// over) and the efuse must be read (`efuse::Reader::efuse`); `cut`
    /// from `devices::chip_cut`.
    pub fn new(boot: &Boot<'_>, efuse: Option<&efuse::Efuse>, tables: Tables<'a>, cut: u8, cfg: Config) -> Result<Self, Error> {
        let ch = boot.channel().ok_or(Error::NotReady(Stage::Boot))?;
        let e = efuse.ok_or(Error::NotReady(Stage::Efuse))?;
        Ok(Self::with_channel(ch, e.info.rfe_type, dm::Inputs::from_efuse(e), tables, cut, cfg))
    }

    /// The same from the pieces: the firmware-command channel of a booted
    /// chip, the efuse's RFE type, and what the dm init takes from the efuse.
    pub fn with_channel(ch: FwChannel, rfe: u8, dm_inputs: dm::Inputs, tables: Tables<'a>, cut: u8, cfg: Config) -> Self {
        Self {
            stage: Stage::MacInit, cfg, init: Init::new(), seq: Sequence::new(POST_INIT_DMA), second: false,
            phy: PhyInit::new(tables, rfe, cut), nctl: Nctl::new(tables.nctl, rfe, cut), dm: Dm::new(dm_inputs),
            ring: ch.ring, layout: ch.layout, base: ch.base, h2c_seq: 0, sent_in_stage: 0, deadline: None,
            report: Report::default(),
        }
    }

    pub fn stage(&self) -> Stage { self.stage }
    pub fn running(&self) -> bool { self.stage == Stage::Running }

    /// The step being run inside the current stage, for a log line.
    pub fn current(&self) -> Option<&'static str> {
        match self.stage {
            Stage::MacInit => self.init.current(),
            Stage::PostInit | Stage::BbRfReset | Stage::MacBands | Stage::HciStart => self.seq.current(),
            Stage::DmInit => self.dm.current(),
            _ => None,
        }
    }

    /// The MAC init's own counters (soft timeouts, polls).
    pub fn mac_init(&self) -> &Init { &self.init }
    /// The table outcomes.
    pub fn phy_report(&self) -> &phy::Report { &self.phy.report }
    /// The dm init: where it stands (`Dm::part`), what it left for later
    /// stages (`Dm::state`) and its counters (`Dm::report`).
    pub fn dm(&self) -> &Dm { &self.dm }
    /// The firmware-command ring, for the commands that follow the start.
    pub fn ring(&mut self) -> &mut FwCmdRing { &mut self.ring }
    /// The sequence number the next host command must carry.
    pub fn h2c_seq(&self) -> u8 { self.h2c_seq }

    fn enter(&mut self, stage: Stage, steps: &'static [seq::Step]) {
        self.stage = stage;
        self.seq = Sequence::new(steps);
        self.second = false;
        self.sent_in_stage = 0;
        self.deadline = None;
    }

    /// Queues one host command. `Ok(false)`: the ring is full, come back.
    fn send(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, now_us: u64, packet: &[u8]) -> Result<bool, Error> {
        match self.ring.send(m, dma, &self.layout, self.base, packet, false) {
            Ok(()) => {
                self.h2c_seq = self.h2c_seq.wrapping_add(1);
                self.report.h2c_sent += 1;
                self.deadline = None;
                Ok(true)
            }
            Err(TxError::Full) => match self.deadline {
                None => { self.deadline = Some(now_us + H2C_RING_WAIT_US as u64); Ok(false) }
                Some(t) if now_us < t => Ok(false),
                Some(_) => Err(Error::RingStalled(self.stage)),
            },
            Err(e) => Err(Error::Ring(self.stage, e)),
        }
    }

    /// Acknowledges that the rest of the PHY dm init is missing
    /// (`rtw89_chip_cfg_txrx_path`, and the RF calibrations stepped over
    /// before it) and lets the sequence go on. Only valid once `advance`
    /// has returned `DmInitPending`.
    pub fn skip_dm_init(&mut self) -> Result<(), Error> {
        if self.stage != Stage::DmInit || self.dm.part() != Part::CfgTxrxPath {
            return Err(Error::OutOfOrder { at: self.stage, wanted: Stage::DmInit });
        }
        self.report.dm_init_skipped = true;
        self.enter(Stage::MacBands, MAC_BANDS);
        Ok(())
    }

    /// Runs until the next wait or the end of the current stage. `store` is the caller's table scratch
    /// (`phy::Store`, about 7 KiB); the BB gain tables stay in it afterwards.
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, store: &mut Store, now_us: u64) -> Result<Step, Error> {
        const RING_POLL_US: u32 = 100;
        let entered = self.stage;
        loop {
            // One stage per call: the caller sees (and can log) every stage.
            if self.stage != entered { return Ok(Step::More { wait_us: 0 }); }
            match self.stage {
                Stage::Boot | Stage::Efuse => return Err(Error::NotReady(self.stage)),
                Stage::MacInit => {
                    match self.init.advance(m, now_us).map_err(Error::MacInit)? {
                        Progress::More { wait_us } => return Ok(Step::More { wait_us }),
                        Progress::Done => {}
                    }
                    // rtw89_mac_feat_init sends nothing for RTW89_BACAM_V0_EXT.
                    self.enter(Stage::PostInit, POST_INIT_DMA);
                }
                Stage::PostInit if !self.second => {
                    if self.cfg.ltr_enabled {
                        ltr_set(m).map_err(|v| Error::Check(Stage::PostInit, "ltr register", v))?;
                        self.report.ltr_set = true;
                    }
                    self.second = true;
                }
                Stage::PostInit | Stage::BbRfReset | Stage::MacBands | Stage::HciStart => {
                    let stage = self.stage;
                    match self.seq.advance(m, now_us).map_err(|e| Error::Step(stage, e))? {
                        Progress::More { wait_us } => return Ok(Step::More { wait_us }),
                        Progress::Done => {}
                    }
                    match stage {
                        // rtw89_fw_send_all_early_h2c: the list is only filled from debugfs.
                        Stage::PostInit => self.enter(Stage::OfldCfg, &[]),
                        Stage::BbRfReset if !self.second => {
                            self.seq = Sequence::new(init::ENABLE_BB_RF);
                            self.second = true;
                        }
                        Stage::BbRfReset => self.enter(Stage::BbTables, &[]),
                        Stage::MacBands => self.enter(Stage::HciStart, HCI_START),
                        _ => self.enter(Stage::FwLog, &[]),
                    }
                }
                Stage::OfldCfg => {
                    if !self.send(m, dma, now_us, &h2c::ofld_cfg_packet(self.h2c_seq))? {
                        return Ok(Step::More { wait_us: RING_POLL_US });
                    }
                    self.enter(Stage::BbRfReset, DISABLE_BB_RF);
                }
                Stage::BbTables | Stage::RfTables => {
                    match self.phy.advance(m, store, now_us).map_err(|e| Error::Step(self.stage, e))? {
                        PhyStep::More { wait_us } => {
                            self.track_phy();
                            return Ok(Step::More { wait_us });
                        }
                        PhyStep::SendRfH2c { path } => {
                            self.track_phy();
                            let mut buf = [0u8; h2c::HEADER_BYTES + 4 * phy::H2C_RF_PAGE_WORDS];
                            let mut full = false;
                            for (page, words) in store.rf_pages() {
                                if page < self.sent_in_stage { continue; }
                                let n = phy::rf_reg_h2c_packet(path, page, words, self.h2c_seq, &mut buf);
                                if !self.send(m, dma, now_us, &buf[..n])? { full = true; break; }
                                self.sent_in_stage = page + 1;
                                self.report.rf_pages_sent += 1;
                            }
                            if full { return Ok(Step::More { wait_us: RING_POLL_US }); }
                            self.sent_in_stage = 0;
                            self.phy.rf_h2c_sent(store);
                        }
                        PhyStep::Done => self.enter(Stage::DmInit, &[]),
                    }
                    if self.stage != Stage::DmInit { self.track_phy(); }
                }
                Stage::DmInit => {
                    match self.dm.advance(m, now_us).map_err(|e| Error::Step(Stage::DmInit, e))? {
                        DmStep::More { wait_us } => return Ok(Step::More { wait_us }),
                        // rtw89_phy_init_rf_nctl, in its Linux place.
                        DmStep::Gate(Part::Nctl) => {
                            match self.nctl.advance(m, store, now_us).map_err(|e| Error::Step(Stage::DmInit, e))? {
                                Progress::More { wait_us } => return Ok(Step::More { wait_us }),
                                Progress::Done => {}
                            }
                            self.report.nctl_poll_timeout = self.nctl.poll_timeout;
                            self.dm.pass(Part::Nctl);
                        }
                        // rtw89_chip_rfk_init: NOT IMPLEMENTED (R5c). The
                        // calls after it do not read what it leaves.
                        DmStep::Gate(Part::RfkInit) => {
                            self.report.rfk_init_missing = true;
                            self.dm.pass(Part::RfkInit);
                        }
                        // rtw89_chip_cfg_txrx_path: NOT IMPLEMENTED (R5d).
                        DmStep::Gate(_) | DmStep::Done => return Ok(Step::DmInitPending),
                    }
                }
                Stage::FwLog => {
                    if !self.send(m, dma, now_us, &h2c::fw_log_packet(self.cfg.fw_log, self.h2c_seq))? {
                        return Ok(Step::More { wait_us: RING_POLL_US });
                    }
                    self.enter(Stage::BaCam, &[]);
                }
                Stage::BaCam => {
                    while self.sent_in_stage < h2c::BACAM_DYNAMIC_NUM {
                        let p = h2c::ba_cam_dynamic_packet(self.sent_in_stage, self.h2c_seq);
                        if !self.send(m, dma, now_us, &p)? { return Ok(Step::More { wait_us: RING_POLL_US }); }
                        self.sent_in_stage += 1;
                    }
                    self.enter(Stage::Running, &[]);
                }
                Stage::Running => return Ok(Step::Done),
            }
        }
    }

    /// `BbTables` until the BB reset is through, `RfTables` after.
    fn track_phy(&mut self) {
        self.stage = match self.phy.stage {
            phy::Stage::Bb | phy::Stage::TxpwrUnit | phy::Stage::BbGain | phy::Stage::BbReset => Stage::BbTables,
            _ => Stage::RfTables,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_values() {
        // Default RTS threshold (off): 88 >> 5 = 2, min(4080 >> 4, 255) = 255.
        assert_eq!(rts_thresholds(None), (2, 255));
        // A set threshold: time 255, length / 16 capped at 255.
        assert_eq!(rts_thresholds(Some(2347)), (255, 146));
        assert_eq!(rts_thresholds(Some(100_000)), (255, 255));
        assert_eq!(PPDU_STAT_ON, 0x2b);
        assert_eq!(IND_INTRS, 0x2300_0000);
        assert_eq!(HALT_C2H_INTRS, 0x0060_0000);
        assert_eq!(DMA_INTRS, 0x001e_0007);
        assert_eq!(HIMR1_INTRS, 0x4);
    }
}
