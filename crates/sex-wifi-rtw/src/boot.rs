// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! From a leased, powered-off RTL8852CE to its firmware running: power-on,
//! MAC pre-setup, PCIe host interface and rings, then the firmware download
//! handshake with the chip's boot ROM (CPU stopped, started in download mode,
//! header, sections, "firmware init ready"). One bounded step per call; a
//! failed download is retried from a stopped CPU up to five times, the way
//! the chip's vendor driver does.

use crate::fw::Image;
use crate::h2c::{self, SectionPackets};
use crate::pcie::{self, Dma, FwCmdRing, Layout, TxError};
use crate::regs::{self as r, fwdl};
use crate::seq::{self, Progress, Sequence};
use crate::{mac, power, Mmio};

pub const ATTEMPTS: u8 = 5;
/// The boot ROM settles 5 ms after the last section before it reports.
pub const SETTLE_US: u32 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Power,
    MacPre,
    PciePre,
    PciePost,
    StopCpu,
    StartCpu,
    WaitH2cPath,
    Header,
    WaitFwdlPath,
    Sections,
    Settle,
    WaitReady,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A register step failed (names the step).
    Step(Stage, seq::Error),
    /// The boot ROM never opened the command (`H2C`) or download path.
    PathTimeout(Stage),
    /// The boot ROM rejected the image: checksum, signature or chip-cut mismatch.
    Rejected(u32),
    /// No "firmware init ready" in time; the last status seen.
    ReadyTimeout(u32),
    Ring(TxError),
    /// The chip stopped taking firmware-command packets (CH12 ring stayed full).
    RingStalled,
    Header(crate::fw::Error),
}

pub struct Boot<'a> {
    pub stage: Stage,
    pub attempt: u8,
    seq: Sequence,
    img: &'a Image<'a>,
    part_size: u32,
    packets: SectionPackets<'a>,
    pub ring: FwCmdRing,
    layout: Layout,
    base: u64,
    deadline: Option<u64>,
    /// The last download failure, kept while retrying.
    pub last_error: Option<Error>,
    pub packets_sent: u32,
    pub status_polls: u32,
}

/// The firmware-command channel a finished boot leaves behind: the CH12
/// ring position, and where the rings and buffers live. Every later host
/// command (`start`) goes through it.
pub struct FwChannel {
    pub ring: FwCmdRing,
    pub layout: Layout,
    pub base: u64,
}

impl<'a> Boot<'a> {
    /// Hands over the firmware-command channel; `None` until the firmware
    /// has reported ready.
    pub fn channel(&self) -> Option<FwChannel> {
        if !self.ready() { return None; }
        let ring = FwCmdRing { len: self.ring.len, wp: self.ring.wp, rp: self.ring.rp, sent: self.ring.sent };
        Some(FwChannel { ring, layout: self.layout, base: self.base })
    }

    /// `cut` from `devices::chip_cut`; the RX buffers must already be posted
    /// (`pcie::post_rx_buffers`).
    pub fn new(img: &'a Image<'a>, part_size: u32, layout: Layout, base: u64, cut: u8) -> Self {
        Self {
            stage: Stage::Power, attempt: 0, seq: Sequence::for_cut(power::RTL8852C_PCIE, cut), img, part_size,
            packets: SectionPackets::new(img, part_size), ring: FwCmdRing::new(&layout), layout, base,
            deadline: None, last_error: None, packets_sent: 0, status_polls: 0,
        }
    }

    pub fn ready(&self) -> bool { self.stage == Stage::Ready }

    fn enter(&mut self, stage: Stage, steps: &'static [seq::Step], cut: u8) {
        self.stage = stage;
        self.seq = Sequence::for_cut(steps, cut);
    }

    /// Runs until the next wait. `Ok(Progress::Done)` once the firmware is up.
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, now_us: u64) -> Result<Progress, Error> {
        let cut = crate::devices::chip_cut(m.read32(r::SYS_CFG1));
        loop {
            match self.stage {
                Stage::Power | Stage::MacPre | Stage::PciePre | Stage::PciePost | Stage::StopCpu | Stage::StartCpu => {
                    match self.seq.advance(m, now_us) {
                        Ok(Progress::More { wait_us }) => return Ok(Progress::More { wait_us }),
                        Ok(Progress::Done) => {}
                        Err(e) => {
                            let err = Error::Step(self.stage, e);
                            if matches!(self.stage, Stage::StopCpu | Stage::StartCpu) { return self.retry(err, cut); }
                            return Err(err);
                        }
                    }
                    match self.stage {
                        Stage::Power => self.enter(Stage::MacPre, mac::DMAC_PRE, cut),
                        Stage::MacPre => self.enter(Stage::PciePre, pcie::PRE_RINGS, cut),
                        Stage::PciePre => {
                            pcie::program_rings(m, &self.layout, self.base);
                            self.ring = FwCmdRing::new(&self.layout);
                            self.enter(Stage::PciePost, pcie::POST_RINGS, cut);
                        }
                        Stage::PciePost => self.enter(Stage::StopCpu, mac::STOP_CPU, cut),
                        Stage::StopCpu => self.enter(Stage::StartCpu, mac::START_CPU, cut),
                        _ => { self.stage = Stage::WaitH2cPath; self.deadline = None; }
                    }
                }
                Stage::WaitH2cPath | Stage::WaitFwdlPath => {
                    let bit = if self.stage == Stage::WaitH2cPath { r::H2C_PATH_RDY } else { r::FWDL_PATH_RDY };
                    if m.read32(r::WCPU_FW_CTRL) & bit == 0 {
                        if !self.wait(now_us, mac::FWDL_WAIT_US) { return self.retry(Error::PathTimeout(self.stage), cut); }
                        return Ok(Progress::More { wait_us: 10 });
                    }
                    self.deadline = None;
                    if self.stage == Stage::WaitH2cPath {
                        self.stage = Stage::Header;
                    } else {
                        m.write32(r::HALT_H2C_CTRL, 0);
                        m.write32(r::HALT_C2H_CTRL, 0);
                        self.packets = SectionPackets::new(self.img, self.part_size);
                        self.stage = Stage::Sections;
                    }
                }
                Stage::Header => {
                    let mut buf = [0u8; pcie::FWCMD_BUF_BYTES as usize - pcie::FWCMD_DESC_BYTES];
                    let n = h2c::fwdl_header_packet(self.img, self.part_size, 0, &mut buf).map_err(Error::Header)?;
                    match self.ring.send(m, dma, &self.layout, self.base, &buf[..n], false) {
                        Ok(()) => { self.packets_sent += 1; self.stage = Stage::WaitFwdlPath; self.deadline = None; }
                        Err(TxError::Full) => {
                            if !self.wait(now_us, mac::FWDL_WAIT_US) { return self.retry(Error::RingStalled, cut); }
                            return Ok(Progress::More { wait_us: 10 });
                        }
                        Err(e) => return Err(Error::Ring(e)),
                    }
                }
                Stage::Sections => {
                    // Send what fits in the ring; come back when the chip has taken some.
                    let mut buf = [0u8; pcie::FWCMD_BUF_BYTES as usize - pcie::FWCMD_DESC_BYTES];
                    let mut sent_now = 0;
                    loop {
                        if self.ring.in_flight() + 1 >= self.ring.len && self.ring.reclaim(m) == 0 {
                            // The chip has stopped taking packets: bound the wait like
                            // the other firmware-download waits, then retry.
                            if !self.wait(now_us, mac::FWDL_WAIT_US) { return self.retry(Error::RingStalled, cut); }
                            return Ok(Progress::More { wait_us: 10 });
                        }
                        self.deadline = None;
                        let mut probe = self.packets.clone();
                        let Some(n) = probe.next_into(&mut buf) else { break };
                        match self.ring.send(m, dma, &self.layout, self.base, &buf[..n], true) {
                            Ok(()) => { self.packets = probe; self.packets_sent += 1; sent_now += 1; }
                            Err(TxError::Full) => return Ok(Progress::More { wait_us: 10 }),
                            Err(e) => return Err(Error::Ring(e)),
                        }
                        if sent_now >= 32 { return Ok(Progress::More { wait_us: 0 }); }
                    }
                    self.stage = Stage::Settle;
                    self.deadline = Some(now_us + SETTLE_US as u64);
                    return Ok(Progress::More { wait_us: SETTLE_US });
                }
                Stage::Settle => {
                    if let Some(t) = self.deadline { if now_us < t { return Ok(Progress::More { wait_us: (t - now_us) as u32 }); } }
                    self.deadline = None;
                    self.stage = Stage::WaitReady;
                }
                Stage::WaitReady => {
                    self.status_polls += 1;
                    let st = (m.read32(r::WCPU_FW_CTRL) & r::FWDL_STS_MASK) >> r::FWDL_STS_SHIFT;
                    match st {
                        fwdl::WCPU_FW_INIT_RDY => { self.stage = Stage::Ready; }
                        fwdl::CHECKSUM_FAIL | fwdl::SECURITY_FAIL | fwdl::CUT_MISMATCH => return self.retry(Error::Rejected(st), cut),
                        _ => {
                            if !self.wait(now_us, mac::FWDL_WAIT_US) { return self.retry(Error::ReadyTimeout(st), cut); }
                            return Ok(Progress::More { wait_us: 10 });
                        }
                    }
                }
                Stage::Ready => return Ok(Progress::Done),
            }
        }
    }

    fn wait(&mut self, now_us: u64, limit: u32) -> bool {
        match self.deadline {
            None => { self.deadline = Some(now_us + limit as u64); true }
            Some(t) => now_us < t,
        }
    }

    /// Starts the download over from a stopped CPU, or gives up after five tries.
    fn retry(&mut self, e: Error, cut: u8) -> Result<Progress, Error> {
        self.last_error = Some(e);
        self.attempt += 1;
        if self.attempt >= ATTEMPTS { return Err(e); }
        self.deadline = None;
        self.enter(Stage::StopCpu, mac::STOP_CPU, cut);
        Ok(Progress::More { wait_us: 0 })
    }
}
