// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! From a powered PCIe function to the WM firmware running, in Linux's order
//! (mt7921_pci_probe / mt7925_pci_probe, then mt7921e_mcu_init /
//! mt7925e_mcu_init and mt792x_load_firmware):
//!
//! 1. ownership handshake (wakes the chip), chip id, WF subsystem reset;
//! 2. WFDMA off, every ring reset and the RX rings filled, WFDMA on;
//! 3. MT7921: firmware mode word to normal, driver own through the WF top
//!    block; MT7925: the ownership handshake again; both: PCIe L0s off;
//! 4. NIC_POWER_CTRL restart, wait for the boot ROM to report power-on;
//! 5. the ROM patch under the patch semaphore: per section a download
//!    request and the bytes in 4 KiB pieces on the FWDL ring, PATCH_FINISH,
//!    semaphore release (skipped if the ROM says a patch is already in);
//! 6. the RAM code: per region a download request and its bytes, FW_START;
//! 7. wait for the firmware's ready bits.
//!
//! `Boot::advance` runs it one bounded step at a time and never spins.

use crate::devices::{Chip, Family};
use crate::dma::{self, Dma, Rings};
use crate::fw::{self, Patch, Ram};
use crate::mcu::{self, Command, Event, Seq};
use crate::power::{self, IdError, Identity};
use crate::regs as r;
use crate::remap::Remap;
use crate::seq::{self, s, Op, Progress, Runner, Step};
use crate::Mmio;

/// Linux waits up to 3 s for each MCU reply on PCIe (mcu.timeout = 3 * HZ).
pub const MCU_TIMEOUT_US: u64 = 3_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Own,
    Identify,
    Reset,
    DmaOff,
    Rings,
    DmaOn,
    McuOwn,
    Restart,
    FwState,
    PatchSem,
    PatchInit(u16),
    PatchData(u16, u32),
    PatchFinish,
    PatchRelease,
    RamInit(u8),
    RamData(u8, u32),
    FwStart,
    FwReady,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Step(seq::Error),
    Id(IdError),
    Dma(dma::Error),
    Firmware(fw::Error),
    /// No reply to this command within 3 s.
    NoReply(u8),
    /// The command or scatter ring stayed full for 3 s.
    RingStuck(&'static str),
    /// The patch semaphore could not be taken (reply byte).
    PatchSemaphore(u8),
    /// PATCH_FINISH_REQ answered non-zero.
    PatchFinish(u8),
    /// The patch semaphore release answered other than "released".
    PatchRelease(u8),
}

/// Counters for the boot log line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub commands: u32,
    pub scatter_packets: u32,
    pub scatter_bytes: u32,
    pub events: u32,
    pub stray_events: u32,
    /// The ROM already had a patch (warm restart): no patch download.
    pub patch_was_in: bool,
}

#[derive(Clone, Copy, Debug)]
struct Pending { seq: u8, cid: u8, deadline: u64 }

pub struct Boot<'a> {
    pub chip: Chip,
    pub aspm: bool,
    pub remap: Remap,
    pub rings: Rings,
    pub identity: Option<Identity>,
    pub stats: Stats,
    patch: Patch<'a>,
    ram: Ram<'a>,
    stage: Stage,
    runner: Runner,
    seq: Seq,
    pending: Option<Pending>,
    /// When the current wait for ring space started.
    stuck_since: Option<u64>,
}

const MCU_OWN_7921: &[Step] = &[
    s("firmware normal mode", Op::Write(r::SWDEF_MODE, r::SWDEF_NORMAL_MODE)),
    s("mcu driver own", Op::Write(r::TOP_LPCR_HOST_BAND0, r::TOP_LPCR_HOST_DRV_OWN)),
    s("mcu driver own done", Op::Poll(r::TOP_LPCR_HOST_BAND0, r::TOP_LPCR_HOST_FW_OWN, 0, 500_000)),
    s("pcie l0s off", Op::Rmw(r::PCIE_MAC_PM, r::PCIE_MAC_PM_L0S_DIS, r::PCIE_MAC_PM_L0S_DIS)),
];
const MCU_OWN_7925: &[Step] = &[
    s("firmware own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_SET_OWN, r::LPCR_HOST_OWN_SYNC, r::LPCR_HOST_OWN_SYNC, false)),
    s("driver own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_CLR_OWN, r::LPCR_HOST_OWN_SYNC, 0, false)),
    s("pcie l0s off", Op::Rmw(r::PCIE_MAC_PM_7925, r::PCIE_MAC_PM_L0S_DIS, r::PCIE_MAC_PM_L0S_DIS)),
];
const MCU_OWN_7925_ASPM: &[Step] = &[
    s("firmware own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_SET_OWN, r::LPCR_HOST_OWN_SYNC, r::LPCR_HOST_OWN_SYNC, false)),
    s("driver own", Op::Handshake(r::CONN_ON_LPCTL, r::LPCR_HOST_CLR_OWN, r::LPCR_HOST_OWN_SYNC, 0, true)),
    s("pcie l0s off", Op::Rmw(r::PCIE_MAC_PM_7925, r::PCIE_MAC_PM_L0S_DIS, r::PCIE_MAC_PM_L0S_DIS)),
];
/// The boot ROM reports power-on in the FW state bits; Linux only warns if not.
const FW_STATE: &[Step] = &[
    s("rom ready for download", Op::PollSoft(r::CONN_ON_MISC, r::TOP_MISC_FW_STATE, r::TOP_MISC2_FW_PWR_ON, 1_000_000)),
];
const FW_READY: &[Step] = &[
    s("firmware ready", Op::Poll(r::CONN_ON_MISC, r::TOP_MISC2_FW_N9_RDY, r::TOP_MISC2_FW_N9_RDY, 1_500_000)),
];

impl<'a> Boot<'a> {
    /// `patch` and `ram` are the chip's two firmware files (`Chip::patch`,
    /// `Chip::ram`); the DMA region is `size` bytes at bus address `bus_base`
    /// (below 4 GiB, at least `dma::region_bytes`). `aspm`: the link allows
    /// ASPM (Linux then waits 2 ms after each driver-own request).
    pub fn new(chip: Chip, patch: &'a [u8], ram: &'a [u8], bus_base: u64, size: u64, aspm: bool) -> Result<Self, Error> {
        let patch = Patch::parse(patch).map_err(Error::Firmware)?;
        let ram = Ram::parse(ram).map_err(Error::Firmware)?;
        let rings = Rings::place(chip.family, bus_base, size).map_err(Error::Dma)?;
        Ok(Self {
            chip, aspm, remap: Remap::new(chip.family), rings, identity: None, stats: Stats::default(),
            patch, ram, stage: Stage::Own, runner: Runner::new(), seq: Seq::default(), pending: None, stuck_since: None,
        })
    }

    pub fn stage(&self) -> Stage { self.stage }
    pub fn ready(&self) -> bool { self.stage == Stage::Ready }

    fn steps(&self) -> &'static [Step] {
        match (self.stage, self.chip.family) {
            (Stage::Own, _) => power::own_steps(self.aspm),
            (Stage::Reset, f) => power::reset_steps(f),
            (Stage::DmaOff, _) => dma::DISABLE,
            (Stage::DmaOn, f) => dma::enable_steps(f),
            (Stage::McuOwn, Family::Mt7921) => MCU_OWN_7921,
            (Stage::McuOwn, Family::Mt7925) => if self.aspm { MCU_OWN_7925_ASPM } else { MCU_OWN_7925 },
            (Stage::FwState, _) => FW_STATE,
            (Stage::FwReady, _) => FW_READY,
            _ => &[],
        }
    }

    /// The step a stuck boot is waiting on, for the log.
    pub fn current(&self) -> Option<&'static str> { self.runner.current(self.steps()) }

    fn go(&mut self, stage: Stage) { self.stage = stage; self.runner = Runner::new(); }

    /// Sends a command on the WM ring. Ok(false): ring full, call again.
    fn send(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, cmd: Command, now: u64) -> Result<bool, Error> {
        let fam = self.chip.family;
        let ring = self.rings.get(dma::TX_WM);
        ring.cleanup(m);
        if !ring.can_push() { return self.ring_full("tx mcu wm", now); }
        self.stuck_since = None;
        let seq = self.seq.next();
        let mut buf = [0u8; mcu::TXD_BYTES + 12];
        let n = cmd.encode(fam, seq, &mut buf);
        let ring = self.rings.get(dma::TX_WM);
        ring.push(dma, &[&buf[..n]]).map_err(Error::Dma)?;
        ring.kick(m);
        self.stats.commands += 1;
        if cmd.wait { self.pending = Some(Pending { seq, cid: cmd.cid, deadline: now + MCU_TIMEOUT_US }); }
        Ok(true)
    }

    /// Sends one firmware piece on the FWDL ring (raw, no header; it still takes a sequence number).
    fn scatter(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, data: &[u8], now: u64) -> Result<bool, Error> {
        let ring = self.rings.get(dma::TX_FWDL);
        ring.cleanup(m);
        if !ring.can_push() { return self.ring_full("tx fwdl", now); }
        self.stuck_since = None;
        self.seq.next();
        let ring = self.rings.get(dma::TX_FWDL);
        ring.push(dma, &[data]).map_err(Error::Dma)?;
        ring.kick(m);
        self.stats.scatter_packets += 1;
        self.stats.scatter_bytes += data.len() as u32;
        Ok(true)
    }

    fn ring_full(&mut self, name: &'static str, now: u64) -> Result<bool, Error> {
        let since = *self.stuck_since.get_or_insert(now);
        if now - since > MCU_TIMEOUT_US { return Err(Error::RingStuck(name)); }
        Ok(false)
    }

    /// The reply to the pending command, if it has come: its status byte.
    fn reply(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, now: u64) -> Result<Option<u8>, Error> {
        let Some(p) = self.pending else { return Ok(Some(0)) };
        let fam = self.chip.family;
        let mut buf = [0u8; 256];
        for ring in [dma::RX_MCU, dma::RX_MCU_WA] {
            let Some(rx) = self.rings.ring[ring].as_mut() else { continue };
            while let Some((len, _more)) = rx.take(dma, &mut buf) {
                rx.fill(m, dma);
                self.stats.events += 1;
                let Some(ev) = Event::parse(fam, &buf[..len.min(buf.len())]) else { self.stats.stray_events += 1; continue };
                if ev.pkt_type == mcu::PKT_TYPE_RX_EVENT && ev.seq == p.seq && ev.seq != 0 {
                    self.pending = None;
                    return Ok(Some(ev.status_byte()));
                }
                self.stats.stray_events += 1;
            }
        }
        if now > p.deadline { return Err(Error::NoReply(p.cid)); }
        Ok(None)
    }

    /// Runs the boot until it has to wait. `now_us` is a monotonic clock.
    pub fn advance(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, now_us: u64) -> Result<Progress, Error> {
        const POLL: Progress = Progress::More { wait_us: 1_000 };
        loop {
            match self.stage {
                Stage::Own | Stage::Reset | Stage::DmaOff | Stage::DmaOn | Stage::McuOwn | Stage::FwState | Stage::FwReady => {
                    let steps = self.steps();
                    match self.runner.advance(steps, &mut self.remap, m, now_us).map_err(Error::Step)? {
                        Progress::More { wait_us } => return Ok(Progress::More { wait_us }),
                        Progress::Done => {}
                    }
                    let next = match self.stage {
                        Stage::Own => Stage::Identify,
                        Stage::Reset => Stage::DmaOff,
                        Stage::DmaOff => Stage::Rings,
                        Stage::DmaOn => Stage::McuOwn,
                        Stage::McuOwn => Stage::Restart,
                        Stage::FwState => Stage::PatchSem,
                        _ => Stage::Ready,
                    };
                    self.go(next);
                }
                Stage::Identify => {
                    let id = power::identify(self.chip, &mut self.remap, m).map_err(Error::Id)?;
                    self.chip = id.chip;
                    self.identity = Some(id);
                    self.go(Stage::Reset);
                }
                Stage::Rings => {
                    self.rings.reset_all(m, dma);
                    self.go(Stage::DmaOn);
                }
                Stage::Restart => {
                    if !self.send(m, dma, Command::restart(), now_us)? { return Ok(POLL); }
                    self.go(Stage::FwState);
                }
                Stage::PatchSem => {
                    if self.pending.is_none() && !self.send(m, dma, Command::patch_sem(true), now_us)? { return Ok(POLL); }
                    let Some(st) = self.reply(m, dma, now_us)? else { return Ok(POLL) };
                    match st {
                        mcu::PATCH_IS_DL => { self.stats.patch_was_in = true; self.go(Stage::RamInit(0)); }
                        mcu::PATCH_NOT_DL_SEM_SUCCESS => self.go(Stage::PatchInit(0)),
                        b => return Err(Error::PatchSemaphore(b)),
                    }
                }
                Stage::PatchInit(i) => {
                    if i as u32 >= self.patch.sections { self.go(Stage::PatchFinish); continue; }
                    let p = self.patch.section(i as usize).map_err(Error::Firmware)?;
                    if self.pending.is_none() {
                        let cmd = Command::init_download(self.chip.family, p.addr, p.data.len() as u32, p.mode);
                        if !self.send(m, dma, cmd, now_us)? { return Ok(POLL); }
                    }
                    if self.reply(m, dma, now_us)?.is_none() { return Ok(POLL); }
                    self.go(Stage::PatchData(i, 0));
                }
                Stage::PatchData(i, off) => {
                    let p = self.patch.section(i as usize).map_err(Error::Firmware)?;
                    match self.data_step(m, dma, p.data, off, now_us)? {
                        Some(next) => self.stage = Stage::PatchData(i, next),
                        None => self.go(Stage::PatchInit(i + 1)),
                    }
                    if matches!(self.stage, Stage::PatchData(..)) && self.stuck_since.is_some() { return Ok(POLL); }
                }
                Stage::PatchFinish => {
                    if self.pending.is_none() && !self.send(m, dma, Command::patch_finish(), now_us)? { return Ok(POLL); }
                    let Some(st) = self.reply(m, dma, now_us)? else { return Ok(POLL) };
                    if st != 0 { return Err(Error::PatchFinish(st)); }
                    self.go(Stage::PatchRelease);
                }
                Stage::PatchRelease => {
                    if self.pending.is_none() && !self.send(m, dma, Command::patch_sem(false), now_us)? { return Ok(POLL); }
                    let Some(st) = self.reply(m, dma, now_us)? else { return Ok(POLL) };
                    if st != mcu::PATCH_REL_SEM_SUCCESS { return Err(Error::PatchRelease(st)); }
                    self.go(Stage::RamInit(0));
                }
                Stage::RamInit(i) => {
                    if i >= self.ram.regions { self.go(Stage::FwStart); continue; }
                    let region = self.ram.region(i as usize).map_err(Error::Firmware)?;
                    let Some(p) = region.piece else { self.go(Stage::RamInit(i + 1)); continue };
                    if self.pending.is_none() {
                        let cmd = Command::init_download(self.chip.family, p.addr, p.data.len() as u32, p.mode);
                        if !self.send(m, dma, cmd, now_us)? { return Ok(POLL); }
                    }
                    if self.reply(m, dma, now_us)?.is_none() { return Ok(POLL); }
                    self.go(Stage::RamData(i, 0));
                }
                Stage::RamData(i, off) => {
                    let p = self.ram.region(i as usize).map_err(Error::Firmware)?.piece.expect("downloadable region");
                    match self.data_step(m, dma, p.data, off, now_us)? {
                        Some(next) => self.stage = Stage::RamData(i, next),
                        None => self.go(Stage::RamInit(i + 1)),
                    }
                    if matches!(self.stage, Stage::RamData(..)) && self.stuck_since.is_some() { return Ok(POLL); }
                }
                Stage::FwStart => {
                    let (addr, option) = self.ram.start();
                    if self.pending.is_none() && !self.send(m, dma, Command::fw_start(addr, option), now_us)? { return Ok(POLL); }
                    if self.reply(m, dma, now_us)?.is_none() { return Ok(POLL); }
                    self.go(Stage::FwReady);
                }
                Stage::Ready => return Ok(Progress::Done),
            }
        }
    }

    /// Sends as many 4 KiB pieces of `data` from `off` as the FWDL ring
    /// takes; Some(new offset) while bytes remain, None when all are queued.
    fn data_step(&mut self, m: &mut impl Mmio, dma: &mut impl Dma, data: &[u8], mut off: u32, now: u64) -> Result<Option<u32>, Error> {
        while (off as usize) < data.len() {
            let end = (off as usize + dma::FWDL_CHUNK as usize).min(data.len());
            if !self.scatter(m, dma, &data[off as usize..end], now)? { return Ok(Some(off)); }
            off = end as u32;
        }
        Ok(None)
    }
}
