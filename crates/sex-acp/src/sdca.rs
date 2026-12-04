// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! SDCA (SoundWire Device Class for Audio): the standard control model of
//! SoundWire codecs such as the RT721. A codec holds up to eight audio
//! *functions* (speaker amp, jack codec, microphone array, ...); each is a graph
//! of *entities* (terminals, feature units, power domains, clocks) whose
//! *controls* sit at fixed 32-bit addresses on the bus.
//!
//! This module is the codec-independent part: control addresses, 16-bit
//! ("multi-byte quantity") writes, function status and reset handling, the
//! firmware's per-function initialization table (`_DSD`
//! `mipi-sdca-function-initialization-table`), feature-unit mute and volume, and
//! power-domain states.
//!
//! Facts from `sdw_registers.h` and `sdca_function.h` (GPL-2.0 OR BSD-3-Clause);
//! the order of steps follows Linux's SDCA class code (`sound/soc/sdca/`, GPL-2.0
//! OR BSD-3-Clause).
use crate::sdw::{Manager, Reply};
use crate::{Error, Mmio};

/// The bus address of control `ctl`, channel `ch`, of entity `ent` in function `fun`.
pub const fn ctl(fun: u32, ent: u32, ctl: u32, ch: u32) -> u32 {
    1 << 30 | (fun & 7) << 22 | (ent & 0x40) << 15 | (ent & 0x3f) << 7 | (ctl & 0x30) << 15 | (ctl & 0xf) << 3 | (ch & 0x38) << 12 | (ch & 7)
}
/// The address that takes the high byte of a 16-bit control value.
pub const fn mbq(addr: u32) -> u32 { addr | 1 << 13 }

// ── Entity 0 (the function itself) ─────────────────────────────────────
pub const ENTITY_0: u32 = 0;
pub const FUNCTION_TYPE: u32 = 0x05;
pub const FUNCTION_STATUS: u32 = 0x10;
pub const FUNCTION_ACTION: u32 = 0x11;
pub const NEEDS_INITIALIZATION: u8 = 1 << 5;
pub const HAS_BEEN_RESET: u8 = 1 << 6;

// ── Feature unit and power domain controls ─────────────────────────────
pub const FU_MUTE: u32 = 0x01;
pub const FU_CHANNEL_VOLUME: u32 = 0x02;
pub const PDE_REQUESTED_PS: u32 = 0x01;
pub const PDE_ACTUAL_PS: u32 = 0x10;
pub const PS0: u8 = 0;
pub const PS3: u8 = 3;

/// One SDCA codec on a link: its device number and the manager reaching it.
pub struct Codec { pub device: u8 }

fn ack(r: Reply) -> Result<u8, Error> { match r { Reply::Ack(v) => Ok(v), _ => Err(Error::Nak) } }

/// One write of a firmware initialization table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitWrite { pub addr: u32, pub value: u8 }

/// The `_DSD` initialization table: packed 5-byte entries, a little-endian
/// address then the byte to write. None when the length is not whole entries.
pub fn init_table(raw: &[u8]) -> Option<impl Iterator<Item = InitWrite> + '_> {
    if raw.len() % 5 != 0 { return None; }
    Some(raw.chunks_exact(5).map(|c| InitWrite { addr: u32::from_le_bytes([c[0], c[1], c[2], c[3]]), value: c[4] }))
}

impl Codec {
    pub fn read(&self, mgr: &Manager, m: &mut impl Mmio, addr: u32) -> Result<u8, Error> { ack(mgr.read(m, self.device, addr)?) }
    pub fn write(&self, mgr: &Manager, m: &mut impl Mmio, addr: u32, v: u8) -> Result<(), Error> { ack(mgr.write(m, self.device, addr, v)?).map(|_| ()) }

    /// A 16-bit control value: the high byte first, then the low byte, which
    /// commits both.
    pub fn write16(&self, mgr: &Manager, m: &mut impl Mmio, addr: u32, v: u16) -> Result<(), Error> {
        self.write(mgr, m, mbq(addr), (v >> 8) as u8)?;
        self.write(mgr, m, addr, v as u8)
    }

    pub fn read16(&self, mgr: &Manager, m: &mut impl Mmio, addr: u32) -> Result<u16, Error> {
        let lo = self.read(mgr, m, addr)?;
        let hi = self.read(mgr, m, mbq(addr))?;
        Ok(u16::from_le_bytes([lo, hi]))
    }

    /// The function's status byte.
    pub fn status(&self, mgr: &Manager, m: &mut impl Mmio, fun: u32) -> Result<u8, Error> {
        self.read(mgr, m, ctl(fun, ENTITY_0, FUNCTION_STATUS, 0))
    }

    /// Brings function `fun` up: when it says it needs initialization (or was
    /// reset), plays `table` (the firmware's initialization writes) and then any
    /// `extra` writes, and clears the status bits it acted on. Returns whether
    /// it initialized anything.
    pub fn init_function(&self, mgr: &Manager, m: &mut impl Mmio, fun: u32, table: &[u8], extra: &[InitWrite], force: bool) -> Result<bool, Error> {
        let status = self.status(mgr, m, fun)?;
        let pending = status & (NEEDS_INITIALIZATION | HAS_BEEN_RESET);
        if pending == 0 && !force { return Ok(false); }
        for w in init_table(table).ok_or(Error::Ring)?.chain(extra.iter().copied()) {
            self.write(mgr, m, w.addr, w.value)?;
        }
        // Status bits clear by writing them back.
        let clear = if pending != 0 { pending } else { NEEDS_INITIALIZATION };
        self.write(mgr, m, ctl(fun, ENTITY_0, FUNCTION_STATUS, 0), clear)?;
        Ok(true)
    }

    /// Mutes or unmutes channels `chans` (1-based, as SDCA numbers them) of a
    /// feature unit.
    pub fn mute(&self, mgr: &Manager, m: &mut impl Mmio, fun: u32, fu: u32, chans: &[u32], mute: bool) -> Result<(), Error> {
        for &ch in chans { self.write(mgr, m, ctl(fun, fu, FU_MUTE, ch), mute as u8)?; }
        Ok(())
    }

    /// Sets a feature unit channel's volume in 1/256 dB steps (SDCA's Q7.8).
    pub fn volume(&self, mgr: &Manager, m: &mut impl Mmio, fun: u32, fu: u32, ch: u32, q7_8: i16) -> Result<(), Error> {
        self.write16(mgr, m, ctl(fun, fu, FU_CHANNEL_VOLUME, ch), q7_8 as u16)
    }

    /// Asks a power domain for `ps` and waits (up to `tries` reads) until it
    /// reports that state. Returns whether it got there.
    pub fn power(&self, mgr: &Manager, m: &mut impl Mmio, fun: u32, pde: u32, ps: u8, tries: u32) -> Result<bool, Error> {
        self.write(mgr, m, ctl(fun, pde, PDE_REQUESTED_PS, 0), ps)?;
        for _ in 0..tries {
            if self.read(mgr, m, ctl(fun, pde, PDE_ACTUAL_PS, 0))? == ps { return Ok(true); }
            m.delay_us(1000);
        }
        Ok(false)
    }
}

/// dB (in 1/4 dB steps) to SDCA's Q7.8 volume.
pub const fn quarter_db(q: i32) -> i16 { (q * 64) as i16 }
