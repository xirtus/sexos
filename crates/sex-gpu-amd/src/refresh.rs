// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pixel clock readout and refresh changes on a running head (slice A5a).
//!
//! On a DisplayPort/eDP stream DCN makes the pixel clock with a DTO in DCCG:
//! DP_DTOn_PHASE / DP_DTOn_MODULO of the DP reference clock, programmed so that
//! MODULO is the reference in Hz and PHASE the pixel clock in Hz. SexOS reads it
//! back for an exact clock without the EDID.
//!
//! The refresh changes without a modeset: the link, the pixel clock and every
//! line stay the same and only the vertical total grows (a longer front porch),
//! the way variable refresh does it. So a panel lit at 165 Hz runs 120, 100, 60
//! or 48 Hz with no blank frame, as far as its EDID range allows. Raising the
//! refresh above the boot rate needs a faster pixel clock: the full modeset.

use crate::asic::{Asic, Layout};
use crate::regs::*;
use crate::{Error, Mmio};

/// DCCG registers live in DCN segment 1 (dwords), unlike everything else here.
pub const SEG1: u32 = 0xC0;
pub const fn at1(reg: u32) -> u32 { (SEG1 + reg) * 4 }
/// OTGn_PIXEL_RATE_CNTL, DP_DTOn_PHASE, DP_DTOn_MODULO (DCN 2.1 to 3.5.1; stride 4).
pub const OTG_PIXEL_RATE_CNTL: u32 = 0x0080;
pub const DP_DTO_PHASE: u32 = 0x0081;
pub const DP_DTO_MODULO: u32 = 0x0082;
pub const DCCG_STRIDE: u32 = 4;
pub const DP_DTO_ENABLE: u32 = 1 << 4;
pub const fn dccg(i: u32, reg: u32) -> u32 { at1(reg + i * DCCG_STRIDE) }

/// OTG vertical total limits used for variable refresh, and the update lock.
pub const OTG_V_TOTAL_MIN: u32 = 0x1B30;
pub const OTG_V_TOTAL_MAX: u32 = 0x1B31;
pub const fn otg_master_update_lock(l: Layout, dcn: (u8, u8, u8)) -> u32 {
    match l { Layout::Dcn35 => 0x1B89, Layout::Dcn31 => 0x1B8A, Layout::Dcn20 => if dcn.0 == 2 { 0x1B8B } else { 0x1B8A } }
}
pub const MASTER_UPDATE_LOCK: u32 = 1 << 0;
pub const UPDATE_LOCK_STATUS: u32 = 1 << 8;

/// The DP DTO feeding an OTG, as firmware left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dto { pub enabled: bool, pub phase: u32, pub modulo: u32 }
impl Dto {
    /// Pixel clock in kHz when the DTO is on and looks like DC's convention
    /// (modulo = a DP reference between 100 MHz and 1.2 GHz).
    pub fn pixel_khz(&self) -> Option<u32> {
        (self.enabled && self.phase != 0 && (100_000_000..=1_200_000_000).contains(&self.modulo) && self.phase <= self.modulo)
            .then(|| self.phase / 1000)
    }
}

pub fn read_dto(m: &mut impl Mmio, otg_index: u32) -> Dto {
    Dto { enabled: m.read(dccg(otg_index, OTG_PIXEL_RATE_CNTL)) & DP_DTO_ENABLE != 0,
        phase: m.read(dccg(otg_index, DP_DTO_PHASE)), modulo: m.read(dccg(otg_index, DP_DTO_MODULO)) }
}

/// Refresh in millihertz of a raster at a pixel clock.
pub fn refresh_mhz(pixel_khz: u32, htotal: u32, vtotal: u32) -> u32 {
    if htotal == 0 || vtotal == 0 { return 0; }
    (pixel_khz as u64 * 1_000_000 / (htotal as u64 * vtotal as u64)) as u32
}

/// Why a refresh change was refused: the panel keeps what it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal { NoClock, AboveBoot, OutsideRange, TooLong, Device(Error) }
impl Refusal {
    pub fn name(&self) -> &'static str {
        match self { Refusal::NoClock => "no_pixel_clock", Refusal::AboveBoot => "above_boot_rate_needs_modeset",
            Refusal::OutsideRange => "outside_panel_range", Refusal::TooLong => "vertical_total_too_long", Refusal::Device(_) => "device" }
    }
}

/// The vertical total that gives `target_mhz` at the running clock and line
/// length. `boot_vtotal` is the shortest the timing allows (firmware's), and
/// `range_hz` the panel's EDID vertical range when it states one.
pub fn plan(pixel_khz: u32, htotal: u32, boot_vtotal: u32, target_mhz: u32, range_hz: Option<(u8, u8)>) -> Result<u32, Refusal> {
    if pixel_khz == 0 || htotal == 0 || target_mhz == 0 { return Err(Refusal::NoClock); }
    if let Some((lo, hi)) = range_hz {
        if target_mhz + 500 < lo as u32 * 1000 || target_mhz > hi as u32 * 1000 + 500 { return Err(Refusal::OutsideRange); }
    }
    let vt = ((pixel_khz as u64 * 1_000_000 + (htotal as u64 * target_mhz as u64) / 2) / (htotal as u64 * target_mhz as u64)) as u32;
    // A rate within 0.5 % of the boot one is the boot timing itself.
    if vt < boot_vtotal {
        return if refresh_mhz(pixel_khz, htotal, boot_vtotal) as u64 * 1000 >= target_mhz as u64 * 995 { Ok(boot_vtotal) } else { Err(Refusal::AboveBoot) };
    }
    if vt > FIELD15 + 1 { return Err(Refusal::TooLong); }
    Ok(vt)
}

/// Program a vertical total on a running OTG as one update: under the master
/// update lock, V_TOTAL and both variable-refresh limits, so it holds whether
/// firmware left variable refresh on or off. `budget` bounds the lock wait.
pub fn apply(m: &mut impl Mmio, asic: &Asic, otg_index: u32, vtotal: u32, budget: u32) -> Result<(), Refusal> {
    if vtotal < 2 || vtotal > FIELD15 + 1 { return Err(Refusal::TooLong); }
    let lock = otg(otg_index, otg_master_update_lock(asic.layout, asic.dcn));
    m.modify(lock, 0, MASTER_UPDATE_LOCK);
    if crate::wait_for(m, lock, UPDATE_LOCK_STATUS, UPDATE_LOCK_STATUS, budget).is_err() {
        m.modify(lock, MASTER_UPDATE_LOCK, 0);
        return Err(Refusal::Device(Error::Timeout(lock)));
    }
    for reg in [OTG_V_TOTAL, OTG_V_TOTAL_MIN, OTG_V_TOTAL_MAX] { m.write(otg(otg_index, reg), vtotal - 1); }
    m.modify(lock, MASTER_UPDATE_LOCK, 0);
    Ok(())
}

/// The EDID base block's range limits descriptor (tag 0xFD): (min, max) vertical Hz,
/// with the +255 Hz offset flags of EDID 1.4.
pub fn edid_vertical_range(edid: &[u8]) -> Option<(u8, u8)> {
    if edid.len() < 128 { return None; }
    (0..4).map(|i| 54 + i * 18).find_map(|d| {
        let b = &edid[d..d + 18];
        if b[0] != 0 || b[1] != 0 || b[3] != 0xFD { return None; }
        // Offsets past 255 Hz are not something a laptop panel needs; clamp.
        let (lo, hi) = (b[5], if b[4] & 0x2 != 0 { 255 } else { b[6] });
        (lo != 0 && hi >= lo).then_some((lo, hi))
    })
}

/// DPCD: the sink may ignore the MSA timing (needed for a stretched vertical
/// total on eDP: DPCD 0x007 bit 6); the source then sets 0x107 bit 7.
pub const DPCD_DOWN_STREAM_PORT_COUNT: u32 = 0x007;
pub const MSA_TIMING_PAR_IGNORED: u8 = 1 << 6;
pub const DPCD_DOWNSPREAD_CTRL: u32 = 0x107;
pub const MSA_TIMING_PAR_IGNORE_EN: u8 = 1 << 7;
