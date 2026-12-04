// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Audio streams over a SoundWire link: one manager data port joined to one
//! peripheral data port, in the frame both share.
//!
//! A stream is set up the way the SoundWire spec asks, so it never glitches
//! what already plays: everything is written into the bank the bus is not using,
//! a broadcast bank switch makes it live at a frame boundary, and the same is done
//! once more to turn the channels on ([`Stream::prepare`], [`Stream::enable`]).
//!
//! Register facts: AMD's manager header (`amd_manager.h`, GPL-2.0 OR BSD-3-Clause)
//! and `sdw_registers.h` (GPL-2.0 OR BSD-3-Clause); the order of steps follows
//! `drivers/soundwire/stream.c` and `amd_manager.c` (GPL-2.0 OR BSD-3-Clause).
use crate::sdw::{Link, Manager, Reply, COLS, ROWS};
use crate::{Error, Mmio};

/// The RT721 (ASUS TUF A14) data ports.
pub mod rt721 {
    /// Headphone playback.
    pub const HEADPHONES: u8 = 1;
    /// Headset microphone capture.
    pub const HEADSET_MIC: u8 = 2;
    /// Speaker playback.
    pub const SPEAKERS: u8 = 3;
    /// Built-in digital microphones capture.
    pub const MICS: u8 = 6;
}

/// A manager data port of ACP 7.x: 0..=2 send (playback), 3..=5 receive (capture).
/// Offsets are from the manager's block (`sdw::manager_base`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManagerPort { pub en: u32, pub frame_format: u32, pub sample_interval: u32, pub hctrl: u32, pub offset: u32, pub channel_enable: u32 }

pub const MANAGER_PORTS: [ManagerPort; 6] = [
    ManagerPort { en: 0x010, frame_format: 0x018, sample_interval: 0x01c, hctrl: 0x020, offset: 0x030, channel_enable: 0x040 },
    ManagerPort { en: 0x050, frame_format: 0x058, sample_interval: 0x05c, hctrl: 0x060, offset: 0x064, channel_enable: 0x068 },
    ManagerPort { en: 0x06c, frame_format: 0x074, sample_interval: 0x078, hctrl: 0x07c, offset: 0x080, channel_enable: 0x084 },
    ManagerPort { en: 0x088, frame_format: 0x090, sample_interval: 0x094, hctrl: 0x098, offset: 0x108, channel_enable: 0x118 },
    ManagerPort { en: 0x128, frame_format: 0x130, sample_interval: 0x134, hctrl: 0x138, offset: 0x13c, channel_enable: 0x140 },
    ManagerPort { en: 0x144, frame_format: 0x14c, sample_interval: 0x150, hctrl: 0x154, offset: 0x158, channel_enable: 0x15c },
];
/// Sub-slot counter the manager wants before any port runs.
pub const SSP_COUNTER: u32 = 0x00c;
pub const SSP_COUNTER_VALUE: u32 = 3;

// ── Peripheral data port registers (n = port, bank 1 is bank 0 + 0x10) ───
pub const fn dpn(n: u8, reg: u32) -> u32 { 0x100 * n as u32 + reg }
pub const DPN_PORTCTRL: u32 = 0x2;
pub const DPN_BLOCKCTRL1: u32 = 0x3;
pub const DPN_PREPARESTATUS: u32 = 0x4;
pub const DPN_PREPARECTRL: u32 = 0x5;
pub const DPN_CHANNELEN: u32 = 0x20;
pub const DPN_BLOCKCTRL2: u32 = 0x21;
pub const DPN_SAMPLECTRL1: u32 = 0x22;
pub const DPN_SAMPLECTRL2: u32 = 0x23;
pub const DPN_OFFSETCTRL1: u32 = 0x24;
pub const DPN_OFFSETCTRL2: u32 = 0x25;
pub const DPN_HCTRL: u32 = 0x26;
pub const DPN_BLOCKCTRL3: u32 = 0x27;
pub const DPN_LANECTRL: u32 = 0x28;
pub const BANK1: u32 = 0x10;
/// Frame shape of each bank; writing the inactive one switches banks.
pub const SCP_FRAMECTRL_B0: u32 = 0x60;
pub const SCP_FRAMECTRL_B1: u32 = 0x70;
/// Every peripheral listens to device number 15.
pub const BROADCAST: u8 = 15;

/// One stream's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Manager port index into [`MANAGER_PORTS`].
    pub manager_port: usize,
    /// The peripheral and its data port.
    pub device: u8,
    pub port: u8,
    pub rate: u32,
    pub bits: u32,
    pub channels: u32,
    /// The port uses the simplified channel-prepare state machine (DisCo
    /// `mipi-sdw-simplified-channelprepare-sm`; Linux `simple_ch_prep_sm`): it is
    /// never asked through PREPARECTRL and never reports through PREPARESTATUS.
    pub simple_prepare: bool,
    /// How long a full port may take to prepare, in ms (DisCo
    /// `mipi-sdw-port-channelprepare-timeout`; the RT721 driver gives 10).
    pub prepare_timeout_ms: u32,
}

/// Where a stream's samples sit in the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transport { pub sample_interval: u32, pub block_offset: u32, pub hstart: u32, pub hstop: u32, pub channel_mask: u8 }

impl Config {
    /// The frame placement AMD's manager uses at a 24 MHz data rate: each port its
    /// own 64-bit block from column 1 to the last column.
    pub fn transport(&self, link: &Link) -> Result<Transport, Error> {
        let (_, cols, _) = link.shape().ok_or(Error::Unsupported(0))?;
        let data_rate = link.max_clock_hz * 2;
        if self.manager_port >= MANAGER_PORTS.len() || self.rate == 0 || data_rate % self.rate != 0
            || !(1..=8).contains(&self.channels) || !(1..=64).contains(&self.bits) || self.port == 0 || self.port > 14
        {
            return Err(Error::Unsupported(self.port));
        }
        Ok(Transport { sample_interval: data_rate / self.rate, block_offset: self.manager_port as u32 * 64 + 1,
            hstart: 1, hstop: cols - 1, channel_mask: ((1u32 << self.channels) - 1) as u8 })
    }
}

/// A stream being set up or running. `bank` is the bank the bus plays from now.
pub struct Stream { pub config: Config, pub transport: Transport }

fn ack(r: Reply) -> Result<(), Error> { if matches!(r, Reply::Ack(_)) { Ok(()) } else { Err(Error::Nak) } }

impl Stream {
    pub fn new(config: Config, link: &Link) -> Result<Stream, Error> {
        Ok(Stream { transport: config.transport(link)?, config })
    }

    fn manager_port(&self) -> &'static ManagerPort { &MANAGER_PORTS[self.config.manager_port] }

    /// Writes the stream's shape into the manager's port.
    fn program_manager(&self, mgr: &Manager, m: &mut impl Mmio) {
        let p = self.manager_port();
        let t = &self.transport;
        mgr.write_reg(m, SSP_COUNTER, SSP_COUNTER_VALUE);
        // Isochronous, normal data, PCM, one block per port: only the word length.
        let ff = mgr.read_reg(m, p.frame_format) & !(0x3f << 7 | 0x3 | 0x3 << 2 | 1 << 4 | 0x3 << 5 | 1 << 13);
        mgr.write_reg(m, p.frame_format, ff | (self.config.bits - 1) << 7);
        mgr.write_reg(m, p.sample_interval, t.sample_interval - 1);
        mgr.write_reg(m, p.hctrl, t.hstart << 4 | t.hstop);
        mgr.write_reg(m, p.offset, t.block_offset & 0xff | (t.block_offset >> 8 & 0xff) << 8);
        // Lane 0.
        let ce = mgr.read_reg(m, p.channel_enable) & !0x7;
        mgr.write_reg(m, p.channel_enable, ce);
    }

    /// Writes the stream's shape into the peripheral port's registers of `bank`.
    fn program_peripheral(&self, mgr: &Manager, m: &mut impl Mmio, bank: u32) -> Result<(), Error> {
        let (d, n, t) = (self.config.device, self.config.port, &self.transport);
        let b = if bank == 1 { BANK1 } else { 0 };
        let si = t.sample_interval - 1;
        ack(mgr.write(m, d, dpn(n, DPN_PORTCTRL), 0)?)?;
        ack(mgr.write(m, d, dpn(n, DPN_BLOCKCTRL1), (self.config.bits - 1) as u8)?)?;
        for (reg, v) in [
            (DPN_BLOCKCTRL2, 0), (DPN_SAMPLECTRL1, si as u8), (DPN_SAMPLECTRL2, (si >> 8) as u8),
            (DPN_OFFSETCTRL1, t.block_offset as u8), (DPN_OFFSETCTRL2, (t.block_offset >> 8) as u8),
            (DPN_HCTRL, (t.hstart << 4 | t.hstop) as u8), (DPN_BLOCKCTRL3, 0), (DPN_LANECTRL, 0),
        ] {
            ack(mgr.write(m, d, dpn(n, reg + b), v)?)?;
        }
        Ok(())
    }

    /// Switches every peripheral to the other bank, at a frame boundary.
    fn bank_switch(mgr: &mut Manager, m: &mut impl Mmio, link: &Link) -> Result<(), Error> {
        let (_, cols, _) = link.shape().ok_or(Error::Unsupported(0))?;
        let r = ROWS.iter().position(|&r| r == link.rows).ok_or(Error::Unsupported(0))? as u8;
        let c = COLS.iter().position(|&c| c == cols).ok_or(Error::Unsupported(0))? as u8;
        let next = mgr.bank ^ 1;
        let reg = if next == 1 { SCP_FRAMECTRL_B1 } else { SCP_FRAMECTRL_B0 };
        ack(mgr.write(m, BROADCAST, reg, r << 3 | c)?)?;
        mgr.bank = next;
        Ok(())
    }

    /// Places the stream in the frame (manager and peripheral, inactive bank), makes
    /// it live with a bank switch, and prepares the peripheral's port the way the
    /// SoundWire bus does (Linux `sdw_prep_deprep_slave_ports`): a simplified port
    /// needs nothing; a full port is asked through PREPARECTRL and is ready once
    /// PREPARESTATUS (its "not finished" bits) reads 0 for the channels.
    pub fn prepare(&self, mgr: &mut Manager, m: &mut impl Mmio, link: &Link) -> Result<(), Error> {
        self.program_manager(mgr, m);
        self.program_peripheral(mgr, m, mgr.bank ^ 1)?;
        Self::bank_switch(mgr, m, link)?;
        if self.config.simple_prepare { return Ok(()); }
        let (d, n, mask) = (self.config.device, self.config.port, self.transport.channel_mask);
        ack(mgr.write(m, d, dpn(n, DPN_PREPARECTRL), mask)?)?;
        // Linux polls every SDW_PORT_PREP_POLL_USEC (1 ms) up to the timeout.
        for _ in 0..=self.config.prepare_timeout_ms {
            match mgr.read(m, d, dpn(n, DPN_PREPARESTATUS))? {
                Reply::Ack(v) if v & mask == 0 => return Ok(()),
                Reply::Ack(_) => m.delay_us(1000),
                _ => return Err(Error::Nak),
            }
        }
        Err(Error::Timeout(dpn(n, DPN_PREPARESTATUS)))
    }

    /// Turns the channels on in the inactive bank (with the shape mirrored there)
    /// and switches banks. The port's samples flow once its DMA starts
    /// (`dma::Ring::start`).
    pub fn enable(&self, mgr: &mut Manager, m: &mut impl Mmio, link: &Link) -> Result<(), Error> {
        let next = mgr.bank ^ 1;
        self.program_peripheral(mgr, m, next)?;
        let (d, n, mask) = (self.config.device, self.config.port, self.transport.channel_mask);
        ack(mgr.write(m, d, dpn(n, DPN_CHANNELEN + if next == 1 { BANK1 } else { 0 }), mask)?)?;
        let p = self.manager_port();
        let ce = mgr.read_reg(m, p.channel_enable) & !(0xff << 3);
        mgr.write_reg(m, p.channel_enable, ce | (mask as u32) << 3);
        Self::bank_switch(mgr, m, link)
    }

    /// Turns the channels off at the next bank switch (stop the port's DMA first).
    pub fn disable(&self, mgr: &mut Manager, m: &mut impl Mmio, link: &Link) -> Result<(), Error> {
        let p = self.manager_port();
        mgr.write_reg(m, p.channel_enable, 0);
        let next = mgr.bank ^ 1;
        let (d, n) = (self.config.device, self.config.port);
        ack(mgr.write(m, d, dpn(n, DPN_CHANNELEN + if next == 1 { BANK1 } else { 0 }), 0)?)?;
        Self::bank_switch(mgr, m, link)?;
        if self.config.simple_prepare { return Ok(()); }
        ack(mgr.write(m, d, dpn(n, DPN_PREPARECTRL), 0)?)
    }
}
