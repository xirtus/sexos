// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A simulated RTL8852C for the host tests: a register file with the few
//! behaviours the driver depends on (power-ready bits, the self-clearing
//! MAC-on request, the XTAL SI side channel, the self-clearing CAM resets and
//! init-done bits of the MAC init, the RF registers behind the serial
//! interface: masked writes and reads, the RF calibrations' "done" bits and
//! result registers), and the running firmware's side of the host interface:
//! acks (C2H packets on RXQ) for the host commands that ask for them, the
//! capability report over the H2C/C2H registers. Grows with each driver stage.
#![allow(dead_code)]
use sex_wifi_rtw::regs as r;
use sex_wifi_rtw::init_regs as ir;
use sex_wifi_rtw::Mmio;
use sex_wifi_rtw::pcie::{self, Dma};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// The leased DMA region, shared between the driver (as `Dma`) and the chip model.
#[derive(Clone)]
pub struct Memory(pub Rc<RefCell<Vec<u8>>>);

impl Memory {
    pub fn new(bytes: usize) -> Self { Self(Rc::new(RefCell::new(vec![0; bytes]))) }
}

impl Dma for Memory {
    fn write(&mut self, offset: u64, bytes: &[u8]) {
        self.0.borrow_mut()[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
    }
    fn read(&mut self, offset: u64, out: &mut [u8]) {
        out.copy_from_slice(&self.0.borrow()[offset as usize..offset as usize + out.len()]);
    }
}

/// Bus address the simulated region is mapped at (above 4 GiB, to exercise
/// the high address bits).
pub const BUS_BASE: u64 = 0x1_2340_0000;

pub struct SimChip {
    pub regs: BTreeMap<u32, u32>,
    pub xtal: [u8; 256],
    /// Every write, in order: (offset, value, width in bytes).
    pub writes: Vec<(u32, u32, u8)>,
    /// The system power rail comes up (RDY_SYSPWR). False models a dead card.
    pub rail_ok: bool,
    /// Reads of SYS_PW_CTRL before a MAC-on request clears itself.
    pub onmac_reads: u32,
    onmac_left: Option<u32>,
    /// Reads of WLAN_XTAL_SI_CTRL before the analog block answers; None = never.
    pub xtal_reads: Option<u32>,
    xtal_left: u32,
    /// DMA memory the chip reads BDs and buffers from (set by `attach`).
    pub mem: Option<Memory>,
    /// Firmware-command packets the chip took from CH12: (descriptor word 0, payload).
    pub fwcmds: Vec<(u32, Vec<u8>)>,
    /// TX DMA engine stalls (models a stuck DMA: the busy bits never clear).
    pub dma_stuck: bool,
    /// Busy registers that read back a fixed value (models one channel stuck).
    pub busy: BTreeMap<u32, u32>,
    /// CH12 takes only this many more packets, then stops consuming; None = no limit.
    pub ch12_budget: Option<u32>,
    /// The chip's own address space behind the indirect window.
    pub cpu_mem: BTreeMap<u32, u32>,
    pub rom: Rom,
    /// Require HCI_FUNC_EN for DMA (true once a test goes through the full boot).
    pub rom_strict: bool,
    pub efuse: Efuse,
    /// RF writes taken through SWSI: (path, address, 20-bit value).
    pub swsi: Vec<(u8, u8, u32)>,
    /// Status reads that report SWSI busy after each SWSI write.
    pub swsi_busy_reads: u32,
    swsi_left: u32,
    /// The RF registers of path A and B (20 bits each), as SWSI writes
    /// (masked or full) leave them.
    pub rf: [[u32; 256]; 2],
    /// Every SWSI operation, in order: (is a read, path, address, mask, value).
    /// A full write has mask 0xfffff; a read logs the register's value.
    pub rf_log: Vec<(bool, u8, u8, u32, u32)>,
    /// Status reads before a SWSI read reports its data; None = never.
    pub swsi_read_reads: Option<u32>,
    swsi_read: Option<(u32, u32)>,
    /// The RC calibration: the code each path reports (RF 0x1b bits 14:10)
    /// once triggered (0x00240 written to RF 0x1b), with "done" (RF 0x1c
    /// bit 3). None: the calibration never answers.
    pub rck_code: Option<[u8; 2]>,
    /// The RX DC calibration reports done (RF 0x93 bit 5) while its
    /// trigger (RF 0x92 bit 0) is high.
    pub rx_dck_ok: bool,
    /// RX DCK table entries: (path, gain entry in RF 0x00 bits 14:10) ->
    /// the (I, Q) values RF 0x92 / 0x93 show in bits 15:9.
    pub rx_dck_tia: BTreeMap<(u8, u8), (u8, u8)>,
    /// The DAC calibration's MSBK values per path, I/Q, entry: read in
    /// bits 31:24 of BB 0xc05c / 0xc080 (path A) and 0xc15c / 0xc180
    /// (path B), for the entry selected in bits 4:1 of BB 0xc000 / 0xc020 /
    /// 0xc100 / 0xc120.
    pub dack_msbk: Option<[[[u8; 16]; 2]; 2]>,
    /// Public flow-control pages the chip's accounting comes up short by
    /// (0 = group 0 used + group 1 used + available adds up to the public max).
    pub hfc_lost_pages: u32,
    /// The running firmware answers host commands with the acks they ask
    /// for (C2H packets on RXQ).
    pub fw_acks: bool,
    /// Return code of the done ack for a command (class, function); 0 when
    /// not listed.
    pub h2c_reject: BTreeMap<(u8, u8), u8>,
    /// Acks delivered, and acks lost because RXQ was full.
    pub c2h_sent: u32,
    pub c2h_dropped: u32,
    /// The firmware's capability report (the four C2H data registers);
    /// None: the firmware never answers a register message.
    pub phycap: Option<[u32; 4]>,
    /// The IQK engine (NCTL) reports every one-shot done: its report byte
    /// (BB 0xbff8, bits 7:0) reads 0x55.
    pub nctl_ok: bool,
    /// NCTL commands started (writes to BB 0x8000, R_NCTL_CFG).
    pub nctl_cmds: Vec<u32>,
    /// NCTL commands the engine never reports done for (0xbff8 stays off
    /// 0x55 while one of them is the last command), even with `nctl_ok`.
    pub nctl_never: Vec<u32>,
    /// The DPK report engine (`R_RPT_COM`, `R_RPT_PER`); None: they read
    /// as plain registers (0 unless written).
    pub dpk: Option<DpkSim>,
    /// The firmware never clears the H2C register trigger.
    pub h2creg_stuck: bool,
    /// Register messages taken: the four H2C data registers.
    pub h2creg: Vec<[u32; 4]>,
    /// The firmware's scan offload (packet offload, channel lists, start /
    /// stop, the scan events and the frames heard).
    pub scan: ScanSim,
}

/// One beacon the simulated air carries on a channel: delivered as an
/// 802.11 frame (long descriptor, management) and then its PPDU status
/// report (PHY status header only) when the firmware enters the channel.
#[derive(Clone, Debug)]
pub struct AirFrame {
    /// enum rtw89_band and the primary channel it is heard on.
    pub band: u8,
    pub ch: u8,
    pub frame: Vec<u8>,
    /// Raw RSSI of path A and B in the report; None: no report follows.
    pub rssi: Option<(u8, u8)>,
    /// PPDU counter, data rate and bandwidth of descriptor and report.
    pub ppdu_cnt: u8,
    pub data_rate: u16,
}

/// What the simulated firmware does with scan commands. The default model
/// answers every packet offload with its length, acks the commands (through
/// `fw_acks`) and, when `autorun`, walks the channel list of the last list
/// command on start: per channel an "enter" event, the `air` frames for it,
/// a "leave" event; then "end of scan". A stop command answers with "end of
/// scan". (Model choices, not firmware measurements: the event order and
/// that a delete is answered with the template's length.)
#[derive(Clone, Debug, Default)]
pub struct ScanSim {
    pub autorun: bool,
    /// Templates the firmware holds: id -> bytes.
    pub templates: BTreeMap<u8, Vec<u8>>,
    /// Every packet offload command: (id, op, length field, bytes after the word).
    pub pkt_cmds: Vec<(u8, u8, u16, Vec<u8>)>,
    /// Answer the next this many packet offload adds with length 0 (refused).
    pub refuse_adds: u32,
    /// Never answer packet offload commands.
    pub pkt_silent: bool,
    /// Each list command's payload.
    pub lists: Vec<Vec<u8>>,
    /// Each scan offload command's payload.
    pub starts: Vec<Vec<u8>>,
    pub air: Vec<AirFrame>,
    /// Status of the end-of-scan event (1 = success).
    pub end_status: u8,
    /// Do not answer a stop with an end-of-scan event.
    pub stop_silent: bool,
}

/// What the KIP reports during DPK. `R_RPT_COM` (BB 0x80fc) shows, by the
/// report select in `R_KIP_RPT1` (BB 0x80d4 bits 21:16):
/// - 0x00: the digital gain (27:16), correlation value (15:8) and index
///   (7:0);
/// - 0x09: the sync DC, I in 27:16 and Q in 11:0 (12-bit signed);
/// - 0x08: the RX BB gain (5:0);
/// - 0x06: with `R_DPK_CFG2` bit 14 set, the gain loss index (7:4) of the
///   latest D_GAIN_LOSS one-shot (`gl[n]`, the last entry repeating);
///   else the PA scan sample `R_DPK_CFG3` byte 3 selects (0x00: `pas[0]`,
///   0x1f: `pas[1]`), I in 31:16 and Q in 15:0;
/// - 0x0f: the sync error bit (30) of the latest D_MDPK_IDL one-shot
///   (`synerr[n]`, the last entry repeating).
/// `R_RPT_PER` (BB 0x81fc + path * 0x100) bits 31:29 read `kset`.
#[derive(Clone, Debug, Default)]
pub struct DpkSim {
    pub corr_idx: u8,
    pub corr_val: u8,
    pub dc_i: u16,
    pub dc_q: u16,
    pub dgain: u16,
    pub rxbb: u8,
    pub gl: Vec<u8>,
    pub pas: [(u16, u16); 2],
    pub synerr: Vec<bool>,
    pub kset: u8,
    /// D_GAIN_LOSS and D_MDPK_IDL one-shots seen (both paths).
    pub gl_shots: usize,
    pub idl_shots: usize,
}

impl DpkSim {
    /// A KIP whose sync passes, digital gain in range, gain loss `gl`,
    /// a flat PA scan, sync errors `synerr`, k set 1 (reported as 2).
    pub fn good(gl: Vec<u8>, synerr: Vec<bool>) -> Self {
        Self { corr_idx: 0x10, corr_val: 0xc8, dc_i: 0xff6, dc_q: 0x00c, dgain: 0x5a0, rxbb: 0x12, gl, pas: [(0x100, 0x80), (0x100, 0x80)],
            synerr, kset: 2, gl_shots: 0, idl_shots: 0 }
    }

    fn pick<T: Copy + Default>(v: &[T], n: usize) -> T {
        if v.is_empty() { T::default() } else { v[(n.max(1) - 1).min(v.len() - 1)] }
    }
}

/// The two efuses. The main one ("DDV", 2048 cells behind EFUSE_CTRL's 11
/// address bits) answers only while the efuse power cut is open (EV2EF B14
/// and B15 set, EB2CORE clear); the DAV one sits behind the analog block's
/// registers 0x62/0x63/0x7a.
pub struct Efuse {
    pub ddv: Vec<u8>,
    pub dav: Vec<u8>,
    /// SYS_WL_EFUSE_CTRL reports the autoload done.
    pub autoload: bool,
    /// EFUSE_CTRL reads before a byte is ready.
    pub ddv_reads: u32,
    /// The next this many DDV requests never complete.
    pub ddv_drop: u32,
    /// DDV requests made, and those made with the power cut closed.
    pub ddv_requests: u32,
    pub ddv_unpowered: u32,
    ddv_pending: Option<(u32, u32)>,
    /// Ready-bit polls (reads of register 0x63) before a DAV byte is ready.
    pub dav_reads: u32,
    /// The next this many DAV requests never complete.
    pub dav_drop: u32,
    pub dav_requests: u32,
    dav_pending: Option<(u32, u32)>,
}

impl Efuse {
    fn new() -> Self {
        Self { ddv: vec![0xff; 2048], dav: vec![0xff; 2048], autoload: true, ddv_reads: 1, ddv_drop: 0,
            ddv_requests: 0, ddv_unpowered: 0, ddv_pending: None, dav_reads: 2, dav_drop: 0, dav_requests: 0,
            dav_pending: None }
    }
}

/// The boot ROM's side of the firmware download.
#[derive(Default)]
pub struct Rom {
    pub running: bool,
    /// Bytes of sections the header announced.
    pub expect: usize,
    pub got: Vec<u8>,
    pub header: Vec<u8>,
    pub starts: u32,
    /// Reject this many download attempts with this status before accepting.
    pub reject: Option<(u32, u32)>,
    /// Never open the H2C path (dead CPU).
    pub mute: bool,
    /// Packets dropped because flow control or the DLE was not set up.
    pub dropped: u32,
}

impl SimChip {
    pub fn new() -> Self {
        let mut regs = BTreeMap::new();
        // Card as firmware leaves it: MAC off, PCIe strap, A-cut.
        regs.insert(r::SYS_PW_CTRL, r::APDM_HPDN | r::APFM_SWLPS | r::AFSM_PCIE_SUS_EN);
        regs.insert(r::SYS_STATUS1, 2 << r::PAD_HCI_SEL_SHIFT);
        regs.insert(r::SYS_CFG1, 0);
        regs.insert(r::SYS_ISO_CTRL, r::PWC_EV2EF_B14 | r::PWC_EV2EF_B15);
        regs.insert(r::SYS_ISO_CTRL_EXTEND, r::CMAC1_FEN);
        regs.insert(r::AFE_CTRL1, 0x1f);
        Self { regs, xtal: [0; 256], writes: Vec::new(), rail_ok: true, onmac_reads: 2, onmac_left: None,
            xtal_reads: Some(1), xtal_left: 0, mem: None, fwcmds: Vec::new(), dma_stuck: false,
            busy: BTreeMap::new(), ch12_budget: None,
            cpu_mem: BTreeMap::new(), rom: Rom::default(), rom_strict: false, efuse: Efuse::new(),
            swsi: Vec::new(), swsi_busy_reads: 0, swsi_left: 0, rf: [[0; 256]; 2], rf_log: Vec::new(),
            swsi_read_reads: Some(0), swsi_read: None, rck_code: None, rx_dck_ok: false, rx_dck_tia: BTreeMap::new(),
            dack_msbk: None, hfc_lost_pages: 0, fw_acks: false, h2c_reject: BTreeMap::new(), c2h_sent: 0,
            c2h_dropped: 0, phycap: None, h2creg_stuck: false, h2creg: Vec::new(), nctl_ok: false, nctl_cmds: Vec::new(),
            nctl_never: Vec::new(), dpk: None, scan: ScanSim { end_status: 1, ..ScanSim::default() } }
    }

    /// A chip whose RF calibrations answer: DRCK done with code 0x15, the
    /// ADC DC calibrations done with results, the DAC calibrations done
    /// with bias/DC values and a recognisable MSBK pattern
    /// (`SimChip::msbk`), the RC calibration with codes 0x15 / 0x0a, the
    /// RX DCK done.
    pub fn rfk_ready(&mut self) {
        let bb = 0x1_0000;
        self.regs.insert(bb + 0xc0c8, 1 << 3 | 0x15 << 15);
        self.regs.insert(bb + 0xc0fc, 0x155 << 10 | 0x0ab);
        self.regs.insert(bb + 0xc1fc, 0x2aa << 10 | 0x155);
        for (i, base) in [0xc000u32, 0xc100].into_iter().enumerate() {
            let i = i as u32;
            self.regs.insert(bb + base + 0x40, 1 << 31);
            self.regs.insert(bb + base + 0x64, 1 << 31);
            self.regs.insert(bb + base + 0x5c, 1 << 2);
            self.regs.insert(bb + base + 0x80, 1 << 2);
            self.regs.insert(bb + base + 0x48, (0x101 + i) << 2);
            self.regs.insert(bb + base + 0x6c, (0x111 + i) << 2);
            self.regs.insert(bb + base + 0x60, (0x61 + i) << 24);
            self.regs.insert(bb + base + 0x84, (0x71 + i) << 24);
        }
        let mut msbk = [[[0u8; 16]; 2]; 2];
        for p in 0..2 { for iq in 0..2 { for i in 0..16 { msbk[p][iq][i] = Self::msbk(p, iq, i); } } }
        self.dack_msbk = Some(msbk);
        self.rck_code = Some([0x15, 0x0a]);
        self.rx_dck_ok = true;
        self.nctl_ok = true;
    }

    /// The MSBK pattern of `rfk_ready`.
    pub fn msbk(path: usize, iq: usize, entry: usize) -> u8 { (0x10 * (2 * path + iq + 1) + entry) as u8 }

    pub fn attach(&mut self, mem: Memory) { self.mem = Some(mem); }

    /// The efuse power cut is open (what the DDV read path sets up).
    pub fn efuse_powered(&self) -> bool {
        let iso = self.reg(r::SYS_ISO_CTRL);
        iso & (r::PWC_EV2EF_B14 | r::PWC_EV2EF_B15) == r::PWC_EV2EF_B14 | r::PWC_EV2EF_B15 && iso & r::ISO_EB2CORE == 0
    }

    /// A DAV read starts when the mode select of register 0x63 drops from 1 to 0.
    fn dav_write(&mut self, offset: u8, before: u8, mask: u8) {
        use sex_wifi_rtw::regs::xtal;
        if offset != xtal::EF_CTRL || mask & xtal::EF_MODE_SEL == 0 { return; }
        let now = self.xtal[offset as usize];
        if before & xtal::EF_MODE_SEL == 0x40 && now & xtal::EF_MODE_SEL == 0 {
            let addr = ((now & xtal::EF_HIGH_ADDR) as u32) << 8 | self.xtal[xtal::EF_LOW_ADDR as usize] as u32;
            self.efuse.dav_requests += 1;
            let left = if self.efuse.dav_drop > 0 { self.efuse.dav_drop -= 1; u32::MAX } else { self.efuse.dav_reads };
            self.efuse.dav_pending = Some((addr, left));
        }
    }

    fn dav_poll(&mut self, offset: u8) {
        use sex_wifi_rtw::regs::xtal;
        if offset != xtal::EF_CTRL { return; }
        if let Some((addr, left)) = self.efuse.dav_pending {
            if left == 0 {
                self.xtal[xtal::EF_CTRL as usize] |= xtal::EF_RDY;
                self.xtal[xtal::EF_READ_VAL as usize] = self.efuse.dav[addr as usize];
                self.efuse.dav_pending = None;
            } else if left != u32::MAX {
                self.efuse.dav_pending = Some((addr, left - 1));
            }
        }
    }

    fn hci_running(&self) -> bool {
        let c = self.reg(pcie::HAXI_INIT_CFG1);
        c & pcie::STOP_AXI_MST == 0 && c & pcie::TXHCI_EN != 0
    }

    fn set_status(&mut self, st: u32) {
        let v = self.reg(r::WCPU_FW_CTRL) & !r::FWDL_STS_MASK;
        self.regs.insert(r::WCPU_FW_CTRL, v | st << r::FWDL_STS_SHIFT);
    }

    /// What the boot ROM does with one firmware-command packet.
    fn rom_take(&mut self, w0: u32, payload: &[u8]) {
        if !self.rom.running { return; }
        let h2c_ok = self.reg(r::HCI_FC_CTRL) & r::HCI_FC_CH12_EN != 0 && self.reg(r::PLE_QTA_CFG + 12) & 0xfff != 0;
        if !h2c_ok { self.rom.dropped += 1; return; }
        let kind = w0 >> 24;
        let ctrl = self.reg(r::WCPU_FW_CTRL);
        if kind == 13 && ctrl & r::FWDL_PATH_RDY == 0 {
            let w = |i: usize| u32::from_le_bytes(payload[8 + i * 4..12 + i * 4].try_into().unwrap());
            let h0 = u32::from_le_bytes(payload[..4].try_into().unwrap());
            assert_eq!(h0 & 0xffff, 1 | 3 << 2, "FWDL header command");
            assert_eq!(u32::from_le_bytes(payload[4..8].try_into().unwrap()) as usize, payload.len(), "command length");
            let count = ((w(6) >> 8) & 0xff) as usize;
            assert_eq!(w(7) & 0xffff, 2020, "packet size written into the header");
            self.rom.expect = (0..count).map(|i| {
                let s1 = w(8 + i * 4 + 1);
                (s1 & 0xff_ffff) as usize + if s1 & (1 << 28) != 0 { 8 } else { 0 }
            }).sum();
            self.rom.header = payload[8..].to_vec();
            self.rom.got.clear();
            self.regs.insert(r::WCPU_FW_CTRL, ctrl | r::FWDL_PATH_RDY);
            self.set_status(1);
        } else if kind == 14 && ctrl & r::FWDL_PATH_RDY != 0 {
            assert!(payload.len() <= 2020);
            self.rom.got.extend_from_slice(payload);
            if self.rom.got.len() >= self.rom.expect {
                match self.rom.reject {
                    Some((n, st)) if self.rom.starts <= n => self.set_status(st),
                    _ => self.set_status(7),
                }
            }
        }
    }

    fn ring_base(&self, desa: u32) -> u64 {
        ((self.reg(desa + 4) as u64) << 32 | self.reg(desa) as u64) - BUS_BASE
    }

    fn ring_len(&self, num: u32) -> u16 { (self.reg(num & !3) >> ((num & 2) * 8)) as u16 }

    /// The chip takes every CH12 BD up to the host index.
    fn run_ch12(&mut self) {
        let t = pcie::TX_REGS[pcie::CH12];
        if !self.hci_running() || self.reg(pcie::HAXI_DMA_STOP1) & pcie::STOP_CH12 != 0 { return; }
        if self.reg(r::HCI_FUNC_EN) & r::HCI_TXDMA_EN == 0 && self.rom_strict { return; }
        let Some(mem) = self.mem.clone() else { return };
        let idx = self.reg(t.idx);
        let host = (idx & 0xfff) as u16;
        let mut hw = ((idx >> 16) & 0xfff) as u16;
        if host == hw { return; }
        let len = self.ring_len(t.num);
        let base = self.ring_base(t.desa);
        let m = mem.0.borrow();
        let before = self.fwcmds.len();
        while hw != host {
            if let Some(n) = self.ch12_budget.as_mut() { if *n == 0 { break; } *n -= 1; }
            let b = &m[(base + hw as u64 * 8) as usize..][..8];
            let n = u16::from_le_bytes([b[0], b[1]]) as usize;
            let opt = u16::from_le_bytes([b[2], b[3]]);
            assert!(opt & (1 << 14) != 0, "fw command BD without last-segment flag");
            let bus = ((opt as u64 >> 6) & 0xff) << 32 | u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as u64;
            let buf = &m[(bus - BUS_BASE) as usize..][..n];
            let w0 = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            assert_eq!((w0 & 0x3fff) as usize, n - 16, "descriptor length matches BD length");
            self.fwcmds.push((w0, buf[16..].to_vec()));
            hw = (hw + 1) % len;
        }
        drop(m);
        self.regs.insert(t.idx, (hw as u32) << 16 | host as u32);
        for i in before..self.fwcmds.len() {
            let (w0, p) = self.fwcmds[i].clone();
            self.rom_take(w0, &p);
            self.fw_take(w0, &p);
        }
    }

    /// The firmware reported "init ready".
    pub fn fw_ready(&self) -> bool { (self.reg(r::WCPU_FW_CTRL) & r::FWDL_STS_MASK) >> r::FWDL_STS_SHIFT == 7 }

    /// What the running firmware does with one host command: the acks its
    /// header asks for, receive ack first.
    fn fw_take(&mut self, w0: u32, payload: &[u8]) {
        use sex_wifi_rtw::c2h::{self, Acked};
        if !self.fw_acks || !self.fw_ready() || w0 >> 24 != 13 || payload.len() < 8 { return; }
        let (hdr, _) = sex_wifi_rtw::h2c::Header::decode(payload[..8].try_into().unwrap());
        let cmd = Acked { cat: hdr.cat, class: hdr.class, func: hdr.func, seq: hdr.seq };
        if hdr.rec_ack { self.deliver_c2h(&c2h::rec_ack_packet(cmd)); }
        if hdr.done_ack {
            let ret = self.h2c_reject.get(&(hdr.class, hdr.func)).copied().unwrap_or(0);
            self.deliver_c2h(&c2h::done_ack_packet(cmd, ret));
        }
        if hdr.cat == 1 && hdr.class == 0x9 { self.scan_take(hdr.func, &payload[8..]); }
    }

    /// The firmware's side of the scan offload commands.
    fn scan_take(&mut self, func: u8, p: &[u8]) {
        use sex_wifi_rtw::scan::{self, PktOfldRsp, Reason, ScanNotify};
        match func {
            0x1 => {
                let w = u32::from_le_bytes(p[..4].try_into().unwrap());
                let (id, op, len) = ((w & 0xff) as u8, ((w >> 8) & 7) as u8, (w >> 16) as u16);
                self.scan.pkt_cmds.push((id, op, len, p[4..].to_vec()));
                if self.scan.pkt_silent { return; }
                let rlen = if op == 0 {
                    if self.scan.refuse_adds > 0 { self.scan.refuse_adds -= 1; 0 } else {
                        self.scan.templates.insert(id, p[4..].to_vec());
                        len
                    }
                } else {
                    self.scan.templates.remove(&id).map(|t| t.len() as u16).unwrap_or(1)
                };
                self.deliver_c2h(&scan::pkt_ofld_rsp_c2h(&PktOfldRsp { id, op, len: rlen }));
            }
            0x16 => self.scan.lists.push(p.to_vec()),
            0x17 => {
                self.scan.starts.push(p.to_vec());
                let w0 = u32::from_le_bytes(p[..4].try_into().unwrap());
                let enable = (w0 >> 20) & 3 != 0;
                let note = |reason, ch: u8, band: u8, status| ScanNotify { pri_ch: ch, reason, status, period: 0, tx_fail: 0,
                    air_density: 0, band, mac_idx: 0 };
                if !enable {
                    if !self.scan.stop_silent {
                        let st = self.scan.end_status;
                        self.deliver_c2h(&scan::scan_notify_c2h(&note(Reason::EndScan, 0, 0, st)));
                    }
                    return;
                }
                if !self.scan.autorun { return; }
                let list = self.scan.lists.last().cloned().unwrap_or_default();
                let n = list[0] as usize;
                for i in 0..n {
                    let e = &list[4 + i * 28..4 + (i + 1) * 28];
                    let w0 = u32::from_le_bytes(e[..4].try_into().unwrap());
                    let w1 = u32::from_le_bytes(e[4..8].try_into().unwrap());
                    let (pri, band) = ((w0 >> 24) as u8, ((w1 >> 14) & 3) as u8);
                    self.deliver_c2h(&scan::scan_notify_c2h(&note(Reason::EnterCh, pri, band, 0)));
                    for f in self.scan.air.clone() {
                        if f.band == band && f.ch == pri { self.deliver_air(&f); }
                    }
                    self.deliver_c2h(&scan::scan_notify_c2h(&note(Reason::LeaveCh, pri, band, 0)));
                }
                let st = self.scan.end_status;
                self.deliver_c2h(&scan::scan_notify_c2h(&note(Reason::EndScan, 0, 0, st)));
            }
            _ => {}
        }
    }

    /// An 802.11 frame behind a long RX descriptor (management), then its
    /// PPDU status report behind a short one.
    pub fn deliver_air(&mut self, f: &AirFrame) -> bool {
        let w1 = (f.ppdu_cnt as u32 & 7) << 4 | (f.data_rate as u32 & 0x1ff) << 16;
        let mut d = [0u8; 32];
        d[..4].copy_from_slice(&(f.frame.len() as u32 | 1 << 31).to_le_bytes());
        d[4..8].copy_from_slice(&w1.to_le_bytes());
        let mut b = d.to_vec();
        b.extend_from_slice(&f.frame);
        let ok = self.deliver(pcie::RXQ, true, true, &b);
        let Some((a, bb)) = f.rssi else { return ok };
        let avg = ((a as u32 + bb as u32) / 2) & 0xff;
        let hw0: u32 = 11 | 1 << 7 | 1 << 8 | avg << 24;
        let hw1: u32 = a as u32 | (bb as u32) << 8;
        let mut r = [0u8; 16];
        r[..4].copy_from_slice(&(8u32 | 1 << 24).to_le_bytes());
        r[4..8].copy_from_slice(&w1.to_le_bytes());
        let mut b = r.to_vec();
        b.extend_from_slice(&hw0.to_le_bytes());
        b.extend_from_slice(&hw1.to_le_bytes());
        ok && self.deliver(pcie::RXQ, true, true, &b)
    }

    /// A short RX descriptor (16 bytes): packet length in word 0 bits 13:0,
    /// packet type in bits 27:24.
    pub fn rx_desc(pkt_type: u8, len: usize) -> [u8; 16] {
        let mut d = [0u8; 16];
        d[..4].copy_from_slice(&(len as u32 | (pkt_type as u32) << 24).to_le_bytes());
        d
    }

    /// One whole packet of this type into RX queue `q`, behind a short
    /// descriptor. False when the ring is full.
    pub fn deliver_packet(&mut self, q: usize, pkt_type: u8, payload: &[u8]) -> bool {
        let mut b = Self::rx_desc(pkt_type, payload.len()).to_vec();
        b.extend_from_slice(payload);
        self.deliver(q, true, true, &b)
    }

    /// A firmware event (packet type 10) into RXQ.
    pub fn deliver_c2h(&mut self, c2h: &[u8]) -> bool {
        let ok = self.deliver_packet(pcie::RXQ, 10, c2h);
        if ok { self.c2h_sent += 1; } else { self.c2h_dropped += 1; }
        ok
    }

    /// The firmware log event (MAC / INFO / C2H_LOG) with this text.
    pub fn deliver_log(&mut self, text: &[u8]) -> bool {
        let mut b = sex_wifi_rtw::c2h::Header { category: 1, class: 0, func: 2, len: (8 + text.len()) as u16 }.encode().to_vec();
        b.extend_from_slice(text);
        self.deliver_c2h(&b)
    }

    /// The chip writes one packet into RX queue `q` (info word + bytes), if the
    /// host has left it a buffer. Returns false when the ring is full.
    pub fn deliver(&mut self, q: usize, first: bool, last: bool, bytes: &[u8]) -> bool {
        let x = pcie::RX_REGS[q];
        let len = self.ring_len(x.num);
        let idx = self.reg(x.idx);
        let host = (idx & 0xfff) as u16;
        let hw = ((idx >> 16) & 0xfff) as u16;
        if (hw + 1) % len == host { return false; }
        let mem = self.mem.clone().expect("attached");
        let base = self.ring_base(x.desa);
        let mut m = mem.0.borrow_mut();
        let b = m[(base + hw as u64 * 8) as usize..][..8].to_vec();
        let size = u16::from_le_bytes([b[0], b[1]]) as usize;
        let opt = u16::from_le_bytes([b[2], b[3]]);
        let bus = ((opt as u64 >> 6) & 0xff) << 32 | u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as u64;
        assert!(bytes.len() + 4 <= size, "packet larger than the posted buffer");
        let off = (bus - BUS_BASE) as usize;
        // The write size counts the info word itself (rtw89_pci_rxbd_info).
        let info = (bytes.len() as u32 + 4) | if first { 1 << 15 } else { 0 } | if last { 1 << 14 } else { 0 } | (hw as u32) << 16;
        m[off..off + 4].copy_from_slice(&info.to_le_bytes());
        m[off + 4..off + 4 + bytes.len()].copy_from_slice(bytes);
        drop(m);
        self.regs.insert(x.idx, (((hw + 1) % len) as u32) << 16 | host as u32);
        true
    }

    pub fn reg(&self, off: u32) -> u32 { self.regs.get(&off).copied().unwrap_or(0) }

    pub fn mac_on(&self) -> bool {
        (self.reg(r::IC_PWR_STATE) & r::WLMAC_PWR_STE_MASK) >> r::WLMAC_PWR_STE_SHIFT == r::MAC_PWR_ON
    }

    fn store(&mut self, off: u32, value: u32) {
        match off {
            r::SYS_PW_CTRL => {
                let before = self.reg(off);
                let mut v = value & !r::RDY_SYSPWR; // read-only status
                if value & r::APFN_ONMAC != 0 && before & r::APFN_ONMAC == 0 { self.onmac_left = Some(self.onmac_reads); }
                v |= before & r::RDY_SYSPWR;
                self.regs.insert(off, v);
            }
            r::WLAN_XTAL_SI_CTRL if value & r::XTAL_SI_CMD_POLL != 0 => {
                let (offset, data, mask) = (value as u8, (value >> 8) as u8, (value >> 16) as u8);
                let mut value = value;
                match (value >> r::XTAL_SI_MODE_SHIFT) & 3 {
                    0 => {
                        let before = self.xtal[offset as usize];
                        self.xtal[offset as usize] = (before & !mask) | (data & mask);
                        self.dav_write(offset, before, mask);
                    }
                    1 => {
                        self.dav_poll(offset);
                        value = (value & !0xff00) | (self.xtal[offset as usize] as u32) << 8;
                    }
                    _ => {}
                }
                match self.xtal_reads {
                    Some(n) => self.xtal_left = n,
                    None => self.xtal_left = u32::MAX,
                }
                self.regs.insert(off, value);
            }
            pcie::HAXI_INIT_CFG1 => {
                // BD-RAM reset completes at once.
                self.regs.insert(off, value & !pcie::RST_BDRAM);
                self.run_ch12();
            }
            pcie::TXBD_RWPTR_CLR1 | pcie::TXBD_RWPTR_CLR2 | pcie::RXBD_RWPTR_CLR => {
                // Self-clearing: zero both halves of the indexes named.
                let regs: Vec<u32> = match off {
                    pcie::TXBD_RWPTR_CLR1 => (0..10).chain([12]).map(|c| pcie::TX_REGS[c].idx).collect(),
                    pcie::TXBD_RWPTR_CLR2 => vec![pcie::TX_REGS[10].idx, pcie::TX_REGS[11].idx],
                    _ => pcie::RX_REGS.iter().map(|x| x.idx).collect(),
                };
                for (bit, reg) in regs.into_iter().enumerate() {
                    if value & (1 << bit) != 0 { self.regs.insert(reg, 0); }
                }
            }
            o if o == pcie::TX_REGS[pcie::CH12].idx => {
                // The host index lives in the low half; the chip owns the high half.
                let hw = self.reg(o) & 0xffff_0000;
                self.regs.insert(o, hw | (value & 0xffff));
                self.run_ch12();
            }
            o if pcie::RX_REGS.iter().any(|x| x.idx == o) => {
                let hw = self.reg(o) & 0xffff_0000;
                self.regs.insert(o, hw | (value & 0xffff));
            }
            pcie::HAXI_DMA_STOP1 => { self.regs.insert(off, value); self.run_ch12(); }
            // H2C register trigger (R_AX_H2CREG_CTRL_V1 bit 0): the firmware
            // takes the four data registers, clears the trigger, and
            // answers "get feature" (function 3) with the capability report
            // in the C2H data registers and the C2H ready byte.
            0x7160 if value & 1 != 0 && self.reg(off) & 1 == 0 => {
                self.regs.insert(off, value);
                if self.fw_ready() && !self.h2creg_stuck {
                    let data = [self.reg(0x7140), self.reg(0x7144), self.reg(0x7148), self.reg(0x714c)];
                    self.h2creg.push(data);
                    self.regs.insert(off, value & !1);
                    if let (3, Some(cap)) = (data[0] & 0x7f, self.phycap) {
                        for (i, w) in cap.iter().enumerate() { self.regs.insert(0x7150 + 4 * i as u32, *w); }
                        self.regs.insert(0x7164, self.reg(0x7164) | 1);
                    }
                }
            }
            r::PLATFORM_ENABLE => {
                let before = self.reg(off);
                self.regs.insert(off, value);
                if value & r::WCPU_EN != 0 && before & r::WCPU_EN == 0 {
                    let ctrl = self.reg(r::WCPU_FW_CTRL);
                    assert!(self.reg(r::SYS_CLK_CTRL) & r::CPU_CLK_EN != 0, "CPU started without its clock");
                    if ctrl & r::WCPU_FWDL_EN != 0 {
                        self.rom.running = true;
                        self.rom.starts += 1;
                        if !self.rom.mute { self.regs.insert(r::WCPU_FW_CTRL, ctrl | r::H2C_PATH_RDY); }
                    }
                } else if value & r::WCPU_EN == 0 {
                    self.rom.running = false;
                }
            }
            r::INDIR_ACCESS => { let a = self.reg(r::FILTER_MODEL_ADDR); self.cpu_mem.insert(a, value); }
            r::EFUSE_CTRL => {
                assert_eq!(value & !r::EF_ADDR_MASK, 0, "a DDV request carries only the address");
                let addr = (value & r::EF_ADDR_MASK) >> r::EF_ADDR_SHIFT;
                self.efuse.ddv_requests += 1;
                let left = if !self.efuse_powered() {
                    self.efuse.ddv_unpowered += 1;
                    u32::MAX
                } else if self.efuse.ddv_drop > 0 {
                    self.efuse.ddv_drop -= 1;
                    u32::MAX
                } else {
                    self.efuse.ddv_reads
                };
                self.efuse.ddv_pending = Some((addr, left));
                self.regs.insert(off, value);
            }
            // CAM resets complete at once: the address-CAM clear bit and the
            // BA CAM reset field read back as 0.
            ir::ADDR_CAM_CTRL => { self.regs.insert(off, value & !ir::ADDR_CAM_CLR); }
            ir::RESPBA_CAM_CTRL => { self.regs.insert(off, value & !ir::BACAM_RST_MASK); }
            // SWSI data word (BB window + 0x370): the serial RF write.
            // With bit 31 only the bits of the bit-mask register (+0x374) change.
            0x1_0370 => {
                let (path, addr, data) = (((value >> 28) & 7) as u8, (value >> 20) as u8, value & 0xfffff);
                self.swsi.push((path, addr, data));
                let mask = if value >> 31 != 0 { self.reg(0x1_0374) & 0xfffff } else { 0xfffff };
                self.rf_log.push((false, path, addr, mask, data));
                if let Some(regs) = self.rf.get_mut(path as usize) {
                    regs[addr as usize] = (regs[addr as usize] & !mask) | (data & mask);
                    // RC calibration: the trigger word brings the code and "done".
                    if addr == 0x1b && mask == 0xfffff && data == 0x240 {
                        if let Some(code) = self.rck_code {
                            regs[0x1b] = (regs[0x1b] & !(0x1f << 10)) | (code[path as usize] as u32 & 0x1f) << 10;
                            regs[0x1c] |= 1 << 3;
                        }
                    }
                    // RX DCK: "done" follows the trigger level.
                    if addr == 0x92 && mask & 1 != 0 {
                        if data & 1 != 0 && self.rx_dck_ok { regs[0x93] |= 1 << 5; } else if data & 1 == 0 { regs[0x93] &= !(1 << 5); }
                    }
                }
                self.swsi_left = self.swsi_busy_reads;
                self.regs.insert(off, value);
            }
            // SWSI read address (BB window + 0x378): path 10:8, address 7:0.
            // The value shows up in the status word with "read data done".
            0x1_0378 => {
                let (path, addr) = (((value >> 8) & 7) as u8, value as u8);
                let mut v = self.rf.get(path as usize).map(|regs| regs[addr as usize]).unwrap_or(0);
                if addr == 0x92 || addr == 0x93 {
                    let gain = self.rf.get(path as usize).map(|regs| (regs[0] >> 10) & 0x1f).unwrap_or(0) as u8;
                    if let Some(&(i, q)) = self.rx_dck_tia.get(&(path, gain)) {
                        v = (v & !(0x7f << 9)) | ((if addr == 0x92 { i } else { q }) as u32 & 0x7f) << 9;
                    }
                }
                self.rf_log.push((true, path, addr, 0xfffff, v));
                self.swsi_read = Some((v, self.swsi_read_reads.unwrap_or(u32::MAX)));
                self.regs.insert(off, value);
            }
            0x1_8000 => {
                self.nctl_cmds.push(value);
                if let Some(d) = self.dpk.as_mut() {
                    match (value >> 8) & 0xff {
                        0x2c => d.gl_shots += 1,
                        0x2d => d.idl_shots += 1,
                        _ => {}
                    }
                }
                self.regs.insert(off, value);
            }
            _ => { self.regs.insert(off, value); }
        }
    }
}

impl Mmio for SimChip {
    fn read32(&mut self, off: u32) -> u32 {
        match off {
            r::SYS_PW_CTRL => {
                let mut v = self.reg(off);
                if self.rail_ok { v |= r::RDY_SYSPWR; }
                if let Some(n) = self.onmac_left {
                    if n == 0 {
                        v &= !r::APFN_ONMAC;
                        self.onmac_left = None;
                        let s = self.reg(r::IC_PWR_STATE) & !r::WLMAC_PWR_STE_MASK;
                        self.regs.insert(r::IC_PWR_STATE, s | (r::MAC_PWR_ON << r::WLMAC_PWR_STE_SHIFT));
                    } else {
                        self.onmac_left = Some(n - 1);
                    }
                }
                self.regs.insert(off, v);
                v
            }
            r::WLAN_XTAL_SI_CTRL => {
                let mut v = self.reg(off);
                if v & r::XTAL_SI_CMD_POLL != 0 {
                    if self.xtal_left == 0 { v &= !r::XTAL_SI_CMD_POLL; self.regs.insert(off, v); }
                    else if self.xtal_left != u32::MAX { self.xtal_left -= 1; }
                }
                v
            }
            pcie::HAXI_DMA_BUSY1 if self.dma_stuck => pcie::STOP_TX_ALL1,
            0x1_174c if self.swsi_left > 0 && !self.busy.contains_key(&off) => {
                self.swsi_left -= 1;
                1 << 24
            }
            o if self.busy.contains_key(&o) => self.busy[&o],
            0x1_174c => match self.swsi_read {
                Some((v, 0)) => self.reg(off) | 1 << 26 | v,
                Some((v, left)) => {
                    if left != u32::MAX { self.swsi_read = Some((v, left - 1)); }
                    self.reg(off)
                }
                None => self.reg(off),
            },
            r::INDIR_ACCESS => { let a = self.reg(r::FILTER_MODEL_ADDR); self.cpu_mem.get(&a).copied().unwrap_or(0) }
            0x1_bff8 if self.nctl_ok && !self.nctl_never.contains(&self.reg(0x1_8000)) => (self.reg(off) & !0xff) | 0x55,
            0x1_80fc if self.dpk.is_some() => {
                let d = self.dpk.as_ref().unwrap();
                let sel = (self.reg(0x1_80d4) >> 16) & 0x3f;
                match sel {
                    0x00 => (d.dgain as u32 & 0xfff) << 16 | (d.corr_val as u32) << 8 | d.corr_idx as u32,
                    0x09 => (d.dc_i as u32 & 0xfff) << 16 | (d.dc_q as u32 & 0xfff),
                    0x08 => d.rxbb as u32 & 0x3f,
                    0x06 if self.reg(0x1_80bc) & 1 << 14 != 0 => (DpkSim::pick(&d.gl, d.gl_shots) as u32 & 0xf) << 4,
                    0x06 => {
                        let (i, q) = if self.reg(0x1_80c0) >> 24 == 0x1f { d.pas[1] } else { d.pas[0] };
                        (i as u32) << 16 | q as u32
                    }
                    0x0f => (DpkSim::pick(&d.synerr, d.idl_shots) as u32) << 30,
                    _ => 0,
                }
            }
            0x1_81fc | 0x1_82fc if self.dpk.is_some() => {
                (self.reg(off) & 0x1fff_ffff) | (self.dpk.as_ref().unwrap().kset as u32 & 7) << 29
            }
            // DAC calibration read-back: the MSBK entry selected for this path and I/Q.
            0x1_c05c | 0x1_c080 | 0x1_c15c | 0x1_c180 if self.dack_msbk.is_some() => {
                let (p, iq, sel) = match off {
                    0x1_c05c => (0, 0, 0x1_c000),
                    0x1_c080 => (0, 1, 0x1_c020),
                    0x1_c15c => (1, 0, 0x1_c100),
                    _ => (1, 1, 0x1_c120),
                };
                let entry = ((self.reg(sel) >> 1) & 0xf) as usize;
                (self.reg(off) & 0x00ff_ffff) | (self.dack_msbk.unwrap()[p][iq][entry] as u32) << 24
            }
            r::EFUSE_CTRL => {
                if let Some((addr, left)) = self.efuse.ddv_pending {
                    if left == 0 {
                        let v = (self.reg(off) & !0xffff) | r::EF_RDY | self.efuse.ddv[addr as usize] as u32;
                        self.regs.insert(off, v);
                        self.efuse.ddv_pending = None;
                    } else if left != u32::MAX {
                        self.efuse.ddv_pending = Some((addr, left - 1));
                    }
                }
                self.reg(off)
            }
            // SYS_WL_EFUSE_CTRL is the upper half of this word.
            r::SYS_CLK_CTRL => {
                let auto = if self.efuse.autoload { (r::AUTOLOAD_SUS as u32) << 16 } else { 0 };
                self.reg(off) | auto
            }
            // The station scheduler reports its init done once enabled.
            ir::SS_CTRL => {
                let v = self.reg(off);
                if v & ir::SS_EN as u32 != 0 { v | ir::SS_INIT_DONE_1 } else { v }
            }
            // Nothing queued: every public page is available.
            ir::PUB_PAGE_INFO2 => (self.reg(ir::PUB_PAGE_CTRL2) & ir::PG_MASK).saturating_sub(self.hfc_lost_pages),
            r::WDE_INI_STATUS | r::PLE_INI_STATUS => {
                let f = self.reg(r::DMAC_FUNC_EN);
                let c = self.reg(r::DMAC_CLK_EN);
                let on = f & (r::DLE_WDE_EN | r::DLE_PLE_EN) == r::DLE_WDE_EN | r::DLE_PLE_EN
                    && c & (r::DLE_WDE_CLK_EN | r::DLE_PLE_CLK_EN) == r::DLE_WDE_CLK_EN | r::DLE_PLE_CLK_EN
                    && self.reg(r::PLE_PKTBUF_CFG) >> 16 != 0;
                if on { r::DLE_INI_RDY } else { 0 }
            }
            _ => self.reg(off),
        }
    }
    fn write32(&mut self, off: u32, value: u32) {
        self.writes.push((off, value, 4));
        self.store(off, value);
    }
    fn write16(&mut self, off: u32, value: u16) {
        self.writes.push((off, value as u32, 2));
        let word = off & !3;
        let shift = (off & 2) * 8;
        let v = (self.reg(word) & !(0xffff << shift)) | ((value as u32) << shift);
        self.store(word, v);
    }
    fn write8(&mut self, off: u32, value: u8) {
        self.writes.push((off, value as u32, 1));
        let word = off & !3;
        let shift = (off & 3) * 8;
        let v = (self.reg(word) & !(0xff << shift)) | ((value as u32) << shift);
        self.store(word, v);
    }
}
