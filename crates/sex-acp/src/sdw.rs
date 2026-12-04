// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The ACP's SoundWire managers: the two-wire bus that reaches codecs and
//! amplifiers on Ryzen laptops. On the ASUS TUF A14 manager 1 carries one Realtek
//! RT721 (speakers, headphone jack and microphones).
//!
//! This module brings a manager up and talks to peripherals on it:
//!
//! - [`Manager::start`]: pads, bus clock and frame shape, manager reset, interrupts.
//! - [`Manager::read`] / [`Manager::write`]: one register of one peripheral through
//!   the manager's immediate-command port, with SoundWire address paging for the
//!   32-bit SDCA control addresses.
//! - [`Manager::ping`]: every device number's attach status.
//! - [`Manager::enumerate`]: give each peripheral that attached as device 0 a
//!   device number of its own, reading its 48-bit id first.
//!
//! Register facts: AMD's SoundWire manager header (`amd_manager.h`, `sdw_amd.h`,
//! GPL-2.0 OR BSD-3-Clause) and the SoundWire register map
//! (`sdw_registers.h`, GPL-2.0 OR BSD-3-Clause). Behaviour read from
//! `drivers/soundwire/amd_manager.c` (GPL-2.0 OR BSD-3-Clause).
use crate::{poll, Error, Generation, Mmio};

// ── ACP-wide registers the managers use ───────────────────────────────
pub const PAD_PULLDOWN_CTRL: u32 = 0x1448;
pub const PAD_KEEPER_EN: u32 = 0x1454;
/// Manager power states, two bits per manager (D0 = 0, D3 = 3).
pub const DEVICE_STATE: u32 = 0x1430;

/// Manager `i`'s block starts here; offsets below are from it.
pub const fn manager_base(instance: u32) -> u32 { 0x3000 + instance * 0xc00 }
pub const EN: u32 = 0x000;
pub const EN_STATUS: u32 = 0x004;
pub const FRAMESIZE: u32 = 0x008;
pub const BUS_RESET_CTRL: u32 = 0x188;
pub const CLK_RESUME_CTRL: u32 = 0x180;
pub const IMM_CMD_UPPER_WORD: u32 = 0x230;
pub const IMM_CMD_LOWER_QWORD: u32 = 0x234;
pub const IMM_RESP_UPPER_WORD: u32 = 0x238;
pub const IMM_RESP_LOWER_QWORD: u32 = 0x23c;
pub const IMM_CMD_STS: u32 = 0x240;
pub const STATE_CHANGE_STATUS_0TO7: u32 = 0x25c;
pub const STATE_CHANGE_STATUS_8TO11: u32 = 0x260;
pub const STATE_CHANGE_STATUS_MASK_0TO7: u32 = 0x264;
pub const STATE_CHANGE_STATUS_MASK_8TO11: u32 = 0x268;
pub const CLK_FREQUENCY_CTRL: u32 = 0x26c;
pub const ERROR_INTR_MASK: u32 = 0x270;

pub const BUS_RESET_REQ: u32 = 1;
pub const BUS_RESET_DONE: u32 = 2;
pub const IMM_RES_VALID: u32 = 1;
pub const IMM_CMD_BUSY: u32 = 2;
pub const IRQ_MASK_0TO7: u32 = 0x7777_7777;
pub const IRQ_MASK_8TO11: u32 = 0x000c_7777;
pub const IRQ_ERROR_MASK: u32 = 0xff;
/// In `STATE_CHANGE_STATUS_8TO11`: a peripheral asked for attention, or woke the bus.
pub const PREQ_STAT: u32 = 1 << 19;
pub const WAKE_STAT: u32 = 1 << 16;

/// The manager clock (24 MHz).
pub const MCLK_HZ: u32 = 24_000_000;

// ── Peripheral registers (SoundWire control port, SCP) ────────────────
pub const SCP_DEVNUMBER: u32 = 0x46;
pub const SCP_ADDRPAGE1: u32 = 0x48;
pub const SCP_ADDRPAGE2: u32 = 0x49;
pub const SCP_DEVID_0: u32 = 0x50;
pub const DP0_INTMASK: u32 = 0x01;
pub const DP0_INT: u32 = 0x02;
pub const DP0_INT_PORT_READY: u8 = 1 << 1;
pub const DP0_INT_BRA_FAILURE: u8 = 1 << 2;
pub const DP0_SDCA_CASCADE: u8 = 1 << 3;
pub const SCP_INT1: u32 = 0x40;
pub const SCP_INTMASK1: u32 = 0x41;
pub const SCP_INT1_PARITY: u8 = 1 << 0;
pub const SCP_INT1_BUS_CLASH: u8 = 1 << 1;
pub const SCP_INT1_IMPL_DEF: u8 = 1 << 2;
pub const SCP_BUS_CLOCK_BASE: u32 = 0x4d;
pub const SCP_SDCA_INT1: u32 = 0x58;
pub const SCP_SDCA_INT2: u32 = 0x59;
pub const SCP_SDCA_INTMASK1: u32 = 0x5c;
pub const SCP_SDCA_INTMASK2: u32 = 0x5d;
pub const SCP_BUSCLOCK_SCALE_B0: u32 = 0x62;
pub const SCP_BUSCLOCK_SCALE_B1: u32 = 0x72;
/// Addresses at or above this need the two address-page registers.
pub const NO_PAGE_END: u32 = 0x8000;

/// What a peripheral needs from the bus once it is numbered (Linux
/// `sdw_initialize_slave`). The values come from the codec's driver and the
/// machine's DisCo properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeripheralSetup {
    /// The peripheral has the SoundWire 1.2 clock base/scale registers (every
    /// SDCA part, i.e. a nonzero class in its id).
    pub clock_scaling: bool,
    /// SCP_INTMASK1 bits to turn on (the RT721 driver: bus clash and parity).
    pub scp_int1_mask: u8,
    /// The part's parity flag is not valid at start (Linux
    /// `SDW_SLAVE_QUIRKS_INVALID_INITIAL_PARITY`): don't clear it before unmasking.
    pub invalid_initial_parity: bool,
    /// DP0's implementation-defined interrupts, when the part has a DP0 (DisCo
    /// `mipi-sdw-dp-0-subproperties`); `None` leaves DP0's mask alone.
    pub dp0_imp_def: Option<u8>,
}

/// The clock base code and scale index for the SCP clock registers, mapped
/// exactly as Linux `sdw_slave_get_scale_index` does (SoundWire 1.2 tables 89
/// and 90). The AMD manager clock is 24 MHz, which lands on the 96 MHz row
/// (base code 2, 24 MHz); at a 12 MHz bus clock the scale is 2 (index 2).
pub fn clock_scale(mclk_hz: u32, bus_clock_hz: u32) -> Option<(u8, u8)> {
    if mclk_hz == 0 || bus_clock_hz == 0 { return None; }
    let (base_hz, code) = if 19_200_000 % mclk_hz == 0 { (19_200_000, 1) }
        else if 22_579_200 % mclk_hz == 0 { (22_579_200, 4) }
        else if 24_576_000 % mclk_hz == 0 { (24_576_000, 3) }
        else if 32_000_000 % mclk_hz == 0 { (32_000_000, 5) }
        else if 96_000_000 % mclk_hz == 0 { (24_000_000, 2) }
        else { return None };
    if base_hz % bus_clock_hz != 0 { return None; }
    let scale = base_hz / bus_clock_hz;
    let index = scale.trailing_zeros();
    if 1u32 << index != scale || index > 6 { return None; }
    Some((code, index as u8 + 1))
}

/// Highest device number; 0 is where every unnumbered peripheral answers.
pub const MAX_DEVICES: u8 = 11;

/// Frame rows and columns the SoundWire spec defines, by index.
pub const ROWS: [u32; 24] = [48, 50, 60, 64, 75, 80, 125, 147, 96, 100, 120, 128, 150, 160, 250, 0, 192, 200, 240, 256, 72, 144, 90, 180];
pub const COLS: [u32; 8] = [2, 4, 6, 8, 10, 12, 14, 16];

/// How firmware sets a link up (from the ACP's ACPI `mipi-sdw-*` properties).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    /// Manager 0 or 1.
    pub instance: u32,
    /// `mipi-sdw-max-clock-frequency`; the bus carries data on both edges.
    pub max_clock_hz: u32,
    /// `mipi-sdw-default-frame-rate`.
    pub frame_rate: u32,
    /// `mipi-sdw-default-frame-row-size`.
    pub rows: u32,
}

impl Link {
    /// What AMD laptops' firmware states: 12 MHz, 48 kHz frames of 50 rows.
    pub const fn amd_default(instance: u32) -> Link { Link { instance, max_clock_hz: 12_000_000, frame_rate: 48_000, rows: 50 } }
    /// (clock divider, columns, FRAMESIZE value), or None when the spec has no such shape.
    pub fn shape(&self) -> Option<(u32, u32, u32)> {
        let data_rate = self.max_clock_hz.checked_mul(2)?;
        if self.frame_rate == 0 || self.rows == 0 || data_rate == 0 { return None; }
        if data_rate % (self.frame_rate.checked_mul(self.rows)?) != 0 || MCLK_HZ % data_rate != 0 { return None; }
        let cols = data_rate / self.frame_rate / self.rows;
        let r = ROWS.iter().position(|&r| r == self.rows)? as u32;
        let c = COLS.iter().position(|&c| c == cols)? as u32;
        Some((MCLK_HZ / data_rate, cols, r << 3 | c))
    }
}

/// What one command got back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Acknowledged; for a read, the byte.
    Ack(u8),
    /// The peripheral refused it.
    Nak,
    /// Nobody answered (no such device number).
    Ignored,
}

/// A peripheral's attach status, as a ping reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status { Unattached, Attached, Alert, Reserved }

impl Status {
    fn from_bits(v: u64) -> Status {
        match v & 3 { 0 => Status::Unattached, 1 => Status::Attached, 2 => Status::Alert, _ => Status::Reserved }
    }
}

/// A peripheral's 48-bit id (SCP_DevId_0..5), the same fields as its ACPI `_ADR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceId { pub version: u8, pub unique: u8, pub manufacturer: u16, pub part: u16, pub class: u8 }

impl DeviceId {
    pub fn from_bytes(b: [u8; 6]) -> DeviceId {
        DeviceId { version: b[0] >> 4, unique: b[0] & 0xf, manufacturer: u16::from_be_bytes([b[1], b[2]]),
            part: u16::from_be_bytes([b[3], b[4]]), class: b[5] }
    }
    /// From an ACPI `_ADR` (link id in bits 51:48 is not part of the device's id).
    pub fn from_adr(adr: u64) -> DeviceId {
        DeviceId { version: (adr >> 44 & 0xf) as u8, unique: (adr >> 40 & 0xf) as u8, manufacturer: (adr >> 24) as u16,
            part: (adr >> 8) as u16, class: adr as u8 }
    }
    pub fn link(adr: u64) -> u32 { (adr >> 48 & 0xf) as u32 }
}

/// One peripheral that took a device number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peripheral { pub number: u8, pub id: DeviceId }

const TRIES: u32 = 1000;
const STEP_US: u32 = 10;

/// One SoundWire manager of the ACP.
pub struct Manager {
    pub instance: u32,
    /// The bank the bus plays from (0 after reset).
    pub bank: u32,
    base: u32,
    /// Device numbers handed out (bit n = number n).
    numbers: u16,
}

impl Manager {
    pub fn new(generation: Generation, instance: u32) -> Result<Manager, Error> {
        // ACP 6.3 and 7.x both have two managers.
        let _ = generation;
        if instance > 1 { return Err(Error::Unsupported(instance as u8)); }
        Ok(Manager { instance, bank: 0, base: manager_base(instance), numbers: 0 })
    }

    fn r(&self, m: &mut impl Mmio, o: u32) -> u32 { m.read(self.base + o) }
    /// A register of this manager's block (offset from its base).
    pub fn read_reg(&self, m: &mut impl Mmio, o: u32) -> u32 { m.read(self.base + o) }
    pub fn write_reg(&self, m: &mut impl Mmio, o: u32, v: u32) { m.write(self.base + o, v) }
    fn w(&self, m: &mut impl Mmio, o: u32, v: u32) { m.write(self.base + o, v) }
    fn wait(&self, m: &mut impl Mmio, o: u32, done: impl Fn(u32) -> bool) -> Result<u32, Error> {
        poll(m, self.base + o, TRIES, STEP_US, done)
    }

    /// Pads on, the clock and frame shape set, the manager reset and enabled, its
    /// interrupts unmasked.
    pub fn start(&mut self, m: &mut impl Mmio, link: &Link) -> Result<(), Error> {
        let (divider, _cols, framesize) = link.shape().ok_or(Error::Unsupported(0))?;
        // Pads: keeper on, pull-downs off for this link's data and clock.
        let (keeper, pulldown) = if self.instance == 0 { (0x01, 0x60) } else { (0x10, 0x05) };
        let v = m.read(PAD_KEEPER_EN);
        m.write(PAD_KEEPER_EN, v | keeper);
        let v = m.read(PAD_PULLDOWN_CTRL);
        m.write(PAD_PULLDOWN_CTRL, v & !pulldown);
        // The manager in D0.
        let shift = self.instance * 2;
        let v = m.read(DEVICE_STATE);
        m.write(DEVICE_STATE, v & !(3 << shift));

        self.w(m, CLK_FREQUENCY_CTRL, divider);
        // Enable, reset the bus, then disable again: the reset needs the manager on.
        self.w(m, EN, 1);
        self.wait(m, EN_STATUS, |v| v != 0)?;
        self.w(m, BUS_RESET_CTRL, BUS_RESET_REQ);
        self.wait(m, BUS_RESET_CTRL, |v| v & BUS_RESET_DONE != 0)?;
        self.w(m, BUS_RESET_CTRL, 0);
        self.wait(m, BUS_RESET_CTRL, |v| v == 0)?;
        self.w(m, EN, 0);
        self.wait(m, EN_STATUS, |v| v == 0)?;
        // Interrupts: this manager's line into the ACP, then state changes and errors.
        let (cntl, bit) = if self.instance == 0 { (crate::regs::EXTERNAL_INTR_CNTL, 1 << 21) } else { (crate::regs::EXTERNAL_INTR_CNTL1, 1 << 2) };
        let v = m.read(cntl);
        m.write(cntl, v | bit);
        self.w(m, STATE_CHANGE_STATUS_MASK_0TO7, IRQ_MASK_0TO7);
        self.w(m, STATE_CHANGE_STATUS_MASK_8TO11, IRQ_MASK_8TO11);
        self.w(m, ERROR_INTR_MASK, IRQ_ERROR_MASK);
        self.w(m, EN, 1);
        self.wait(m, EN_STATUS, |v| v != 0)?;
        self.w(m, FRAMESIZE, framesize);
        self.bank = 0;
        Ok(())
    }

    /// Masks the interrupts and turns the manager off.
    pub fn stop(&mut self, m: &mut impl Mmio) -> Result<(), Error> {
        let (cntl, bit) = if self.instance == 0 { (crate::regs::EXTERNAL_INTR_CNTL, 1 << 21) } else { (crate::regs::EXTERNAL_INTR_CNTL1, 1 << 2) };
        let v = m.read(cntl);
        m.write(cntl, v & !bit);
        self.w(m, STATE_CHANGE_STATUS_MASK_0TO7, 0);
        self.w(m, STATE_CHANGE_STATUS_MASK_8TO11, 0);
        self.w(m, ERROR_INTR_MASK, 0);
        self.w(m, EN, 0);
        // A manager that stopped the clock skips the enable status.
        if self.r(m, CLK_RESUME_CTRL) != 0 { return Ok(()); }
        self.wait(m, EN_STATUS, |v| v == 0).map(|_| ())
    }

    /// One immediate command: the 64-bit response.
    fn command(&self, m: &mut impl Mmio, upper: u32, lower: u32) -> Result<u64, Error> {
        let sts = self.wait(m, IMM_CMD_STS, |v| v & IMM_CMD_BUSY == 0)?;
        // A response nobody collected: drop it.
        if sts & IMM_RES_VALID != 0 { self.w(m, IMM_CMD_STS, IMM_RES_VALID); }
        self.w(m, IMM_CMD_UPPER_WORD, upper);
        self.w(m, IMM_CMD_LOWER_QWORD, lower);
        self.wait(m, IMM_CMD_STS, |v| v & IMM_RES_VALID != 0)?;
        let hi = self.r(m, IMM_RESP_UPPER_WORD) as u64;
        let lo = self.r(m, IMM_RESP_LOWER_QWORD) as u64;
        self.w(m, IMM_CMD_STS, IMM_RES_VALID);
        self.wait(m, IMM_CMD_STS, |v| v & IMM_RES_VALID == 0)?;
        Ok(hi << 32 | lo)
    }

    /// The command words for one register: (upper, lower).
    pub fn words(device: u8, write: bool, addr: u16, data: u8) -> (u32, u32) {
        let upper = (device as u32 & 0xf) << 8 | (if write { 3 } else { 2 }) << 12 | (addr >> 8) as u32;
        let lower = ((addr & 0xff) as u32) << 24 | (data as u32) << 7;
        (upper, lower)
    }

    fn reply(response: u64) -> Reply {
        if response & 1 != 0 { Reply::Ack((response >> 7) as u8) }
        else if response & 2 != 0 { Reply::Nak }
        else { Reply::Ignored }
    }

    /// Points the peripheral's paging registers at `addr` and returns the 16-bit
    /// address to send, for addresses past the unpaged range.
    fn page(&self, m: &mut impl Mmio, device: u8, addr: u32) -> Result<Result<u16, Reply>, Error> {
        if addr < NO_PAGE_END { return Ok(Ok(addr as u16)); }
        for (reg, value) in [(SCP_ADDRPAGE1, (addr >> 23) as u8), (SCP_ADDRPAGE2, (addr >> 15) as u8)] {
            let (u, l) = Self::words(device, true, reg as u16, value);
            match Self::reply(self.command(m, u, l)?) {
                Reply::Ack(_) => {}
                other => return Ok(Err(other)),
            }
        }
        Ok(Ok((addr & 0x7fff) as u16 | 0x8000))
    }

    /// Reads one register of device `device` (32-bit addresses are paged).
    pub fn read(&self, m: &mut impl Mmio, device: u8, addr: u32) -> Result<Reply, Error> {
        let a = match self.page(m, device, addr)? { Ok(a) => a, Err(r) => return Ok(r) };
        let (u, l) = Self::words(device, false, a, 0);
        Ok(Self::reply(self.command(m, u, l)?))
    }

    /// Writes one register of device `device`.
    pub fn write(&self, m: &mut impl Mmio, device: u8, addr: u32, value: u8) -> Result<Reply, Error> {
        let a = match self.page(m, device, addr)? { Ok(a) => a, Err(r) => return Ok(r) };
        let (u, l) = Self::words(device, true, a, value);
        Ok(Self::reply(self.command(m, u, l)?))
    }

    /// Every device number's status (0 = unnumbered peripherals).
    pub fn ping(&self, m: &mut impl Mmio) -> Result<[Status; 12], Error> {
        let r = self.command(m, 0, 0)?;
        let bits = (r >> 7 & 0xff) | (r >> 24 & 0xffff) << 8;
        let mut out = [Status::Unattached; 12];
        for (i, s) in out.iter_mut().enumerate() { *s = Status::from_bits(bits >> (i * 2)); }
        Ok(out)
    }

    /// Numbers every peripheral waiting at device 0: reads its id, gives it the
    /// lowest free number. Returns how many were numbered into `out`.
    pub fn enumerate(&mut self, m: &mut impl Mmio, out: &mut [Peripheral]) -> Result<usize, Error> {
        let mut n = 0;
        // Each pass numbers one; a bus can hold at most MAX_DEVICES.
        for _ in 0..MAX_DEVICES {
            if self.ping(m)?[0] != Status::Attached { break; }
            let mut id = [0u8; 6];
            for (i, b) in id.iter_mut().enumerate() {
                match self.read(m, 0, SCP_DEVID_0 + i as u32)? { Reply::Ack(v) => *b = v, _ => return Ok(n) }
            }
            let Some(number) = (1..=MAX_DEVICES).find(|d| self.numbers & 1 << d == 0) else { break };
            // It answers the write as device 0, or has already moved to its number.
            let took = matches!(self.write(m, 0, SCP_DEVNUMBER, number)?, Reply::Ack(_));
            if !took && self.ping(m)?[number as usize] != Status::Attached {
                break;
            }
            self.numbers |= 1 << number;
            if n < out.len() { out[n] = Peripheral { number, id: DeviceId::from_bytes(id) }; }
            n += 1;
        }
        Ok(n)
    }

    /// Readies a numbered peripheral the way the bus core does on attach (Linux
    /// `sdw_initialize_slave`, with the AMD manager's quirks
    /// `CLEAR_INITIAL_CLASH | CLEAR_INITIAL_PARITY`): clock base and scale for
    /// both banks, stale clash/parity flags cleared, SCP and DP0 interrupts on.
    pub fn initialize(&self, m: &mut impl Mmio, device: u8, link: &Link, setup: &PeripheralSetup) -> Result<(), Error> {
        let ok = |r: Reply| match r { Reply::Ack(v) => Ok(v), _ => Err(Error::Nak) };
        if setup.clock_scaling {
            let (base, index) = clock_scale(MCLK_HZ, link.max_clock_hz).ok_or(Error::Unsupported(0))?;
            ok(self.write(m, device, SCP_BUS_CLOCK_BASE, base)?)?;
            ok(self.write(m, device, SCP_BUSCLOCK_SCALE_B0, index)?)?;
            ok(self.write(m, device, SCP_BUSCLOCK_SCALE_B1, index)?)?;
        }
        if ok(self.read(m, device, SCP_INT1)?)? & SCP_INT1_BUS_CLASH != 0 {
            ok(self.write(m, device, SCP_INT1, SCP_INT1_BUS_CLASH)?)?;
        }
        if !setup.invalid_initial_parity && ok(self.read(m, device, SCP_INT1)?)? & SCP_INT1_PARITY != 0 {
            ok(self.write(m, device, SCP_INT1, SCP_INT1_PARITY)?)?;
        }
        let mask = ok(self.read(m, device, SCP_INTMASK1)?)?;
        ok(self.write(m, device, SCP_INTMASK1, mask | setup.scp_int1_mask)?)?;
        if let Some(imp) = setup.dp0_imp_def {
            let want = imp | DP0_INT_PORT_READY | DP0_INT_BRA_FAILURE;
            let mask = ok(self.read(m, device, DP0_INTMASK)?)?;
            ok(self.write(m, device, DP0_INTMASK, mask | want)?)?;
        }
        Ok(())
    }

    /// Takes and clears this manager's state-change interrupt: (0to7, 8to11).
    pub fn take_state_change(&self, m: &mut impl Mmio) -> (u32, u32) {
        let hi = self.r(m, STATE_CHANGE_STATUS_8TO11);
        let lo = self.r(m, STATE_CHANGE_STATUS_0TO7);
        self.w(m, STATE_CHANGE_STATUS_8TO11, 0);
        self.w(m, STATE_CHANGE_STATUS_0TO7, 0);
        (lo, hi)
    }
}
