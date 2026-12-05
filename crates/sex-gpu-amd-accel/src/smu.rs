// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The power-management firmware (PMFW) on the SMU (IP block MP1), spoken to
//! through its message mailbox, for SMU 14.0.0/14.0.1/14.0.4 APUs (Phoenix 2,
//! Strix Point, Strix Halo, Krackan).
//!
//! Message ids and response codes come from AMD's MIT-licensed
//! `smu_v14_0_0_ppsmc.h`; the three mailbox registers (message, argument,
//! response = MP1 C2PMSG_66/82/90 at dword 0x282/0x292/0x29a of segment 0) from
//! the same driver's register list.
//!
//! On an APU the platform loads PMFW itself; the GPU driver only talks to it.
//! One message at a time:
//! 1. wait until the response register is non-zero (the previous message has
//!    an answer),
//! 2. clear the response, write the argument, write the message id,
//! 3. wait for a non-zero response; 1 = OK, then read the argument register
//!    back for the result.

use crate::{psp::Delay, Error, Mmio, Segments};

pub mod reg {
    /// Message id register (MP1 C2PMSG_66).
    pub const MSG: u32 = 0x0282;
    /// Argument in, result out (MP1 C2PMSG_82).
    pub const ARG: u32 = 0x0292;
    /// Response code (MP1 C2PMSG_90).
    pub const RESP: u32 = 0x029a;
}

/// Response codes (`PPSMC_Result_*`).
pub mod resp {
    pub const OK: u32 = 0x01;
    pub const FAILED: u32 = 0xFF;
    pub const UNKNOWN_CMD: u32 = 0xFE;
    pub const REJECTED_PREREQ: u32 = 0xFD;
    /// PMFW is busy: send the same message again.
    pub const BUSY: u32 = 0xFC;
}

/// Messages (`PPSMC_MSG_*`, PMFW interface 1.0).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    TestMessage = 0x01,
    GetPmfwVersion = 0x02,
    GetDriverIfVersion = 0x03,
    PowerDownVcn1 = 0x04,
    PowerUpVcn1 = 0x05,
    PowerDownVcn0 = 0x06,
    PowerUpVcn0 = 0x07,
    SetHardMinVcn0 = 0x08,
    SetSoftMinGfxclk = 0x09,
    SetHardMinVcn1 = 0x0A,
    SetSoftMinVcn1 = 0x0B,
    PrepareMp1ForUnload = 0x0C,
    SetDriverDramAddrHigh = 0x0D,
    SetDriverDramAddrLow = 0x0E,
    TransferTableSmu2Dram = 0x0F,
    TransferTableDram2Smu = 0x10,
    GfxDeviceDriverReset = 0x11,
    GetEnabledSmuFeatures = 0x12,
    SetHardMinSocclkByFreq = 0x13,
    SetSoftMinFclk = 0x14,
    SetSoftMinVcn0 = 0x15,
    EnableGfxImu = 0x16,
    AllowGfxOff = 0x19,
    DisallowGfxOff = 0x1A,
    SetSoftMaxGfxClk = 0x1B,
    SetHardMinGfxClk = 0x1C,
    SetSoftMaxSocclkByFreq = 0x1D,
    SetSoftMaxFclkByFreq = 0x1E,
    SetSoftMaxVcn0 = 0x1F,
    PowerDownJpeg0 = 0x21,
    PowerUpJpeg0 = 0x22,
    SetHardMinFclkByFreq = 0x23,
    SetSoftMinSocclkByFreq = 0x24,
    AllowZstates = 0x25,
    PowerDownJpeg1 = 0x26,
    PowerUpJpeg1 = 0x27,
    SetSoftMaxVcn1 = 0x28,
    PowerDownIspByTile = 0x29,
    PowerUpIspByTile = 0x2A,
    PowerDownUmsch = 0x2D,
    PowerUpUmsch = 0x2E,
    PowerUpVpe = 0x31,
    PowerDownVpe = 0x32,
    EnableLSdma = 0x34,
    DisableLSdma = 0x35,
}

/// Argument of [`Msg::EnableGfxImu`]: let the IMU power GFX up with GFXOFF
/// allowed (what a PSP-loaded GFX wants).
pub const IMU_GFXOFF_ENABLE: u32 = 1;
/// Arguments of [`Msg::GfxDeviceDriverReset`].
pub const MODE1_RESET: u32 = 1;
pub const MODE2_RESET: u32 = 2;
/// Arguments of [`Msg::AllowZstates`].
pub const ZSTATES_OFF: u32 = 0;
pub const ZSTATES_Z8: u32 = 8;
pub const ZSTATES_Z9: u32 = 9;

/// PMFW version word, `program.major.minor.debug`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    pub program: u8,
    pub major: u8,
    pub minor: u8,
    pub debug: u8,
}

impl Version {
    pub fn from_word(w: u32) -> Version {
        Version { program: (w >> 24) as u8, major: (w >> 16) as u8, minor: (w >> 8) as u8, debug: w as u8 }
    }
}

/// The PMFW mailbox, following the Linux driver's v1 message protocol
/// (`smu_msg_v1_send_msg` in `smu_cmn.c`) step for step.
pub struct Smu {
    mp1: Segments,
    /// Response polls per wait, `poll_us` apart. Linux: `usec_timeout * 20`
    /// polls of 1 us (100 ms * 20 = 2 s) for SMU 14.0.0-family APUs.
    pub polls: u32,
    pub poll_us: u32,
    /// BUSY retries. Linux does not retry (it returns -EBUSY); AMD's header
    /// says the client may retry after 10 us. Default 0, like Linux.
    pub busy_retries: u32,
    /// No message sent yet: Linux skips the pre-poll for the first message
    /// after driver load, because the response register may still read 0.
    first: bool,
    /// PMFW answered with a code outside the protocol: like Linux, refuse
    /// every later message.
    hung: bool,
}

fn known(code: u32) -> bool {
    matches!(code, resp::OK | resp::FAILED | resp::UNKNOWN_CMD | resp::REJECTED_PREREQ | resp::BUSY)
}

impl Smu {
    pub fn new(mp1: Segments) -> Smu {
        Smu { mp1, polls: 2_000_000, poll_us: 1, busy_retries: 0, first: true, hung: false }
    }

    fn r(&self, dword: u32) -> u32 { self.mp1.reg(0, dword) }

    /// Poll the response register until non-zero; 0 if it never is.
    fn poll(&self, m: &mut impl Mmio, d: &mut impl Delay) -> u32 {
        let at = self.r(reg::RESP);
        for _ in 0..self.polls.max(1) {
            let v = m.read(at);
            if v != 0 {
                return v;
            }
            d.delay_us(self.poll_us);
        }
        0
    }

    pub fn is_hung(&self) -> bool { self.hung }

    /// Send `msg` with `arg`; returns what PMFW left in the argument register.
    pub fn send(&mut self, m: &mut impl Mmio, d: &mut impl Delay, msg: Msg, arg: u32) -> Result<u32, Error> {
        let at = self.r(reg::RESP);
        if self.hung {
            return Err(Error::Smu { msg: msg as u32, resp: m.read(at) });
        }
        let mut tries = 0;
        loop {
            // Pre-poll: the previous message must have an answer. Skipped for
            // the very first message.
            if !core::mem::take(&mut self.first) {
                match self.poll(m, d) {
                    0 => return Err(Error::Timeout(at)),
                    c if !known(c) => return Err(Error::Smu { msg: msg as u32, resp: c }),
                    _ => {}
                }
            }
            m.write(at, 0);
            m.write(self.r(reg::ARG), arg);
            m.write(self.r(reg::MSG), msg as u32);
            match self.poll(m, d) {
                0 => return Err(Error::Timeout(at)),
                resp::OK => return Ok(m.read(self.r(reg::ARG))),
                resp::BUSY if tries < self.busy_retries => {
                    tries += 1;
                    d.delay_us(10);
                }
                c => {
                    if !known(c) {
                        self.hung = true;
                    }
                    return Err(Error::Smu { msg: msg as u32, resp: c });
                }
            }
        }
    }

    /// Is PMFW alive and answering? (TestMessage only has to come back OK.)
    pub fn test(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<(), Error> {
        self.send(m, d, Msg::TestMessage, 0).map(|_| ())
    }

    pub fn pmfw_version(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<Version, Error> {
        self.send(m, d, Msg::GetPmfwVersion, 0).map(Version::from_word)
    }

    pub fn driver_if_version(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<u32, Error> {
        self.send(m, d, Msg::GetDriverIfVersion, 0)
    }

    /// Enabled PMFW feature bits (argument 0 asks for the low word, 1 the high).
    pub fn enabled_features(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<u64, Error> {
        let lo = self.send(m, d, Msg::GetEnabledSmuFeatures, 0)?;
        let hi = self.send(m, d, Msg::GetEnabledSmuFeatures, 1)?;
        Ok(lo as u64 | (hi as u64) << 32)
    }

    /// After PSP has loaded the IMU firmware: let the IMU power GFX up.
    pub fn power_up_gfx_by_imu(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<(), Error> {
        self.send(m, d, Msg::EnableGfxImu, IMU_GFXOFF_ENABLE).map(|_| ())
    }

    pub fn gfx_off(&mut self, m: &mut impl Mmio, d: &mut impl Delay, allow: bool) -> Result<(), Error> {
        let msg = if allow { Msg::AllowGfxOff } else { Msg::DisallowGfxOff };
        self.send(m, d, msg, 0).map(|_| ())
    }

    /// Limit the GFX clock range (MHz); `None` leaves a bound alone. As the
    /// Linux driver does (`smu_v14_0_0_set_soft_freq_limited_range`): soft
    /// minimum first (a hard minimum would override the soft maximum), then
    /// soft maximum; the answer to the last message sent decides.
    pub fn gfx_clock_range(&mut self, m: &mut impl Mmio, d: &mut impl Delay, soft_min: Option<u32>, soft_max: Option<u32>) -> Result<(), Error> {
        if let (Some(lo), Some(hi)) = (soft_min, soft_max) {
            if lo > hi {
                return Err(Error::BadArgument);
            }
        }
        let mut r = Ok(());
        if let Some(lo) = soft_min {
            r = self.send(m, d, Msg::SetSoftMinGfxclk, lo).map(|_| ());
        }
        if let Some(hi) = soft_max {
            r = self.send(m, d, Msg::SetSoftMaxGfxClk, hi).map(|_| ());
        }
        r
    }

    /// Power video engine instance `inst` (0 or 1) up or down. Argument
    /// `inst << 16`, as the Linux driver sends (`smu_v14_0_set_vcn_enable`).
    pub fn vcn_power(&mut self, m: &mut impl Mmio, d: &mut impl Delay, inst: u32, on: bool) -> Result<(), Error> {
        let msg = match (inst, on) {
            (0, true) => Msg::PowerUpVcn0,
            (0, false) => Msg::PowerDownVcn0,
            (1, true) => Msg::PowerUpVcn1,
            (1, false) => Msg::PowerDownVcn1,
            _ => return Err(Error::BadArgument),
        };
        self.send(m, d, msg, inst << 16).map(|_| ())
    }

    /// Power JPEG instance `inst` up or down (instance 1 exists on SMU 14.0.1,
    /// Strix Halo). Argument `inst << 16` (`smu_v14_0_set_jpeg_enable`).
    pub fn jpeg_power(&mut self, m: &mut impl Mmio, d: &mut impl Delay, inst: u32, on: bool) -> Result<(), Error> {
        let msg = match (inst, on) {
            (0, true) => Msg::PowerUpJpeg0,
            (0, false) => Msg::PowerDownJpeg0,
            (1, true) => Msg::PowerUpJpeg1,
            (1, false) => Msg::PowerDownJpeg1,
            _ => return Err(Error::BadArgument),
        };
        self.send(m, d, msg, inst << 16).map(|_| ())
    }

    /// Tell PMFW where the driver table lives (GPU address), for clock and
    /// metrics table transfers.
    pub fn set_driver_table(&mut self, m: &mut impl Mmio, d: &mut impl Delay, addr: u64) -> Result<(), Error> {
        self.send(m, d, Msg::SetDriverDramAddrHigh, (addr >> 32) as u32)?;
        self.send(m, d, Msg::SetDriverDramAddrLow, addr as u32).map(|_| ())
    }

    /// Before the GPU driver goes away (shutdown, hotswap of the GPU service).
    pub fn prepare_for_unload(&mut self, m: &mut impl Mmio, d: &mut impl Delay) -> Result<(), Error> {
        self.send(m, d, Msg::PrepareMp1ForUnload, 0).map(|_| ())
    }
}
