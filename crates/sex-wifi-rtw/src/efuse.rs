// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The RTL8852C's efuse: the one-time-programmable calibration store that
//! holds the MAC address, the RF front-end type, the crystal trim, TSSI and
//! RX-gain offsets and the factory trims. Read once, after the firmware is up
//! (rtw89 reads it between the probe-time download and the first power-off).
//!
//! Two physical stores are read byte by byte:
//! - the main efuse ("DDV"), through `EFUSE_CTRL`, with the efuse power cut
//!   opened around the dump;
//! - a small second efuse ("DAV") behind the analog block, through XTAL SI.
//!
//! Each physical map is packed: after a few security-control bytes come
//! entries of a two-byte header (block index, word-enable mask) followed by
//! the enabled 16-bit words. Unpacking gives the logical map, which has a
//! fixed layout (`layout`). A separate stretch of the main efuse ("phycap",
//! at 0x590) holds the factory trims and is read raw.
//!
//! Everything is driven one bounded step at a time (`Reader::advance`), like
//! `boot::Boot`; the caller owns the buffers (`Maps`), nothing allocates.
//! A failed dump is retried from its first byte, five attempts in all.

use crate::regs::{self as r, xtal};
use crate::seq::{xtal_read, xtal_write, Progress};
use crate::Mmio;

/// RTL8852C sizes (rtw8852c_chip_info).
pub const SEC_CTRL_SIZE: usize = 4;
pub const PHYSICAL_SIZE: usize = 1216;
pub const LOGICAL_SIZE: usize = 2048;
pub const DAV_PHY_SIZE: usize = 96;
pub const DAV_LOG_SIZE: usize = 16;
pub const PHYCAP_ADDR: u32 = 0x590;
pub const PHYCAP_SIZE: usize = 0x60;

/// Efuse version byte in the main efuse; the version is its high nibble, 15 = none.
pub const EF_FV_OFFSET: u32 = 0x5ea;

/// Whole-dump attempts before giving up.
pub const ATTEMPTS: u8 = 5;
/// A DDV byte must be ready within 1 s.
pub const EFUSE_WAIT_US: u32 = 1_000_000;
/// The DAV ready bit must rise within 10 ms.
pub const DAV_WAIT_US: u32 = 10_000;
/// Settle time after the first half of opening / closing the power cut.
pub const PWR_CUT_SETTLE_US: u32 = 1000;
/// Each XTAL SI command finishes within 50 ms (same bound as power-on).
pub const XTAL_WAIT_US: u32 = crate::power::XTAL_WAIT_US;
/// The value written to the DAV control register before each address
/// (mode select 1, everything else clear).
const DAV_CTRL_START: u8 = 0x40;
/// Bytes read per `advance` call before yielding.
const BYTES_PER_CALL: u32 = 64;

/// Which physical store a dump reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    Ddv,
    Dav,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DumpFailure {
    /// `EFUSE_CTRL` never reported this address ready.
    NotReady { addr: u32 },
    /// An XTAL SI command (to this analog register) did not finish.
    Xtal { addr: u32, offset: u8 },
    /// The DAV efuse never raised its ready bit for this address.
    DavNotReady { addr: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    CutOn,
    CutOnSettle,
    Byte,
    CutOff,
    CutOffSettle,
    /// DAV: 0..=3 the address writes, 4 polling ready, 5 reading the value.
    Dav(u8),
    Done,
}

/// One physical dump of `out.len()` bytes from `start`, with retries.
#[derive(Clone, Debug)]
pub struct Dump {
    pub path: Path,
    start: u32,
    pos: u32,
    phase: Phase,
    issued: bool,
    deadline: Option<u64>,
    xtal_issued: bool,
    xtal_deadline: Option<u64>,
    /// Failed attempts so far.
    pub attempt: u8,
    pub last_failure: Option<DumpFailure>,
    /// Register reads spent polling.
    pub polls: u32,
}

impl Dump {
    pub fn new(path: Path, start: u32) -> Self {
        Self {
            path, start, pos: 0, phase: Self::first(path), issued: false, deadline: None,
            xtal_issued: false, xtal_deadline: None, attempt: 0, last_failure: None, polls: 0,
        }
    }

    fn first(path: Path) -> Phase { if path == Path::Ddv { Phase::CutOn } else { Phase::Dav(0) } }

    pub fn done(&self) -> bool { self.phase == Phase::Done }

    /// Runs until the next wait; `Done` once `out` is filled. An empty `out`
    /// reads nothing.
    pub fn advance(&mut self, m: &mut impl Mmio, out: &mut [u8], now_us: u64) -> Result<Progress, DumpFailure> {
        if out.is_empty() { self.phase = Phase::Done; }
        let mut bytes = 0;
        loop {
            match self.phase {
                Phase::Done => return Ok(Progress::Done),
                Phase::CutOn => {
                    set8(m, r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK as u8, true);
                    set16(m, r::SYS_ISO_CTRL, r::PWC_EV2EF_B14 as u16, true);
                    self.deadline = Some(now_us + PWR_CUT_SETTLE_US as u64);
                    self.phase = Phase::CutOnSettle;
                    return Ok(Progress::More { wait_us: PWR_CUT_SETTLE_US });
                }
                Phase::CutOnSettle | Phase::CutOffSettle => {
                    if let Some(t) = self.deadline {
                        if now_us < t { return Ok(Progress::More { wait_us: (t - now_us) as u32 }); }
                    }
                    self.deadline = None;
                    if self.phase == Phase::CutOnSettle {
                        set16(m, r::SYS_ISO_CTRL, r::PWC_EV2EF_B15 as u16, true);
                        set16(m, r::SYS_ISO_CTRL, r::ISO_EB2CORE as u16, false);
                        self.phase = Phase::Byte;
                    } else {
                        set16(m, r::SYS_ISO_CTRL, r::PWC_EV2EF_B14 as u16, false);
                        set8(m, r::PMC_DBG_CTRL2, r::SYSON_DIS_PMCR_WRMSK as u8, false);
                        self.phase = Phase::Done;
                    }
                }
                Phase::Byte => {
                    let Some(slot) = out.get_mut(self.pos as usize) else { self.phase = Phase::CutOff; continue };
                    let addr = self.start + self.pos;
                    if !self.issued {
                        m.write32(r::EFUSE_CTRL, (addr << r::EF_ADDR_SHIFT) & r::EF_ADDR_MASK & !r::EF_RDY);
                        self.issued = true;
                        self.deadline = Some(now_us + EFUSE_WAIT_US as u64);
                    }
                    self.polls += 1;
                    let v = m.read32(r::EFUSE_CTRL);
                    if v & r::EF_RDY == 0 {
                        if expired(self.deadline, now_us) { return self.fail(DumpFailure::NotReady { addr }); }
                        return Ok(Progress::More { wait_us: 1 });
                    }
                    *slot = v as u8;
                    self.pos += 1;
                    self.issued = false;
                    self.deadline = None;
                    bytes += 1;
                    if bytes >= BYTES_PER_CALL { return Ok(Progress::More { wait_us: 0 }); }
                }
                Phase::CutOff => {
                    set16(m, r::SYS_ISO_CTRL, r::ISO_EB2CORE as u16, true);
                    set16(m, r::SYS_ISO_CTRL, r::PWC_EV2EF_B15 as u16, false);
                    self.deadline = Some(now_us + PWR_CUT_SETTLE_US as u64);
                    self.phase = Phase::CutOffSettle;
                    return Ok(Progress::More { wait_us: PWR_CUT_SETTLE_US });
                }
                Phase::Dav(step) => {
                    if self.pos as usize >= out.len() { self.phase = Phase::Done; continue; }
                    let addr = self.start + self.pos;
                    match step {
                        0..=3 => {
                            let (offset, value, mask) = match step {
                                0 => (xtal::EF_CTRL, DAV_CTRL_START, 0xff),
                                1 => (xtal::EF_LOW_ADDR, addr as u8, 0xff),
                                2 => (xtal::EF_CTRL, (addr >> 8) as u8, xtal::EF_HIGH_ADDR),
                                _ => (xtal::EF_CTRL, 0, xtal::EF_MODE_SEL),
                            };
                            match self.xtal(m, now_us, xtal_write(offset, value, mask), addr, offset) {
                                Ok(None) => return Ok(Progress::More { wait_us: 50 }),
                                Ok(Some(_)) => {
                                    if step == 3 { self.deadline = Some(now_us + DAV_WAIT_US as u64); }
                                    self.phase = Phase::Dav(step + 1);
                                }
                                Err(f) => return self.fail(f),
                            }
                        }
                        4 => match self.xtal(m, now_us, xtal_read(xtal::EF_CTRL), addr, xtal::EF_CTRL) {
                            Ok(None) => return Ok(Progress::More { wait_us: 50 }),
                            Ok(Some(v)) if v & xtal::EF_RDY != 0 => { self.deadline = None; self.phase = Phase::Dav(5); }
                            Ok(Some(_)) => {
                                if expired(self.deadline, now_us) { return self.fail(DumpFailure::DavNotReady { addr }); }
                                return Ok(Progress::More { wait_us: 1 });
                            }
                            // The ready poll gives up once a read fails (a failed
                            // read outlasts the 10 ms ready bound).
                            Err(f) => return self.fail(f),
                        },
                        _ => match self.xtal(m, now_us, xtal_read(xtal::EF_READ_VAL), addr, xtal::EF_READ_VAL) {
                            Ok(None) => return Ok(Progress::More { wait_us: 50 }),
                            Ok(Some(v)) => {
                                out[self.pos as usize] = v;
                                self.pos += 1;
                                self.phase = Phase::Dav(0);
                                bytes += 1;
                                if bytes >= BYTES_PER_CALL { return Ok(Progress::More { wait_us: 0 }); }
                            }
                            Err(f) => return self.fail(f),
                        },
                    }
                }
            }
        }
    }

    /// One XTAL SI command: `Some(data)` once the chip has finished it.
    fn xtal(&mut self, m: &mut impl Mmio, now_us: u64, word: u32, addr: u32, offset: u8) -> Result<Option<u8>, DumpFailure> {
        if !self.xtal_issued {
            m.write32(r::WLAN_XTAL_SI_CTRL, word);
            self.xtal_issued = true;
            self.xtal_deadline = Some(now_us + XTAL_WAIT_US as u64);
        }
        self.polls += 1;
        let v = m.read32(r::WLAN_XTAL_SI_CTRL);
        if v & r::XTAL_SI_CMD_POLL != 0 {
            if expired(self.xtal_deadline, now_us) { return Err(DumpFailure::Xtal { addr, offset }); }
            return Ok(None);
        }
        self.xtal_issued = false;
        self.xtal_deadline = None;
        Ok(Some((v >> r::XTAL_SI_DATA_SHIFT) as u8))
    }

    /// Starts the dump over, or gives up after the fifth failure. A DDV
    /// failure leaves the power cut open; the next attempt opens it again.
    fn fail(&mut self, f: DumpFailure) -> Result<Progress, DumpFailure> {
        self.last_failure = Some(f);
        self.attempt += 1;
        if self.attempt >= ATTEMPTS { return Err(f); }
        self.pos = 0;
        self.phase = Self::first(self.path);
        self.issued = false;
        self.xtal_issued = false;
        self.deadline = None;
        self.xtal_deadline = None;
        Ok(Progress::More { wait_us: 0 })
    }
}

fn expired(deadline: Option<u64>, now_us: u64) -> bool { deadline.map_or(false, |t| now_us >= t) }

fn set8(m: &mut impl Mmio, reg: u32, bits: u8, on: bool) {
    let v = m.read8(reg);
    m.write8(reg, if on { v | bits } else { v & !bits });
}

fn set16(m: &mut impl Mmio, reg: u32, bits: u16, on: bool) {
    let v = m.read16(reg);
    m.write16(reg, if on { v | bits } else { v & !bits });
}

/// Why a physical map does not unpack (rtw89 answers -EINVAL for both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalError {
    /// Physical offset of the word that would be copied.
    pub phy_idx: usize,
    /// Logical offset it would be copied to.
    pub log_idx: usize,
}

/// Unpacks a physical map into `log` (which is first filled with 0xff).
/// The bounds are the two slices' lengths: for the main efuse those are the
/// chip's physical and logical sizes, exactly as rtw89 checks them; for the
/// DAV map they are the DAV sizes (rtw89 checks the DAV map against the main
/// sizes, which would let a corrupt DAV map write past its 16 bytes).
/// Returns the number of words copied.
pub fn decode_logical(phy: &[u8], log: &mut [u8]) -> Result<usize, LogicalError> {
    log.fill(0xff);
    let end = phy.len().saturating_sub(SEC_CTRL_SIZE);
    let mut idx = SEC_CTRL_SIZE;
    let mut words = 0;
    while idx < end {
        let (h1, h2) = (phy[idx], phy[idx + 1]);
        if h1 == 0xff || h2 == 0xff { break; }
        let block = ((h1 as usize & 0x0f) << 4) | (h2 as usize >> 4);
        // A set word-enable bit means the word is absent.
        let enables = h2 & 0x0f;
        idx += 2;
        for word in 0..4 {
            if enables & (1 << word) != 0 { continue; }
            let at = (block << 3) + (word << 1);
            if idx + 2 > end || at + 2 > log.len() { return Err(LogicalError { phy_idx: idx, log_idx: at }); }
            log[at] = phy[idx];
            log[at + 1] = phy[idx + 1];
            idx += 2;
            words += 1;
        }
    }
    Ok(words)
}

/// Offsets in the RTL8852C logical map (struct rtw8852c_efuse).
pub mod layout {
    /// Per-path TSSI offsets: 6 CCK groups, 5 2.4 GHz BW40 groups, 7 spare,
    /// 14 5 GHz groups (32 bytes).
    pub const PATH_A_TSSI: usize = 0x210;
    pub const PATH_B_TSSI: usize = 0x23a;
    pub const TSSI_CCK: usize = 0;
    pub const TSSI_BW40: usize = 6;
    pub const TSSI_5G: usize = 18;
    pub const XTAL_K: usize = 0x2b9;
    pub const RFE_TYPE: usize = 0x2ca;
    pub const COUNTRY_CODE: usize = 0x2cb;
    pub const PATH_A_THERM: usize = 0x2d0;
    pub const PATH_B_THERM: usize = 0x2d1;
    pub const RX_GAIN_2G_OFDM: usize = 0x2d4;
    pub const RX_GAIN_2G_CCK: usize = 0x2d6;
    pub const RX_GAIN_5G_LOW: usize = 0x2d8;
    pub const RX_GAIN_5G_MID: usize = 0x2da;
    pub const RX_GAIN_5G_HIGH: usize = 0x2dc;
    pub const TSSI_6G_A: usize = 0x300;
    pub const TSSI_6G_B: usize = 0x32a;
    /// Eight 6 GHz RX gain bytes, every other byte: L0, L1, M0, M1, H0, H1, UH0, UH1.
    pub const RX_GAIN_6G: usize = 0x3a8;
    /// The MAC address of a PCIe part (the USB one sits at 0x488).
    pub const MAC_ADDR_PCIE: usize = 0x400;
}

pub const TSSI_CCK_GROUPS: usize = 6;
pub const TSSI_MCS_2G_GROUPS: usize = 5;
pub const TSSI_MCS_5G_GROUPS: usize = 14;
pub const TSSI_MCS_GROUPS: usize = TSSI_MCS_2G_GROUPS + TSSI_MCS_5G_GROUPS;
pub const TSSI_MCS_6G_GROUPS: usize = 32;
pub const TSSI_TRIM_GROUPS: usize = 8;
pub const TSSI_TRIM_6G_GROUPS: usize = 16;

/// RX gain offset bands, in rtw89's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum GainBand { Cck2g, Ofdm2g, Low5g, Mid5g, High5g, L0_6g, L1_6g, M0_6g, M1_6g, H0_6g, H1_6g, Uh0_6g, Uh1_6g }
pub const GAIN_BANDS: usize = 13;

/// One RX gain byte: path A in the high nibble, path B in the low one, each a
/// signed 4-bit value. The byte counts as programmed unless it is 0xff.
pub fn decode_gain(byte: u8) -> (i8, i8, bool) {
    (((byte as i8) >> 4), (((byte << 4) as i8) >> 4), byte != 0xff)
}

/// What the logical map says (PCIe part).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub mac_addr: [u8; 6],
    pub rfe_type: u8,
    pub xtal_cap: u8,
    pub country_code: [u8; 2],
    /// TSSI thermal reference, path A and B.
    pub thermal: [u8; 2],
    pub tssi_cck: [[i8; TSSI_CCK_GROUPS]; 2],
    /// 2.4 GHz BW40 groups then 5 GHz groups.
    pub tssi_mcs: [[i8; TSSI_MCS_GROUPS]; 2],
    pub tssi_6g_mcs: [[i8; TSSI_MCS_6G_GROUPS]; 2],
    /// [path][GainBand].
    pub gain_offset: [[i8; GAIN_BANDS]; 2],
    /// At least one gain byte was programmed.
    pub gain_offset_valid: bool,
}

fn signed<const N: usize>(b: &[u8]) -> [i8; N] {
    let mut out = [0i8; N];
    for (o, &v) in out.iter_mut().zip(b) { *o = v as i8; }
    out
}

pub fn parse_logical(map: &[u8; LOGICAL_SIZE]) -> Info {
    use layout as l;
    let tssi = |base: usize| {
        let cck: [i8; TSSI_CCK_GROUPS] = signed(&map[base + l::TSSI_CCK..]);
        let mut mcs = [0i8; TSSI_MCS_GROUPS];
        mcs[..TSSI_MCS_2G_GROUPS].copy_from_slice(&signed::<TSSI_MCS_2G_GROUPS>(&map[base + l::TSSI_BW40..]));
        mcs[TSSI_MCS_2G_GROUPS..].copy_from_slice(&signed::<TSSI_MCS_5G_GROUPS>(&map[base + l::TSSI_5G..]));
        (cck, mcs)
    };
    let (cck_a, mcs_a) = tssi(l::PATH_A_TSSI);
    let (cck_b, mcs_b) = tssi(l::PATH_B_TSSI);
    let mut gain_bytes = [0u8; GAIN_BANDS];
    gain_bytes[GainBand::Cck2g as usize] = map[l::RX_GAIN_2G_CCK];
    gain_bytes[GainBand::Ofdm2g as usize] = map[l::RX_GAIN_2G_OFDM];
    gain_bytes[GainBand::Low5g as usize] = map[l::RX_GAIN_5G_LOW];
    gain_bytes[GainBand::Mid5g as usize] = map[l::RX_GAIN_5G_MID];
    gain_bytes[GainBand::High5g as usize] = map[l::RX_GAIN_5G_HIGH];
    for i in 0..8 { gain_bytes[GainBand::L0_6g as usize + i] = map[l::RX_GAIN_6G + 2 * i]; }
    let mut gain_offset = [[0i8; GAIN_BANDS]; 2];
    let mut gain_offset_valid = false;
    for (band, &b) in gain_bytes.iter().enumerate() {
        let (a, bb, valid) = decode_gain(b);
        gain_offset[0][band] = a;
        gain_offset[1][band] = bb;
        gain_offset_valid |= valid;
    }
    let mut mac_addr = [0u8; 6];
    mac_addr.copy_from_slice(&map[l::MAC_ADDR_PCIE..l::MAC_ADDR_PCIE + 6]);
    Info {
        mac_addr,
        rfe_type: map[l::RFE_TYPE],
        xtal_cap: map[l::XTAL_K],
        country_code: [map[l::COUNTRY_CODE], map[l::COUNTRY_CODE + 1]],
        thermal: [map[l::PATH_A_THERM], map[l::PATH_B_THERM]],
        tssi_cck: [cck_a, cck_b],
        tssi_mcs: [mcs_a, mcs_b],
        tssi_6g_mcs: [signed(&map[l::TSSI_6G_A..]), signed(&map[l::TSSI_6G_B..])],
        gain_offset,
        gain_offset_valid,
    }
}

/// Factory trims from the phycap stretch of the main efuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phycap {
    /// Zero everywhere unless some TSSI trim byte (either band) was programmed.
    pub tssi_trim: [[i8; TSSI_TRIM_GROUPS]; 2],
    pub tssi_trim_6g: [[i8; TSSI_TRIM_6G_GROUPS]; 2],
    pub tssi_trim_programmed: bool,
    pub thermal_trim: [u8; 2],
    pub thermal_trim_programmed: bool,
    /// 2.4 GHz bias in bits 3:0, 5 GHz in 7:4.
    pub pa_bias_trim: [u8; 2],
    pub pa_bias_trim_programmed: bool,
}

/// Efuse addresses of the trims, path A then B. TSSI trims run downwards
/// from these.
pub const TSSI_TRIM_ADDR: [u32; 2] = [0x5d6, 0x5ab];
pub const TSSI_TRIM_6G_ADDR: [u32; 2] = [0x5ce, 0x5a3];
pub const THERMAL_TRIM_ADDR: [u32; 2] = [0x5df, 0x5dc];
pub const PA_BIAS_TRIM_ADDR: [u32; 2] = [0x5de, 0x5db];

pub fn parse_phycap(map: &[u8; PHYCAP_SIZE]) -> Phycap {
    let at = |addr: u32| map[(addr - PHYCAP_ADDR) as usize];
    let mut p = Phycap {
        tssi_trim: [[0; TSSI_TRIM_GROUPS]; 2], tssi_trim_6g: [[0; TSSI_TRIM_6G_GROUPS]; 2], tssi_trim_programmed: false,
        thermal_trim: [0; 2], thermal_trim_programmed: false, pa_bias_trim: [0; 2], pa_bias_trim_programmed: false,
    };
    for path in 0..2 {
        for j in 0..TSSI_TRIM_GROUPS {
            let v = at(TSSI_TRIM_ADDR[path] - j as u32);
            p.tssi_trim[path][j] = v as i8;
            p.tssi_trim_programmed |= v != 0xff;
        }
        for j in 0..TSSI_TRIM_6G_GROUPS {
            let v = at(TSSI_TRIM_6G_ADDR[path] - j as u32);
            p.tssi_trim_6g[path][j] = v as i8;
            p.tssi_trim_programmed |= v != 0xff;
        }
        p.thermal_trim[path] = at(THERMAL_TRIM_ADDR[path]);
        p.thermal_trim_programmed |= p.thermal_trim[path] != 0xff;
        p.pa_bias_trim[path] = at(PA_BIAS_TRIM_ADDR[path]);
        p.pa_bias_trim_programmed |= p.pa_bias_trim[path] != 0xff;
    }
    if !p.tssi_trim_programmed {
        p.tssi_trim = [[0; TSSI_TRIM_GROUPS]; 2];
        p.tssi_trim_6g = [[0; TSSI_TRIM_6G_GROUPS]; 2];
    }
    p
}

/// The efuse version from the byte at `EF_FV_OFFSET` (dump it with
/// `Dump::new(Path::Ddv, EF_FV_OFFSET)`); `None` when unprogrammed.
/// Physical efuse bytes that say how the chip checks firmware signatures
/// (`EFUSE_EXTERNALPN_ADDR_AX`, two bytes): read with a [`Dump`] from here before the
/// firmware is parsed, as Linux's `rtw89_efuse_read_fw_secure_ax` does at power-on.
pub const SECURE_ADDR: u32 = 0x5EC;
pub const SECURE_LEN: usize = 2;

/// OTP key slots by (external PN, customer, serial number), the v0 scheme.
const OTP_KEYS: [(u8, u8, u8); 2] = [(0, 0, 0), (0, 1, 1)];

/// The firmware secure-boot selection from those two bytes, or `None` when the chip
/// does not use secure boot (both bytes blank, or neither scheme recognises them).
/// v0 (`rtw89_efuse_recognize_mss_index_v0`) picks the plain signature slot; v1
/// (`..._mss_info_v1`) picks the key-pool entry: device type (low nibble of b1,
/// mapped 0xC/0xA/0x9/0x6 -> 0..3, 0xF = default sets), customer index
/// `0x1F - (b1[7:4] | b2[6] << 4)` and key number `0xF - b2[3:0]`. The 8852B-only
/// special case does not apply to this chip.
pub fn secure_boot(b1: u8, b2: u8) -> Option<crate::fw::SecureBoot> {
    if b1 == 0xFF && b2 == 0xFF { return None; }
    let pn = 0xFF - b1;
    let customer = 0xF - (b2 & 0xF);
    let serial = 0x7 - ((b2 >> 4) & 0x7);
    let v0 = OTP_KEYS.iter().position(|k| *k == (pn, customer, serial));
    let raw = b1 & 0xF;
    let dev = match raw { 0xC => Some(0), 0xA => Some(1), 0x9 => Some(2), 0x6 => Some(3), 0xF => Some(0xF), _ => None };
    if v0.is_none() && dev.is_none() { return None; }
    let mut s = crate::fw::SecureBoot { mss_idx: v0.unwrap_or(0) as u32, ..Default::default() };
    if let Some(d) = dev {
        s.dev_type = d;
        s.dev_type_is_default = d == 0xF;
        s.cust_idx = 0x1F - ((b1 >> 4) as u32 | (((b2 >> 6) & 1) as u32) << 4);
        s.key_num = 0xF - (b2 & 0xF) as u32;
    } else {
        // v0 only: Linux leaves the v1 fields invalid and never selects a key-pool entry.
        s.dev_type = 0xFF;
    }
    Some(s)
}

pub fn efuse_version(byte: u8) -> Option<u8> {
    let v = byte >> 4;
    if v == 15 { None } else { Some(v) }
}

/// The caller's buffers, sized from the RTL8852C constants (about 3.4 KiB).
pub struct Maps {
    pub phy: [u8; PHYSICAL_SIZE],
    pub dav_phy: [u8; DAV_PHY_SIZE],
    pub log: [u8; LOGICAL_SIZE],
    pub dav_log: [u8; DAV_LOG_SIZE],
    pub phycap: [u8; PHYCAP_SIZE],
}

impl Maps {
    pub const fn new() -> Self {
        Self {
            phy: [0; PHYSICAL_SIZE], dav_phy: [0; DAV_PHY_SIZE], log: [0xff; LOGICAL_SIZE],
            dav_log: [0xff; DAV_LOG_SIZE], phycap: [0; PHYCAP_SIZE],
        }
    }
}

impl Default for Maps {
    fn default() -> Self { Self::new() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Autoload,
    Physical,
    Dav,
    Phycap,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A physical dump failed five times; the last failure.
    Dump(Stage, DumpFailure),
    /// The main (`Stage::Physical`) or DAV (`Stage::Dav`) map does not unpack.
    Logical(Stage, LogicalError),
}

/// Everything the efuse gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Efuse {
    /// The chip reported its efuse autoloaded (rtw89 only warns when not).
    pub autoload_ok: bool,
    pub info: Info,
    pub phycap: Phycap,
}

/// Reads the efuse after the firmware is up: autoload check, main map, DAV
/// map, unpacking and parsing, then the phycap trims.
pub struct Reader {
    pub stage: Stage,
    pub dump: Dump,
    autoload_ok: bool,
    info: Option<Info>,
    result: Option<Efuse>,
}

impl Default for Reader {
    fn default() -> Self { Self::new() }
}

impl Reader {
    pub fn new() -> Self {
        Self { stage: Stage::Autoload, dump: Dump::new(Path::Ddv, 0), autoload_ok: false, info: None, result: None }
    }

    /// The result, once `advance` has returned `Done`.
    pub fn efuse(&self) -> Option<&Efuse> { self.result.as_ref() }

    pub fn advance(&mut self, m: &mut impl Mmio, maps: &mut Maps, now_us: u64) -> Result<Progress, Error> {
        loop {
            let progress = match self.stage {
                Stage::Done => return Ok(Progress::Done),
                Stage::Autoload => {
                    self.autoload_ok = m.read16(r::SYS_WL_EFUSE_CTRL) & r::AUTOLOAD_SUS != 0;
                    self.stage = Stage::Physical;
                    self.dump = Dump::new(Path::Ddv, 0);
                    continue;
                }
                Stage::Physical => self.dump.advance(m, &mut maps.phy, now_us),
                Stage::Dav => self.dump.advance(m, &mut maps.dav_phy, now_us),
                Stage::Phycap => self.dump.advance(m, &mut maps.phycap, now_us),
            };
            match progress {
                Ok(Progress::More { wait_us }) => return Ok(Progress::More { wait_us }),
                Ok(Progress::Done) => {}
                Err(f) => return Err(Error::Dump(self.stage, f)),
            }
            match self.stage {
                Stage::Physical => { self.stage = Stage::Dav; self.dump = Dump::new(Path::Dav, 0); }
                Stage::Dav => {
                    decode_logical(&maps.phy, &mut maps.log).map_err(|e| Error::Logical(Stage::Physical, e))?;
                    decode_logical(&maps.dav_phy, &mut maps.dav_log).map_err(|e| Error::Logical(Stage::Dav, e))?;
                    self.info = Some(parse_logical(&maps.log));
                    self.stage = Stage::Phycap;
                    self.dump = Dump::new(Path::Ddv, PHYCAP_ADDR);
                }
                _ => {
                    if let Some(info) = self.info {
                        self.result = Some(Efuse { autoload_ok: self.autoload_ok, info, phycap: parse_phycap(&maps.phycap) });
                    }
                    self.stage = Stage::Done;
                }
            }
        }
    }
}
